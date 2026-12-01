//! Web `TextGeneratorsSettings` and `textGenerators.ts`: model APIs that only write short text
//! (thread titles, commit messages), listed under the providers. Adding one checks it by listing
//! its models, saves it, then offers each text task's model picker. Enabled generators join those
//! pickers as entries of their own, with the models `server.listTextGeneratorModels` reports.

use std::collections::HashMap;

use rune::{Cursor, El, TextEdit, col, el, icon, row, text};
use serde_json::{Value, json};

use super::super::{controls as c, server_settings};
use crate::kit::{self, Button, Dialog, Input};
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons};

const METHOD: &str = "server.listTextGeneratorModels";
const SETTING: &str = "textGenerators";

pub struct Preset {
    id: &'static str,
    label: &'static str,
    kind: &'static str,
    /// Empty for a custom server, whose URL the user enters.
    base_url: &'static str,
}

pub const PRESETS: [Preset; 4] = [
    Preset { id: "openai", label: "OpenAI", kind: "openaiCompatible", base_url: "https://api.openai.com/v1" },
    Preset { id: "openrouter", label: "OpenRouter", kind: "openaiCompatible", base_url: "https://openrouter.ai/api/v1" },
    Preset { id: "anthropic", label: "Anthropic", kind: "anthropic", base_url: "https://api.anthropic.com/v1" },
    Preset { id: "custom", label: "Custom (OpenAI-compatible)", kind: "openaiCompatible", base_url: "" },
];

/// Text tasks a generator can write, in the order the settings pages show them.
const TASKS: [(&str, &str); 2] = [
    ("textGenerationModelSelection", "Thread titles and other generated text"),
    ("sourceControlWriterModelSelection", "Commit messages, pull requests, and branch names"),
];

#[derive(Default)]
pub struct Ui {
    wizard: Option<Wizard>,
    /// The generator whose models dialog is open.
    viewing: Option<String>,
    removing: Option<String>,
    /// A models dialog refresh in flight, and the last one's error.
    refreshing: Option<u64>,
    refresh_error: Option<String>,
    /// Each generator's model list, for the connection settings it was read with.
    catalog: HashMap<String, Listing>,
    loading: HashMap<u64, (String, String)>,
    /// A task's Test: what it tried (`instance:model`), and its error once answered.
    tests: HashMap<&'static str, Test>,
    /// Enabled generators shaped as picker providers; rebuilt while Settings shows.
    pub targets: Vec<Value>,
}

struct Listing {
    fingerprint: String,
    result: Result<Vec<Value>, String>,
}

struct Test {
    tried: String,
    pending: Option<u64>,
    error: Option<String>,
}

#[derive(Default)]
struct Wizard {
    /// The saved generator being edited, or the one Connect saved.
    id: Option<String>,
    editing: bool,
    step: u8,
    preset: usize,
    base_url: TextEdit,
    key: TextEdit,
    label: TextEdit,
    checking: Option<(u64, String, Value)>,
    error: Option<String>,
    model_count: usize,
}

fn generators(s: &App) -> Vec<(String, Value)> {
    server_settings(s)[SETTING].as_object().into_iter().flatten().map(|(id, config)| (id.clone(), config.clone())).collect()
}

/// A generator replaces a provider instance with the same id, as the server does.
pub fn owns(s: &App, instance: &str) -> bool {
    server_settings(s)[SETTING].get(instance).is_some()
}

fn enabled(config: &Value) -> bool {
    config["enabled"] != false
}

/// `scheme://authority` split; `None` unless http(s) with a host and no credentials, query or hash.
fn authority(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split('/').next()?;
    (!authority.is_empty() && !authority.contains('@') && !url.contains(['?', '#', ' '])).then_some(authority)
}

/// `TextGeneratorBaseUrl`.
fn valid_url(url: &str) -> bool {
    !url.is_empty() && url.len() <= 2048 && authority(url).is_some()
}

fn hostname(url: &str) -> &str {
    let authority = authority(url).unwrap_or("");
    if authority.starts_with('[') {
        return authority.split_inclusive(']').next().unwrap_or(authority);
    }
    authority.split(':').next().unwrap_or(authority)
}

/// `textGeneratorDisplayName`.
pub fn display_name(config: &Value) -> String {
    if let Some(label) = config["label"].as_str().filter(|l| !l.trim().is_empty()) {
        return label.to_owned();
    }
    let base = config["baseUrl"].as_str().unwrap_or("");
    if let Some(preset) = PRESETS.iter().find(|p| p.base_url == base && config["kind"] == p.kind) {
        return preset.label.to_owned();
    }
    authority(base).unwrap_or(base).to_owned()
}

/// `textGeneratorBrand`: the service a generator reaches, which picks its icon.
pub fn brand(kind: &str, base_url: &str) -> &'static str {
    if kind == "anthropic" {
        return "anthropic";
    }
    let host = hostname(base_url);
    let port = authority(base_url).and_then(|a| a.rsplit_once(':')).map(|(_, p)| p);
    if host == "openrouter.ai" || host.ends_with(".openrouter.ai") {
        "openrouter"
    } else if host == "api.openai.com" {
        "openai"
    } else if port == Some("11434") || host.contains("ollama") {
        "ollama"
    } else {
        "openaiCompatible"
    }
}

fn brand_of(config: &Value) -> &'static str {
    brand(config["kind"].as_str().unwrap_or(""), config["baseUrl"].as_str().unwrap_or(""))
}

/// The icon a brand shows: the shared provider mark where there is one, else a server.
pub fn mark(t: &T, brand: &str, size: f32) -> El {
    match brand {
        "openai" => crate::chat::composer::provider_icon(t, "codex", size),
        "anthropic" => crate::chat::composer::provider_icon(t, "claudeAgent", size),
        _ => icon(&icons::SERVER, size).color(t.c.muted_foreground),
    }
}

/// `nextTextGeneratorId`: free of provider instances, driver defaults and other generators,
/// since selections name both by the same id.
fn next_id(base: &str, settings: &Value, live: &[Value]) -> String {
    let taken = |id: &str| {
        settings["providerInstances"].get(id).is_some()
            || settings[SETTING].get(id).is_some()
            || live.iter().any(|p| p["instanceId"] == id)
            || super::DRIVERS.iter().any(|(kind, ..)| *kind == id)
    };
    let mut id = base.to_owned();
    let mut suffix = 2;
    while taken(&id) {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

/// The connection settings a model list was read with; editing them asks again.
fn fingerprint(s: &App, config: &Value) -> String {
    format!("{}|{}|{}|{}", super::super::scoped_environment(s), config["kind"], config["baseUrl"], config["apiKey"])
}

/// Web's `readOnly`: this session can view the providers but not manage them.
fn read_only(s: &App) -> bool {
    super::usage::read_only(s) || s.ui.settings.project.is_some() || s.state().config.is_none()
}

/// The server drops text generators under a provider allow-list.
fn offered(s: &App) -> bool {
    super::policy::of(s)["limits"]["providers"]["allowedDrivers"].is_null()
}

fn ui(s: &mut App) -> &mut Ui {
    &mut s.ui.settings.providers_ui.text_generators
}

fn send(s: &mut App, payload: Value) -> Option<u64> {
    super::send(s, METHOD, payload)
}

fn models_of(reply: &Value) -> Vec<Value> {
    reply["models"].as_array().cloned().unwrap_or_default()
}

fn error_of(error: &Value) -> String {
    super::failure(error, "The model list couldn't load.")
}

/// Picker providers for the enabled generators (`textGeneratorSnapshot`): a failed list reads as
/// an error, and a selected model the list lacks still shows.
fn snapshots(s: &App) -> Vec<Value> {
    let ui = &s.ui.settings.providers_ui.text_generators;
    let selected: Vec<Value> = TASKS.iter().map(|(key, _)| super::super::value(s, key)).collect();
    generators(s)
        .into_iter()
        .filter(|(_, config)| enabled(config))
        .map(|(id, config)| {
            let listing = ui.catalog.get(&id).filter(|l| l.fingerprint == fingerprint(s, &config));
            let mut models: Vec<Value> = match listing.map(|l| &l.result) {
                Some(Ok(models)) => models.iter().map(|m| json!({"slug": m["id"], "name": m["name"], "isCustom": false})).collect(),
                _ => Vec::new(),
            };
            for selection in selected.iter().filter(|v| v["instanceId"] == id.as_str()) {
                if let Some(slug) = selection["model"].as_str().filter(|slug| !models.iter().any(|m| m["slug"] == *slug)) {
                    models.push(json!({"slug": slug, "name": slug, "isCustom": false}));
                }
            }
            let error = listing.and_then(|l| l.result.as_ref().err());
            let mut snapshot = json!({
                "instanceId": id,
                "driver": brand_of(&config),
                "displayName": display_name(&config),
                "supportsTextGeneration": true,
                "enabled": true,
                "installed": true,
                "status": if error.is_some() { "error" } else { "ready" },
                "models": models,
            });
            if let Some(error) = error {
                snapshot["message"] = json!(error);
            }
            snapshot
        })
        .collect()
}

fn in_settings(s: &App) -> bool {
    matches!(s.route, crate::Route::Settings(_))
}

/// Reads model lists the pickers need, takes replies, and rebuilds the picker entries.
pub fn poll(s: &mut App) -> bool {
    let mut changed = false;
    let replies: Vec<u64> = s.ui.settings.providers_ui.text_generators.loading.keys().copied().collect();
    for id in replies {
        let Some(reply) = super::take(s, id) else { continue };
        let (generator, fingerprint) = ui(s).loading.remove(&id).unwrap_or_default();
        let result = reply.map(|r| models_of(&r)).map_err(|e| error_of(&e));
        ui(s).catalog.insert(generator, Listing { fingerprint, result });
        changed = true;
    }
    changed |= poll_wizard(s) | poll_refresh(s) | poll_tests(s);
    if in_settings(s) && offered(s) && !read_only(s) {
        for (id, config) in generators(s).into_iter().filter(|(_, c)| enabled(c)) {
            let print = fingerprint(s, &config);
            let ui = &s.ui.settings.providers_ui.text_generators;
            let fresh = ui.catalog.get(&id).is_some_and(|l| l.fingerprint == print) || ui.loading.values().any(|(g, f)| *g == id && *f == print);
            if !fresh && let Some(request) = send(s, json!({"id": id})) {
                ui_mut(s).loading.insert(request, (id, print));
            }
        }
    }
    let next = if in_settings(s) && offered(s) { snapshots(s) } else { Vec::new() };
    if next != s.ui.settings.providers_ui.text_generators.targets {
        ui(s).targets = next;
        changed = true;
    }
    changed
}

fn ui_mut(s: &mut App) -> &mut Ui {
    ui(s)
}

fn poll_wizard(s: &mut App) -> bool {
    let Some((request, id, config)) = s.ui.settings.providers_ui.text_generators.wizard.as_ref().and_then(|w| w.checking.clone()) else {
        return false;
    };
    let Some(reply) = super::take(s, request) else { return false };
    let wizard = ui(s).wizard.as_mut().expect("checking wizard");
    wizard.checking = None;
    match reply {
        Err(error) => wizard.error = Some(error_of(&error)),
        Ok(reply) => {
            wizard.id = Some(id.clone());
            wizard.model_count = models_of(&reply).len();
            wizard.step = 1;
            // The pickers read this list, so they don't ask again for what Connect just read.
            let models = models_of(&reply);
            super::super::request(s, "server.updateSettings", json!({"patch": {SETTING: {id.clone(): config.clone()}}}));
            let print = fingerprint(s, &config);
            ui(s).catalog.insert(id, Listing { fingerprint: print, result: Ok(models) });
        }
    }
    true
}

fn poll_refresh(s: &mut App) -> bool {
    let Some(request) = s.ui.settings.providers_ui.text_generators.refreshing else { return false };
    let Some(reply) = super::take(s, request) else { return false };
    let ui = ui(s);
    ui.refreshing = None;
    match reply {
        Ok(_) => {
            ui.refresh_error = None;
            // Open pickers read the server's fresh list next.
            if let Some(id) = ui.viewing.clone() {
                ui.catalog.remove(&id);
            }
        }
        Err(error) => {
            let name = ui.viewing.clone().unwrap_or_default();
            let detail = error_of(&error);
            ui.refresh_error = Some(detail.clone());
            let name = generators(s).into_iter().find(|(id, _)| *id == name).map(|(_, c)| display_name(&c)).unwrap_or(name);
            crate::shell::palette::toast_error_brief(s, &format!("Couldn't load {name} models"), Some(&detail));
        }
    }
    true
}

fn poll_tests(s: &mut App) -> bool {
    let pending: Vec<(&'static str, u64)> =
        s.ui.settings.providers_ui.text_generators.tests.iter().filter_map(|(key, test)| Some((*key, test.pending?))).collect();
    let mut changed = false;
    for (key, request) in pending {
        let Some(reply) = super::take(s, request) else { continue };
        if let Some(test) = ui(s).tests.get_mut(key) {
            test.pending = None;
            test.error = reply.err().map(|e| super::failure(&e, "The model didn't answer."));
        }
        changed = true;
    }
    changed
}

// --- Section --------------------------------------------------------------------------------

fn plain_row(t: &T, title: El, description: El, control: Option<El>) -> El {
    let copy = col().grow(1.0).min_w(0.0).gap(4.0).child(title).child(description);
    let mut line = row().w_full().px(16.0).py(12.0).gap(32.0).center_y().child(copy);
    if let Some(control) = control {
        line = line.child(control);
    }
    line
}

fn set_enabled(s: &mut App, id: &str, config: &Value, on: bool) {
    let mut next = config.clone();
    next["enabled"] = json!(on);
    super::super::request(s, "server.updateSettings", json!({"patch": {SETTING: {id: next}}}));
}

pub fn section(s: &App, t: &T) -> Option<El> {
    if !offered(s) {
        return None;
    }
    let read_only = read_only(s);
    let mut rows = Vec::new();
    let list = generators(s);
    if list.is_empty() {
        rows.push(plain_row(
            t,
            text("No text generators yet").font(theme::SM_MEDIUM).color(t.c.foreground),
            text("Add a model API to write thread titles, commit messages, and other short text without starting a coding agent.")
                .font(theme::TEXT_XS.lh(18.0))
                .color(t.c.muted_foreground)
                .wrap(),
            None,
        ));
    }
    for (id, config) in list {
        let name = display_name(&config);
        let on = enabled(&config);
        let title = row().min_w(0.0).gap(10.0).center_y().child(mark(t, brand_of(&config), 20.0)).child(
            text(name.clone()).font(theme::SM_MEDIUM).color(t.c.foreground).truncate().shrink(),
        );
        let url = config["baseUrl"].as_str().unwrap_or("");
        let url = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
        // Indented past the icon so it lines up with the name.
        let description = text(format!("{}{url}", if on { "" } else { "Off · " }))
            .font(theme::TEXT_XS.lh(18.0))
            .color(t.c.muted_foreground)
            .truncate()
            .pl(30.0);
        let control = (!read_only).then(|| {
            let (edit, view, remove, toggle) = (id.clone(), id.clone(), id.clone(), (id.clone(), config.clone()));
            row()
                .gap(4.0)
                .center_y()
                .child(Button::new("Edit").variant("ghost").size("xs").on_press(move |s: &mut App| open_wizard(s, Some(edit.clone()))).build(t))
                .child(
                    Button::new("Models")
                        .variant("ghost")
                        .size("xs")
                        .disabled(!on)
                        .on_press(move |s: &mut App| {
                            let ui = ui(s);
                            ui.viewing = Some(view.clone());
                            ui.refresh_error = None;
                        })
                        .build(t)
                        .label(format!("Show {name} models")),
                )
                .child(
                    Button::new("Remove")
                        .variant("ghost")
                        .size("xs")
                        .on_press(move |s: &mut App| ui(s).removing = Some(remove.clone()))
                        .build(t),
                )
                .child(
                    kit::Switch::new(on)
                        .label(format!("Enable {name}"))
                        .hide_label()
                        .on_toggle(move |s: &mut App| set_enabled(s, &toggle.0, &toggle.1, !on))
                        .build(&kit::theme(t))
                        .ml(4.0),
                )
        });
        rows.push(plain_row(t, title, description, control).key(format!("text-generator-{id}")));
    }
    let actions = if read_only {
        vec![]
    } else {
        vec![Button::new("Add generator").variant("outline").size("xs").icon(&icons::PLUS).on_press(|s: &mut App| open_wizard(s, None)).build(t)]
    };
    Some(col().w_full().key(super::super::title_key("Text generators")).child(c::section_with_actions("Text generators", actions, rows, t)))
}

// --- Wizard ---------------------------------------------------------------------------------

fn open_wizard(s: &mut App, editing: Option<String>) {
    let saved = editing.as_ref().and_then(|id| generators(s).into_iter().find(|(g, _)| g == id)).map(|(_, c)| c);
    let preset = &PRESETS[0];
    let mut key = TextEdit::new(String::new()).secure();
    key.focused = true;
    ui(s).wizard = Some(Wizard {
        editing: editing.is_some(),
        id: editing,
        base_url: TextEdit::new(saved.as_ref().map_or(preset.base_url, |c| c["baseUrl"].as_str().unwrap_or(""))),
        label: TextEdit::new(saved.as_ref().and_then(|c| c["label"].as_str()).unwrap_or("")),
        key,
        ..Default::default()
    });
}

fn close_wizard(s: &mut App) {
    // The typed key never outlives the dialog.
    ui(s).wizard = None;
}

/// The config the form describes, or `None` while it can't be saved.
fn draft(s: &App, w: &Wizard) -> Option<Value> {
    let saved = w.id.as_ref().filter(|_| w.editing).and_then(|id| server_settings(s)[SETTING].get(id.as_str()));
    let preset = &PRESETS[w.preset];
    let base_url = w.base_url.text.trim();
    if !valid_url(base_url) {
        return None;
    }
    // A saved key arrives redacted; sending the marker back keeps it.
    let stored = saved.map(|c| c["apiKey"].clone()).filter(|k| k.as_str() != Some("")).unwrap_or(json!(""));
    let typed = w.key.text.trim();
    let api_key = if typed.is_empty() { stored } else { json!(typed) };
    let key_required = saved.is_none() && preset.id != "custom";
    if key_required && api_key == "" {
        return None;
    }
    let mut config = json!({
        "kind": saved.map_or(json!(preset.kind), |c| c["kind"].clone()),
        "baseUrl": base_url,
        "apiKey": api_key,
        "enabled": saved.is_none_or(enabled),
    });
    if let Some(label) = Some(w.label.text.trim()).filter(|l| !l.is_empty()) {
        config["label"] = json!(label);
    }
    Some(config)
}

fn connect(s: &mut App) {
    let Some(w) = s.ui.settings.providers_ui.text_generators.wizard.as_ref() else { return };
    if w.checking.is_some() {
        return;
    }
    let Some(config) = draft(s, w) else { return };
    let id = w.id.clone().unwrap_or_else(|| {
        let live = crate::chat::composer::providers(s);
        next_id(PRESETS[w.preset].id, server_settings(s), live)
    });
    let Some(request) = send(s, json!({"id": id, "config": config})) else { return };
    if let Some(w) = ui(s).wizard.as_mut() {
        w.error = None;
        w.checking = Some((request, id, config));
    }
}

fn field(label: &str, input: El, t: &T) -> El {
    col().w_full().gap(6.0).child(text(label.to_owned()).font(theme::SM_MEDIUM).color(t.c.contrast_foreground)).child(input)
}

fn service_tile(t: &T, index: usize, selected: bool) -> El {
    let preset = &PRESETS[index];
    let glyph = if preset.id == "custom" { icon(&icons::SERVER, 20.0).color(t.c.muted_foreground) } else { mark(t, brand(preset.kind, preset.base_url), 20.0) };
    let mut tile = col()
        .key(format!("text-generator-preset-{}", preset.id))
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .py(12.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(theme::radius::LG)
        .border(1.0, if selected { t.c.primary } else { t.c.border })
        .fill(if selected { t.c.primary.alpha_mul(0.05) } else { t.c.background })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("radio")
        .checked(selected)
        .label(preset.label)
        .child(glyph)
        .child(
            text(if preset.id == "custom" { "Custom" } else { preset.label })
                .font(if selected { theme::SM_MEDIUM } else { theme::TEXT_SM })
                .color(if selected { t.c.foreground } else { t.c.muted_foreground }),
        )
        .on_press(move |s: &mut App| {
            if let Some(w) = ui(s).wizard.as_mut() {
                w.preset = index;
                w.base_url = TextEdit::new(PRESETS[index].base_url);
                w.error = None;
            }
        });
    if !selected {
        tile = tile.hover(t.c.accent.alpha_mul(0.5));
    }
    tile
}

fn connect_step(s: &App, t: &T, w: &Wizard) -> El {
    let saved = w.id.as_ref().filter(|_| w.editing).and_then(|id| server_settings(s)[SETTING].get(id.as_str()));
    let preset = &PRESETS[w.preset];
    let mut body = col().w_full().gap(16.0);
    if saved.is_none() {
        body = body.child(field(
            "Service",
            row().w_full().gap(8.0).role("radiogroup").label("Service").children((0..PRESETS.len()).map(|i| service_tile(t, i, i == w.preset))),
            t,
        ));
    }
    // Presets know their URL; only a custom endpoint, or one already saved as such, asks for it.
    let show_url = match saved {
        None => preset.id == "custom",
        Some(config) => !matches!(brand_of(config), "openai" | "anthropic" | "openrouter"),
    };
    let busy = w.checking.is_some();
    if show_url {
        let url = Input::new(&w.base_url)
            .placeholder("http://localhost:11434/v1")
            .disabled(busy)
            .on_edit(|s: &mut App| &mut ui(s).wizard.get_or_insert_with(Default::default).base_url)
            .on_change(|s: &mut App, _| clear_error(s))
            .on_submit(|s: &mut App, _| connect(s))
            .build(t)
            .key("text-generator-url")
            .spellcheck(false)
            .single_line();
        body = body.child(field("Base URL", url, t));
    }
    let configured = saved.is_some_and(|c| c["apiKey"].as_str().is_some_and(|k| !k.is_empty()) || c["apiKey"].is_object());
    let key_required = saved.is_none() && preset.id != "custom";
    let key = Input::new(&w.key)
        .placeholder(if configured { "Stored, enter a new key to replace it" } else { "" })
        .disabled(busy)
        .on_edit(|s: &mut App| &mut ui(s).wizard.get_or_insert_with(Default::default).key)
        .on_change(|s: &mut App, _| clear_error(s))
        .on_submit(|s: &mut App, _| connect(s))
        .build(t)
        .key("text-generator-key")
        .label("API key")
        .secure()
        .single_line();
    body = body.child(field(if key_required { "API key" } else { "API key (optional)" }, key, t));
    let placeholder = match saved {
        Some(config) => display_name(config),
        None if preset.id == "custom" => "e.g. My local model".to_owned(),
        None => preset.label.to_owned(),
    };
    let label = Input::new(&w.label)
        .placeholder(placeholder)
        .disabled(busy)
        .on_edit(|s: &mut App| &mut ui(s).wizard.get_or_insert_with(Default::default).label)
        .on_submit(|s: &mut App, _| connect(s))
        .build(t)
        .key("text-generator-label")
        .single_line();
    body = body.child(field("Name (optional)", label, t));
    if let Some(error) = &w.error {
        body = body.child(text(error.clone()).font(theme::TEXT_SM).color(t.c.destructive).role("alert").wrap());
    }
    body
}

fn clear_error(s: &mut App) {
    if let Some(w) = ui(s).wizard.as_mut() {
        w.error = None;
    }
}

fn test(s: &mut App, key: &'static str) {
    let Some((instance, model)) = super::super::models::selection(s, key) else { return };
    let Some(request) = send(s, json!({"id": instance, "test": true, "model": model})) else { return };
    ui(s).tests.insert(key, Test { tried: format!("{instance}:{model}"), pending: Some(request), error: None });
}

fn task_row(s: &App, t: &T, key: &'static str, label: &str) -> El {
    let selection = super::super::models::selection(s, key);
    let tried = selection.as_ref().map(|(i, m)| format!("{i}:{m}"));
    let shown = s.ui.settings.providers_ui.text_generators.tests.get(key).filter(|test| Some(&test.tried) == tried.as_ref());
    let mut copy = col().grow(1.0).min_w(0.0).gap(2.0).child(text(label.to_owned()).font(theme::TEXT_SM).color(t.c.foreground).wrap());
    match shown {
        Some(test) if test.pending.is_none() => {
            copy = copy.child(match &test.error {
                Some(error) => text(error.clone()).font(theme::TEXT_XS).color(t.c.destructive).role("alert").wrap(),
                None => text(format!("{} answered. It works.", selection.as_ref().map_or("", |(_, m)| m.as_str())))
                    .font(theme::TEXT_XS)
                    .color(t.c.muted_foreground)
                    .role("status")
                    .wrap(),
            });
        }
        _ if key != "textGenerationModelSelection" && super::super::value(s, key).is_null() => {
            copy = copy.child(text("Follows the text generation model").font(theme::TEXT_XS).color(t.c.muted_foreground));
        }
        _ => {}
    }
    // Only a text generator's model can be tried cheaply; agents start a whole session.
    let testable = selection.as_ref().is_some_and(|(instance, _)| owns(s, instance));
    let testing = shown.is_some_and(|test| test.pending.is_some());
    let mut line = row().w_full().gap(8.0).center_y().child(copy).child(super::super::models::picker(s, t, key));
    let test = Button::new(if testing { "Testing" } else { "Test" })
        .variant("outline")
        .size("xs")
        .disabled(testing)
        .on_press(move |s: &mut App| test(s, key))
        .build(t)
        .w(64.0);
    line = line.child(if testable { test } else { row().w(64.0) });
    line
}

fn use_step(s: &App, t: &T, w: &Wizard) -> El {
    let name = w.id.as_ref().and_then(|id| server_settings(s)[SETTING].get(id.as_str())).map(display_name).unwrap_or_else(|| PRESETS[w.preset].label.to_owned());
    let count = w.model_count;
    let lists = if count == 1 { "1 model".to_owned() } else { format!("{count} models") };
    col()
        .w_full()
        .gap(16.0)
        .child(
            text(format!("{name} is connected and lists {lists}. Switch any of these to it, or keep what they use now."))
                .font(theme::TEXT_SM)
                .color(t.c.muted_foreground)
                .wrap(),
        )
        .children(TASKS.iter().map(|(key, label)| task_row(s, t, key, label)))
}

fn steps(t: &T, step: u8) -> El {
    let mut out = row().gap(12.0).center_y();
    for (index, label) in ["Connect", "Use it"].into_iter().enumerate() {
        let current = index as u8 == step;
        let done = (index as u8) < step;
        let dot = row()
            .size(18.0, 18.0)
            .radius(9.0)
            .center()
            .fill(if current || done { t.c.primary } else { t.c.muted })
            .child(if done {
                icon(&icons::CHECK, 11.0).color(t.c.primary_foreground)
            } else {
                text((index + 1).to_string()).font(theme::weight(theme::TEXT_2XS, theme::MEDIUM)).color(if current { t.c.primary_foreground } else { t.c.muted_foreground })
            });
        let mut item = row().gap(6.0).center_y().child(dot).child(
            text(label).font(if current { theme::SM_MEDIUM } else { theme::TEXT_SM }).color(if current { t.c.foreground } else { t.c.muted_foreground }),
        );
        if done {
            item = item.cursor(Cursor::Pointer).role("button").label(format!("Back to {label}")).on_press(move |s: &mut App| {
                if let Some(w) = ui(s).wizard.as_mut() {
                    w.step = index as u8;
                }
            });
        }
        out = out.child(item);
    }
    out
}

pub fn overlays(s: &App, t: &T, layers: &mut Vec<El>) {
    let ui = &s.ui.settings.providers_ui.text_generators;
    if let Some(id) = &ui.removing
        && let Some(config) = server_settings(s)[SETTING].get(id.as_str())
    {
        let id = id.clone();
        let environment = crate::env::label(s, &super::super::permissions::target(s));
        Dialog::new("remove-text-generator", format!("Remove {}?", display_name(config)))
            .open(true)
            .alert()
            .description(format!(
                "This deletes the API key stored on {environment}. Anything set to use this generator falls back to the text generation model."
            ))
            .on_close(|s: &mut App| self::ui(s).removing = None)
            .child(
                row()
                    .gap(8.0)
                    .child(Button::new("Cancel").variant("outline").on_press(|s: &mut App| self::ui(s).removing = None).build(t))
                    .child(
                        Button::new("Remove")
                            .variant("destructive")
                            .on_press(move |s: &mut App| {
                                self::ui(s).removing = None;
                                super::super::request(s, "server.updateSettings", json!({"patch": {SETTING: {id.clone(): null}}}));
                            })
                            .build(t),
                    ),
            )
            .build(t, layers);
    }
    if let Some(id) = &ui.viewing
        && let Some(config) = server_settings(s)[SETTING].get(id.as_str())
    {
        models_dialog(s, t, id, config, layers);
    }
    let Some(w) = &ui.wizard else { return };
    let saved = w.id.as_ref().filter(|_| w.editing).and_then(|id| server_settings(s)[SETTING].get(id.as_str()));
    let title = match saved {
        Some(config) => format!("Edit {}", display_name(config)),
        None => "Add a text generator".to_owned(),
    };
    let busy = w.checking.is_some();
    let can_connect = draft(s, w).is_some();
    let footer = if w.step == 0 {
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(Button::new("Cancel").variant("outline").on_press(close_wizard).build(t))
            .child(
                Button::new(if busy {
                    "Connecting"
                } else if w.editing {
                    "Save and continue"
                } else {
                    "Connect"
                })
                .disabled(!can_connect || busy)
                .on_press(connect)
                .build(t),
            )
    } else {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new("Back")
                    .variant("ghost")
                    .on_press(|s: &mut App| {
                        if let Some(w) = self::ui(s).wizard.as_mut() {
                            w.step = 0;
                        }
                    })
                    .build(t),
            )
            .child(row().grow(1.0))
            .child(Button::new("Done").on_press(close_wizard).build(t))
    };
    let body = if w.step == 0 { connect_step(s, t, w) } else { use_step(s, t, w) };
    Dialog::new("text-generator-wizard", title)
        .open(true)
        .width(560.0)
        .description("Writes thread titles, commit messages, and other short text without starting a coding agent. Your API key is stored on this environment.")
        .on_close(close_wizard)
        .child(col().w_full().gap(20.0).child(steps(t, w.step)).child(body))
        .child(footer)
        .build(t, layers);
}

fn models_dialog(s: &App, t: &T, id: &str, config: &Value, layers: &mut Vec<El>) {
    let ui = &s.ui.settings.providers_ui.text_generators;
    let name = display_name(config);
    let listing = ui.catalog.get(id).filter(|l| l.fingerprint == fingerprint(s, config)).map(|l| &l.result);
    let refreshing = ui.refreshing.is_some();
    let description = match listing {
        Some(Ok(models)) if models.len() == 1 => "1 model available. Pick one in a text generation model picker.".to_owned(),
        Some(Ok(models)) => format!("{} models available. Pick one in a text generation model picker.", models.len()),
        Some(Err(_)) => "The model list couldn't load.".to_owned(),
        None => "Loading the model list.".to_owned(),
    };
    let body: El = match listing {
        Some(Err(error)) => text(error.clone()).font(theme::TEXT_SM).color(t.c.destructive).role("alert").wrap(),
        None => text("Loading…").font(theme::TEXT_SM).color(t.c.muted_foreground),
        Some(Ok(models)) => {
            let mut list = col().w_full().max_h(320.0).scroll(rune::ScrollSpec { stick_bottom: false }).radius(theme::radius::LG).border(1.0, t.c.border).role("list").label("Models");
            for model in models {
                let (slug, label) = (crate::data::s(model, "id"), crate::data::s(model, "name"));
                let mut copy = col().min_w(0.0).child(text(label.to_owned()).font(theme::TEXT_SM).color(t.c.foreground).truncate());
                if label != slug {
                    copy = copy.child(text(slug.to_owned()).font(theme::mono(theme::TEXT_XS)).color(t.c.muted_foreground).truncate());
                }
                list = list.child(row().w_full().px(12.0).py(8.0).child(copy)).child(el().w_full().h(1.0).fill(t.c.border.alpha_mul(0.6)));
            }
            list
        }
    };
    let owned = id.to_owned();
    Dialog::new("text-generator-models", format!("{name} models"))
        .open(true)
        .width(448.0)
        .description(description)
        .on_close(|s: &mut App| self::ui(s).viewing = None)
        .child(body)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new("Refresh")
                        .variant("outline")
                        .icon(&icons::REFRESH_CW)
                        .disabled(refreshing)
                        .on_press(move |s: &mut App| {
                            if let Some(request) = send(s, json!({"id": owned, "refresh": true})) {
                                self::ui(s).refreshing = Some(request);
                            }
                        })
                        .build(t),
                )
                .child(Button::new("Done").on_press(|s: &mut App| self::ui(s).viewing = None).build(t)),
        )
        .build(t, layers);
}

/// Escape closes the topmost dialog first.
pub fn escape(s: &mut App) -> bool {
    let ui = ui(s);
    ui.removing.take().is_some() || ui.viewing.take().is_some() || ui.wizard.take().is_some()
}

/// Headless scenes: two generators, one off, and optionally the wizard at a step.
pub fn scene(s: &mut App, step: Option<u8>) {
    let mut settings = server_settings(s).clone();
    if !settings.is_object() {
        settings = json!({});
    }
    settings[SETTING] = json!({
        "openrouter": {"kind": "openaiCompatible", "baseUrl": "https://openrouter.ai/api/v1", "apiKey": "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}", "enabled": true},
        "ollama": {"kind": "openaiCompatible", "label": "Desk Ollama", "baseUrl": "http://192.168.1.20:11434/v1", "apiKey": "", "enabled": false}
    });
    settings["textGenerationModelSelection"] = json!({"instanceId": "openrouter", "model": "openai/gpt-6-mini"});
    s.ui.settings.optimistic_settings = Some(settings);
    let print = fingerprint(s, &server_settings(s)[SETTING]["openrouter"]);
    ui(s).catalog.insert(
        "openrouter".into(),
        Listing {
            fingerprint: print,
            result: Ok(vec![json!({"id": "openai/gpt-6-mini", "name": "GPT-6 mini"}), json!({"id": "anthropic/claude-haiku-5-5", "name": "Claude Haiku 5.5"})]),
        },
    );
    match step {
        Some(0) => {
            open_wizard(s, None);
            if let Some(w) = ui(s).wizard.as_mut() {
                w.preset = 3;
                w.base_url = TextEdit::new("http://localhost:1234/v1");
                w.label = TextEdit::new("LM Studio");
            }
        }
        Some(_) => {
            open_wizard(s, Some("openrouter".into()));
            if let Some(w) = ui(s).wizard.as_mut() {
                w.step = 1;
                w.model_count = 2;
            }
            ui(s).tests.insert("textGenerationModelSelection", Test { tried: "openrouter:openai/gpt-6-mini".into(), pending: None, error: None });
        }
        None => {}
    }
    ui(s).targets = snapshots(s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_brands_follow_the_preset_or_the_host() {
        assert_eq!(display_name(&json!({"kind": "openaiCompatible", "baseUrl": "https://openrouter.ai/api/v1"})), "OpenRouter");
        assert_eq!(display_name(&json!({"kind": "anthropic", "baseUrl": "https://api.anthropic.com/v1"})), "Anthropic");
        assert_eq!(display_name(&json!({"kind": "openaiCompatible", "baseUrl": "http://localhost:1234/v1"})), "localhost:1234");
        assert_eq!(display_name(&json!({"kind": "openaiCompatible", "label": "Mine", "baseUrl": "http://x/v1"})), "Mine");
        assert_eq!(brand("anthropic", "http://proxy.local/v1"), "anthropic");
        assert_eq!(brand("openaiCompatible", "https://eu.openrouter.ai/v1"), "openrouter");
        assert_eq!(brand("openaiCompatible", "https://api.openai.com/v1"), "openai");
        assert_eq!(brand("openaiCompatible", "http://10.0.0.2:11434/v1"), "ollama");
        assert_eq!(brand("openaiCompatible", "http://localhost:1234/v1"), "openaiCompatible");
    }

    #[test]
    fn base_urls_must_be_plain_http_endpoints() {
        assert!(valid_url("http://localhost:11434/v1"));
        assert!(valid_url("https://api.openai.com/v1"));
        for bad in ["", "ftp://x", "https://", "https://user:pw@host/v1", "https://host/v1?x=1", "https://host/#a", "localhost:1234"] {
            assert!(!valid_url(bad), "{bad}");
        }
    }

    #[test]
    fn new_ids_skip_instances_drivers_and_other_generators() {
        let settings = json!({"providerInstances": {"openai": {}}, "textGenerators": {"openai-2": {}}});
        assert_eq!(next_id("openai", &settings, &[]), "openai-3");
        assert_eq!(next_id("custom", &settings, &[json!({"instanceId": "custom"})]), "custom-2");
        assert_eq!(next_id("codex", &json!({}), &[]), "codex-2");
        assert_eq!(next_id("anthropic", &json!({}), &[]), "anthropic");
    }
}
