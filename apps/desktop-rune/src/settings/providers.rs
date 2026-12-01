//! The Providers page (`ProviderSettingsPanel`): the instance list on the left, the selected
//! instance's editor on the right (`ProviderInstanceCard`, `ProviderModelsSection`), and the
//! placeholders shown while the environment's configuration is missing.
//!
//! Instance writes are `server.updateSettings` with a `providerInstanceMutation`, as the web's
//! `usePersistEnvironmentProviderInstanceMutation` sends them; model preferences ride the same
//! RPC's `setModelFavorites` / `setModelsHidden` / `setProviderModelOrder` patch keys.

use super::{controls as c, request, server_settings};
use crate::chat::composer::{provider_icons::STAR_FILLED, providers as live_providers};
use crate::kit;
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons};
use rune::{El, TextEdit, col, el, icon, row, text};
use serde_json::{Value, json};

mod acp_sessions;
mod custom_models;
pub(crate) mod policy;
pub(crate) mod codex;
mod setup;
pub(crate) mod text_generators;
pub(crate) mod updates;
mod usage;
pub use usage::IDLE_KEY;

/// Driver definitions in `providerClients` order: kind, label, whether it has a default slot.
const DRIVERS: &[(&str, &str, bool)] = &[
    ("codex", "Codex", true),
    ("claudeAgent", "Claude", true),
    ("cursor", "Cursor", true),
    ("grok", "Grok", true),
    ("fx", "fx", true),
    ("opencode", "OpenCode", true),
    ("antigravity", "Antigravity", true),
    ("kiro", "Kiro", true),
    ("muse", "Muse Code", true),
    ("pi", "Pi", true),
    ("acpRegistry", "ACP Registry", false),
];
const FILTER_THRESHOLD: usize = 8;
/// What the server sends in place of a secret config field it holds (`SECRET_REDACTED`).
const SECRET_REDACTED: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";
const STORED_SECRET: &str = "Stored secret, enter a new value to replace";
pub(super) static LOCK_OPEN: rune::Icon = rune::Icon {
    name: "lock-open",
    view: 24.0,
    body: "<rect width=\"18\" height=\"11\" x=\"3\" y=\"11\" rx=\"2\" ry=\"2\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/><path d=\"M7 11V7a5 5 0 0 1 9.9-1\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>",
};

#[derive(Default)]
pub struct Ui {
    pub filter: TextEdit,
    pub custom: TextEdit,
    pub adding: bool,
    pub error: Option<String>,
    /// `server.updateSettings` requests that save one instance, which fail with their own toast.
    pub upserts: std::collections::HashSet<u64>,
    pub env_draft: Option<EnvDraft>,
    /// `(instance id, reset)` awaiting the remove or reset confirmation.
    pub confirm: Option<(String, bool)>,
    /// Scenes only: open the detail pane scrolled to its end, where Models sits.
    pub scene_bottom: bool,
    pub usage: usage::Ui,
    pub updates: updates::Ui,
    /// The instance whose project-override popover is open.
    inherit: Option<String>,
    /// The custom model whose editor is open, and its draft.
    editing: Option<custom_models::Draft>,
    setup: setup::Ui,
    codex: codex::Ui,
    sessions: acp_sessions::Ui,
    pub text_generators: text_generators::Ui,
    /// Requests whose replies this page handles itself; kept when another instance is selected.
    pending: Pending,
}

#[derive(Default)]
struct Pending {
    accept: Vec<u64>,
    removals: Vec<Removal>,
    uninstall: Vec<u64>,
}

/// A remove or reset in flight, and the registry agent whose managed files go with it.
struct Removal {
    id: u64,
    reset: bool,
    agent: Option<String>,
}

/// `ProviderEnvironmentEditor`'s rows while they differ from what was published: blank rows,
/// and rows whose name isn't valid yet. Dropped once the environment changes underneath.
pub struct EnvDraft {
    instance: String,
    rows: Vec<Value>,
    seen: Value,
}

pub struct Row {
    pub id: String,
    pub driver: String,
    explicit: Option<Value>,
    is_default: bool,
    dirty: bool,
}

fn label(driver: &str) -> &str {
    DRIVERS.iter().find(|(d, _, _)| *d == driver).map_or(driver, |(_, l, _)| l)
}

/// `resolveProviderInstanceEnabled`.
pub fn resolve_enabled(instance: &Value) -> bool {
    let config = instance["config"]["enabled"].as_bool();
    if instance["enabled"] == false || config == Some(false) {
        return false;
    }
    instance["enabled"].as_bool().or(config).unwrap_or_else(|| {
        !matches!(
            instance["driver"].as_str().unwrap_or(""),
            "cursor" | "grok" | "fx" | "kiro" | "muse" | "pi" | "opencode" | "antigravity"
        )
    })
}

/// The panel's rows: each driver's default slot when it is worth showing, then its other
/// instances, then instances of drivers this build doesn't know.
pub fn rows(s: &App) -> Vec<Row> {
    let cursor = live_providers(s).iter().any(|p| p["instanceId"] == "cursor");
    build_rows(&server_settings(s)["providerInstances"], cursor, s.ui.settings.provider.as_deref())
}

fn build_rows(instances: &Value, cursor_visible: bool, target: Option<&str>) -> Vec<Row> {
    let instances: Vec<(&String, &Value)> = instances.as_object().map(|m| m.iter().collect()).unwrap_or_default();
    let visible: Vec<_> = DRIVERS.iter().filter(|(d, _, _)| *d != "cursor" || cursor_visible).collect();
    let mut out = Vec::new();
    for &&(driver, _, has_default) in &visible {
        let explicit = instances.iter().find(|(id, _)| *id == driver).map(|(_, v)| (*v).clone());
        let dirty = explicit.is_some();
        let instance = explicit.clone().unwrap_or_else(|| json!({"driver": driver}));
        if (has_default || dirty)
            && (matches!(driver, "codex" | "claudeAgent") || dirty || resolve_enabled(&instance) || target == Some(driver))
        {
            out.push(Row { id: driver.to_owned(), driver: driver.to_owned(), explicit, is_default: true, dirty });
        }
        for &(id, v) in &instances {
            if id != driver && v["driver"] == driver {
                out.push(Row { id: id.clone(), driver: driver.to_owned(), explicit: Some(v.clone()), is_default: false, dirty: true });
            }
        }
    }
    for &(id, v) in &instances {
        let driver = v["driver"].as_str().unwrap_or("");
        if !visible.iter().any(|(d, _, _)| *d == driver) {
            let is_default = visible.iter().any(|(d, _, _)| d == id);
            out.push(Row { id: id.clone(), driver: driver.to_owned(), explicit: Some(v.clone()), is_default, dirty: true });
        }
    }
    out
}

/// The selected instance: the one the user picked while it still has a row, else the first.
pub fn selected_id(s: &App) -> Option<String> {
    let rows = rows(s);
    s.ui.settings
        .provider
        .as_ref()
        .filter(|id| rows.iter().any(|r| r.id == **id))
        .cloned()
        .or_else(|| rows.first().map(|r| r.id.clone()))
}

fn instance_of(s: &App, id: &str, driver: &str) -> Value {
    let v = &server_settings(s)["providerInstances"][id];
    if v.is_object() { v.clone() } else { json!({"driver": driver}) }
}

fn driver_of(s: &App, id: &str) -> String {
    rows(s).into_iter().find(|r| r.id == id).map(|r| r.driver).unwrap_or_else(|| {
        crate::chat::composer::provider(s, id).map(|p| crate::data::s(p, "driver").to_owned()).unwrap_or_default()
    })
}

fn display_name(instance: &Value) -> String {
    match instance["displayName"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => label(instance["driver"].as_str().unwrap_or("")).to_owned(),
    }
}

/// The `server.updateSettings` payload that saves one instance.
fn upsert_payload(id: &str, instance: Value, patch: Value) -> Value {
    json!({"patch": patch, "providerInstanceMutation": {"operation": "upsert", "instanceId": id, "instance": instance}})
}

fn upsert(s: &mut App, id: &str, instance: Value, patch: Value) {
    if let Some(reply) = super::request_id(s, "server.updateSettings", upsert_payload(id, instance, patch)) {
        s.ui.settings.providers_ui.upserts.insert(reply);
    }
}

/// Folds what `request` sends beyond a plain patch into the optimistic settings copy.
pub fn apply_extras(settings: &mut Value, payload: &Value) {
    let patch = &payload["patch"];
    if let Some(map) = settings.as_object_mut() {
        for key in ["setModelFavorites", "setModelsHidden", "setProviderModelOrder"] {
            map.remove(key);
        }
    }
    for f in patch["setModelFavorites"].as_array().into_iter().flatten() {
        let mut favorites = settings["favorites"].as_array().cloned().unwrap_or_default();
        favorites.retain(|x| !(x["provider"] == f["provider"] && x["model"] == f["model"]));
        if f["favorite"] == true {
            favorites.push(json!({"provider": f["provider"], "model": f["model"]}));
        }
        settings["favorites"] = json!(favorites);
    }
    let prefs = |settings: &mut Value, provider: &str| {
        if !settings["providerModelPreferences"].is_object() {
            settings["providerModelPreferences"] = json!({});
        }
        if !settings["providerModelPreferences"][provider].is_object() {
            settings["providerModelPreferences"][provider] = json!({"hiddenModels": [], "modelOrder": []});
        }
    };
    for h in patch["setModelsHidden"].as_array().into_iter().flatten() {
        let provider = h["provider"].as_str().unwrap_or("");
        prefs(settings, provider);
        let mut hidden = settings["providerModelPreferences"][provider]["hiddenModels"].as_array().cloned().unwrap_or_default();
        hidden.retain(|m| *m != h["model"]);
        if h["hidden"] == true {
            hidden.push(h["model"].clone());
        }
        settings["providerModelPreferences"][provider]["hiddenModels"] = json!(hidden);
    }
    if let Some(order) = patch.get("setProviderModelOrder") {
        let provider = order["provider"].as_str().unwrap_or("");
        prefs(settings, provider);
        settings["providerModelPreferences"][provider]["modelOrder"] = order["modelOrder"].clone();
    }
    let mutation = &payload["providerInstanceMutation"];
    if let Some(id) = mutation["instanceId"].as_str() {
        if !settings["providerInstances"].is_object() {
            settings["providerInstances"] = json!({});
        }
        let map = settings["providerInstances"].as_object_mut().unwrap();
        match mutation["operation"].as_str() {
            Some("remove") => {
                map.remove(id);
            }
            _ => {
                map.insert(id.to_owned(), redact_instance(&mutation["instance"]));
            }
        }
    }
}

pub fn field_key(id: &str, field: &str) -> String {
    format!("provider::{id}::{field}")
}

pub fn field_value(s: &App, id: &str, field: &str) -> Value {
    if id == usage::PAGE {
        return usage::value(s, field);
    }
    if field == "sessions.project" {
        return acp_sessions::value(s);
    }
    if field.starts_with("envfield.") {
        return json!("");
    }
    if let Some(index) = field.strip_prefix("arg.").and_then(|i| i.parse::<usize>().ok()) {
        let driver = driver_of(s, id);
        return command_args(&instance_of(s, id, &driver)).get(index).map_or(json!(""), |a| json!(a));
    }
    if let Some((index, part)) = env_field(field) {
        let row = env_rows(s, id).get(index).cloned().unwrap_or(Value::Null);
        return match part {
            "name" => row["name"].clone(),
            _ if row["valueRedacted"] == true || !row["value"].is_string() => json!(""),
            _ => row["value"].clone(),
        };
    }
    // A secret field never shows what it holds; its input only takes a replacement.
    if is_secret_field(&driver_of(s, id), field) {
        return json!("");
    }
    let entry = &server_settings(s)["providerInstances"][id];
    match (field, &entry["config"][field]) {
        // The select's first option stands for an omitted field.
        ("idleCompaction", Value::Null) => json!("default"),
        _ if top_level(field) => entry[field].clone(),
        (_, value) => value.clone(),
    }
}

/// Fields that sit on the instance itself rather than in its driver `config`.
fn top_level(field: &str) -> bool {
    matches!(field, "displayName" | "enabled" | "accentColor")
}

/// The instance after one field changes; empty text clears the field (`clearWhenEmpty: "omit"`).
pub fn config_patch(settings: &Value, id: &str, driver: &str, field: &str, value: Value) -> Value {
    let mut entry = settings["providerInstances"][id].clone();
    if !entry.is_object() {
        entry = json!({"driver": driver});
    }
    let empty = value.as_str().is_some_and(|v| v.trim().is_empty()) && field != "agentId";
    let target = if top_level(field) {
        &mut entry
    } else {
        if !entry["config"].is_object() {
            entry["config"] = json!({});
        }
        &mut entry["config"]
    };
    if empty {
        target.as_object_mut().unwrap().remove(field);
    } else {
        target[field] = match value {
            Value::String(v) => json!(v.trim()),
            v => v,
        };
    }
    json!({"providerInstances": {id: entry}})
}

pub fn update(s: &mut App, id: &str, field: &str, value: Value) {
    if id == usage::PAGE {
        return usage::set(s, field, value);
    }
    // Choosing "Use default" omits the field (`clearWhenEmpty: "omit"`).
    let value = if field == "idleCompaction" && value == "default" { json!("") } else { value };
    if field == "sessions.project" {
        return acp_sessions::set(s, &value);
    }
    if let Some(name) = field.strip_prefix("envfield.") {
        // An empty commit keeps the stored key; Clear is how it is removed.
        if let Some(text) = value.as_str().filter(|v| !v.trim().is_empty()) {
            set_env_field(s, id, name, text);
        }
        return;
    }
    if let Some(index) = field.strip_prefix("arg.").and_then(|i| i.parse::<usize>().ok()) {
        let text = value.as_str().unwrap_or("").to_owned();
        let driver = driver_of(s, id);
        let instance = instance_of(s, id, &driver);
        let mut args = command_args(&instance);
        if let Some(arg) = args.get_mut(index).filter(|a| **a != text) {
            *arg = text;
            upsert(s, id, with_command_args(&instance, args), json!({}));
        }
        return;
    }
    if let Some((index, part)) = env_field(field) {
        let mut rows = env_rows(s, id);
        if rows.get_mut(index).is_some_and(|row| edit_row(row, part, value.as_str().unwrap_or(""))) {
            set_environment(s, id, rows);
        }
        return;
    }
    let driver = driver_of(s, id);
    // An empty commit keeps a stored secret (`SecretInput`); Clear is how one is removed.
    if is_secret_field(&driver, field) && value.as_str().is_some_and(|v| v.trim().is_empty()) {
        return;
    }
    let previous = instance_of(s, id, &driver);
    let next = config_patch(server_settings(s), id, &driver, field, value)["providerInstances"][id].clone();
    // Turning off the text generation provider puts text generation back on its default.
    let selection = &server_settings(s)["textGenerationModelSelection"];
    let patch = if field == "enabled" && next["enabled"] == false && resolve_enabled(&previous) && selection["instanceId"] == id {
        json!({"textGenerationModelSelection": {"instanceId": "codex", "model": "gpt-6-luna", "options": [{"id": "reasoningEffort", "value": "low"}]}})
    } else {
        json!({})
    };
    upsert(s, id, next, patch);
}

// --- Secrets --------------------------------------------------------------------------------

/// Config fields the server keeps in its secret store (`secretSetting` in the driver schemas).
fn secret_fields(driver: &str) -> &'static [&'static str] {
    match driver {
        "opencode" => &["serverPassword"],
        "antigravity" => &["apiKey"],
        _ => &[],
    }
}

pub(super) fn is_secret_field(driver: &str, field: &str) -> bool {
    secret_fields(driver).contains(&field)
}

/// The instance as the server will report it back: sensitive variable values and secret fields
/// are stored separately, so the app's own copy never holds them either.
pub fn redact_instance(instance: &Value) -> Value {
    let mut next = instance.clone();
    if let Some(environment) = instance.get("environment") {
        next["environment"] = redact_environment(environment);
    }
    for field in secret_fields(instance["driver"].as_str().unwrap_or("")) {
        if let Some(value) = next.get_mut("config").and_then(|c| c.get_mut(*field)) {
            if value.as_str().is_some_and(|v| !v.is_empty()) {
                *value = json!(SECRET_REDACTED);
            }
        }
    }
    next
}

fn redact_environment(environment: &Value) -> Value {
    let rows = environment.as_array().into_iter().flatten().map(|row| {
        let typed = row["sensitive"] == true && row.get("secret").is_none();
        if typed && row["value"].as_str().is_some_and(|v| !v.is_empty()) {
            let mut row = row.clone();
            row["value"] = json!("");
            row["valueRedacted"] = json!(true);
            row
        } else {
            row.clone()
        }
    });
    json!(rows.collect::<Vec<_>>())
}

fn clear_secret(s: &mut App, id: &str, field: &str) {
    let driver = driver_of(s, id);
    let next = config_patch(server_settings(s), id, &driver, field, json!(""))["providerInstances"][id].clone();
    upsert(s, id, next, json!({}));
}

// --- Dedicated variables and command arguments -------------------------------------------------

/// The client definitions' `environmentFields`: one sensitive variable each, edited in Setup:
/// name, label, description, placeholder.
pub(super) fn env_fields(driver: &str) -> &'static [(&'static str, &'static str, &'static str, &'static str)] {
    match driver {
        "cursor" => &[("CURSOR_API_KEY", "Cursor API key", "Optional. Overrides browser sign-in for this provider.", "Paste API key")],
        "kiro" => &[("KIRO_API_KEY", "Kiro API key", "Optional. Signs in without `kiro-cli login` (Kiro Pro and above).", "Paste API key")],
        _ => &[],
    }
}

/// `nextProviderEnvironmentWithFieldValue`: the variable set to `value`, or dropped when empty.
pub fn with_field_value(environment: &[Value], name: &str, value: &str) -> Vec<Value> {
    let trimmed = value.trim();
    let entry = json!({"name": name, "value": trimmed, "sensitive": true});
    let mut found = false;
    let mut next = Vec::new();
    for variable in environment {
        if variable["name"] != name {
            next.push(variable.clone());
            continue;
        }
        found = true;
        if !trimmed.is_empty() {
            next.push(entry.clone());
        }
    }
    if !found && !trimmed.is_empty() {
        next.push(entry);
    }
    next
}

fn set_env_field(s: &mut App, id: &str, name: &str, value: &str) {
    let driver = driver_of(s, id);
    let rows = published_environment(s, id).as_array().cloned().unwrap_or_default();
    let next = environment_instance(&instance_of(s, id, &driver), with_field_value(&rows, name, value));
    upsert(s, id, next, json!({}));
}

/// A local ACP command's literal arguments (`commandArgs`).
fn command_args(instance: &Value) -> Vec<String> {
    instance["config"]["commandArgs"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect()
}

/// The instance with its arguments replaced, as web's `ProviderCommandArguments` publishes them.
pub fn with_command_args(instance: &Value, args: Vec<String>) -> Value {
    let mut next = instance.clone();
    if !next["config"].is_object() {
        next["config"] = json!({});
    }
    next["config"]["commandArgs"] = json!(args);
    next
}

fn set_command_args(s: &mut App, id: &str, edit: impl FnOnce(&mut Vec<String>)) {
    // Typed text is keyed by row index, so it lands before rows move.
    super::commit_edits(s, true);
    let driver = driver_of(s, id);
    let instance = instance_of(s, id, &driver);
    let mut args = command_args(&instance);
    edit(&mut args);
    upsert(s, id, with_command_args(&instance, args), json!({}));
}

// --- Project scope ------------------------------------------------------------------------------

/// Web's `projectOverride` for a row: the project's own value and the effective one, while a
/// project scope is open on a server that stores per-project provider enablement.
fn project_override(s: &App, id: &str, instance: &Value) -> Option<(Option<bool>, bool)> {
    let project = s.ui.settings.project.as_ref()?;
    if s.state().config.as_ref()?["environment"]["capabilities"]["projectProviderInstanceOverrides"] != true {
        return None;
    }
    let value = server_settings(s)["projectSettingsOverrides"][project.as_str()]["providerInstances"][id]["enabled"].as_bool();
    Some((value, value.unwrap_or_else(|| resolve_enabled(instance))))
}

/// `buildProviderInstanceOverridePatch` for one project; `None` removes the override.
pub fn project_override_patch(settings: &Value, project: &str, id: &str, value: Option<bool>) -> Value {
    let current = &settings["projectSettingsOverrides"][project];
    let mut instances = current["providerInstances"].as_object().cloned().unwrap_or_default();
    let mut instance = instances.get(id).and_then(Value::as_object).cloned().unwrap_or_default();
    match value {
        Some(enabled) => {
            instance.insert("enabled".into(), json!(enabled));
        }
        None => {
            instance.remove("enabled");
        }
    }
    if instance.is_empty() {
        instances.remove(id);
    } else {
        instances.insert(id.to_owned(), Value::Object(instance));
    }
    let mut entry = current.as_object().cloned().unwrap_or_default();
    entry.remove("providerInstances");
    // `providerInstances` goes out even when empty: omitting it keeps the stored map.
    let entry = if entry.is_empty() && instances.is_empty() {
        Value::Null
    } else {
        entry.insert("providerInstances".into(), Value::Object(instances));
        Value::Object(entry)
    };
    json!({"projectSettingsOverrides": {project: entry}})
}

fn write_project_override(s: &mut App, id: &str, value: Option<bool>) {
    let Some(project) = s.ui.settings.project.clone() else { return };
    let patch = project_override_patch(server_settings(s), &project, id, value);
    s.ui.settings.providers_ui.inherit = None;
    request(s, "server.updateSettings", json!({"patch": patch}));
}

// --- Environment variables --------------------------------------------------------------------

/// `env.<index>.<name|value>`, the fields behind a variable row's inputs.
fn env_field(field: &str) -> Option<(usize, &str)> {
    let (index, part) = field.strip_prefix("env.")?.split_once('.')?;
    Some((index.parse().ok()?, part))
}

fn published_environment(s: &App, id: &str) -> Value {
    match &server_settings(s)["providerInstances"][id]["environment"] {
        Value::Array(rows) => json!(rows),
        _ => json!([]),
    }
}

fn env_rows(s: &App, id: &str) -> Vec<Value> {
    let published = published_environment(s, id);
    match &s.ui.settings.providers_ui.env_draft {
        Some(draft) if draft.instance == id && draft.seen == published => draft.rows.clone(),
        _ => published.as_array().cloned().unwrap_or_default(),
    }
}

/// A variable added with Add variable: sensitive until the user makes it plain text.
pub fn new_variable() -> Value {
    json!({"name": "", "value": "", "sensitive": true})
}

/// `updateVariable` for one committed input; false when the commit changes nothing.
pub fn edit_row(row: &mut Value, part: &str, text: &str) -> bool {
    match part {
        "name" if row["valueRedacted"] != true => row["name"] = json!(text.trim()),
        // A stored secret stays until a replacement is entered.
        "value" if !(row["sensitive"] == true && row["valueRedacted"] == true && text.is_empty()) => {
            if let Some(map) = row.as_object_mut() {
                map.remove("secret");
            }
            row["value"] = json!(text);
            row["valueRedacted"] = json!(false);
        }
        _ => return false,
    }
    true
}

pub(super) fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 128
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `publishRows`: the variables to save, or None while a row with content has no valid name.
/// Untouched blank rows are left out.
pub fn publish_environment(rows: &[Value]) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    for row in rows {
        let name = row["name"].as_str().unwrap_or("").trim();
        if !valid_env_name(name) {
            let blank = name.is_empty()
                && row["value"] == ""
                && row.get("secret").is_none()
                && row["sensitive"] == true
                && row.get("valueRedacted").is_none();
            if !blank {
                return None;
            }
            continue;
        }
        let mut row = row.clone();
        row["name"] = json!(name);
        out.push(row);
    }
    Some(out)
}

/// The instance with its variables replaced, as `server.updateSettings` carries it.
pub fn environment_instance(instance: &Value, variables: Vec<Value>) -> Value {
    let mut next = instance.clone();
    if variables.is_empty() {
        if let Some(map) = next.as_object_mut() {
            map.remove("environment");
        }
    } else {
        next["environment"] = json!(variables);
    }
    next
}

fn set_environment(s: &mut App, id: &str, rows: Vec<Value>) {
    let driver = driver_of(s, id);
    let current = instance_of(s, id, &driver);
    let draft = |rows, seen| Some(EnvDraft { instance: id.to_owned(), rows, seen });
    let Some(variables) = publish_environment(&rows) else {
        // Not saved yet, so the typed values stay in the draft as `ProviderEnvironmentEditor` keeps them.
        s.ui.settings.providers_ui.env_draft = draft(rows, published_environment(s, id));
        return;
    };
    let next = environment_instance(&current, variables);
    let seen = next.get("environment").map_or(json!([]), redact_environment);
    let rows = redact_environment(&json!(rows)).as_array().cloned().unwrap_or_default();
    s.ui.settings.providers_ui.env_draft = draft(rows, seen);
    upsert(s, id, next, json!({}));
}

fn add_variable(s: &mut App, id: &str) {
    // Typed text is keyed by row index, so it lands before the rows move or change input.
    super::commit_edits(s, true);
    let mut rows = env_rows(s, id);
    rows.push(new_variable());
    let seen = published_environment(s, id);
    s.ui.settings.providers_ui.env_draft = Some(EnvDraft { instance: id.to_owned(), rows, seen });
}

fn remove_variable(s: &mut App, id: &str, index: usize) {
    super::commit_edits(s, true);
    let mut rows = env_rows(s, id);
    if index < rows.len() {
        rows.remove(index);
        set_environment(s, id, rows);
    }
}

fn toggle_sensitive(s: &mut App, id: &str, index: usize) {
    super::commit_edits(s, true);
    let mut rows = env_rows(s, id);
    let Some(row) = rows.get_mut(index) else { return };
    if row["valueRedacted"] == true || !row["value"].is_string() {
        return;
    }
    let sensitive = row["sensitive"] != true;
    row["sensitive"] = json!(sensitive);
    if !sensitive || row.get("valueRedacted").is_some() {
        row["valueRedacted"] = json!(false);
    }
    set_environment(s, id, rows);
}

fn select(s: &mut App, id: &str) {
    super::commit_edits(s, true);
    s.ui.settings.provider = Some(id.to_owned());
    let ui = &mut s.ui.settings.providers_ui;
    let (confirm, pending) = (ui.confirm.take(), std::mem::take(&mut ui.pending));
    *ui = Ui { confirm, pending, ..Ui::default() };
}

// --- Replies this page handles ----------------------------------------------------------------

/// `request` for a settings write whose reply the page handles itself. The write stays in
/// `pending`, which keeps the optimistic copy, until [`take_reply`] claims it ahead of the
/// generic handler in `settings::poll`.
pub(super) fn send_settings(s: &mut App, payload: Value) -> Option<u64> {
    if matches!(s.src, crate::data::Source::Live(_)) {
        let mut current = server_settings(s).clone();
        super::apply_patch(&mut current, &payload["patch"]);
        apply_extras(&mut current, &payload);
        s.ui.settings.optimistic_settings = Some(current);
    }
    let id = crate::env::net_for(s, "")?.request("server.updateSettings", payload);
    s.ui.settings.pending.insert(id, "server.updateSettings".into());
    Some(id)
}

/// Scenes: the custom model editor on `slug` with option `open`'s preset menu open.
pub(super) fn scene_custom_model(s: &mut App, slug: &str, open: usize) {
    let id = s.ui.settings.provider.clone().unwrap_or_default();
    custom_models::toggle(s, &id, slug);
    custom_models::scene_open_preset(s, open);
}

/// Scenes: the open custom model editor's "Copy from…" list.
pub(super) fn scene_copy_from(s: &mut App) {
    custom_models::scene_open_copy(s);
}

/// Whether this session may add, edit, or remove provider instances.
pub(super) fn can_manage(s: &App) -> bool {
    !usage::read_only(s)
}

pub(super) fn take_reply(s: &mut App, id: u64) -> Option<Result<Value, Value>> {
    let reply = s.src.net()?.take_reply(id)?;
    s.ui.settings.pending.remove(&id);
    Some(reply)
}

/// A request outside `settings::request`'s bookkeeping, for a reply the page reads itself.
fn send(s: &mut App, method: &str, payload: Value) -> Option<u64> {
    Some(s.src.net()?.request(method, payload))
}

fn take(s: &mut App, id: u64) -> Option<Result<Value, Value>> {
    s.src.net()?.take_reply(id)
}

/// Web's `error instanceof Error ? error.message : fallback`.
fn failure(error: &Value, fallback: &str) -> String {
    super::failure_detail(error).unwrap_or_else(|| fallback.to_owned())
}

/// The registry agent whose managed files go with a deleted instance; local commands have none.
pub fn registry_agent(instance: &Value) -> Option<String> {
    if instance["driver"] != "acpRegistry" || instance["config"]["source"] == "local" {
        return None;
    }
    instance["config"]["agentId"].as_str().map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned)
}

/// Removes an instance (or resets a default slot), then uninstalls a registry agent's files.
fn remove_instance(s: &mut App, id: &str, reset: bool) {
    let driver = driver_of(s, id);
    let agent = if reset { None } else { registry_agent(&instance_of(s, id, &driver)) };
    let payload = json!({"patch": {}, "providerInstanceMutation": {"operation": "remove", "instanceId": id}});
    if let Some(reply) = send_settings(s, payload) {
        s.ui.settings.providers_ui.pending.removals.push(Removal { id: reply, reset, agent });
    }
}

/// The status row's "Continue authentication": opens the agent's page and accepts the request.
fn accept_url_auth(s: &mut App, id: &str, action: &Value) {
    if let Some(url) = action["url"].as_str() {
        super::auth::open_url(s, url);
    }
    if let Some(reply) = send(s, "server.acceptAcpRegistryUrlAuth", json!({"instanceId": id, "elicitationId": action["elicitationId"]})) {
        s.ui.settings.providers_ui.pending.accept.push(reply);
    }
}

fn poll_pending(s: &mut App) -> bool {
    let mut changed = false;
    for r in std::mem::take(&mut s.ui.settings.providers_ui.pending.removals) {
        match take_reply(s, r.id) {
            None => s.ui.settings.providers_ui.pending.removals.push(r),
            Some(Err(error)) => {
                let title = if r.reset { "Could not reset provider instance" } else { "Could not delete provider instance" };
                crate::shell::palette::toast_error_brief(s, title, Some(&failure(&error, "The settings update failed.")));
                changed = true;
            }
            Some(Ok(_)) => {
                s.ui.settings.error = None;
                // The server decides whether another instance still uses the agent.
                if let Some(agent) = r.agent
                    && let Some(reply) = send(s, "server.uninstallAcpRegistryManagedBinary", json!({"agentId": agent}))
                {
                    s.ui.settings.providers_ui.pending.uninstall.push(reply);
                }
                changed = true;
            }
        }
    }
    for id in std::mem::take(&mut s.ui.settings.providers_ui.pending.uninstall) {
        match take(s, id) {
            None => s.ui.settings.providers_ui.pending.uninstall.push(id),
            Some(reply) => {
                if let Err(error) = reply {
                    let detail = failure(&error, "Managed binary cleanup failed.");
                    crate::shell::palette::toast_warning(s, "Provider deleted, but managed files remain", Some(&detail), Vec::new(), false);
                }
                changed = true;
            }
        }
    }
    for id in std::mem::take(&mut s.ui.settings.providers_ui.pending.accept) {
        match take(s, id) {
            None => s.ui.settings.providers_ui.pending.accept.push(id),
            Some(reply) => {
                match reply {
                    Ok(result) if result["accepted"] == false => crate::shell::palette::toast_warning(
                        s,
                        "Authentication request expired",
                        Some("Refresh the provider and start the authentication flow again."),
                        Vec::new(),
                        false,
                    ),
                    Ok(_) => {}
                    Err(error) => crate::shell::palette::toast_error_brief(
                        s,
                        "Could not continue authentication",
                        Some(&failure(&error, "The authentication request expired.")),
                    ),
                }
                changed = true;
            }
        }
    }
    changed
}

// --- Status -----------------------------------------------------------------------------------

struct Status {
    key: &'static str,
    headline: String,
    detail: Option<String>,
}

/// `getProviderStatusKey` + `getProviderSummary` for an instance with the given enablement.
fn status(live: Option<&Value>, enabled: bool) -> Status {
    let Some(p) = live else {
        return Status {
            key: if enabled { "warning" } else { "disabled" },
            headline: if enabled { "Checking provider status" } else { "Disabled" }.into(),
            detail: enabled.then(|| "Waiting for the server to report installation and authentication details.".into()),
        };
    };
    if !enabled {
        return Status { key: "disabled", headline: "Disabled".into(), detail: None };
    }
    let message = p["message"].as_str().map(str::to_owned);
    let key = match p["status"].as_str() {
        Some("ready") => "ready",
        Some("error") => "error",
        Some("disabled") => "disabled",
        _ => "warning",
    };
    let auth = &p["auth"];
    // Web `isAntigravitySignInUnchecked`: a neutral state, not a warning.
    let unchecked = p["driver"] == "antigravity" && p["installed"] == true && p["status"] == "warning" && auth["status"] == "unknown" && (auth["type"].is_null() || matches!(auth["type"].as_str(), Some("oauth-personal" | "oauth-business")));
    let key = if unchecked { "neutral" } else { key };
    let auth_label = auth["label"].as_str().or(auth["type"].as_str());
    let with_label = |head: &str| auth_label.map_or(head.to_owned(), |l| format!("{head} · {l}"));
    let (headline, detail) = if p["status"] == "disabled" {
        ("Disabled".to_owned(), message.or(Some("This provider is installed but disabled for new sessions in T3 Code.".into())))
    } else if p["installed"] == false {
        ("Not found".to_owned(), message.or(Some("CLI not detected on PATH.".into())))
    } else if auth["status"] == "unauthenticated" {
        (with_label("Not authenticated"), message)
    } else if unchecked {
        ("Installed · Sign-in not checked".to_owned(), message)
    } else if p["status"] == "warning" {
        ("Needs attention".to_owned(), message.or(Some("The provider is installed, but the server could not fully verify it.".into())))
    } else if p["status"] == "error" {
        ("Unavailable".to_owned(), message.or(Some("The provider failed its startup checks.".into())))
    } else if auth["status"] == "authenticated" {
        (with_label("Authenticated"), message)
    } else {
        ("Available".to_owned(), message)
    };
    Status { key, headline, detail }
}

fn compatibility_warning(live: Option<&Value>, enabled: bool) -> Option<&'static str> {
    if !enabled {
        return None;
    }
    match live?["compatibilityAdvisory"]["status"].as_str()? {
        "graceful" => Some("Limited support"),
        "unsupported" => Some("Unsupported"),
        "broken" => Some("Incompatible"),
        _ => None,
    }
}

fn version_label(live: Option<&Value>) -> Option<String> {
    Some(super::provider_update::version_label(live?["version"].as_str()?))
}

fn dot(key: &str, t: &T) -> Option<El> {
    let color = match key {
        "warning" => t.c.warning,
        "error" => t.c.destructive,
        _ => return None,
    };
    Some(el().size(6.0, 6.0).radius(theme::radius::FULL).fill(color))
}

// --- List -------------------------------------------------------------------------------------

fn list_row(s: &App, t: &T, r: &Row, selected: bool) -> El {
    let instance = r.explicit.clone().unwrap_or_else(|| json!({"driver": r.driver}));
    let live = crate::chat::composer::provider(s, &r.id);
    let project = project_override(s, &r.id, &instance);
    let enabled = project.map_or_else(|| resolve_enabled(&instance), |(_, effective)| effective);
    let name = display_name(&instance);
    let st = status(live, enabled);
    let attention = matches!(st.key, "warning" | "error");
    let detail = compatibility_warning(live, enabled).map(str::to_owned).or(st.detail.clone());
    let line = match (&detail, attention) {
        (Some(d), true) => format!("{} · {d}", st.headline),
        _ => st.headline.clone(),
    };
    let mut title = row().w_full().gap(8.0).center_y().child(
        text(name.clone()).font(theme::SM_MEDIUM).color(t.c.foreground).truncate().shrink().min_w(0.0),
    );
    if let Some(v) = version_label(live) {
        title = title.child(text(v).font(theme::MONO_XS).color(t.c.muted_foreground).truncate().max_w(96.0));
    }
    if let Some(trigger) = super::provider_update::trigger(s, t, &r.id, live, enabled, "row") {
        title = title.child(trigger);
    }
    let mut status_line = row().w_full().mt(2.0).gap(6.0).items_start();
    if let Some(d) = dot(st.key, t) {
        status_line = status_line.child(el().h(17.4).center_y().child(d));
    }
    status_line = status_line.child(
        text(line).font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground.alpha_mul(0.8)).wrap().max_lines(2).grow(1.0).min_w(0.0),
    );
    let (id, toggle_id) = (r.id.clone(), r.id.clone());
    let body = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(12.0)
        .items_start()
        .opacity(if !enabled && !selected { 0.6 } else { 1.0 })
        .focusable(true)
        .role("button")
        .label(format!("Select {name}"))
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut App| select(s, &id))
        .child(el().size(20.0, 20.0).center().child(super::acp_icons::instance_mark(s, t, &r.driver, r.explicit.as_ref(), 16.0)))
        .child(col().grow(1.0).min_w(0.0).child(title).child(status_line));
    let switch = kit::Switch::new(enabled)
        .label(format!("Enable {name}"))
        .hide_label()
        .disabled(usage::read_only(s) || (project.is_some() && !super::permissions::can_write_settings(s)))
        .on_toggle(move |s: &mut App| {
            // In a project scope the switch writes the project's override, not the instance.
            if project.is_some() {
                write_project_override(s, &toggle_id, Some(!enabled));
            } else {
                update(s, &toggle_id, "enabled", json!(!enabled));
            }
        })
        .build(&kit::theme(t));
    // The policy refuses switching it on; switching it off stays the user's call.
    let denial = (!enabled).then(|| policy::driver_denial(policy::of(s), &r.driver, label(&r.driver))).flatten();
    let mut controls = row().h(20.0).gap(4.0).center_y();
    if let Some((Some(_), _)) = project {
        controls = controls.child(project_marker(s, t, &r.id, &name));
    }
    controls = controls.child(super::permissions::gate(&format!("provider-enable-{}", r.id), switch, denial));
    let mut line = row()
        .key(format!("provider-row-{}", r.id))
        .w_full()
        .min_h(72.0)
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(body)
        .child(controls);
    line = if selected { line.fill(t.c.foreground.alpha_mul(0.06)) } else { line.hover(t.c.muted.alpha_mul(0.25)) };
    line
}

/// Web's `ProjectOverrideInheritance` trigger and the reset back to the device setting.
fn project_marker(s: &App, t: &T, id: &str, name: &str) -> El {
    let (open_id, reset_id) = (id.to_owned(), id.to_owned());
    let trigger = row().key(format!("provider-inherit-{id}-trigger")).child(
        kit::Button::new("Overridden for this project. Show where this value comes from")
            .variant("ghost-muted")
            .size("icon-micro")
            .on_press(move |s: &mut App| {
                let inherit = &mut s.ui.settings.providers_ui.inherit;
                *inherit = if inherit.as_deref() == Some(open_id.as_str()) { None } else { Some(open_id.clone()) };
            })
            .build(t)
            .help("Overridden for this project")
            .child(icon(&icons::LAYERS, 12.0).color(t.c.primary)),
    );
    let blocked = usage::read_only(s) || !super::permissions::can_write_settings(s);
    let reset = kit::Button::new(format!("Reset {name} enablement to default"))
        .variant("ghost-muted")
        .size("icon-micro")
        .icon(&icons::UNDO_2)
        .disabled(blocked)
        .on_press(move |s: &mut App| write_project_override(s, &reset_id, None))
        .build(t)
        .help("Reset to the device setting");
    row().center_y().child(trigger).child(reset)
}

/// The open marker's two layers: the project's value, which wins, over the device's.
fn project_popover(s: &App, t: &T, layers: &mut Vec<El>) {
    let Some(id) = s.ui.settings.providers_ui.inherit.clone() else { return };
    let driver = driver_of(s, &id);
    let instance = instance_of(s, &id, &driver);
    let Some((Some(project), _)) = project_override(s, &id, &instance) else { return };
    let mut body = col().w_full().px(12.0).py(10.0).gap(2.0).role("list");
    for (label, enabled, effective) in [("Project", project, true), ("Device", resolve_enabled(&instance), false)] {
        let tone = if effective { t.c.foreground } else { t.c.muted_foreground };
        body = body.child(
            row()
                .w_full()
                .px(8.0)
                .py(4.0)
                .gap(12.0)
                .center_y()
                .radius(6.0)
                .fill(if effective { t.c.foreground.alpha_mul(0.06) } else { t.c.foreground.alpha_mul(0.0) })
                .child(text(label).font(if effective { theme::SM_MEDIUM } else { theme::TEXT_SM }).color(tone).grow(1.0).truncate())
                .child(text(if enabled { "On" } else { "Off" }).font(theme::TEXT_SM).color(tone))
                .child(if effective { icon(&icons::CHECK, 14.0).color(t.c.primary) } else { el().size(14.0, 14.0) }),
        );
    }
    let _ = kit::Popover::new(format!("provider-inherit-{id}"))
        .open(true)
        .padding(0.0)
        .gutter(4.0)
        .width("md")
        .placement(kit::Placement::BottomEnd)
        .label("Where this value comes from")
        .child(body)
        .on_close(|s: &mut App| s.ui.settings.providers_ui.inherit = None)
        .build(&kit::theme(t), layers);
}

fn list(s: &App, t: &T, rows: &[Row], selected: Option<&str>) -> El {
    let divider = || el().w_full().h(1.0).fill(t.c.border.alpha_mul(0.5));
    let mut items = col().w_full();
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            items = items.child(divider());
        }
        items = items.child(list_row(s, t, r, selected == Some(r.id.as_str())));
    }
    let can_add = !usage::read_only(s) && policy::can_add(policy::of(s));
    if !rows.is_empty() && can_add {
        items = items.child(divider());
    }
    if can_add {
        items = items.child(
        row()
            .key("providers-add-row")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .hover(t.c.muted.alpha_mul(0.25))
            .focusable(true)
            .role("button")
            .label("Add provider")
            .cursor(rune::Cursor::Pointer)
            .on_press(super::add_provider::open)
            .child(icon(&icons::PLUS, 16.0).color(t.c.muted_foreground))
            .child(text("Add provider").font(theme::TEXT_SM).color(t.c.muted_foreground)),
        );
    }
    col()
        .w(272.0)
        .h_full()
        .fill(t.c.muted.alpha_mul(0.1))
        .child(kit::scroll_area("providers-list", col().w_full().grow(1.0).min_h(0.0).child(items).scroll(rune::ScrollSpec { stick_bottom: false }), t))
}

// --- Editor -----------------------------------------------------------------------------------

/// A `SettingsSection` inside the detail pane, which the web flattens: no card, only dividers.
fn flat_section(heading: El, action: Option<El>, children: Vec<El>, t: &T) -> El {
    let mut group = col().w_full().padding(1.0);
    for (i, child) in children.into_iter().enumerate() {
        if i > 0 {
            group = group.child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.5)));
        }
        group = group.child(child);
    }
    let mut header = row().w_full().min_h(28.0).px(16.0).gap(16.0).items_start().child(row().grow(1.0).min_w(0.0).min_h(28.0).gap(4.0).center_y().child(heading));
    if let Some(action) = action {
        header = header.child(row().min_h(28.0).min_w(28.0).center_y().justify_end().child(action));
    }
    col().w_full().gap(10.0).child(header).child(group)
}

fn heading(title: &str, t: &T) -> El {
    text(title.to_owned()).font(theme::weight(theme::TEXT_BASE, theme::SEMIBOLD)).color(t.c.foreground).truncate()
}

fn text_row(s: &App, cx: &rune::Cx<App>, t: &T, id: &str, field: &str, title: &str, description: &str, placeholder: &str) -> El {
    let secret = is_secret_field(&driver_of(s, id), field);
    c::setting_row(
        s,
        cx,
        t,
        &json!({
            "key": field_key(id, field), "title": title, "description": description,
            "placeholder": placeholder, "width": 224, "kind": if secret { "secret" } else { "text" },
        }),
    )
}

/// Web's "Display name" row: the accent colour swatch, then the name field (`w-56`).
fn display_name_row(s: &App, t: &T, id: &str, name: &str, placeholder: &str) -> El {
    row()
        .key(format!("row-{}", field_key(id, "displayName")))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(col().grow(1.0).min_w(0.0).child(text("Display name").font(theme::SM_MEDIUM).color(t.c.foreground)))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(super::accent::trigger(s, t, id, name))
                .child(c::input(s, t, &field_key(id, "displayName"), 224.0, placeholder, false).spellcheck(false)),
        )
}

/// `ProviderSettingsForm`'s text fields per driver: field, title, description, placeholder.
pub(super) fn runtime_fields(driver: &str, config: &Value) -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    let binary = |description: &'static str, placeholder: &'static str| ("binaryPath", "Binary path", description, placeholder);
    let launch = |description: &'static str, placeholder: &'static str| ("launchArgs", "Launch arguments", description, placeholder);
    match driver {
        "codex" => vec![
            binary("Path to the Codex binary used by this instance.", "codex"),
            ("homePath", "CODEX_HOME path", "Custom Codex home and config directory.", "~/.codex"),
            (
                "shadowHomePath",
                "Shadow home path",
                "Account-specific Codex home. Keeps auth.json separate while sharing state from CODEX_HOME.",
                "~/.codex-t3/personal",
            ),
            launch("Additional CLI arguments passed to codex app-server on session start.", ""),
        ],
        "claudeAgent" => vec![
            binary("Path to the Claude binary used by this instance.", "claude"),
            (
                "homePath",
                "CLAUDE_CONFIG_DIR path",
                "Custom Claude home and config directory. Keeps .claude.json and .claude separate.",
                "~/.claude",
            ),
            (
                "autoCompactWindow",
                "Auto-compact after",
                "Compact after 100,000 to 1,000,000 tokens. Leave empty to use Claude's default.",
                "e.g. 300000",
            ),
            launch("Additional CLI arguments passed on session start.", "e.g. --chrome"),
        ],
        "opencode" => vec![
            binary("Path to the OpenCode binary.", "opencode"),
            ("serverUrl", "Server URL", "Leave blank to let T3 Code spawn the server when needed.", "http://127.0.0.1:4096"),
            ("serverPassword", "Server password", "Stored separately on the host.", "Optional"),
        ],
        "antigravity" => vec![
            ("apiKey", "API key", "Gemini or Vertex AI express key. Stored separately on the host.", "Optional"),
            (
                "gcpProject",
                "GCP project",
                "Required for Gemini Enterprise. Agent Platform uses it when no API key is set.",
                "my-project-id",
            ),
            ("gcpLocation", "GCP location", "Region for Gemini Enterprise or Agent Platform.", "us-central1"),
            ("binaryPath", "Binary path", "Custom ACP executable. Leave empty to select automatically.", "Automatic"),
        ],
        "grok" => vec![binary("Path to the Grok CLI binary.", "grok")],
        "fx" => vec![binary("Path to the fx binary. All fx instances on this machine share its fx login.", "fx")],
        "kiro" => vec![binary("Path to the Kiro CLI binary.", "kiro-cli")],
        "muse" => vec![binary("Path to the Muse Code binary on this environment. Sign in with muse login on that host.", "muse")],
        "pi" => vec![
            binary("Path to the Pi coding agent binary.", "pi"),
            launch("Additional CLI arguments passed to pi --mode rpc on session start.", ""),
        ],
        // A local command shows only its executable; its arguments get their own row.
        "acpRegistry" if config["source"] == "local" => {
            vec![("commandPath", "Executable", "Executable name or path on this environment.", "e.g. dsh")]
        }
        "acpRegistry" => vec![
            ("agentId", "Registry agent ID", "Agent identifier from the official ACP Registry, for example 'devin'.", "devin"),
            (
                "commandPath",
                "Executable override",
                "Executable on this environment. For registry agents, this overrides the distribution executable while keeping its arguments and environment.",
                "Registry default",
            ),
            (
                "authMethodId",
                "Authentication method",
                "Optional ACP authentication method ID. By default, the first agent-managed method is selected.",
                "auto",
            ),
        ],
        _ => vec![],
    }
}

fn header_action(s: &App, t: &T, r: &Row, live: Option<&Value>, enabled: bool) -> El {
    let mut action = row().gap(6.0).center_y();
    if let Some(v) = version_label(live) {
        action = action.child(text(v).font(theme::MONO_XS).color(t.c.muted_foreground));
    }
    if let Some(trigger) = super::provider_update::trigger(s, t, &r.id, live, enabled, "header") {
        action = action.child(trigger);
    }
    let mut tail = row().gap(4.0).center_y();
    if r.is_default && r.dirty {
        let id = r.id.clone();
        tail = tail.child(
            el().size(20.0, 20.0).center().child(
                super::controls::reset_button(t, format!("Reset {} provider settings to default", label(&r.driver)), false)
                    .on_press(move |s: &mut App| s.ui.settings.providers_ui.confirm = Some((id.clone(), true))),
            ),
        );
    }
    if !r.is_default {
        let id = r.id.clone();
        tail = tail.child(
            kit::Button::new(format!("Delete instance {}", r.id))
                .variant("ghost-destructive")
                .size("icon-xs")
                .icon(&icons::TRASH_2)
                .on_press(move |s: &mut App| s.ui.settings.providers_ui.confirm = Some((id.clone(), false)))
                .build(t),
        );
    }
    action.child(tail)
}

fn status_row(s: &App, t: &T, id: &str, live: Option<&Value>, enabled: bool) -> El {
    let st = status(live, enabled);
    let attention = matches!(st.key, "warning" | "error");
    let detail = compatibility_warning(live, enabled).map(str::to_owned).or(st.detail.clone());
    let email = live.and_then(|p| p["auth"]["email"].as_str()).map(str::trim).filter(|e| !e.is_empty());
    let authenticated = enabled && live.is_some_and(|p| p["auth"]["status"] == "authenticated");
    let mut parts = Vec::new();
    match email.filter(|_| authenticated) {
        Some(email) => {
            parts.push(format!("Authenticated as {email}"));
            if let Some(l) = live.and_then(|p| p["auth"]["label"].as_str().or(p["auth"]["type"].as_str())) {
                parts.push(l.to_owned());
            }
        }
        None => parts.push(st.headline.clone()),
    }
    parts.extend(detail);
    let mut line = row().w_full().pt(2.0).gap(6.0).items_start();
    if let Some(d) = dot(st.key, t).filter(|_| attention) {
        line = line.child(el().h(16.0).center_y().child(d));
    }
    line = line.child(text(parts.join(" · ")).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().grow(1.0).min_w(0.0));
    let mut out = col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(4.0)
        .child(row().min_h(20.0).center_y().child(text("Status").font(theme::SM_MEDIUM).color(t.c.foreground)))
        .child(line);
    // An ACP agent's URL sign-in request (`auth.action`), continued in the browser.
    if let Some(action) = live.map(|p| &p["auth"]["action"]).filter(|a| a["url"].is_string() && !usage::read_only(s)) {
        let (owned, accepted) = (id.to_owned(), action.clone());
        out = out.child(
            col()
                .max_w(576.0)
                .pt(4.0)
                .gap(6.0)
                .child(text(action["message"].as_str().unwrap_or("").to_owned()).font(theme::TEXT_XS).color(t.c.foreground).wrap())
                .child(text(action["url"].as_str().unwrap_or("").to_owned()).font(theme::mono(theme::TEXT_2XS)).color(t.c.foreground).wrap().selectable(true))
                .child(
                    kit::Button::new("Continue authentication")
                        .variant("outline")
                        .size("xs")
                        .icon(&icons::EXTERNAL_LINK)
                        .on_press(move |s: &mut App| accept_url_auth(s, &owned, &accepted))
                        .build(t)
                        .self_start(),
                ),
        );
    }
    out
}

fn small_input(edit: &TextEdit, key: &str, placeholder: &str, t: &T, mono: bool) -> El {
    rune::text_input(edit, if mono { theme::MONO_SM } else { theme::TEXT_SM })
        .key(key.to_owned())
        .placeholder(placeholder, t.c.muted_foreground.alpha_mul(0.72))
        .h(28.0)
        .px(9.0)
        .py(4.0)
        .radius(8.0)
        .border(1.0, t.c.input)
        .fill(t.c.input.alpha_mul(if t.dark { 0.32 } else { 0.0 }))
        .color(t.c.foreground)
        .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
        .focus_ring(3.0, -3.0, t.c.ring.alpha_mul(0.24))
        .single_line()
}

/// `SecretInput`: masked, never prefilled, and dropped from the edit buffer once committed.
pub(super) fn secret_input(s: &App, t: &T, key: &str, placeholder: &str, mono: bool) -> El {
    let edit = s.ui.settings.edits.get(key).cloned().unwrap_or_else(|| TextEdit::new(String::new()).secure());
    let (k1, k2) = (key.to_owned(), key.to_owned());
    rune::text_input(&edit, if mono { theme::MONO_SM } else { theme::TEXT_SM })
        .key(format!("setting-{key}"))
        .placeholder(placeholder, t.c.muted_foreground.alpha_mul(0.72))
        .h(28.0)
        .px(9.0)
        .py(4.0)
        .radius(8.0)
        .border(1.0, t.c.input)
        .fill(t.c.input.alpha_mul(if t.dark { 0.32 } else { 0.0 }))
        .color(t.c.foreground)
        .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
        .focus_ring(3.0, -3.0, t.c.ring.alpha_mul(0.24))
        .single_line()
        .secure()
        .on_edit(move |s: &mut App| s.ui.settings.edits.entry(k1.clone()).or_insert_with(|| edit.clone()))
        .on_submit(move |s: &mut App, _| {
            if let Some(edit) = s.ui.settings.edits.remove(&k2) {
                super::update(s, &k2, json!(edit.text.clone()));
            }
        })
}

/// A secret config field's control (`field.secret` in `ProviderSettingsFieldRow`).
pub fn secret_control(s: &App, t: &T, key: &str, title: &str, placeholder: &str) -> El {
    let Some((id, field)) = key.strip_prefix("provider::").and_then(|k| k.split_once("::")) else { return el() };
    let driver = driver_of(s, id);
    let instance = instance_of(s, id, &driver);
    let saved = &instance["config"][field];
    let configured = saved.as_str().is_some_and(|v| !v.is_empty()) || saved.is_object();
    // Rune wraps placeholders instead of clipping them, and the full sentence doesn't fit 224px.
    let placeholder = if configured {
        "Stored secret"
    } else if placeholder.is_empty() {
        "Not set"
    } else {
        placeholder
    };
    let mut control = row()
        .w(224.0)
        .gap(8.0)
        .center_y()
        .child(secret_input(s, t, key, placeholder, false).grow(1.0).min_w(0.0).label(title.to_owned()));
    if configured {
        let (id, field) = (id.to_owned(), field.to_owned());
        control = control.child(
            kit::Button::new(format!("Clear {title}"))
                .variant("ghost-destructive")
                .size("icon-sm")
                .icon(&icons::X)
                .on_press(move |s: &mut App| clear_secret(s, &id, &field))
                .build(t),
        );
    }
    control
}

fn variable_row(s: &App, t: &T, id: &str, index: usize, v: &Value) -> El {
    let name = v["name"].as_str().unwrap_or("");
    let label = if name.is_empty() { (index + 1).to_string() } else { name.to_owned() };
    let redacted = v["valueRedacted"] == true;
    let reference = v.get("secret").filter(|r| r.is_object());
    let key = |part: &str| field_key(id, &format!("env.{index}.{part}"));
    let mut name_input = c::input(s, t, &key("name"), 0.0, "VARIABLE_NAME", false).spellcheck(false)
        .font(theme::MONO_SM)
        .grow(1.0)
        .min_w(0.0)
        .label(format!("Environment variable name {}", index + 1));
    if redacted {
        // Renaming would orphan the stored value; a new value has to be entered first.
        name_input = name_input.disabled(true).opacity(0.64);
    }
    let mut top = row().w_full().gap(6.0).center_y().child(name_input);
    if let Some(r) = reference {
        let provider = r["provider"].as_str().unwrap_or("").to_owned();
        top = top.child(
            row()
                .h(28.0)
                .px(8.0)
                .center_y()
                .radius(8.0)
                .border(1.0, t.c.input)
                .label(format!("Environment variable value {} source: {provider}", index + 1))
                .child(icon(&icons::KEY_ROUND, 14.0).color(t.c.muted_foreground)),
        );
    }
    let remove_id = id.to_owned();
    top = top.child(
        kit::Button::new(format!("Remove environment variable {label}"))
            .variant("ghost-destructive")
            .size("icon-micro")
            .icon(&icons::X)
            .on_press(move |s: &mut App| remove_variable(s, &remove_id, index))
            .build(t),
    );
    let value_label = format!("Environment variable value {}", index + 1);
    let value = match reference {
        // A secret provider reference. Rune has no secret provider definitions to check a new
        // reference against, so it is shown as saved; switching to a typed value means removing it.
        Some(r) => row()
            .h(28.0)
            .px(9.0)
            .grow(1.0)
            .min_w(0.0)
            .center_y()
            .radius(8.0)
            .border(1.0, t.c.input)
            .opacity(0.64)
            .label(value_label)
            .child(text(r["reference"].as_str().unwrap_or("").to_owned()).font(theme::MONO_SM).color(t.c.foreground).truncate()),
        None if v["sensitive"] == true => {
            secret_input(s, t, &key("value"), if redacted { STORED_SECRET } else { "value" }, true).grow(1.0).min_w(0.0).label(value_label)
        }
        None => c::input(s, t, &key("value"), 0.0, "value", false).spellcheck(false).font(theme::MONO_SM).grow(1.0).min_w(0.0).label(value_label),
    };
    let mut bottom = row().w_full().gap(6.0).items_start().child(value);
    if reference.is_none() {
        let sensitive = v["sensitive"] == true;
        let toggle_id = id.to_owned();
        bottom = bottom.child(
            kit::Button::new(format!("Mark environment variable {label} as sensitive"))
                .variant("ghost-muted")
                .size("icon-micro")
                .disabled(redacted)
                .on_press(move |s: &mut App| toggle_sensitive(s, &toggle_id, index))
                .build(t)
                .child(icon(if sensitive { &icons::LOCK } else { &LOCK_OPEN }, 12.0).color(t.c.muted_foreground)),
        );
    }
    col()
        .key(format!("provider-env-{index}"))
        .w_full()
        .gap(6.0)
        .padding(8.0)
        .radius(theme::radius::LG)
        .border(1.0, t.c.border)
        .child(top)
        .child(bottom)
}

fn environment_row(s: &App, t: &T, id: &str, locks: Option<&policy::Locks>) -> El {
    let rows = env_rows(s, id);
    let driver = driver_of(s, id);
    // Setup edits the driver's dedicated variables; the list shows the rest.
    let shown: Vec<usize> = (0..rows.len()).filter(|&i| !env_fields(&driver).iter().any(|f| rows[i]["name"] == f.0)).collect();
    let add_id = id.to_owned();
    let line = row()
        .w_full()
        .gap(32.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(row().min_h(20.0).center_y().child(text("Variables").font(theme::SM_MEDIUM).color(t.c.foreground)))
                .child(
                    text("API keys, base URLs, and other per-instance CLI settings.")
                        .font(theme::TEXT_XS.lh(18.0))
                        .color(t.c.muted_foreground)
                        .wrap(),
                ),
        )
        .child(
            kit::Button::new("Add variable")
                .variant("outline")
                .size("sm")
                .icon(&icons::PLUS)
                .on_press(move |s: &mut App| add_variable(s, &add_id))
                .build(t),
        );
    if shown.is_empty() {
        return line.px(16.0).py(12.0);
    }
    let mut list = col().w_full().mt(12.0).pb(8.0).gap(8.0);
    for &index in &shown {
        let v = &rows[index];
        let managed = locks.filter(|l| !l.whole_environment).and_then(|l| l.variable_reason(v["name"].as_str().unwrap_or("")));
        list = list.child(match managed {
            // A pinned variable is the policy's: listed by name, never edited or removed.
            Some(reason) => col()
                .key(format!("provider-env-{index}"))
                .w_full()
                .gap(2.0)
                .padding(8.0)
                .radius(theme::radius::LG)
                .border(1.0, t.c.border)
                .child(text(v["name"].as_str().unwrap_or("").to_owned()).font(theme::MONO_SM).color(t.c.foreground).truncate())
                .child(text(reason).font(theme::TEXT_XS).color(t.c.muted_foreground)),
            None => variable_row(s, t, id, index, v),
        });
    }
    let saved = shown.iter().any(|&i| rows[i]["valueRedacted"] == true);
    list = list.child(
        text(format!(
            "Sensitive values are stored separately and never returned to the app.{}",
            if saved { " Enter a new value to rename a saved one or make it plain text." } else { "" }
        ))
        .font(theme::TEXT_XS)
        .color(t.c.muted_foreground)
        .wrap(),
    );
    col().w_full().px(16.0).pt(12.0).pb(4.0).child(line).child(list)
}

// --- Models -----------------------------------------------------------------------------------

struct Model {
    slug: String,
    name: String,
    custom: bool,
    caps: Value,
}

fn custom_entries(config: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for raw in config["customModels"].as_array().into_iter().flatten() {
        let (slug, name) = match raw {
            Value::String(slug) => (slug.trim().to_owned(), None),
            v => (v["slug"].as_str().unwrap_or("").trim().to_owned(), v["name"].as_str().map(str::to_owned)),
        };
        if slug.is_empty() || out.iter().any(|(s, _)| *s == slug) {
            continue;
        }
        out.push((slug.clone(), name.filter(|n| !n.trim().is_empty()).unwrap_or(slug)));
    }
    out
}

/// `deriveProviderModelsForDisplay`: server models, then saved custom ones it doesn't report.
fn models(live: Option<&Value>, instance: &Value) -> Vec<Model> {
    let live_models = live.and_then(|p| p["models"].as_array()).cloned().unwrap_or_default();
    let mut out: Vec<Model> = live_models
        .iter()
        .filter(|m| m["isCustom"] != true)
        .map(|m| Model {
            slug: crate::data::s(m, "slug").to_owned(),
            name: crate::data::s(m, "name").to_owned(),
            custom: false,
            caps: m["capabilities"].clone(),
        })
        .collect();
    if instance["driver"] != "antigravity" {
        for (slug, name) in custom_entries(&instance["config"]) {
            if out.iter().any(|m| m.slug == slug) {
                continue;
            }
            let caps = live_models.iter().find(|m| m["isCustom"] == true && m["slug"] == slug.as_str()).map_or(Value::Null, |m| m["capabilities"].clone());
            out.push(Model { slug, name, custom: true, caps });
        }
    }
    out
}

fn has_reasoning(m: &Model) -> bool {
    m.caps["optionDescriptors"].as_array().into_iter().flatten().any(|d| {
        (d["type"] == "select" && d["role"] == "reasoning")
            || matches!(
                d["id"].as_str(),
                Some("reasoningEffort" | "effort" | "reasoning" | "variant" | "reasoning_effort" | "thinking_level" | "thinking")
            )
    })
}

/// `describeModelCapabilities`.
fn capabilities(m: &Model, flag_missing_reasoning: bool) -> String {
    let descriptors = m.caps["optionDescriptors"].as_array().cloned().unwrap_or_default();
    let mut labels = Vec::new();
    if descriptors.iter().any(|d| {
        d["id"] == "fastMode"
            || (d["id"] == "serviceTier"
                && d["type"] == "select"
                && d["options"].as_array().into_iter().flatten().any(|o| o["id"] == "fast" || o["label"] == "Fast"))
    }) {
        labels.push("Fast mode");
    }
    if flag_missing_reasoning && !m.custom && !m.caps.is_null() && !matches!(m.slug.as_str(), "default" | "auto") && !has_reasoning(m) {
        labels.push("No reasoning");
    }
    labels.join(" · ")
}

fn preferences(s: &App, id: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let settings = server_settings(s);
    let strings = |v: &Value| v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect::<Vec<_>>();
    let prefs = &settings["providerModelPreferences"][id];
    let favorites = settings["favorites"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["provider"] == id)
        .filter_map(|f| f["model"].as_str().map(str::to_owned))
        .collect();
    (favorites, strings(&prefs["hiddenModels"]), strings(&prefs["modelOrder"]))
}

#[derive(Clone, Copy, PartialEq)]
enum Group {
    Favorite,
    Visible,
    Hidden,
}

/// `groupModelsForDisplay`: favorites, then shown models, then hidden ones, each in saved order.
fn grouped(models: Vec<Model>, favorites: &[String], hidden: &[String], order: &[String]) -> Vec<(Model, Group)> {
    let mut ranked: Vec<(usize, Model)> = models.into_iter().enumerate().collect();
    ranked.sort_by_key(|(i, m)| {
        (!favorites.contains(&m.slug), order.iter().position(|o| *o == m.slug).unwrap_or(usize::MAX), *i)
    });
    let group = |m: &Model| {
        if favorites.contains(&m.slug) {
            Group::Favorite
        } else if !m.custom && hidden.contains(&m.slug) {
            Group::Hidden
        } else {
            Group::Visible
        }
    };
    let mut out: Vec<(Model, Group)> = ranked.into_iter().map(|(_, m)| { let g = group(&m); (m, g) }).collect();
    out.sort_by_key(|(_, g)| match g {
        Group::Favorite => 0,
        Group::Visible => 1,
        Group::Hidden => 2,
    });
    out
}

fn preference(s: &mut App, patch: Value) {
    request(s, "server.updateSettings", json!({"patch": patch}));
}

fn add_custom_model(s: &mut App, id: &str) {
    let driver = driver_of(s, id);
    let instance = instance_of(s, id, &driver);
    let live = crate::chat::composer::provider(s, id).cloned();
    let slug = s.ui.settings.providers_ui.custom.text.trim().to_owned();
    let error = if slug.is_empty() {
        Some("Enter a model slug.".to_owned())
    } else if models(live.as_ref(), &instance).iter().any(|m| !m.custom && m.slug == slug) {
        Some("That model is already built in.".to_owned())
    } else if slug.chars().count() > 256 {
        Some("Model slugs must be 256 characters or less.".to_owned())
    } else if custom_entries(&instance["config"]).iter().any(|(s, _)| *s == slug) {
        Some("That custom model is already saved.".to_owned())
    } else {
        None
    };
    if let Some(error) = error {
        s.ui.settings.providers_ui.error = Some(error);
        return;
    }
    let mut next = instance;
    if !next["config"].is_object() {
        next["config"] = json!({});
    }
    let mut saved = next["config"]["customModels"].as_array().cloned().unwrap_or_default();
    saved.push(json!(slug));
    next["config"]["customModels"] = json!(saved);
    upsert(s, id, next, json!({}));
    let ui = &mut s.ui.settings.providers_ui;
    ui.custom.clear();
    ui.filter.clear();
    ui.error = None;
    ui.adding = false;
}

fn cancel_custom_model(s: &mut App) {
    let ui = &mut s.ui.settings.providers_ui;
    ui.custom = TextEdit::new("");
    ui.error = None;
    ui.adding = false;
}

fn remove_custom_model(s: &mut App, id: &str, slug: &str) {
    let driver = driver_of(s, id);
    let mut next = instance_of(s, id, &driver);
    let saved: Vec<Value> = next["config"]["customModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|raw| raw.as_str().or(raw["slug"].as_str()).map(str::trim) != Some(slug))
        .cloned()
        .collect();
    next["config"]["customModels"] = json!(saved);
    upsert(s, id, next, json!({}));
    let (favorites, _, order) = preferences(s, id);
    if order.iter().any(|o| o == slug) {
        let order: Vec<_> = order.into_iter().filter(|o| o != slug).collect();
        preference(s, json!({"setProviderModelOrder": {"provider": id, "modelOrder": order}}));
    }
    if favorites.iter().any(|f| f == slug) {
        preference(s, json!({"setModelFavorites": [{"provider": id, "model": slug, "favorite": false}]}));
    }
    s.ui.settings.providers_ui.error = None;
}

fn models_section(s: &App, t: &T, id: &str, driver: &str, live: Option<&Value>, instance: &Value) -> El {
    let ui = &s.ui.settings.providers_ui;
    let (favorites, hidden, order) = preferences(s, id);
    let all = models(live, instance);
    let flag_missing_reasoning = all.iter().any(has_reasoning);
    let count = all.len();
    let built_in: Vec<String> = all.iter().filter(|m| !m.custom).map(|m| m.slug.clone()).collect();
    let display = grouped(all, &favorites, &hidden, &order);
    let favorite_count = display.iter().filter(|(_, g)| *g == Group::Favorite).count();
    let hidden_count = display.iter().filter(|(m, _)| !m.custom && hidden.contains(&m.slug)).count();
    let show_filter = count > FILTER_THRESHOLD;
    let query = ui.filter.text.trim().to_lowercase();
    let filtering = show_filter && !query.is_empty();
    let antigravity = driver == "antigravity";
    let read_only = usage::read_only(s);

    let mut summary = row().gap(8.0).center_y();
    if !built_in.is_empty() {
        let all_hidden = built_in.iter().all(|m| hidden.contains(m));
        let (owned, slugs) = (id.to_owned(), built_in.clone());
        summary = summary.child(
            kit::Button::new(if all_hidden { "Enable all" } else { "Disable all" })
                .variant("ghost-muted")
                .size("xs")
                .on_press(move |s: &mut App| {
                    let changes: Vec<_> = slugs.iter().map(|m| json!({"provider": owned, "model": m, "hidden": !all_hidden})).collect();
                    preference(s, json!({"setModelsHidden": changes}));
                })
                .build(t),
        );
    }
    let mut copy = format!("{count} model{}", if count == 1 { "" } else { "s" });
    if favorite_count > 0 {
        copy += &format!(" · {favorite_count} favorite{}", if favorite_count == 1 { "" } else { "s" });
    }
    if hidden_count > 0 {
        copy += &format!(" · {hidden_count} hidden");
    }
    summary = summary.child(text(copy).font(theme::TEXT_XS).color(t.c.muted_foreground));
    let add = (!antigravity && !ui.adding).then(|| {
        kit::Button::new("Add custom model")
            .variant("ghost-muted")
            .size("xs")
            .icon(&icons::PLUS)
            .on_press(|s: &mut App| {
                let ui = &mut s.ui.settings.providers_ui;
                ui.adding = true;
                ui.custom.focused = true;
            })
            .build(t)
            .mr(-8.0)
    });
    // `flex-wrap justify-between`: the filter and summary share a line; Add wraps under them.
    let mut toolbar = col().w_full().gap(8.0);
    if show_filter {
        toolbar = toolbar.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    small_input(&ui.filter, "provider-models-filter", "Filter models", t, false).spellcheck(false)
                        .w(224.0)
                        .label("Filter models")
                        .on_edit(|s: &mut App| &mut s.ui.settings.providers_ui.filter),
                )
                .child(el().grow(1.0))
                .child(summary),
        );
        if let Some(add) = add {
            toolbar = toolbar.child(row().w_full().child(el().grow(1.0)).child(add));
        }
    } else {
        let mut line = row().w_full().gap(8.0).center_y().child(summary).child(el().grow(1.0));
        if let Some(add) = add {
            line = line.child(add);
        }
        toolbar = toolbar.child(line);
    }

    let visible: Vec<usize> = (0..display.len())
        .filter(|&i| {
            let m = &display[i].0;
            !filtering || m.name.to_lowercase().contains(&query) || m.slug.to_lowercase().contains(&query)
        })
        .collect();
    let mut list = col().mt(8.0).mx(-8.0).self_stretch();
    if visible.is_empty() {
        list = list.child(
            text(if filtering { "No models match." } else { "No models reported for this provider yet." })
                .font(theme::TEXT_XS)
                .color(t.c.muted_foreground)
                .px(8.0)
                .py(8.0),
        );
    }
    let slugs: Vec<String> = display.iter().map(|(m, _)| m.slug.clone()).collect();
    for (n, &i) in visible.iter().enumerate() {
        let (m, group) = &display[i];
        let starts = n == 0 || display[visible[n - 1]].1 != *group;
        let label = match group {
            Group::Favorite if favorite_count > 0 => Some("Favorites"),
            Group::Visible if favorite_count > 0 => Some("All"),
            Group::Hidden => Some("Hidden from picker"),
            _ => None,
        };
        if let Some(label) = label.filter(|_| starts) {
            list = list.child(
                text(label).font(theme::TEXT_2XS).color(t.c.muted_foreground).px(8.0).pt(if n == 0 { 4.0 } else { 20.0 }).pb(6.0),
            );
        }
        let is_hidden = *group == Group::Hidden;
        let is_favorite = *group == Group::Favorite;
        let can_up = !filtering && i > 0 && display[i - 1].1 == *group;
        let can_down = !filtering && i + 1 < display.len() && display[i + 1].1 == *group;
        let (fav_id, fav_slug) = (id.to_owned(), m.slug.clone());
        let star = kit::Button::new(format!("{} {} {} favorites", if is_favorite { "Remove" } else { "Add" }, m.name, if is_favorite { "from" } else { "to" }))
            .variant("ghost-muted")
            .size("icon-micro")
            .on_press(move |s: &mut App| {
                preference(s, json!({"setModelFavorites": [{"provider": fav_id, "model": fav_slug, "favorite": !is_favorite}]}));
            })
            .build(t)
            .help(if is_favorite { "Remove from favorites" } else { "Add to favorites" })
            .child(if is_favorite {
                icon(&STAR_FILLED, 12.0).color(t.c.warning)
            } else {
                icon(&icons::STAR, 12.0).color(t.c.muted_foreground)
            });
        let mut name = row()
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .help(if m.name != m.slug { format!("{}\n{}", m.name, m.slug) } else { m.name.clone() })
            .child(text(m.name.clone()).font(theme::TEXT_XS).color(if is_hidden { t.c.muted_foreground } else { t.c.foreground.alpha_mul(0.9) }).truncate());
        if m.name != m.slug {
            name = name.child(text(m.slug.clone()).font(theme::mono(theme::TEXT_2XS)).color(t.c.muted_foreground.alpha_mul(0.7)).truncate().shrink().min_w(0.0));
        }
        if m.custom {
            name = name.child(text("custom").font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)));
        }
        let mut actions = row().min_w(88.0).gap(2.0).center_y().justify_end();
        if !is_hidden && !filtering {
            for (up, enabled) in [(true, can_up), (false, can_down)] {
                let (owned, order) = (id.to_owned(), slugs.clone());
                actions = actions.child(
                    kit::Button::new(format!("Move {} {}", m.name, if up { "up" } else { "down" }))
                        .variant("ghost-muted")
                        .size("icon-micro")
                        .icon(if up { &icons::ARROW_UP } else { &icons::ARROW_DOWN })
                        .disabled(!enabled)
                        .on_press(move |s: &mut App| {
                            let mut next = order.clone();
                            let j = if up { i - 1 } else { i + 1 };
                            next.swap(i, j);
                            preference(s, json!({"setProviderModelOrder": {"provider": owned, "modelOrder": next}}));
                        })
                        .build(t)
                        .help(if up { "Move up" } else { "Move down" }),
                );
            }
        }
        if m.custom {
            let (owned, slug) = (id.to_owned(), m.slug.clone());
            actions = actions.child(
                kit::Button::new(format!("Edit {}", m.slug))
                    .variant("ghost-muted")
                    .size("icon-micro")
                    .icon(&icons::PENCIL)
                    .disabled(read_only)
                    .on_press(move |s: &mut App| custom_models::toggle(s, &owned, &slug))
                    .build(t)
                    .help("Edit name and options"),
            );
            let (owned, slug) = (id.to_owned(), m.slug.clone());
            actions = actions.child(
                kit::Button::new(format!("Remove {}", m.slug))
                    .variant("ghost-muted")
                    .size("icon-micro")
                    .icon(&icons::X)
                    .on_press(move |s: &mut App| remove_custom_model(s, &owned, &slug))
                    .build(t)
                    .help("Remove custom model"),
            );
        }
        let (show_id, show_slug) = (id.to_owned(), m.slug.clone());
        list = list.child(
            row()
                .key(format!("model-row-{}", m.slug))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(theme::radius::MD)
                .hover(t.c.muted.alpha_mul(0.3))
                .opacity(if is_hidden { 0.5 } else { 1.0 })
                .child(row().w(24.0).center_y().child(star))
                .child(name)
                .child(text(capabilities(m, flag_missing_reasoning)).font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)))
                .child(actions)
                .child(
                    kit::Switch::new(!is_hidden)
                        .label(format!("Show {} in the model picker", m.name))
                        .hide_label()
                        .size("sm")
                        .disabled(m.custom)
                        .on_toggle(move |s: &mut App| {
                            preference(s, json!({"setModelsHidden": [{"provider": show_id, "model": show_slug, "hidden": !is_hidden}]}));
                        })
                        .build(&kit::theme(t))
                        .help(if m.custom { "Custom models are always shown in the picker" } else if is_hidden { "Hidden from picker" } else { "Shown in picker" }),
                ),
        );
        if m.custom && !read_only && let Some(editor) = custom_models::editor(s, t, id, driver, live, &m.slug) {
            list = list.child(editor);
        }
    }

    let mut body = col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .child(
            text("Model preferences and custom models are saved on the selected environment and shared across connected devices.")
                .font(theme::TEXT_XS)
                .color(t.c.muted_foreground)
                .wrap()
                .mb(12.0),
        )
        .child(toolbar)
        .child(list);
    if !antigravity && ui.adding {
        let placeholder = match driver {
            "codex" => "gpt-6.7-codex-ultra-preview",
            "claudeAgent" => "claude-sonnet-5",
            "cursor" => "claude-sonnet-4-6",
            "opencode" => "openai/gpt-5",
            "pi" => "anthropic/claude-sonnet-5",
            _ => "model-slug",
        };
        let (submit, press) = (id.to_owned(), id.to_owned());
        body = body.child(
            row()
                .w_full()
                .mt(12.0)
                .gap(8.0)
                .center_y()
                .child(
                    small_input(&ui.custom, "provider-custom-model", placeholder, t, false).spellcheck(false)
                        .grow(1.0)
                        .min_w(0.0)
                        .on_edit(|s: &mut App| {
                            s.ui.settings.providers_ui.error = None;
                            &mut s.ui.settings.providers_ui.custom
                        })
                        .on_input_key(|s: &mut App, e, tx| {
                            if e.key != rune::Key::Escape {
                                return false;
                            }
                            cancel_custom_model(s);
                            tx.blur();
                            true
                        })
                        .on_submit(move |s: &mut App, _| add_custom_model(s, &submit)),
                )
                .child(kit::Button::new("Add").variant("outline").size("sm").on_press(move |s: &mut App| add_custom_model(s, &press)).build(t))
                .child(kit::Button::new("Cancel").variant("ghost").size("sm").on_press(cancel_custom_model).build(t)),
        );
    }
    if let Some(error) = ui.error.as_ref().filter(|_| !antigravity) {
        body = body.child(text(error.clone()).font(theme::TEXT_XS).color(t.c.destructive).mt(8.0));
    }
    body
}

fn editor(s: &App, cx: &rune::Cx<App>, t: &T, r: &Row) -> Vec<El> {
    let instance = instance_of(s, &r.id, &r.driver);
    let live = crate::chat::composer::provider(s, &r.id);
    let enabled = project_override(s, &r.id, &instance).map_or_else(|| resolve_enabled(&instance), |(_, effective)| effective);
    let name = display_name(&instance);
    let read_only = usage::read_only(s);
    let locks = policy::locks(policy::of(s), &r.driver);
    // `ProviderInstanceCard`: without `providers:manage` the fields show but can't be changed.
    let lock = |el: El| if read_only { el.inert().opacity(0.64) } else { el };
    let mut sections = vec![flat_section(
        row()
            .gap(8.0)
            .center_y()
            .child(el().size(20.0, 20.0).center().child(super::acp_icons::instance_mark(s, t, &r.driver, Some(&instance), 16.0)))
            .child(heading(&name, t)),
        Some(header_action(s, t, r, live, enabled)),
        vec![
            status_row(s, t, &r.id, live, enabled),
            lock(display_name_row(s, t, &r.id, &name, label(&r.driver))),
        ],
        t,
    )];
    let managed_codex = r.driver == "codex" && instance["config"]["setupMode"] == "managed";
    let mut setup: Vec<El> = if r.driver == "antigravity" {
        setup::antigravity(s, t, &r.id, &instance, live, resolve_enabled(&instance), read_only)
    } else if managed_codex {
        match live.filter(|p| p["setup"]["canAuthenticate"] == true) {
            Some(p) => codex::view(s, t, &r.id, p, resolve_enabled(&instance), read_only),
            None => vec![plain_row(t, "ChatGPT account", "Preparing sign-in.")],
        }
    } else if let Some(p) = live.filter(|p| {
        !read_only && (p["setup"]["canAuthenticate"] == true || (p["driver"] == "acpRegistry" && p["installed"] == true))
    }) {
        vec![col().w_full().px(16.0).child(super::auth::view(s, t, p))]
    } else if r.driver == "cursor" && !read_only && live.is_some_and(|p| p["setup"]["canAuthenticate"] == false) {
        vec![cursor_account(t)]
    } else {
        vec![]
    };
    for &(variable, title, description, placeholder) in env_fields(&r.driver) {
        let reason = locks.as_ref().and_then(|l| l.variable_reason(variable));
        setup.push(lock(env_field_row(s, t, &r.id, variable, title, description, placeholder, reason)));
    }
    if !setup.is_empty() {
        sections.push(flat_section(heading("Setup", t), None, setup, t));
    }
    let fields = runtime_fields(&r.driver, &instance["config"]);
    if !fields.is_empty() || !DRIVERS.iter().any(|(d, _, _)| *d == r.driver) {
        let rows = if fields.is_empty() {
            vec![
                col()
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .gap(4.0)
                    .child(text("Driver").font(theme::SM_MEDIUM).color(t.c.foreground))
                    .child(
                        text(format!("This instance uses {}, which is not available in this build. Its configuration is preserved.", r.driver))
                            .font(theme::TEXT_XS.lh(18.0))
                            .color(t.c.muted_foreground)
                            .wrap(),
                    ),
            ]
        } else {
            let mut rows: Vec<El> = fields
                .into_iter()
                .map(|(field, title, description, placeholder)| match locks.as_ref().and_then(|l| l.config_reason(field)) {
                    Some(reason) => managed_field_row(s, t, &r.id, field, title, description, placeholder, reason),
                    None => text_row(s, cx, t, &r.id, field, title, description, placeholder),
                })
                .collect();
            // Contracts `ClaudeSettings` order: binary, home, auto-compact, idle compaction, launch.
            if r.driver == "claudeAgent" {
                rows.insert(3.min(rows.len()), usage::instance_idle_row(s, cx, t, &r.id));
            }
            if r.driver == "acpRegistry" && instance["config"]["source"] == "local" {
                rows.push(arguments_row(s, t, &r.id, &instance, locks.as_ref().and_then(|l| l.config_reason("commandArgs"))));
            }
            rows
        };
        let rows = if managed_codex { codex::runtime(s, t, &r.id, live) } else { rows };
        sections.push(flat_section(heading("Runtime", t), None, rows.into_iter().map(lock).collect(), t));
    }
    let environment = match locks.as_ref().filter(|l| l.whole_environment) {
        // Under a whole-environment lock every variable is the administrator's.
        Some(l) => col().w_full().child(managed_notice(t, &l.reason)).child(environment_row(s, t, &r.id, locks.as_ref()).inert().opacity(0.5)),
        None => environment_row(s, t, &r.id, locks.as_ref()),
    };
    sections.push(flat_section(heading("Environment", t), None, vec![lock(environment)], t));
    if let Some(p) = live.filter(|p| p["driver"] == "acpRegistry")
        && let Some(section) = acp_sessions::section(s, t, &r.id, p, read_only)
    {
        sections.push(section);
    }
    if DRIVERS.iter().any(|(d, _, _)| *d == r.driver) {
        sections.push(flat_section(heading("Models", t), None, vec![lock(models_section(s, t, &r.id, &r.driver, live, &instance))], t));
    }
    sections
}

/// A `SettingsRow` with copy only.
fn plain_row(t: &T, title: &str, description: &str) -> El {
    col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(4.0)
        .child(text(title.to_owned()).font(theme::SM_MEDIUM).color(t.c.foreground))
        .child(text(description.to_owned()).font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground).wrap())
}

/// A `SettingsRow` with copy on the left and `control` on the right.
fn control_row(t: &T, key: &str, title: &str, description: &str, control: El) -> El {
    row()
        .key(format!("row-{key}"))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text(title.to_owned()).font(theme::SM_MEDIUM).color(t.c.foreground))
                .child(text(description.to_owned()).font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground).wrap()),
        )
        .child(control)
}

/// Web `ManagedNotice`: one line of policy text with the building mark.
fn managed_notice(t: &T, reason: &str) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(8.0)
        .items_start()
        .child(el().h(19.5).center_y().child(icon(&icons::BUILDING, 14.0).color(t.c.muted_foreground)))
        .child(text(reason.to_owned()).font(theme::TEXT_XS.lh(19.5)).color(t.c.muted_foreground).wrap().grow(1.0).min_w(0.0))
}

/// A runtime field the policy pins: the same control, inert, with the reason on hover.
#[allow(clippy::too_many_arguments)]
fn managed_field_row(s: &App, t: &T, id: &str, field: &str, title: &str, description: &str, placeholder: &str, reason: String) -> El {
    let key = field_key(id, field);
    let control = if is_secret_field(&driver_of(s, id), field) {
        secret_control(s, t, &key, title, placeholder)
    } else {
        c::input(s, t, &key, 224.0, placeholder, false).spellcheck(false)
    };
    control_row(t, &key, title, description, super::permissions::inert(&key, control, reason))
}

/// Web `ProviderEnvironmentFieldRow`: a dedicated variable (an API key) as its own secret field.
#[allow(clippy::too_many_arguments)]
fn env_field_row(s: &App, t: &T, id: &str, variable: &str, title: &str, description: &str, placeholder: &str, reason: Option<String>) -> El {
    let key = field_key(id, &format!("envfield.{variable}"));
    let saved = published_environment(s, id).as_array().and_then(|rows| rows.iter().find(|v| v["name"] == variable).cloned());
    let placeholder = if saved.as_ref().is_some_and(|v| v["valueRedacted"] == true) { "Stored secret" } else { placeholder };
    let mut control = row().w(224.0).gap(8.0).center_y().child(secret_input(s, t, &key, placeholder, false).grow(1.0).min_w(0.0).label(title.to_owned()));
    if saved.is_some() {
        let (owned, name) = (id.to_owned(), variable.to_owned());
        control = control.child(
            kit::Button::new(format!("Clear {title}"))
                .variant("ghost-destructive")
                .size("icon-sm")
                .icon(&icons::X)
                .on_press(move |s: &mut App| {
                    let driver = driver_of(s, &owned);
                    let rows = published_environment(s, &owned).as_array().cloned().unwrap_or_default();
                    let rest: Vec<Value> = rows.into_iter().filter(|v| v["name"] != name.as_str()).collect();
                    let next = environment_instance(&instance_of(s, &owned, &driver), rest);
                    upsert(s, &owned, next, json!({}));
                })
                .build(t),
        );
    }
    control_row(t, &key, title, description, super::permissions::gate(&key, control, reason))
}

/// Web `ProviderCommandArguments`: one literal argument per row, saved as each one changes.
fn arguments_row(s: &App, t: &T, id: &str, instance: &Value, reason: Option<String>) -> El {
    let args = command_args(instance);
    let add_id = id.to_owned();
    let add = kit::Button::new("Add argument")
        .variant("outline")
        .size("sm")
        .icon(&icons::PLUS)
        .on_press(move |s: &mut App| set_command_args(s, &add_id, |args| args.push(String::new())))
        .build(t);
    let line = row()
        .w_full()
        .gap(32.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text("Arguments").font(theme::SM_MEDIUM).color(t.c.foreground))
                .child(text("One literal argument per row, in launch order.").font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground).wrap()),
        )
        .child(super::permissions::gate(&field_key(id, "commandArgs"), add, reason.clone()));
    if args.is_empty() {
        return line.px(16.0).py(12.0);
    }
    let mut list = col().w_full().mt(12.0).pb(8.0).gap(8.0);
    for (index, arg) in args.iter().enumerate() {
        if reason.is_some() {
            list = list.child(text(arg.clone()).font(theme::MONO_XS).color(t.c.foreground).truncate());
            continue;
        }
        let remove_id = id.to_owned();
        list = list.child(
            row()
                .key(format!("provider-arg-{index}"))
                .w_full()
                .gap(6.0)
                .center_y()
                .child(c::input(s, t, &field_key(id, &format!("arg.{index}")), 0.0, "", false).spellcheck(false).font(theme::MONO_SM).grow(1.0).min_w(0.0).label(format!("Argument {}", index + 1)))
                .child(
                    kit::Button::new(format!("Remove argument {}", index + 1))
                        .variant("ghost-destructive")
                        .size("icon-micro")
                        .icon(&icons::X)
                        .on_press(move |s: &mut App| {
                            set_command_args(s, &remove_id, |args| {
                                if index < args.len() {
                                    args.remove(index);
                                }
                            })
                        })
                        .build(t),
                ),
        );
    }
    col().w_full().px(16.0).pt(12.0).pb(4.0).child(line).child(list)
}

/// Web's Cursor setup row while `CURSOR_API_KEY` stands in for browser sign-in.
fn cursor_account(t: &T) -> El {
    col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(4.0)
        .child(text("Cursor account").font(theme::SM_MEDIUM).color(t.c.foreground))
        .child(
            text("Using CURSOR_API_KEY. Remove it from this provider's environment to use browser sign-in.")
                .font(theme::TEXT_XS.lh(18.0))
                .color(t.c.muted_foreground)
                .wrap(),
        )
}

// --- Page -------------------------------------------------------------------------------------

/// `ProviderLastChecked`: the newest `checkedAt` among the environment's providers.
fn last_checked(s: &App) -> Option<String> {
    let newest = live_providers(s).iter().filter_map(|p| crate::data::ts(p, "checkedAt")).max()?;
    let secs = (s.now_ms - newest).max(0) / 1000;
    let (m, h) = (secs / 60, secs / 3600);
    Some(if secs < 60 {
        "Checked just now".into()
    } else if m < 60 {
        format!("Checked {m}m ago")
    } else if h < 24 {
        format!("Checked {h}h ago")
    } else {
        format!("Checked {}d ago", h / 24)
    })
}

/// `providerCardHeightClassName`: `min(44rem, 100dvh - 11rem)`, at least `32rem`.
fn card_height(cx: &rune::Cx<App>) -> f32 {
    let viewport = cx.layout("settings-modal").map_or(900.0, |r| r[3] + 80.0);
    (viewport - 176.0).min(704.0).max(512.0)
}

fn card(height: f32, t: &T) -> El {
    row()
        .w_full()
        .h(height)
        .padding(1.0)
        .radius(theme::radius::XL)
        .border(1.0, t.c.border.alpha_mul(0.6))
        .fill(t.c.card.alpha_mul(0.4))
        .clip_rounded(theme::radius::XL)
}

/// `ProviderSettingsPlaceholder`: an Empty state inside the card.
fn placeholder(cx: &rune::Cx<App>, t: &T, title: &str, description: &str, error: Option<&str>) -> El {
    let media = |rotate: f32, origin: f32| {
        el().size(36.0, 36.0)
            .absolute(0.0, 0.0)
            .radius(theme::radius::MD)
            .border(1.0, t.c.border)
            .fill(t.c.card)
            .origin(origin, 1.0)
            .rotate(rotate)
            .scale(0.84)
    };
    let icon_box = el()
        .size(36.0, 36.0)
        .mb(24.0)
        .child(media(-10f32.to_radians(), 0.0).offset(-2.0, -1.0))
        .child(media(10f32.to_radians(), 1.0).offset(2.0, -1.0))
        .child(
            el().size(36.0, 36.0)
                .absolute(0.0, 0.0)
                .center()
                .radius(theme::radius::MD)
                .border(1.0, t.c.border)
                .fill(t.c.card)
                .shadow(1.0, 2.0, rune::Color::BLACK.alpha(0.05))
                .child(icon(&icons::SERVER, 18.0).color(t.c.foreground)),
        );
    let mut empty = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(48.0)
        .gap(24.0)
        .center()
        .child(
            col()
                .max_w(384.0)
                .items_center()
                .child(icon_box)
                .child(text(title.to_owned()).font(theme::weight(theme::TEXT_XL, theme::SEMIBOLD)).color(t.c.foreground).align(rune::Align::Center))
                .child(text(description.to_owned()).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap().align(rune::Align::Center).mt(4.0)),
        );
    if let Some(error) = error {
        empty = empty.child(col().w_full().max_w(576.0).child(text(error.to_owned()).font(theme::MONO_XS.lh(19.5)).color(t.c.muted_foreground).wrap()));
    }
    card(card_height(cx), t).child(empty)
}

fn section(title_action: Option<El>, header_action: Option<El>, body: El, t: &T) -> El {
    let mut left = row().grow(1.0).min_w(0.0).gap(4.0).center_y().child(row().min_h(28.0).center_y().child(heading("Providers", t).key(super::title_key("Providers"))));
    if let Some(action) = title_action {
        left = left.child(action);
    }
    let mut header = row().w_full().min_h(28.0).px(16.0).gap(16.0).items_start().child(left);
    if let Some(action) = header_action {
        header = header.child(row().min_h(28.0).min_w(28.0).center_y().justify_end().child(action));
    }
    col().w_full().gap(10.0).child(header).child(body)
}

/// The empty state in place of the card: web's "Device unavailable" while the picked machine
/// is gone, else this device's connection state until its config arrives.
fn unavailable_copy(s: &App) -> Option<(&'static str, &'static str, Option<&str>)> {
    if s.ui.settings.machine.as_ref().is_some_and(|m| !crate::env::keys(s).contains(m)) {
        return Some(("Device unavailable", "Reconnect this device to set up its provider, or select another device.", None));
    }
    s.state().config.is_none().then(|| match &s.state().conn {
        s5_net::Conn::Closed(reason) => ("Could not connect to this device", "Failed to connect. Reconnecting...", Some(reason.as_str())),
        s5_net::Conn::Connecting => ("Loading provider settings", "Waiting for this device's configuration.", None),
        _ => ("Provider settings are unavailable", "Connect an environment to set up its providers.", None),
    })
}

pub fn view(s: &App, cx: &rune::Cx<App>, t: &T) -> El {
    if let Some((title, description, error)) = unavailable_copy(s) {
        return section(None, None, placeholder(cx, t, title, description, error), t);
    }
    let rows = rows(s);
    let selected = selected_id(s);
    let refreshing = s.ui.settings.pending.values().any(|m| m == "server.refreshProviders");
    let refresh_label = if refreshing { Some("Refreshing providers".to_owned()) } else { last_checked(s) };
    let mut refresh = kit::Button::new(refresh_label.clone().unwrap_or_default())
        .variant("ghost-muted")
        .size(if refresh_label.is_some() { "xs" } else { "icon-xs" })
        .icon(&icons::REFRESH_CW)
        .disabled(refreshing || !super::permissions::allowed(s, "server.refreshProviders"));
    if !refreshing && super::permissions::allowed(s, "server.refreshProviders") {
        refresh = refresh.on_press(|s: &mut App| request(s, "server.refreshProviders", json!({"refreshModels": true, "reloadSecrets": true})));
    }
    let add = kit::Button::new("Add provider")
        .variant("ghost-muted")
        .size("icon-xs")
        .icon(&icons::PLUS)
        .on_press(super::add_provider::open)
        .build(t);
    let detail = match rows.iter().find(|r| Some(&r.id) == selected.as_ref()) {
        Some(r) => kit::scroll_area(
            "provider-detail",
            col().w_full().h_full().scroll(rune::ScrollSpec { stick_bottom: s.ui.settings.providers_ui.scene_bottom }).child(col().key(format!("provider-detail-{}", r.id)).w_full().py(16.0).gap(24.0).children(editor(s, cx, t, r))),
            t,
        ),
        None => col().w_full().padding(24.0).child(
            text(if s.ui.settings.provider.is_some() && !rows.is_empty() {
                "This provider instance is no longer available on this device."
            } else {
                "No providers configured."
            })
            .font(theme::TEXT_SM)
            .color(t.c.muted_foreground),
        ),
    };
    let card = card(card_height(cx), t)
        .child(list(s, t, &rows, selected.as_deref()))
        .child(el().w(1.0).h_full().fill(t.c.border.alpha_mul(0.6)))
        .child(col().grow(1.0).min_w(0.0).h_full().child(detail));
    let body = col().w_full().gap(12.0).children(usage::limited(s, t)).child(card);
    let add = (!usage::read_only(s) && policy::can_add(policy::of(s))).then_some(add);
    col()
        .w_full()
        .gap(32.0)
        .child(section(add, Some(row().mr(-8.0).gap(8.0).center_y().children(updates::action(s, t)).child(refresh.build(t))), body, t))
        .child(usage::section(s, t))
        .children(text_generators::section(s, t))
        .child(usage::advanced(s, cx, t))
}

/// Escape closes this page's open dialog, if any.
pub fn escape(s: &mut App) -> bool {
    s.ui.settings.providers_ui.confirm.take().is_some() || text_generators::escape(s) || codex::escape(s) || custom_models::escape(s) || usage::escape(s)
}

pub fn poll(s: &mut App) -> bool {
    usage::poll(s) | updates::poll(s) | poll_pending(s) | setup::poll(s) | codex::poll(s) | acp_sessions::poll(s) | text_generators::poll(s)
}

/// Subscriptions the selected instance's setup rows read.
pub fn wanted(s: &App) -> Vec<(String, Value)> {
    if !matches!(&s.route, crate::Route::Settings(p) if p == "providers") {
        return Vec::new();
    }
    let Some(id) = selected_id(s) else { return Vec::new() };
    let driver = driver_of(s, &id);
    let managed_codex = driver == "codex" && server_settings(s)["providerInstances"][id.as_str()]["config"]["setupMode"] == "managed";
    if (driver == "antigravity" || managed_codex) && crate::chat::composer::provider(s, &id).is_some() {
        return vec![("provider.install.subscribe".to_owned(), json!({"instanceId": id}))];
    }
    Vec::new()
}

/// The compact idle threads "Never" option on a server that can't store it.
pub fn idle_never_unavailable(s: &App) -> bool {
    usage::never_unavailable(s)
}

pub fn scene_usage(s: &mut App, open: &str) {
    usage::scene(s, open);
}

/// The remove and reset confirmations (`confirmProviderInstanceRemoval`).
pub fn confirm(s: &App, t: &T, layers: &mut Vec<El>) {
    usage::overlays(s, t, layers);
    text_generators::overlays(s, t, layers);
    codex::picker(s, t, layers);
    project_popover(s, t, layers);
    let Some((id, reset)) = s.ui.settings.providers_ui.confirm.clone() else { return };
    let driver = driver_of(s, &id);
    let instance = instance_of(s, &id, &driver);
    let name = display_name(&instance);
    let (title, verb) = if reset {
        (format!("Reset the {name} provider to its defaults?"), "Reset")
    } else {
        (format!("Remove the {name} provider instance?"), "Remove")
    };
    let turns_off = reset && resolve_enabled(&instance) && !resolve_enabled(&json!({"driver": driver}));
    let description = format!(
        "Its saved settings, including any custom binary path, will be removed.{}",
        if turns_off { " It will also be turned off." } else { "" }
    );
    let close = |s: &mut App| s.ui.settings.providers_ui.confirm = None;
    kit::Dialog::new("provider-confirm", title)
        .open(true)
        .alert()
        .description(description)
        .on_close(close)
        .child(
            row()
                .gap(8.0)
                .child(kit::Button::new("Cancel").variant("outline").on_press(close).build(t))
                .child(
                    kit::Button::new(verb)
                        .variant("destructive")
                        .on_press(move |s: &mut App| {
                            s.ui.settings.providers_ui.confirm = None;
                            remove_instance(s, &id, reset);
                        })
                        .build(t),
                ),
        )
        .build(t, layers);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_unchecked_antigravity_sign_in_reads_as_neutral() {
        let unchecked = json!({"driver": "antigravity", "installed": true, "status": "warning", "auth": {"status": "unknown", "type": "oauth-personal"}});
        let st = status(Some(&unchecked), true);
        assert_eq!((st.key, st.headline.as_str()), ("neutral", "Installed · Sign-in not checked"));
        let api_key = json!({"driver": "antigravity", "installed": true, "status": "warning", "auth": {"status": "unknown", "type": "api-key"}});
        assert_eq!(status(Some(&api_key), true).headline, "Needs attention", "only an OAuth sign-in goes unchecked");
    }
    #[test]
    fn config_edit_preserves_driver_environment_and_other_config_fields() {
        let settings = json!({"providerInstances":{"custom":{"driver":"codex","environment":[{"name":"FOO","value":"bar"}],"config":{"homePath":"/custom","future":true}}}});
        let patch = config_patch(&settings, "custom", "codex", "binaryPath", json!("/bin/codex"));
        assert_eq!(patch["providerInstances"]["custom"]["environment"], settings["providerInstances"]["custom"]["environment"]);
        assert_eq!(
            patch["providerInstances"]["custom"]["config"],
            json!({"homePath":"/custom","future":true,"binaryPath":"/bin/codex"})
        );
        // An emptied field is dropped rather than saved as "".
        let cleared = config_patch(&settings, "custom", "codex", "homePath", json!("  "));
        assert_eq!(cleared["providerInstances"]["custom"]["config"], json!({"future":true}));
        // The accent colour sits on the instance, and clearing it omits the key.
        let accent = config_patch(&settings, "custom", "codex", "accentColor", json!("#2563eb"));
        assert_eq!(accent["providerInstances"]["custom"]["accentColor"], "#2563eb");
        assert!(accent["providerInstances"]["custom"]["config"].get("accentColor").is_none());
        let settings = accent;
        let cleared = config_patch(&settings, "custom", "codex", "accentColor", json!(""));
        assert!(cleared["providerInstances"]["custom"].get("accentColor").is_none());
    }

    #[test]
    fn model_preference_patches_fold_into_the_optimistic_settings() {
        let mut settings = json!({"favorites": [{"provider": "opencode", "model": "a"}], "providerModelPreferences": null});
        let payload = json!({"patch": {
            "setModelFavorites": [{"provider": "opencode", "model": "a", "favorite": false}, {"provider": "opencode", "model": "b", "favorite": true}],
            "setModelsHidden": [{"provider": "opencode", "model": "c", "hidden": true}],
            "setProviderModelOrder": {"provider": "opencode", "modelOrder": ["b", "a"]}
        }});
        apply_extras(&mut settings, &payload);
        assert_eq!(settings["favorites"], json!([{"provider": "opencode", "model": "b"}]));
        assert_eq!(settings["providerModelPreferences"]["opencode"], json!({"hiddenModels": ["c"], "modelOrder": ["b", "a"]}));
        assert!(settings.get("setModelFavorites").is_none());
    }

    #[test]
    fn rows_follow_driver_order_with_unused_default_slots_left_out() {
        let instances = json!({
            "devReplay": {"driver": "acpRegistry"},
            "opencode": {"driver": "opencode", "enabled": true},
            "work": {"driver": "codex"},
            "legacy": {"driver": "retired"}
        });
        let ids = |target| build_rows(&instances, false, target).into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(None), ["codex", "work", "claudeAgent", "opencode", "devReplay", "legacy"]);
        // A disabled driver's default slot appears while it is the one being opened.
        assert_eq!(ids(Some("grok")), ["codex", "work", "claudeAgent", "grok", "opencode", "devReplay", "legacy"]);
    }

    #[test]
    fn a_new_variable_is_sent_as_a_sensitive_value_and_only_its_redaction_is_kept() {
        let mut settings = json!({"providerInstances": {"work": {"driver": "codex", "environment": [
            {"name": "OPENAI_BASE_URL", "value": "https://proxy.internal/v1", "sensitive": false}
        ]}}});
        let mut rows = settings["providerInstances"]["work"]["environment"].as_array().cloned().unwrap();
        rows.push(new_variable());
        // A blank row is a draft, and a valued row without a valid name holds back the save.
        assert_eq!(publish_environment(&rows).unwrap().len(), 1);
        assert!(edit_row(&mut rows[1], "value", "sk-live-123"));
        assert_eq!(publish_environment(&rows), None);
        assert!(edit_row(&mut rows[1], "name", " OPENAI_API_KEY "));

        let instance = environment_instance(&settings["providerInstances"]["work"], publish_environment(&rows).unwrap());
        let payload = upsert_payload("work", instance, json!({}));
        let sent = &payload["providerInstanceMutation"]["instance"]["environment"][1];
        // Sensitive is what makes the server move the value into its secret store.
        assert_eq!(sent["name"], "OPENAI_API_KEY");
        assert_eq!(sent["sensitive"], true);
        assert!(payload["patch"].as_object().unwrap().is_empty());

        apply_extras(&mut settings, &payload);
        assert!(!settings.to_string().contains("sk-live-123"));
        assert_eq!(
            settings["providerInstances"]["work"]["environment"][1],
            json!({"name": "OPENAI_API_KEY", "value": "", "sensitive": true, "valueRedacted": true})
        );
        assert_eq!(settings["providerInstances"]["work"]["environment"][0]["value"], "https://proxy.internal/v1");
    }

    #[test]
    fn a_picked_machine_that_is_gone_shows_device_unavailable() {
        let mut app = App::new();
        app.ui.settings.machine = Some("removed-machine".into());
        assert_eq!(unavailable_copy(&app).map(|c| c.0), Some("Device unavailable"));
        app.ui.settings.machine = Some(crate::env::LOCAL.into());
        assert_ne!(unavailable_copy(&app).map(|c| c.0), Some("Device unavailable"));
    }

    #[test]
    fn stored_secrets_and_references_are_kept_until_replaced() {
        let stored = json!({"name": "OPENAI_API_KEY", "value": "", "sensitive": true, "valueRedacted": true});
        let mut row = stored.clone();
        // An empty commit and a rename both leave the stored value alone.
        assert!(!edit_row(&mut row, "value", ""));
        assert!(!edit_row(&mut row, "name", "OTHER"));
        assert_eq!(publish_environment(&[row.clone()]).unwrap(), vec![stored]);
        assert!(edit_row(&mut row, "value", "sk-next"));
        assert_eq!(row["valueRedacted"], false);

        let reference = json!({"name": "TOKEN", "value": "", "sensitive": true,
            "secret": {"provider": "onepassword", "reference": "op://vault/item/field"}});
        assert_eq!(redact_environment(&json!([reference.clone()])), json!([reference.clone()]));
        let mut typed = reference.clone();
        assert!(edit_row(&mut typed, "value", "plain"));
        assert!(typed.get("secret").is_none());

        let opencode = json!({"driver": "opencode", "config": {"serverUrl": "http://127.0.0.1:4096", "serverPassword": "hunter2"}});
        let shown = redact_instance(&opencode);
        assert_eq!(shown["config"]["serverPassword"], SECRET_REDACTED);
        assert_eq!(shown["config"]["serverUrl"], "http://127.0.0.1:4096");
    }

    #[test]
    fn dedicated_fields_arguments_and_project_overrides_patch_like_web() {
        let env = [json!({"name": "OTHER", "value": "x", "sensitive": false}), json!({"name": "CURSOR_API_KEY", "value": "old", "sensitive": true})];
        assert_eq!(with_field_value(&env, "CURSOR_API_KEY", " new ")[1], json!({"name": "CURSOR_API_KEY", "value": "new", "sensitive": true}));
        assert_eq!(with_field_value(&env, "CURSOR_API_KEY", ""), [env[0].clone()], "clearing drops the variable");
        assert_eq!(with_field_value(&env[..1], "KIRO_API_KEY", "k").len(), 2);

        let local = json!({"driver": "acpRegistry", "config": {"source": "local", "commandPath": "dsh"}});
        assert_eq!(runtime_fields("acpRegistry", &local["config"]).iter().map(|f| f.0).collect::<Vec<_>>(), ["commandPath"]);
        let next = with_command_args(&local, vec!["--acp".into(), "two words".into()]);
        assert_eq!(command_args(&next), ["--acp", "two words"]);
        assert_eq!(next["config"]["commandPath"], "dsh");
        assert_eq!(registry_agent(&local), None, "a local command has no managed files");
        assert_eq!(registry_agent(&json!({"driver": "acpRegistry", "config": {"agentId": " devin "}})).as_deref(), Some("devin"));

        let settings = json!({"projectSettingsOverrides": {"p1": {"model": "m", "providerInstances": {"codex": {"enabled": false}}}}});
        let on = project_override_patch(&settings, "p1", "cursor", Some(true));
        assert_eq!(on["projectSettingsOverrides"]["p1"], json!({"model": "m", "providerInstances": {"codex": {"enabled": false}, "cursor": {"enabled": true}}}));
        let reset = project_override_patch(&settings, "p1", "codex", None);
        assert_eq!(reset["projectSettingsOverrides"]["p1"], json!({"model": "m", "providerInstances": {}}));
        assert_eq!(project_override_patch(&json!({}), "p2", "codex", None)["projectSettingsOverrides"]["p2"], Value::Null);
    }
}
