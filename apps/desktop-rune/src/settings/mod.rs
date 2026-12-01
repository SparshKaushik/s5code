pub(crate) mod about;
mod access;
pub(crate) use access::grants as session_grants;
pub(crate) use connections::env_machine_icon;
mod accent;
mod acp_icons;
pub(crate) mod add_provider;
mod provider_update;
pub(crate) mod auth;
mod auth_terminal;
pub mod codex_callback;
mod background;
mod balance;
pub mod client;
pub mod voice;
pub(crate) mod connection_diagnosis;
mod checkout_grouping;
pub(crate) mod connections;
pub(crate) mod controls;
pub(crate) use controls::valid_search_template;
mod restore;
pub(crate) mod thread_details;
mod devices;
pub(crate) use devices::natural_cmp;
mod devices_editor;
mod diff_scheme;
pub mod fonts;
pub(crate) mod connect;
pub(crate) mod connect_devices;
mod font_picker;
mod keybindings;
pub(crate) use keybindings::unshift;
pub(crate) mod machines;
pub(crate) mod models;
mod host_logos;
mod icon_index;
mod pages;
pub(crate) mod permissions;
mod qr;
pub(crate) mod telemetry;
pub(crate) mod project_icon;
pub(crate) mod projects;
pub(crate) mod providers;
pub(crate) mod scope;
pub mod search;
pub(crate) mod snapshots;
mod snooze;
pub(crate) mod source_control;
pub(crate) mod storage;
pub(crate) mod browser_profiles;
pub(crate) mod diagnostics;
mod resource_telemetry;
mod licenses;
mod secrets;
pub(crate) mod secret_check;
pub(crate) mod tasks;
pub(crate) mod themes;
mod vivid;
pub use themes::apply as apply_theme;
pub use snooze::sidebar_menu as snooze_menu;
pub use snooze::presets as snooze_presets;

use crate::theme::{self, AlphaMul, T};
use crate::{App, Appearance, Route, icons};
use rune::{Cx, El, TextEdit, col, el, icon, row, text};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub struct Ui {
    pub theme_edit_dark: bool,
    pub theme_import_open: bool,
    pub theme_import: TextEdit,
    /// Shown inside the import dialog, which covers the page's error banner.
    pub theme_import_error: Option<String>,
    /// The imported theme whose id a custom theme already has (web `conflicts`).
    pub theme_conflict: Option<Value>,
    pub theme_search: themes::Search,
    pub theme_editor: Option<Value>,
    /// The theme editor's open color picker.
    pub theme_picker: Option<themes::Picker>,
    pub theme_name: TextEdit,
    pub theme_colors: HashMap<String, TextEdit>,
    pub peer_url: TextEdit,
    pub peer_code: TextEdit,
    pub loaded_page: Option<String>,
    pub active_resources: Vec<(String, Value)>,
    /// The environment `active_resources` are watched on.
    pub resources_env: String,
    pub results: HashMap<String, Value>,
    pub form: HashMap<String, Value>,
    pub select_options: Vec<(Value, String)>,
    pub tasks: tasks::Ui,
    pub auth: auth::Ui,
    pub acp_icons: acp_icons::AcpIcons,
    pub auth_response: TextEdit,
    pub auth_fields: HashMap<String, TextEdit>,
    /// The archived thread whose right-click menu is open: id, title, and where.
    pub archive_menu: Option<(String, String, f32, f32)>,
    pub icon_picker: Option<project_icon::Draft>,
    pub accent: Option<accent::Draft>,
    pub provider_picker: bool,
    pub add_provider: add_provider::Wizard,
    /// The provider whose advisory popover is open, and which trigger (`row` or `header`) opened it.
    pub provider_advisory: Option<(String, &'static str)>,
    /// The sans and mono families last handed to Rune.
    pub fonts_applied: Option<(String, String)>,
    pub provider: Option<String>,
    pub project: Option<String>,
    /// The environment settings are scoped to (web's `machine` search param); None is all of them.
    pub machine: Option<String>,
    pub environment_scope_open: bool,
    pub scope_open: bool,
    /// The open scope menu's search, once it lists more than six choices.
    pub scope_search: TextEdit,
    /// Web's "Write custom instructions for all" draft, while the writing style is mixed.
    pub all_instructions: Option<TextEdit>,
    /// Groups expanded in the inheritance popover when environments resolve differently.
    pub inheritance_open: std::collections::HashSet<usize>,
    pub open_select: Option<String>,
    /// The installed-font menus' search and open state, by setting key.
    pub font_pickers: HashMap<String, crate::kit::ComboboxState>,
    /// Scenes only: a snapshot is one frame, before a reveal can scroll, so the page opens at its end.
    pub scene_bottom: bool,
    pub search: TextEdit,
    /// The highlighted search result (web's `activeResultIndex`).
    pub search_active: usize,
    /// A search result's title to scroll to once its page lays out (web's search target).
    pub reveal: Option<String>,
    /// The revealed setting's one-shot pulse: its title, when it started, and whether the ring
    /// shows this step.
    pub pulse: Option<(String, i64, bool)>,
    /// Open inheritance popover, by row key.
    pub inheritance: Option<String>,
    /// The settings row under the pointer, which reveals its inheritance marker.
    pub hover_row: Option<String>,
    pub edits: HashMap<String, TextEdit>,
    pub optimistic_settings: Option<Value>,
    pub pending: HashMap<u64, String>,
    project_metadata: HashMap<u64, projects::MetadataWrite>,
    pub error: Option<String>,
    /// Open `AdvancedSettings` folds by page; like web's per-fold state, leaving a page closes them.
    pub advanced: std::collections::HashSet<String>,
    pub keybindings: keybindings::Ui,
    pub keybinding_search: TextEdit,
    pub return_route: Option<Route>,
    pub models: models::Picker,
    pub snooze: snooze::Draft,
    pub voice: voice::Ui,
    pub profiles: browser_profiles::Ui,
    pub providers_ui: providers::Ui,
    pub source_control: source_control::Ui,
    pub connections: connections::Ui,
    pub connect: connect::Ui,
    pub connect_devices: connect_devices::Ui,
    pub snapshots: snapshots::Ui,
    pub maintenance: storage::Maintenance,
    pub devices: devices::Ui,
    pub session: permissions::Session,
    pub secrets: secrets::Ui,
    pub secret_check: secret_check::Ui,
    pub diagnostics: diagnostics::Ui,
    pub resource_telemetry: resource_telemetry::Ui,
    pub licenses: licenses::Ui,
    pub telemetry: telemetry::Ui,
    /// The custom theme whose removal is being confirmed.
    pub theme_remove: Option<String>,
    pub thread_details_open: bool,
    pub about: about::Ui,
    pub checkout_grouping_open: bool,
}

pub fn appearance(client: &client::ClientSettings) -> Appearance {
    match client.values.get("appearance").and_then(Value::as_str) {
        Some("light") => Appearance::Light,
        Some("dark") => Appearance::Dark,
        _ => Appearance::System,
    }
}

/// The environment Settings talks to for its scope; `env::follow` keeps it in focus there.
pub fn scoped_environment(s: &App) -> String {
    scope::environment(s)
}

pub fn server_settings(s: &App) -> &Value {
    s.ui.settings
        .optimistic_settings
        .as_ref()
        .or_else(|| s.state().config.as_ref()?.get("settings"))
        .unwrap_or(&Value::Null)
}
fn apply_patch(settings: &mut Value, patch: &Value) {
    if !settings.is_object() {
        *settings = json!({});
    }
    for (key, next) in patch.as_object().into_iter().flatten() {
        if matches!(
            key.as_str(),
            "providerInstances" | "projectSettingsOverrides" | "secretProviders" | "usageLimitSources" | "textGenerators"
        ) {
            if !settings[key].is_object() {
                settings[key] = json!({});
            }
            for (id, entry) in next.as_object().into_iter().flatten() {
                if entry.is_null() {
                    settings[key].as_object_mut().unwrap().remove(id);
                } else {
                    settings[key][id] = entry.clone();
                }
            }
        } else if key == "sourceControlHosts" {
            merge_host_settings(&mut settings[key], next);
        } else {
            settings[key] = next.clone();
        }
    }
}

/// `applyServerSettingsPatch` for `sourceControlHosts`: fields merge per host kind, and a
/// non-empty `tokens` map merges per lower-cased hostname.
fn merge_host_settings(saved: &mut Value, patch: &Value) {
    if !saved.is_object() {
        *saved = json!({});
    }
    for (kind, fields) in patch.as_object().into_iter().flatten() {
        let saved = &mut saved[kind];
        if !saved.is_object() {
            *saved = json!({});
        }
        for (field, next) in fields.as_object().into_iter().flatten() {
            match next.as_object().filter(|tokens| field == "tokens" && !tokens.is_empty()) {
                Some(tokens) => {
                    let previous = saved["tokens"].as_object().cloned().unwrap_or_default();
                    let mut merged = serde_json::Map::new();
                    for (host, token) in previous.iter().chain(tokens) {
                        merged.insert(host.trim().to_lowercase(), token.clone());
                    }
                    saved["tokens"] = Value::Object(merged);
                }
                None => saved[field.as_str()] = next.clone(),
            }
        }
    }
}

/// Web's "Auto-settle inactive threads" switch: on is a day count, off is `null` (never).
const AUTO_SETTLE_SWITCH: &str = "autoSettleInactive";
const AUTO_SETTLE_DAYS: &str = "sidebarAutoSettleAfterDays";

/// Rows for one field of an object setting, written as `parent.field`.
pub fn nested(key: &str) -> Option<(&'static str, &str)> {
    ["storageCleanup", "sourceControlWritingStyle", "agentFeedback"].into_iter().find_map(|parent| {
        key.strip_prefix(parent)
            .and_then(|rest| rest.strip_prefix('.'))
            .map(|field| (parent, field))
    })
}

/// An object setting with every field present, so a row can patch one field and send the
/// whole object (the optimistic copy is a shallow merge).
pub fn nested_object(s: &App, parent: &str) -> Value {
    complete_object(parent, value(s, parent))
}

pub(super) fn complete_object(parent: &str, stored: Value) -> Value {
    let mut object = scope::defaults()[parent].clone();
    if !object.is_object() {
        object = json!({});
    }
    match stored {
        Value::Object(stored) => {
            for (field, v) in stored {
                object[field.as_str()] = v;
            }
        }
        // The legacy writing style was one instructions string (`LegacySourceControlWritingStyle`).
        Value::String(instructions) => {
            object["mode"] = json!(if instructions.is_empty() { "repo_conventions" } else { "custom" });
            object["customInstructions"] = json!(instructions);
        }
        _ => {}
    }
    object
}

/// A project-scoped server setting as `resolveProjectSettings` reads it: the project's override,
/// else the environment's value, else the built-in default.
pub fn project_value(s: &App, project: &str, key: &str) -> Value {
    let settings = server_settings(s);
    settings["projectSettingsOverrides"][project].get(key).or_else(|| settings.get(key)).unwrap_or(&scope::defaults()[key]).clone()
}

/// `sidebarThreadSortOrder` (no settings row; older web builds wrote it): "created_at" picks a
/// project's latest thread by creation instead of recent activity.
pub fn threads_by_creation(s: &App) -> bool {
    value(s, "sidebarThreadSortOrder") == "created_at"
}

pub fn value(s: &App, key: &str) -> Value {
    if key == AUTO_SETTLE_SWITCH {
        return json!(!value(s, AUTO_SETTLE_DAYS).is_null());
    }
    if let Some(field) = key.strip_prefix("speechPostProcessingPrompt.") {
        return value(s, "speechPostProcessingPrompt")[field].clone();
    }
    if let Some((parent, field)) = nested(key) {
        return nested_object(s, parent)[field].clone();
    }
    if let Some(key) = key.strip_prefix("project::") {
        if let Some((id, field)) = key.split_once("::") {
            return projects::value(s, id, field);
        }
    }
    if key.starts_with("form.") {
        return s.ui.settings.form.get(key).cloned().unwrap_or(Value::Null);
    }
    if let Some(key) = key.strip_prefix("snooze::") {
        return snooze::value(s, key);
    }
    if let Some(axis) = key.strip_prefix("viewport::") {
        return value(s, "browserDefaultViewport")[axis].clone();
    }
    if let Some(key) = key.strip_prefix("profile::") {
        return browser_profiles::value(s, key);
    }
    if let Some(key) = key.strip_prefix("schost::") {
        return source_control::value(s, key);
    }
    if let Some(key) = key.strip_prefix("bg::") {
        return background::value(s, key);
    }
    if let Some(key) = key.strip_prefix("storage::") {
        return storage::value(s, key);
    }
    if let Some(key) = key.strip_prefix("provider::") {
        if let Some((id, field)) = key.split_once("::") {
            return providers::field_value(s, id, field);
        }
    }
    if scope::project_key(key) {
        if let Some(project) = &s.ui.settings.project {
            if let Some(v) = server_settings(s)["projectSettingsOverrides"][project].get(key) {
                return v.clone();
            }
        }
    }
    s.client_settings
        .values
        .get(key)
        .cloned()
        .or_else(|| server_settings(s).get(key).cloned())
        .unwrap_or(Value::Null)
}

pub fn update(s: &mut App, key: &str, value: Value) {
    if key == "speechAcceleration" || key == "speechModelUnloadTimeout" {
        return voice::update_model_setting(s, key, value);
    }
    if key == AUTO_SETTLE_SWITCH {
        let days = scope::defaults()[AUTO_SETTLE_DAYS].clone();
        return update(s, AUTO_SETTLE_DAYS, if value == true { days } else { Value::Null });
    }
    if let Some(field) = key.strip_prefix("speechPostProcessingPrompt.") {
        let mut prompt = self::value(s, "speechPostProcessingPrompt");
        prompt[field] = value;
        return update(s, "speechPostProcessingPrompt", prompt);
    }
    if let Some((parent, field)) = nested(key) {
        // Other environments get the field alone and merge it into their own object.
        let fan = json!({field: value.clone()});
        let mut object = nested_object(s, parent);
        object[field] = value;
        return write_server(s, parent, object, fan);
    }
    if let Some(key) = key.strip_prefix("project::") {
        if let Some((id, field)) = key.split_once("::") {
            projects::update(s, id, field, value);
            return;
        }
    }
    if key.starts_with("form.") {
        s.ui.settings.form.insert(key.into(), value);
        return;
    }
    if let Some(key) = key.strip_prefix("snooze::") {
        snooze::set(s, key, value);
        return;
    }
    if let Some(axis) = key.strip_prefix("viewport::") {
        if let Some(next) = browser_profiles::resize(&self::value(s, "browserDefaultViewport"), axis, &value) {
            update(s, "browserDefaultViewport", next);
        }
        return;
    }
    if let Some(key) = key.strip_prefix("profile::") {
        browser_profiles::rename(s, key, value);
        return;
    }
    if let Some(key) = key.strip_prefix("schost::") {
        source_control::update(s, key, value);
        return;
    }
    if let Some(key) = key.strip_prefix("bg::") {
        background::set(s, key, value);
        return;
    }
    if let Some(key) = key.strip_prefix("storage::") {
        storage::set(s, key, value);
        return;
    }
    if let Some(key) = key.strip_prefix("provider::") {
        if let Some((id, field)) = key.split_once("::") {
            providers::update(s, id, field, value);
            return;
        }
    }
    if s.client_settings.values.contains_key(key) || key == "appearance" {
        s.client_settings.values.insert(key.into(), value);
        if key == "appearance" {
            s.appearance = appearance(&s.client_settings);
        }
        if matches!(s.src, crate::data::Source::Live(_)) {
            s.client_settings.save();
        }
    } else {
        write_server(s, key, value.clone(), value);
    }
}

/// Saves a server setting for the scope: a project override, or the environment's value, which
/// "All environments" also sends to the other connected environments as `fan`.
pub(super) fn write_server(s: &mut App, key: &str, value: Value, fan: Value) {
    if let Some(project) = s.ui.settings.project.as_ref().filter(|_| scope::project_key(key)) {
        let patch = scope::override_patch(server_settings(s), project, key, Some(value));
        return request(s, "server.updateSettings", json!({"patch":patch}));
    }
    request(s, "server.updateSettings", json!({"patch": {key: value}}));
    if s.ui.settings.project.is_none() {
        scope::fan_out(s, move |_| json!({key: fan.clone()}));
    }
}

/// A `results` entry's field holding why its request failed, for sections that show it.
pub(super) const LOAD_ERROR: &str = "_loadError";

pub fn request(s: &mut App, method: &str, payload: Value) {
    request_id(s, method, payload);
}

/// `request`, returning the reply id when an environment took it.
pub fn request_id(s: &mut App, method: &str, payload: Value) -> Option<u64> {
    if method == "server.updateSettings" && matches!(s.src, crate::data::Source::Live(_)) {
        let mut current = server_settings(s).clone();
        apply_patch(&mut current, &payload["patch"]);
        providers::apply_extras(&mut current, &payload);
        s.ui.settings.optimistic_settings = Some(current);
    }
    let project = payload["projectId"].as_str().unwrap_or_default().to_owned();
    if let Some(net) = crate::env::net_for(s, &project) {
        let id = net.request(method, payload);
        s.ui.settings.pending.insert(id, method.into());
        return Some(id);
    }
    None
}

/// Web's toast for a failed write whose handler names the action instead of "Setting not saved":
/// the title and the description when the error carries no message.
fn failure_toast(method: &str, provider_upsert: bool) -> Option<(&'static str, &'static str)> {
    match method {
        "server.updateSettings" if provider_upsert => Some(("Could not update provider instance", "The settings update failed.")),
        "server.upsertKeybinding" => Some(("Unable to save keybinding", "The keybinding was not saved.")),
        "server.removeKeybinding" => Some(("Unable to remove keybinding", "The keybinding was not removed.")),
        _ => None,
    }
}

pub fn http(s: &mut App, method: &str, path: &str, payload: Value) {
    if let Some(net) = s.src.net() {
        let id = net.http_request(method, path, payload);
        s.ui.settings.pending.insert(id, path.into());
    }
}

/// What a settings field shows for a stored value: strings as-is, `null` empty, numbers as JSON.
pub fn input_text(current: &Value) -> String {
    match current {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The value a field's text commits, matching the contracts schema for `key`; `None` keeps the
/// stored value (e.g. an out-of-range day count, like web's `AutoSettleDaysInput`).
pub fn input_text_for(key: &str, current: &Value) -> String {
    if matches!(key, "speechCustomWords" | "speechProjectCustomWords") {
        voice::dictionary_text(current)
    } else {
        input_text(current)
    }
}

pub fn parse_input(key: &str, current: &Value, text: &str) -> Option<Value> {
    if key == "sidebarAutoSettleAfterDays" {
        return text
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|days| (1..=90).contains(days))
            .map(Value::from);
    }
    if matches!(key, "speechCustomWords" | "speechProjectCustomWords") {
        return voice::parse_dictionary(text);
    }
    if key == "speechLanguage" {
        let language = text.trim();
        return if language.is_empty() { Some(json!("auto")) } else if (2..=16).contains(&language.len()) { Some(json!(language)) } else { None };
    }
    if (key == "speechCorrectionWord" && text.chars().count() > 50)
        || (key == "speechPostProcessingPrompt.customInstructions" && text.chars().count() > 10_000)
    {
        return None;
    }
    if key == "workflowSkippedRunsKept" {
        return text.trim().parse::<u64>().ok().filter(|kept| *kept <= 10_000).map(Value::from);
    }
    if current.is_number() {
        return serde_json::from_str(text.trim()).ok().filter(Value::is_number);
    }
    // Every text setting is a `TrimmedString`.
    Some(json!(text.trim()))
}

/// Commits one field's text if the user changed it. The runtime reaches every field's `on_edit`
/// (focus sync), so an edit entry alone doesn't mean anything was typed.
pub fn commit_text(s: &mut App, key: &str, text: &str) -> bool {
    let current = value(s, key);
    if text == input_text_for(key, &current) {
        return false;
    }
    match parse_input(key, &current, text).filter(|next| *next != current) {
        Some(next) => {
            update(s, key, next);
            true
        }
        None => false,
    }
}

pub fn commit_edits(s: &mut App, all: bool) -> bool {
    let keys: Vec<_> =
        s.ui.settings
            .edits
            .iter()
            .filter(|(_, edit)| all || !edit.focused)
            .map(|(key, _)| key.clone())
            .collect();
    let mut changed = false;
    for key in keys {
        let edit = s.ui.settings.edits.remove(&key).unwrap();
        changed |= commit_text(s, &key, &edit.text);
    }
    changed
}

/// The readable message inside an Effect-RPC failure cause: a typed error's `message` (or, for
/// `ServerSettingsError`, the sentence its `message` getter builds), never the raw cause JSON.
fn failure_detail(cause: &Value) -> Option<String> {
    let reasons = cause.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(cause));
    reasons.iter().find_map(|reason| {
        let error = if reason["_tag"] == "Fail" { &reason["error"] } else { reason };
        if let Some(text) = error.as_str().filter(|t| !t.is_empty()) {
            return (reason["_tag"] == "Fail").then(|| text.to_owned());
        }
        if let Some(message) = error["message"].as_str().or(error["detail"].as_str()).filter(|m| !m.is_empty()) {
            return Some(message.to_owned());
        }
        (error["_tag"] == "ServerSettingsError").then(|| {
            let field = |k: &str| error[k].as_str().map(str::to_owned);
            match error["operation"].as_str() {
                Some("write-managed-setting") => format!(
                    "{} is managed by {} and cannot be changed.",
                    field("managedSetting").unwrap_or("This setting".into()),
                    field("managedBy").unwrap_or("your organization".into())
                ),
                operation => format!(
                    "Server settings {} failed{}{} at {}.",
                    operation.unwrap_or("update"),
                    field("providerInstanceId").map(|p| format!(" for provider {p}")).unwrap_or_default(),
                    field("environmentVariable").map(|v| format!(" and environment variable {v}")).unwrap_or_default(),
                    field("settingsPath").unwrap_or_default()
                ),
            }
        })
    })
}

/// Web's wording: settings saves toast "Setting not saved" / "Could not save on <env>: …".
pub fn failure_message(method: &str, environment: &str, cause: &Value) -> String {
    if method == "server.updateSettings" {
        let detail = failure_detail(cause)
            .unwrap_or_else(|| "The save failed. Try reconnecting and saving again.".into());
        return format!("Setting not saved. Could not save on {environment}: {detail}");
    }
    // Web `ProviderAuthenticationSection`'s `run`.
    let fallback = if method == "provider.auth.respond" {
        "The provider sign-in terminal is no longer available."
    } else if method.starts_with("provider.auth.") { "Provider sign-in failed. Try again." } else { "The request failed. Try reconnecting and trying again." };
    failure_detail(cause).unwrap_or_else(|| fallback.into())
}

pub fn resource<'a>(s: &'a App, method: &str, payload: Value) -> Option<&'a Value> {
    match &s.src {
        crate::data::Source::Live(net) => net.resource(method, payload),
        _ => None,
    }
}

pub fn poll(s: &mut App) -> bool {
    let page = if let Route::Settings(page) = &s.route {
        Some(page.clone())
    } else {
        None
    };
    if page != s.ui.settings.loaded_page {
        if page.as_deref() == Some("connections") {
            request(s, "peerLinks.list", json!({}));
        }
        if page.as_deref() == Some("archived") {
            projects::request_archives(s);
        }
        if page.as_deref() == Some("source-control") {
            source_control::scan(s);
        }
        if page.as_deref() == Some("access") {
            connect::reset(s);
        }
        if page.is_some() {
            permissions::load(s);
        }
        // Web loads the notices on each visit, so a failure never sticks.
        if s.ui.settings.loaded_page.as_deref() == Some(licenses::PATH) {
            s.ui.settings.licenses = Default::default();
        }
        s.ui.settings.loaded_page = page;
        s.ui.settings.error = None;
        s.ui.settings.advanced.clear();
        if let (Some(page), Some(title)) = (&s.ui.settings.loaded_page, &s.ui.settings.reveal) {
            s.ui.settings.advanced.extend(pages::fold_of(page, title));
        }
        accent::close(s);
        s.ui.settings.icon_picker = None;
    }
    let mut wanted = Vec::new();
    if let Route::Settings(path) = &s.route {
        match path.as_str() {
            "access" => wanted.push(("subscribeAuthAccess".to_owned(), json!({}))),
            "devices" => wanted.push(("subscribeDeviceState".to_owned(), json!({}))),
            "maintenance" | "storage" => wanted.extend(storage::report_resource(s)),

            _ => {}
        }
    }
    if matches!(&s.route,Route::Settings(p) if p=="providers") {
        // A subscription opened before the server knows the instance fails for good.
        if let Some(id) = providers::selected_id(s).filter(|id| crate::chat::composer::provider(s, id).is_some()) {
            wanted.push((
                "provider.auth.subscribe".to_owned(),
                json!({"instanceId":id}),
            ));
        }
    }
    wanted.extend(resource_telemetry::wanted(s));
    if let Some(resource) = crate::panel::device_wanted(s)
        && !wanted.contains(&resource)
    {
        wanted.push(resource);
    }
    for resource in add_provider::wanted(s) {
        if !wanted.contains(&resource) {
            wanted.push(resource);
        }
    }
    // Subscriptions live on one environment's connection: a switch drops them there, so the
    // diff below opens every wanted one on the newly focused environment.
    if s.ui.settings.resources_env != s.ui.env.active {
        let old = std::mem::replace(&mut s.ui.settings.resources_env, s.ui.env.active.clone());
        let stale = std::mem::take(&mut s.ui.settings.active_resources);
        if let Some(net) = crate::env::net_of(s, &old) {
            for (method, payload) in stale {
                net.unwatch_resource(&method, payload);
            }
        }
    }
    if wanted != s.ui.settings.active_resources {
        if let Some(net) = s.src.net() {
            for (method, payload) in &s.ui.settings.active_resources {
                if !wanted.contains(&(method.clone(), payload.clone())) {
                    net.unwatch_resource(method, payload.clone());
                }
            }
            for (method, payload) in &wanted {
                net.watch_resource(method, payload.clone());
            }
        }
        s.ui.settings.active_resources = wanted;
    }
    let ids: Vec<_> = s.ui.settings.pending.keys().copied().collect();
    if matches!(&s.route, Route::Settings(p) if p == "secrets") && !secrets::enabled(s) && secrets::all_reported(s) && matches!(s.src, crate::data::Source::Live(_)) {
        s.navigate(Route::Settings("general".into()));
    }
    let diagnostics = matches!(&s.route, Route::Settings(p) if p == "diagnostics") && (diagnostics::tick(s) | resource_telemetry::tick(s));
    let mut changed = diagnostics | commit_edits(s, false) | licenses::poll(s) | add_provider::poll(s) | acp_icons::poll(s) | auth_terminal::poll(s) | source_control::poll(s) | storage::poll(s) | connections::poll(s) | devices::poll(s) | permissions::poll(s) | telemetry::poll(s) | providers::poll(s) | about::poll(s) | tasks::poll(s) | themes::poll(s) | snapshots::poll(s) | connect::poll(s) | secret_check::poll(s) | voice::poll(s);
    for id in ids {
        if let Some(reply) = s.src.net().and_then(|n| n.take_reply(id)) {
            let method = s.ui.settings.pending.remove(&id).unwrap();
            let provider_upsert = s.ui.settings.providers_ui.upserts.remove(&id);
            if browser_profiles::answered(s, id, reply.is_ok())
                || keybindings::answered(s, id, &method, &reply)
                || projects::metadata_answered(s, id, &reply)
            {
                changed = true;
                continue;
            }
            let toast = reply.as_ref().err().and(failure_toast(&method, provider_upsert));
            match reply {
                Ok(result) => {
                    if method == "server.updateSettings" {
                        s.ui.settings.error = None;
                    }
                    if matches!(method.as_str(), "server.upsertKeybinding" | "server.removeKeybinding") {
                        keybindings::saved(s, method == "server.upsertKeybinding");
                    }
                    if matches!(method.as_str(), "peerLinks.link" | "peerLinks.unlink") {
                        request(s, "peerLinks.list", json!({}));
                    }
                    if method == "server.updateSettings" && std::mem::take(&mut s.ui.settings.source_control.rescan) {
                        source_control::scan(s);
                    }
                    if projects::failure_title(&method).is_some() {
                        projects::request_archives(s);
                    }
                    if let Some(thread) = projects::deleted_thread(&method) {
                        crate::panel::forget_thread(s, thread);
                    }
                    projects::archive_fetched(s, &method, &result);
                    s.ui.settings.results.insert(method, result);
                }
                Err(error) if projects::failure_title(&method).is_some() => {
                    let detail = crate::shell::palette::error_message(&error, "An error occurred.");
                    crate::shell::palette::toast_error_brief(s, projects::failure_title(&method).unwrap_or_default(), Some(&detail));
                }
                Err(error) if toast.is_some() => {
                    let (title, fallback) = toast.unwrap_or_default();
                    if method.ends_with("Keybinding") {
                        keybindings::failed(s);
                    }
                    let detail = failure_detail(&error).unwrap_or_else(|| fallback.to_owned());
                    crate::shell::palette::toast_error(s, title, Some(&detail));
                }
                Err(error) => {
                    let environment = s
                        .state()
                        .config
                        .as_ref()
                        .and_then(|c| c["environment"]["label"].as_str())
                        .unwrap_or("this environment")
                        .to_owned();
                    let message = failure_message(&method, &environment, &error);
                    // Linked environments show their own failures, as web's section does.
                    if method == "peerLinks.list" || method == source_control::DISCOVERY || method.starts_with(projects::ARCHIVED_SNAPSHOT) {
                        let mut failed = json!({});
                        failed[LOAD_ERROR] = json!(message);
                        s.ui.settings.results.insert(method, failed);
                        changed = true;
                        continue;
                    }
                    if method == "peerLinks.unlink" {
                        crate::shell::palette::toast_error_brief(s, "Could not forget the link", Some(&message));
                        changed = true;
                        continue;
                    }
                    // Web's access handlers toast these as well as showing the error.
                    let revoke = match method.as_str() {
                        access::REVOKE_LINK => Some("Could not revoke pairing link"),
                        access::REVOKE_CLIENT => Some("Could not revoke client access"),
                        _ => None,
                    };
                    if let Some(title) = revoke {
                        crate::shell::palette::toast_error_brief(s, title, Some(&message));
                    }
                    match message.strip_prefix("Setting not saved. ") {
                        Some(detail) => crate::shell::palette::toast_error(s, "Setting not saved", Some(detail)),
                        None => s.ui.settings.error = Some(message),
                    }
                }
            }
            changed = true;
        }
    }
    // Fixtures never confirm a write, so a staged copy stays.
    if matches!(s.src, crate::data::Source::Live(_))
        && !s.ui.settings.pending.values().any(|method| method == "server.updateSettings")
        && s.ui.settings.optimistic_settings.take().is_some()
    {
        changed = true;
    }
    changed
}

pub const NAV: &[(&str, &[(&str, &str)])] = &[
    (
        "",
        &[
            ("general", "General"),
            ("appearance", "Appearance"),
            ("chat", "Chat"),
            ("diffs", "Diffs & pull requests"),
            ("keybindings", "Keybindings"),
            ("snap-shot", "SnapShots"),
            ("voice", "Voice"),
        ],
    ),
    (
        "Agents",
        &[
            ("providers", "Providers"),
            ("threads", "Threads"),
            ("browser", "Browser"),
            ("devices", "Devices"),
            ("scheduled-tasks", "Scheduled tasks"),
        ],
    ),
    (
        "Code",
        &[
            ("projects", "Projects"),
            ("source-control", "Source control"),
            ("worktrees", "Worktrees"),
        ],
    ),
    (
        "Connections",
        &[
            ("connections", "Environments"),
            ("access", "Sharing & access"),
            ("secrets", "Secrets"),
        ],
    ),
    (
        "",
        &[
            ("maintenance", "Maintenance"),
            ("labs", "Labs"),
            ("about", "About"),
            ("archived", "Archive"),
        ],
    ),
];

/// Pages without a nav entry, titled in the breadcrumb, and the nav entry that links to them
/// (web `SETTINGS_DETAIL_PAGE_PARENTS`).
const DETAIL: &[(&str, &str, &str)] = &[
    ("diagnostics", "Diagnostics", "maintenance"),
    (licenses::PATH, "Open source licenses", "about"),
];

pub fn label(path: &str) -> &str {
    NAV.iter()
        .flat_map(|(_, items)| items.iter())
        .find(|(p, _)| *p == path)
        .map(|(_, l)| *l)
        .or_else(|| DETAIL.iter().find(|(p, ..)| *p == path).map(|(_, l, _)| *l))
        .unwrap_or(path)
}

/// The nav entry a page highlights: itself, or the page that links to a detail page.
/// Web `SidebarFooter`'s `T3ConnectSidebarSignIn`, or its avatar once signed in, which opens the
/// account (Rune keeps it under Connections rather than Clerk's profile modal).
fn connect_footer(s: &App, t: &T) -> Option<El> {
    crate::cloud::config()?;
    let footer = col().w_full().padding(8.0);
    let Some(identity) = &s.ui.cloud.identity else {
        return Some(
            footer.child(
                row()
                    .key("settings-connect-sign-in")
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(8.0)
                    .hover(t.c.sidebar_row_hover)
                    .focusable(true)
                    .role("button")
                    .label("Sign in to T3 Connect")
                    .cursor(rune::Cursor::Pointer)
                    .on_press(|s: &mut App| s.ui.settings.connect.prompt = true)
                    .child(icon(&icons::LOG_IN, 16.0).color(t.sb.sidebar_icon_color))
                    .child(text("Sign in to T3 Connect").font(theme::TEXT_SM).color(t.c.foreground)),
            ),
        );
    };
    let name = [identity.name.as_str(), identity.email.as_str()].into_iter().find(|v| !v.is_empty()).unwrap_or("T3 Connect account").to_owned();
    let initial = name.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    Some(
        footer.child(
            row()
                .key("settings-connect-account")
                .padding(4.0)
                .mb(4.0)
                .radius(8.0)
                .hover(t.c.sidebar_row_hover)
                .focusable(true)
                .role("button")
                .label(format!("T3 Connect account: {name}"))
                .cursor(rune::Cursor::Pointer)
                .on_press(|s: &mut App| s.navigate(Route::Settings("connections".into())))
                .child(
                    el().size(28.0, 28.0)
                        .center()
                        .radius(14.0)
                        .fill(t.c.primary)
                        .child(text(initial).font(theme::XS_MEDIUM).color(t.c.primary_foreground)),
                ),
        ),
    )
}

fn nav_parent(path: &str) -> &str {
    DETAIL.iter().find(|(p, ..)| *p == path).map(|(.., parent)| *parent).unwrap_or(path)
}

/// Whether this client has the page: a nav entry (Secrets behind its flag) or a detail page.
/// The page a settings path shows, following web's legacy redirects (`_chat.settings.beta` etc.).
pub fn canonical(path: &str) -> &str {
    match path {
        "" => "general",
        "beta" => "labs",
        "integrations" => "browser",
        "storage" => "maintenance",
        p => p,
    }
}

pub fn has_page(path: &str) -> bool {
    let path = canonical(path);
    NAV.iter().any(|(_, items)| items.iter().any(|(p, _)| *p == path)) || DETAIL.iter().any(|(p, ..)| *p == path)
}

/// A page this client has that the connected environments offer now.
pub fn offered(s: &App, path: &str) -> bool {
    has_page(path) && (canonical(path) != "secrets" || secrets::enabled(s))
}

static SNAP_SHOT_ICON: rune::Icon = rune::Icon {
    name: "snap-shot",
    view: 24.0,
    body: r#"<path d="M8 3H6a3 3 0 0 0-3 3v2M16 3h2a3 3 0 0 1 3 3v2M21 16v2a3 3 0 0 1-3 3h-2M8 21H6a3 3 0 0 1-3-3v-2" stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"/><rect width="10" height="8" x="7" y="8" rx="2" stroke="currentColor" stroke-width="2" fill="none"/><circle cx="12" cy="12" r="1.5" stroke="currentColor" stroke-width="2" fill="none"/>"#,
};

fn nav_icon(path: &str) -> &'static rune::Icon {
    match path {
        "snap-shot" => &SNAP_SHOT_ICON,
        "voice" => &crate::speech::MIC,
        "archived" => &icons::ARCHIVE,
        "appearance" => &icons::PALETTE,
        "keybindings" => &icons::KEYBOARD,
        "browser" => &icons::GLOBE,
        "providers" => &icons::BOT,
        "chat" => &icons::MESSAGE_SQUARE_TEXT,
        "diffs" => &icons::FILE_DIFF,
        "projects" => &icons::PANELS_TOP_LEFT,
        "worktrees" => &icons::FOLDER_TREE,
        "threads" => &icons::MESSAGES_SQUARE,
        "devices" => &icons::SMARTPHONE,
        "source-control" => &icons::GIT_BRANCH,
        "access" => &icons::SHIELD_CHECK,
        "maintenance" => &icons::WRENCH,
        "labs" => &icons::FLASK_CONICAL,
        "about" => &icons::INFO,
        "secrets" => &icons::KEY_ROUND,
        "scheduled-tasks" => &icons::CALENDAR_CLOCK,
        "connections" => &icons::SERVER,
        _ => &icons::SETTINGS_2,
    }
}

/// Web's search results in place of the page list: icon, title, and the page it lives on.
fn search_results(s: &App, t: &T, query: &str) -> El {
    let results = search::search(s, query);
    if results.is_empty() {
        return el()
            .w_full()
            .py(24.0)
            .center()
            .role("status")
            .child(text("No settings found").font(theme::TEXT_XS).color(t.sb.muted_foreground));
    }
    let active = s.ui.settings.search_active.min(results.len() - 1);
    let mut list = col().gap(4.0).w_full().role("listbox").label("Settings search results");
    for (index, item) in results.into_iter().enumerate() {
        let target = item.to.clone();
        let title = item.title.clone();
        list = list.child(
            row()
                .key(format!("settings-result-{index}"))
                .w_full()
                .min_h(40.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .items_start()
                .radius(8.0)
                .fill(if index == active { t.c.sidebar_row_selected } else { t.c.sidebar })
                .hover(t.c.sidebar_row_hover)
                .role("option")
                .label(item.title.clone())
                .on_hover(move |s: &mut App| s.ui.settings.search_active = index)
                .on_press(move |s: &mut App| open_result(s, &target, &title))
                .child(rune::icon(nav_icon(&item.to), 16.0).color(t.sb.sidebar_icon_color).mt(2.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(item.title.clone()).font(theme::SM_MEDIUM).color(t.sb.foreground).truncate())
                        .child(
                            text(label(&item.to).to_owned())
                                .font(theme::TEXT_2XS)
                                .color(t.sb.muted_foreground.alpha_mul(0.75))
                                .truncate(),
                        ),
                ),
        );
    }
    list
}

fn open_result(s: &mut App, page: &str, title: &str) {
    commit_edits(s, true);
    s.ui.settings.search.clear();
    s.ui.settings.search_active = 0;
    s.ui.settings.open_select = None;
    open_setting(s, page, title);
}

/// Opens `page` scrolled to the setting titled `title`, as a settings search target does.
pub fn open_setting(s: &mut App, page: &str, title: &str) {
    if page == "keybindings" {
        s.ui.settings.keybinding_search.clear();
    }
    // Web keeps the `code-font` anchor on the simple Monospace row; only Prompt and Terminal
    // font need the separate rows (`revealSettingsSearchTarget`).
    let separate = value(s, "typographyAdvanced") == true;
    let reveal = if title == "Code font" && !separate { "Monospace font" } else { search::reveal(page, title) };
    // Web's `AdvancedSettings` opens on a target inside it and stays open.
    s.ui.settings.advanced.extend(pages::fold_of(page, reveal));
    s.ui.settings.reveal = Some(reveal.to_owned());
    if matches!(title, "Prompt font" | "Terminal font") {
        update(s, "typographyAdvanced", json!(true));
    }
    s.navigate(Route::Settings(page.to_owned()));
}

/// The key on a setting's title text, so a search result can scroll to it.
pub(super) fn focus_key(title: &str) -> String {
    format!("setting-control-{}", search::normalize(title))
}

pub fn title_key(title: &str) -> String {
    format!("setting-title-{}", search::normalize(title))
}

/// Web's `settings-search-target-pulse`: two 650 ms in-out cycles, as four on/off steps.
const PULSE_STEP_MS: i64 = 325;

/// Whether the ring shows `elapsed` ms into the pulse, `None` once it's over.
fn pulse_phase(elapsed: i64) -> Option<bool> {
    let step = elapsed.max(0) / PULSE_STEP_MS;
    (step < 4).then_some(step % 2 == 0)
}

/// Steps the revealed setting's pulse, then lets it idle.
pub fn pulse_tick(s: &mut App, tx: &mut rune::Tx) -> bool {
    let Some((_, started, on)) = &mut s.ui.settings.pulse else {
        return false;
    };
    let elapsed = crate::data::now_ms() - *started;
    let Some(next) = pulse_phase(elapsed) else {
        s.ui.settings.pulse = None;
        return true;
    };
    tx.wake_after(std::time::Duration::from_millis((PULSE_STEP_MS - elapsed.max(0) % PULSE_STEP_MS) as u64));
    std::mem::replace(on, next) != next
}

/// Rings `row` while it's the pulsing search target titled `title`.
pub fn pulsed(s: &App, t: &T, title: &str, row: El) -> El {
    match &s.ui.settings.pulse {
        Some((target, _, on)) if search::normalize(target) == search::normalize(title) => {
            row.radius(12.0).outline(2.0, -2.0, t.c.primary.alpha_mul(if *on { 0.7 } else { 0.0 }))
        }
        _ => row,
    }
}

/// Web's `SettingsScopeBoundary`: a server page scoped to one environment that isn't connected.
fn reconnect_notice(s: &App, path: &str) -> Option<String> {
    if scope::device_only(path) || path == "projects" || s.ui.settings.machine.is_none() {
        return None;
    }
    if matches!(s.state().conn, s5_net::Conn::Open) {
        return None;
    }
    let label = s.state().config.as_ref().and_then(|c| c["environment"]["label"].as_str()).unwrap_or("this environment");
    Some(format!("Reconnect {label} to change its settings."))
}

/// Arrow keys move through the results and Enter opens the active one, as web's combobox does.
fn search_key(s: &mut App, e: &rune::KeyEvent) -> bool {
    if !s.ui.settings.search.focused {
        return false;
    }
    let results = search::search(s, &s.ui.settings.search.text);
    if results.is_empty() {
        return false;
    }
    let last = results.len() - 1;
    let active = s.ui.settings.search_active.min(last);
    match e.key {
        rune::Key::Down => s.ui.settings.search_active = if active == last { 0 } else { active + 1 },
        rune::Key::Up => s.ui.settings.search_active = if active == 0 { last } else { active - 1 },
        rune::Key::Enter => {
            let (page, title) = (results[active].to.clone(), results[active].title.clone());
            open_result(s, &page, &title);
        }
        _ => return false,
    }
    true
}

pub fn view(s: &App, cx: &mut Cx<App>, t: &T) -> El {
    let Route::Settings(path) = &s.route else {
        return el();
    };
    let path = canonical(path);
    // The search stays put while the page list under it scrolls.
    let mut nav = col().w_full().px(8.0).pb(8.0).gap(16.0);
    let search = rune::text_input(&s.ui.settings.search, theme::SM_MEDIUM.lh(21.0))
        .key("settings-search")
        .label("Search settings")
        .single_line()
        .placeholder("Search", t.sb.muted_foreground)
        .grow(1.0)
        .min_w(0.0)
        .h(21.0)
        .px(0.0)
        .radius(6.0)
        .fill(t.c.sidebar)
        .color(t.sb.muted_foreground)
        .caret(t.sb.foreground, t.c.primary.alpha_mul(0.3))
        .on_edit(|s: &mut App| {
            s.ui.settings.search_active = 0;
            &mut s.ui.settings.search
        })
        .on_input_key(|s: &mut App, e, _| clear_search_on_escape(&mut s.ui.settings.search, e) || search_key(s, e));
    let search_row = row()
            .h(32.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .child(icon(&icons::SEARCH, 16.0).color(t.sb.muted_foreground))
            .child(search)
            .child(if search::normalize(&s.ui.settings.search.text).is_empty() {
                el().size(20.0, 20.0)
                    .center()
                    .radius(4.0)
                    .fill(t.c.foreground.alpha_mul(0.07))
                    .child(
                        text("/")
                            .font(theme::XS_MEDIUM)
                            .color(t.sb.muted_foreground),
                    )
            } else {
                crate::kit::Button::new("Clear settings search")
                    .variant("ghost-muted")
                    .size("icon-micro")
                    .icon(&icons::X)
                    .build(t)
                    .on_press(|s: &mut App| {
                        let search = &mut s.ui.settings.search;
                        search.clear();
                        search.focused = true;
                        s.ui.settings.search_active = 0;
                    })
            });
    let query = s.ui.settings.search.text.clone();
    if !search::normalize(&query).is_empty() {
        nav = nav.child(search_results(s, t, &query));
    }
    // Web's sections are one `tree`: Up, Down, Home and End move focus without opening one.
    let mut tree = col().w_full().gap(16.0).role("tree").label("Settings sections").focus_group();
    for (heading, items) in NAV.iter().filter(|_| search::normalize(&query).is_empty()) {
        let mut group = col().gap(4.0).w_full().role("group").label(*heading);
        if !heading.is_empty() {
            group = group.child(
                text(*heading)
                    .font(theme::XS_MEDIUM)
                    .color(t.sb.muted_foreground)
                    .px(8.0)
                    .h(16.0),
            );
        }
        for (target, title) in items.iter().filter(|(p, _)| offered(s, p)) {
            let icon = nav_icon(target);
            let target = target.to_string();
            let active = nav_parent(path) == target;
            group = group.child(
                row()
                    .key(format!("settings-nav-{target}"))
                    .w_full()
                    .h(32.0)
                    .px(10.0)
                    .gap(8.0)
                    .center_y()
                    .radius(8.0)
                    .fill(if active {
                        t.c.sidebar_row_selected
                    } else {
                        t.c.sidebar
                    })
                    .hover(t.c.sidebar_row_hover)
                    .focusable(true)
                    .role("treeitem")
                    .focus_selected(active)
                    .label(*title)
                    .on_press(move |s: &mut App| {
                        commit_edits(s, true);
                        s.navigate(Route::Settings(target.clone()));
                        s.ui.settings.open_select = None;
                    })
                    .child(rune::icon(icon, 16.0).color(if active {
                        t.c.foreground
                    } else {
                        t.sb.sidebar_icon_color
                    }))
                    .child(text(*title).font(theme::SM_MEDIUM).color(if active {
                        t.c.foreground
                    } else {
                        t.sb.muted_foreground.alpha_mul(0.8)
                    })),
            );
        }
        tree = tree.child(group);
    }
    if search::normalize(&query).is_empty() {
        nav = nav.child(tree);
    }
    let nav = col()
        .w(239.0)
        .h_full()
        .fill(t.c.sidebar)
        .child(col().w_full().px(8.0).pt(8.0).pb(8.0).child(search_row))
        // `SidebarContent`'s `scrollFade` at `--fade-size: 0.75rem`.
        .child(nav.grow(1.0).min_h(0.0).scroll(rune::ScrollSpec {
            stick_bottom: false,
        }).scroll_edge_fade(12.0))
        .children(connect_footer(s, t))
        .child(el().h(1.0).w_full().fill(t.c.border));
    let mut header = row()
        .h(47.0)
        .w_full()
        .pl(20.0)
        .pr(8.0)
        .gap(12.0)
        .center_y()
        .child(
            text("Settings")
                .font(theme::TEXT_SM)
                .color(t.c.muted_foreground),
        )
        .child(text("/").font(theme::TEXT_SM).color(t.c.muted_foreground))
        .child(
            text(label(path))
                .font(theme::SM_MEDIUM)
                .color(t.c.foreground),
        )
        .child(el().grow(1.0));
    if path == "general" {
        header = header.child(
            crate::kit::Button::new("Restore device defaults")
                .variant("ghost")
                .size("xs")
                .icon(&icons::ROTATE_CCW)
                .disabled(restore::changed_labels(s).is_empty())
                .build(t)
                .on_press(restore::ask),
        );
    }
    header = header.child(
        el().size(28.0, 28.0)
            .center()
            .radius(6.0)
            .hover(t.c.accent)
            .focusable(true)
            .label("Close Settings")
            .on_press(|s: &mut App| close(s))
            .child(icon(&icons::X, 16.0).color(t.c.muted_foreground)),
    );
    let mut content = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(header)
        .child(el().h(1.0).w_full().fill(t.c.border));
    let page = match reconnect_notice(s, path) {
        Some(notice) => col()
            .w_full()
            .max_w(768.0)
            .px(24.0)
            .py(24.0)
            .child(text(notice).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap()),
        None => pages::view(s, cx, t, path),
    };
    let scroll = format!("settings-scroll-{path}");
    let mut scroller = col()
        .key(scroll.clone())
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .items_center()
        .scroll(rune::ScrollSpec {
            stick_bottom: s.ui.settings.scene_bottom,
        })
        .child(page);
    // A marker keyed by the target, since `on_layout` reports only a new or moved element: a
    // second result on the same page scrolls too.
    if let Some(title) = s.ui.settings.reveal.clone() {
        let key = title_key(&title);
        let focus = focus_key(&title);
        scroller = scroller.child(el().key(format!("settings-reveal-{key}")).size(0.0, 0.0).on_layout_tx(
            move |s: &mut App, _, tx: &mut rune::Tx| {
                if let Some(title) = s.ui.settings.reveal.take() {
                    s.ui.settings.pulse = Some((title, crate::data::now_ms(), true));
                    tx.wake_after(std::time::Duration::from_millis(PULSE_STEP_MS as u64));
                }
                tx.scroll_center_in(scroll.clone(), key.clone());
                tx.focus(focus.clone(), false);
            },
        ));
    }
    content = content.child(scroller);
    let modal = row()
        .key("settings-modal")
        .padding(1.0)
        .modal(true, close)
        .w_full()
        .max_w(1280.0)
        .h_full()
        .max_h(960.0)
        .radius(16.0)
        .clip_rounded(16.0)
        .border(1.0, t.c.border)
        .shadow(25.0, 50.0, rune::Color::BLACK.alpha(0.4))
        .focusable(true)
        .role("dialog")
        .label("Settings")
        .fill(t.c.background)
        .child(nav)
        .child(el().w(1.0).h_full().fill(t.c.border))
        .child(content);
    let mut overlays = Vec::new();
    add_provider::dialog(s, t, &mut overlays);
    accent::popover(s, t, &mut overlays);
    provider_update::popover(s, t, &mut overlays);
    providers::confirm(s, t, &mut overlays);
    auth::confirm(s, t, &mut overlays);
    themes::editor(s, t, &mut overlays);
    themes::import_dialog(s, t, &mut overlays);
    projects::archive_menu(s, t, &mut overlays);
    crate::workspaces::projects::dialog(s, t, &mut overlays);
    secrets::overlays(s, t, &mut overlays);
    project_icon::dialog(s, t, &mut overlays);
    if crate::chat::details::scripts::settings_editor_open(s) {
        crate::chat::details::scripts::overlays(s, t, &mut overlays);
    }
    tasks::editor(s, t, &mut overlays);
    background::overlays(s, t, &mut overlays);
    storage::overlays(s, t, &mut overlays);
    about::overlays(s, t, &mut overlays);
    checkout_grouping::overlays(s, t, &mut overlays);
    source_control::overlays(s, t, &mut overlays);
    thread_details::overlay(s, t, &mut overlays);
    themes::remove_dialog(s, t, &mut overlays);
    crate::desktop::exposure::confirm(s, t, &mut overlays);
    connections::overlays(s, t, &mut overlays);
    crate::env::ssh::password_dialog(s, t, &mut overlays);
    models::popover(s, t, &mut overlays);
    browser_profiles::overlays(s, t, cx.env().scale, &mut overlays);
    scope::menu(s, t, &mut overlays);
    scope::inheritance_popover(s, t, &mut overlays);
    devices::overlays(s, t, &mut overlays);
    keybindings::overlays(s, t, &mut overlays);
    permissions::overlays(s, t, &mut overlays);
    snapshots::overlays(s, t, &mut overlays);
    connect::overlays(s, t, &mut overlays);
    font_picker::overlays(s, t, &mut overlays);
    if let Some(key) = &s.ui.settings.open_select {
        let fallback: Vec<_> = pages::specs()
            .as_object()
            .into_iter()
            .flat_map(|p| p.values())
            .flat_map(|p| p.as_array().into_iter().flatten())
            .flat_map(|sec| sec["rows"].as_array().into_iter().flatten())
            .find(|r| r["key"].as_str() == Some(key))
            .into_iter()
            .flat_map(|r| r["options"].as_array().into_iter().flatten())
            .map(|o| (o[0].clone(), o[1].as_str().unwrap_or("").to_owned()))
            .collect();
        let options = if s.ui.settings.select_options.is_empty() {
            &fallback
        } else {
            &s.ui.settings.select_options
        };
        controls::select_menu(s, t, key, options, controls::select_width(key), &mut overlays);
    }
    rune_kit::root(
        // Web dims to `bg-background/60` under a 4 px blur that leaves the app barely legible;
        // without the blur only a deeper dim reads the same.
        crate::kit::motion::layer()
            .fill(t.c.background.alpha_mul(if t.dark { 0.9 } else { 0.85 }))
            .padding(40.0)
            .center()
            .child(crate::kit::motion::popup(modal)),
        overlays,
    )
    .transition(rune::Transition::none())
    .absolute(0.0, 0.0)
}

pub(crate) use connections::add_linked_environment;

pub fn close(s: &mut App) {
    s.ui.settings.results.remove("/api/auth/pairing-token");
    s.ui.settings.auth_fields.clear();
    s.ui.settings.auth_response.clear();
    s.ui.settings.peer_code.clear();
    commit_edits(s, true);
    let route =
        s.ui.settings
            .return_route
            .take()
            .unwrap_or(Route::Home { project_id: None });
    s.navigate(route);
}

/// Settings opened by URL, as the references d10-d29 were: nothing to return to.
fn scene(s: &mut App, path: &str) {
    crate::scene_clock(s);
    s.client_settings = client::ClientSettings::default();
    s.route = Route::Settings(path.into());
    s.ui.settings = Ui::default();
}

/// Settings opened over "Replay showcase" with mod+comma (d09).
fn scene_from_thread(s: &mut App) {
    scene(s, "general");
    s.ui.settings.return_route = s.state().threads.iter().find(|t| t["title"] == "Replay showcase").map(|t| Route::Thread(crate::data::s(t, "id").into()));
}

pub const SCENES: &[(&str, fn(&mut App))] = &[
    ("settings-access-wsl", |s| {
        scene(s, "access");
        s.ui.settings.connections.page = Some("access".into());
        crate::desktop::wsl::scene(s, false);
    }),
    ("settings-access-wsl-distros", |s| {
        scene(s, "access");
        s.ui.settings.connections.page = Some("access".into());
        crate::desktop::wsl::scene(s, false);
        s.ui.settings.connections.wsl.open = true;
    }),
    ("settings-access-wsl-confirm", |s| {
        scene(s, "access");
        s.ui.settings.connections.page = Some("access".into());
        crate::desktop::wsl::scene(s, true);
    }),
    ("settings-connections-add-remote", |s| {
        scene(s, "connections");
        connections::scene(s, "add-remote");
    }),
    ("settings-connections-add-ssh", |s| {
        scene(s, "connections");
        connections::scene(s, "add-ssh");
    }),
    ("settings-connections-env-menu", |s| {
        scene(s, "connections");
        connections::scene(s, "env-menu");
    }),
    ("settings-connections-link", |s| {
        scene(s, "connections");
        connections::scene(s, "link");
    }),
    ("settings-connections-link-through", |s| {
        scene(s, "connections");
        connections::scene(s, "link-through");
    }),
    ("settings-devices-simlock", |s| {
        scene(s, "devices");
        devices_editor::open_simlock(s, None);
    }),
    ("settings-runtime-mode-open", |s| {
        scene(s, "threads");
        s.ui.settings.open_select = Some("defaultRuntimeMode".into());
    }),
    ("settings-general", |s| scene(s, "general")),
    ("settings-search", |s| {
        scene(s, "general");
        s.ui.settings.search = TextEdit::new("theme");
    }),
    ("settings-from-thread", scene_from_thread),
    ("settings-appearance", |s| scene(s, "appearance")),
    ("settings-providers", |s| scene(s, "providers")),
    ("settings-browser", |s| scene(s, "browser")),
    ("settings-keybindings", |s| scene(s, "keybindings")),
    ("settings-chat", |s| scene(s, "chat")),
    ("settings-diffs", |s| scene(s, "diffs")),
    ("settings-snap-shot", |s| scene(s, "snap-shot")),
    ("settings-voice", |s| scene(s, "voice")),
    ("settings-threads", |s| scene(s, "threads")),
    ("settings-devices", |s| scene(s, "devices")),
    ("settings-scheduled-tasks", |s| scene(s, "scheduled-tasks")),
    ("settings-scheduled-tasks-menu", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "menu");
    }),
    ("settings-scheduled-tasks-editor", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "editor");
    }),
    ("settings-scheduled-tasks-webhook", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "webhook");
    }),
    ("settings-scheduled-tasks-deliveries", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "deliveries");
    }),
    ("settings-scheduled-tasks-base-branch", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "base-branch");
    }),
    ("settings-scheduled-tasks-base-branch-long", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "base-branch-long");
    }),
    ("settings-scheduled-tasks-model", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "model");
    }),
    ("settings-scheduled-tasks-link", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "link");
    }),
    ("settings-scheduled-tasks-unavailable", |s| {
        scene(s, "scheduled-tasks");
        tasks::scene(s, "unavailable");
    }),
    ("settings-projects", |s| scene(s, "projects")),
    ("settings-source-control", |s| scene(s, "source-control")),
    ("settings-scope-environment-menu", |s| {
        scene(s, "source-control");
        scope::scene_environments(s, [json!({}), json!({})]);
        s.ui.env.saved.push(crate::env::Saved { id: "env-pi".into(), label: "Raspberry Pi".into(), base: "http://10.0.0.9:3773".into(), bearer: String::new() });
        crate::env::park(s, "env-pi", crate::data::Source::Fixture(crate::data::empty_state()));
        s.ui.settings.environment_scope_open = true;
    }),
    ("settings-source-control-mixed-style", |s| {
        scene(s, "source-control");
        scope::scene_environments(s, [json!({"sourceControlWritingStyle": {"mode": "custom", "customInstructions": "Keep titles short."}}), json!({})]);
        s.ui.settings.all_instructions = Some(TextEdit::new("Write titles in the imperative mood."));
    }),
    ("settings-scope-inheritance-environments", |s| {
        scene(s, "source-control");
        scope::scene_environments(s, [json!({"sourceControlWritingStyle": {"mode": "custom", "customInstructions": "Keep titles short."}}), json!({})]);
        s.ui.settings.inheritance = Some("sourceControlWritingStyle.mode".into());
        s.ui.settings.inheritance_open.insert(0);
    }),
    ("settings-scope-same-on-all-machines", |s| {
        scene(s, "source-control");
        scope::scene_environments(s, [json!({}), json!({})]);
        s.ui.settings.inheritance = Some("reviewGuidesEnabled".into());
    }),
    ("settings-projects-unavailable-environment", |s| {
        scene(s, "projects");
        scope::scene_environments(s, [json!({}), json!({})]);
        s.ui.settings.machine = Some("env-gone".into());
    }),
    ("settings-worktrees", |s| scene(s, "worktrees")),
    ("settings-connections", |s| scene(s, "connections")),
    ("settings-access", |s| scene(s, "access")),
    ("settings-access-desktop", |s| {
        scene(s, "access");
        crate::desktop::exposure::scene(s);
    }),
    ("settings-secrets", |s| {
        scene(s, "secrets");
        secrets::scene(s, false);
    }),
    ("settings-secrets-dialog", |s| {
        scene(s, "secrets");
        secrets::scene(s, true);
    }),
    ("settings-access-share", |s| {
        scene(s, "access");
        crate::desktop::exposure::scene(s);
        access::scene_share(s);
    }),
    ("settings-access-managed", |s| {
        scene(s, "access");
        access::scene_managed(s);
    }),
    ("settings-access-preview-tunnel", |s| {
        scene(s, "access");
        access::scene_preview_tunnel(s, false);
    }),
    ("settings-access-preview-tunnel-managed", |s| {
        scene(s, "access");
        access::scene_preview_tunnel(s, true);
    }),
    ("settings-access-connect-devices", |s| {
        scene(s, "access");
        connect_devices::scene(s, false);
    }),
    ("settings-access-connect-device-revoke", |s| {
        scene(s, "access");
        connect_devices::scene(s, true);
    }),
    ("settings-connections-failing", |s| {
        scene(s, "connections");
        connections::scene(s, "failing");
    }),
    ("settings-connections-routes", |s| {
        scene(s, "connections");
        connections::scene(s, "routes");
    }),
    ("settings-connections-route-remove", |s| {
        scene(s, "connections");
        connections::scene(s, "route-remove");
    }),
    ("settings-connections-outdated", |s| {
        scene(s, "connections");
        connections::scene(s, "outdated");
    }),
    ("settings-connections-t3-connect", |s| {
        scene(s, "connections");
        connections::scene(s, "t3-connect");
    }),
    ("settings-connections-relay-client-install", |s| {
        scene(s, "connections");
        crate::cloud::relay_client::scene(s, false);
    }),
    ("settings-connections-relay-client-installing", |s| {
        scene(s, "connections");
        crate::cloud::relay_client::scene(s, true);
    }),
    ("settings-connections-t3-connect-mobile", |s| {
        scene(s, "connections");
        connections::scene(s, "t3-connect-mobile");
    }),
    ("settings-connections-t3-connect-account", |s| {
        scene(s, "connections");
        connections::scene(s, "t3-connect-account");
    }),
    ("settings-connections-t3-connect-signing-in", |s| {
        scene(s, "connections");
        connections::scene(s, "t3-connect-signing-in");
    }),
    ("settings-connections-t3-connect-route", |s| {
        scene(s, "connections");
        connections::scene(s, "t3-connect-route");
    }),
    ("settings-connections-trace", |s| {
        scene(s, "connections");
        connections::scene(s, "trace");
    }),
    ("settings-connections-machines", |s| {
        scene(s, "connections");
        connections::scene(s, "machines");
    }),
    ("settings-connections-update-confirm", |s| {
        scene(s, "connections");
        connections::scene(s, "update-confirm");
    }),
    ("settings-maintenance", |s| scene(s, "maintenance")),
    ("settings-maintenance-database", |s| {
        scene(s, "maintenance");
        storage::scene_database(s);
    }),
    ("settings-maintenance-database-reclaim", |s| {
        scene(s, "maintenance");
        storage::scene_reclaim(s, false);
    }),
    ("settings-maintenance-database-reclaim-confirm", |s| {
        scene(s, "maintenance");
        storage::scene_reclaim(s, true);
    }),
    ("settings-labs", |s| scene(s, "labs")),
    ("settings-labs-workflows", |s| {
        scene(s, "labs");
        if let crate::data::Source::Fixture(state) = &mut s.src {
            state.config.get_or_insert_with(|| json!({}))["settings"]["workflowsEnabled"] = json!(true);
        }
    }),
    ("settings-about", |s| scene(s, "about")),
    ("settings-about-managed", |s| {
        scene(s, "about");
        about::scene(s, false);
    }),
    ("settings-about-track-switch", |s| {
        scene(s, "about");
        about::scene(s, true);
    }),
    ("settings-general-restore", |s| {
        scene(s, "general");
        restore::scene(s);
    }),
    ("settings-appearance-theme-remove", |s| {
        scene(s, "appearance");
        themes::scene_remove(s);
    }),
    ("settings-appearance-theme-import", |s| {
        scene(s, "appearance");
        s.ui.settings.theme_import_open = true;
    }),
    ("settings-appearance-theme-import-conflict", |s| {
        scene(s, "appearance");
        s.ui.settings.theme_import_open = true;
        themes::scene_conflict(s);
    }),
    ("settings-appearance-thread-details", |s| {
        scene(s, "appearance");
        s.ui.settings.thread_details_open = true;
    }),
    ("settings-browser-custom-search", |s| {
        scene(s, "browser");
        s.client_settings.values.insert("browserSearchEngine".into(), json!("custom"));
        s.client_settings.values.insert("browserCustomSearchUrl".into(), json!("https://%s.example.com/"));
    }),
    ("settings-archived", |s| scene(s, "archived")),
    ("settings-archived-groups", |s| {
        scene(s, "archived");
        projects::scene_archive(s, false);
    }),
    ("settings-archived-menu", |s| {
        scene(s, "archived");
        projects::scene_archive(s, true);
    }),
    ("settings-projects-picked", |s| {
        scene(s, "projects");
        s.ui.settings.project = s.state().projects.first().map(|p| crate::data::s(p, "id").to_owned());
    }),
    ("settings-project-repositories-and-layout", |s| {
        scene(s, "projects");
        s.ui.settings.project = s.state().projects.first().map(|p| crate::data::s(p, "id").to_owned());
        crate::workspaces::projects::scene(s);
    }),
    ("settings-projects-mixed-actions", |s| {
        scene(s, "projects");
        let crate::data::Source::Fixture(local) = &mut s.src else { return };
        let Some(project) = local.projects.first_mut() else { return };
        project["repositoryIdentity"] = json!({"canonicalKey": "github.com/team/app"});
        project["scripts"] = json!([{"id": "dev", "name": "Dev", "command": "bun dev", "icon": "play"}]);
        s.ui.settings.project = project["id"].as_str().map(str::to_owned);
        let mut other = project.clone();
        other["id"] = json!("mixed-actions-remote");
        other["scripts"] = json!([{"id": "build", "name": "Build", "command": "bun build", "icon": "build"}]);
        let mut remote = crate::data::empty_state();
        remote.config = Some(json!({"settings": {}}));
        remote.projects.push(other);
        crate::env::park(s, "mixed-actions-remote", crate::data::Source::Fixture(remote));
        crate::env::drain(s);
    }),
    ("settings-projects-actions-override", |s| {
        scene(s, "projects");
        let crate::data::Source::Fixture(local) = &mut s.src else { return };
        let Some(id) = local.projects.first().and_then(|p| p["id"].as_str()).map(str::to_owned) else { return };
        let config = local.config.get_or_insert_with(|| json!({"settings": {}}));
        config["settings"]["projectSettingsOverrides"][&id]["defaultProjectScripts"] =
            json!([{"id": "dev", "name": "Dev", "command": "bun dev", "icon": "play"}]);
        s.ui.settings.project = Some(id);
    }),
    ("settings-projects-import-scripts", |s| {
        scene(s, "projects");
        let Some(project) = s.state().projects.iter().find(|p| !crate::data::s(p, "workspaceRoot").is_empty()).cloned() else { return };
        let id = crate::data::s(&project, "id").to_owned();
        crate::chat::details::scripts::scene_file(
            s,
            &project,
            vec![
                json!({"name": "Lint", "command": "bun lint", "icon": "lint"}),
                json!({"name": "Test", "command": "bun run test", "icon": "test"}),
            ],
        );
        crate::chat::details::scripts::toggle_imports(s, &id);
        s.ui.settings.project = Some(id);
        s.ui.settings.scene_bottom = true;
    }),
    ("settings-providers-device-unavailable", |s| {
        scene(s, "providers");
        s.ui.settings.machine = Some("removed-machine".into());
    }),
    ("settings-providers-add-wizard", |s| {
        scene(s, "providers");
        add_provider::open(s);
    }),
    ("settings-storage", |s| scene(s, "storage")),
    ("settings-diagnostics", |s| {
        scene(s, "diagnostics");
        diagnostics::fixture(s);
        resource_telemetry::fixture(s);
    }),
    ("settings-diagnostics-pinned-header", |s| {
        scene(s, "diagnostics");
        diagnostics::fixture(s);
        resource_telemetry::fixture(s);
        diagnostics::fixture_long_spans(s);
        s.ui.settings.scene_bottom = true;
    }),
    ("settings-open-source-licenses", |s| {
        scene(s, "open-source-licenses");
        licenses::scene(s, None);
    }),
    ("settings-open-source-licenses-search", |s| {
        scene(s, "open-source-licenses");
        licenses::scene(s, Some("mit server"));
    }),
    ("settings-beta", |s| scene(s, "beta")),
    ("settings-integrations", |s| scene(s, "integrations")),
    ("settings-general-light", |s| {
        scene(s, "general");
        s.appearance = Appearance::Light;
    }),
    ("settings-appearance-light", |s| {
        scene(s, "appearance");
        s.appearance = Appearance::Light;
    }),
    ("settings-providers-light", |s| {
        scene(s, "providers");
        s.appearance = Appearance::Light;
    }),
    ("settings-select-open", |s| {
        scene(s, "general");
        s.ui.settings.open_select = Some("notificationMode".into());
    }),
    ("settings-switch-on", |s| {
        scene(s, "general");
        s.client_settings
            .values
            .insert("inAppNotificationsEnabled".into(), json!(true));
    }),
    ("settings-keybindings-editor", |s| {
        scene(s, "keybindings");
        keybindings::scene_editor(s);
    }),
    ("settings-threads-light", |s| {
        scene(s, "threads");
        s.appearance = Appearance::Light;
    }),
    ("settings-threads-model-picker", |s| threads_picker(s, false)),
    ("settings-threads-model-picker-light", |s| threads_picker(s, true)),
    ("settings-threads-snooze-edited", |s| threads_snooze(s, false)),
    ("settings-threads-snooze-edited-light", |s| threads_snooze(s, true)),
    ("settings-browser-light", |s| {
        scene(s, "browser");
        s.appearance = Appearance::Light;
    }),
    ("settings-browser-profiles", |s| browser_profiles_scene(s, false, None)),
    ("settings-browser-profiles-light", |s| browser_profiles_scene(s, true, None)),
    ("settings-browser-profile-clear-failed", |s| {
        browser_profiles_scene(s, false, None);
        s.ui.settings.profiles.clearing.insert(1, "Work".into());
        browser_profiles::answered(s, 1, false);
    }),
    ("settings-browser-viewport", |s| {
        scene(s, "browser");
        s.client_settings.values.insert("browserDefaultViewport".into(), json!({"_tag": "preset", "width": 390, "height": 844, "presetId": "iphone-12-pro"}));
        open_setting(s, "browser", "Default browser viewport");
        // One frame can't wait for the reveal's scroll; the open fold sits just above the page's end.
        s.ui.settings.scene_bottom = true;
    }),
    ("settings-browser-profile-menu", |s| browser_profiles_scene(s, false, Some("profile-work"))),
    ("settings-browser-profile-menu-light", |s| browser_profiles_scene(s, true, Some("profile-work"))),
    ("settings-browser-add-profile-menu", |s| browser_profiles_scene(s, false, Some("add"))),
    ("settings-browser-import-full-disk-access", |s| {
        browser_profiles_scene(s, false, None);
        browser_profiles::full_disk_access_scene(s, false);
    }),
    ("settings-browser-import-full-disk-access-allowed", |s| {
        browser_profiles_scene(s, true, None);
        browser_profiles::full_disk_access_scene(s, true);
    }),
    ("settings-browser-remove-profile", |s| {
        browser_profiles_scene(s, false, None);
        s.ui.settings.profiles.remove = Some(("profile-work".into(), "Work".into()));
    }),
    ("settings-browser-remove-profile-light", |s| {
        browser_profiles_scene(s, true, None);
        s.ui.settings.profiles.remove = Some(("profile-work".into(), "Work".into()));
    }),
    ("settings-providers-models", |s| providers_models(s, false)),
    ("settings-providers-models-light", |s| providers_models(s, true)),
    ("settings-providers-claude", |s| providers_scene(s, false, "claudeAgent")),
    ("settings-providers-claude-light", |s| providers_scene(s, true, "claudeAgent")),
    ("settings-providers-custom-model", |s| providers_custom_model(s, false)),
    ("settings-providers-custom-model-light", |s| providers_custom_model(s, true)),
    ("settings-providers-delete", |s| providers_delete(s, false)),
    ("settings-providers-delete-light", |s| providers_delete(s, true)),
    ("settings-providers-add-hub", |s| {
        scene(s, "providers");
        providers::scene_usage(s, "add");
    }),
    ("settings-providers-add-hub-secret", |s| {
        scene(s, "providers");
        providers::scene_usage(s, "add-secret");
    }),
    ("settings-providers-add-hub-secret-invalid", |s| {
        scene(s, "providers");
        providers::scene_usage(s, "add-secret-invalid");
    }),
    ("settings-providers-add-hub-secret-check", |s| {
        scene(s, "providers");
        providers::scene_usage(s, "add-secret-check");
    }),
    ("settings-providers-text-generator-add", |s| {
        scene(s, "providers");
        providers::text_generators::scene(s, Some(0));
    }),
    ("settings-providers-text-generator-use", |s| {
        scene(s, "providers");
        providers::text_generators::scene(s, Some(1));
    }),
    ("settings-providers-remove-hub", |s| {
        scene(s, "providers");
        providers::scene_usage(s, "remove");
    }),
    ("settings-providers-unavailable", |s| providers_state(s, false, s5_net::Conn::Open)),
    ("settings-providers-unavailable-light", |s| providers_state(s, true, s5_net::Conn::Open)),
    ("settings-providers-loading", |s| providers_state(s, false, s5_net::Conn::Connecting)),
    ("settings-providers-loading-light", |s| providers_state(s, true, s5_net::Conn::Connecting)),
    ("settings-providers-error", |s| providers_error(s, false)),
    ("settings-providers-error-light", |s| providers_error(s, true)),
    ("settings-providers-secrets", |s| providers_secrets(s, false, "codex_work")),
    ("settings-providers-secrets-light", |s| providers_secrets(s, true, "codex_work")),
    ("settings-providers-password", |s| providers_secrets(s, false, "opencode")),
    ("settings-providers-password-light", |s| providers_secrets(s, true, "opencode")),
    ("settings-theme-editor", |s| theme_editor_scene(s, "open")),
    ("settings-theme-editor-inspecting", |s| theme_editor_scene(s, "inspecting")),
    ("settings-theme-editor-resized", |s| theme_editor_scene(s, "resized")),
    ("settings-theme-editor-picker", |s| theme_editor_scene(s, "picker")),
    ("settings-providers-codex-managed", providers_codex_managed),
    ("settings-providers-codex-remove-connection", |s| {
        providers_codex_managed(s);
        providers::codex::scene_picker(s, "codex");
    }),
    ("settings-providers-custom-model-options", providers_custom_model_options),
    ("settings-providers-custom-model-copy-from", |s| {
        providers_custom_model_options(s);
        providers::scene_copy_from(s);
    }),
    ("settings-appearance-font-picker", appearance_font_picker),
    ("settings-access-t3-connect", |s| {
        scene(s, "access");
        s.ui.settings.loaded_page = Some("access".into());
        connect::scene(s, json!({"linked": true, "managedTunnelActive": true, "publishAgentActivity": true, "holdWebhooksWhileOffline": false,
            "reachability": {"status": "reachable", "checkedAt": "2026-11-25T10:00:00.000Z", "readyConnections": 4, "protocol": "quic"}}));
    }),
    ("settings-access-t3-connect-limit", |s| {
        scene(s, "access");
        s.ui.settings.loaded_page = Some("access".into());
        connect::scene(s, json!({"linked": true, "managedTunnelActive": false, "publishAgentActivity": true}));
        connect::scene_limit(s);
    }),
    ("settings-access-t3-connect-signed-out", |s| scene(s, "access")),
    ("settings-access-t3-connect-sign-in", |s| {
        scene(s, "access");
        connect::scene_prompt(s);
    }),
];

/// Typography's Monospace font menu open over a fixed font list.
fn appearance_font_picker(s: &mut App) {
    scene(s, "appearance");
    font_picker::inject(font_picker::collect(
        ["Fira Code", "Geist", "Geist Mono", "IBM Plex Mono", "Inter", "Iosevka", "JetBrains Mono", "Menlo", "Noto Sans", "Roboto Mono", "Source Code Pro", "Ubuntu Mono"]
            .into_iter()
            .map(|name| font_picker::Family { name: name.into(), mono: !matches!(name, "Geist" | "Inter" | "Noto Sans") }),
    ));
    s.ui.settings.scene_bottom = true;
    let picker = s.ui.settings.font_pickers.entry("fontFamilyCode".into()).or_default();
    picker.open = true;
    picker.search.focused = true;
}

fn theme_editor_scene(s: &mut App, state: &str) {
    scene(s, "appearance");
    themes::editor_scene(s, state);
}

/// A managed Codex instance signed in with ChatGPT: the account row and Manage usage.
fn providers_codex_managed(s: &mut App) {
    providers_scene(s, false, "codex");
    stage_settings(s, json!({"providerInstances": {"codex": {"driver": "codex", "enabled": true, "config": {"enabled": true, "setupMode": "managed"}}}}));
    if let crate::data::Source::Fixture(st) = &mut s.src
        && let Some(providers) = st.config.as_mut().and_then(|c| c["providers"].as_array_mut())
        && let Some(codex) = providers.iter_mut().find(|p| p["instanceId"] == "codex")
    {
        codex["auth"] = json!({"status": "authenticated", "email": "you@example.com"});
        codex["setup"] = json!({"canAuthenticate": true, "canInstall": true});
    }
}

/// A custom model with options: each option's preset menu, the second one open.
fn providers_custom_model_options(s: &mut App) {
    providers_scene(s, false, "claudeAgent");
    let entry = json!({"slug": "claude-sonnet-5-preview", "name": "Sonnet 5 preview", "capabilities": {"optionDescriptors": [
        {"id": "thinking", "label": "Thinking", "type": "boolean", "currentValue": true},
        {"id": "effort", "label": "Effort", "type": "select", "options": [{"id": "low", "label": "Low"}, {"id": "high", "label": "High", "isDefault": true}]}
    ]}});
    stage_settings(s, json!({"providerInstances": {"claudeAgent": {"driver": "claudeAgent", "config": {"customModels": [entry]}}}}));
    let ui = &mut s.ui.settings.providers_ui;
    ui.scene_bottom = true;
    providers::scene_custom_model(s, "claude-sonnet-5-preview", 1);
}

/// The providers page with model preferences and a second Codex instance staged.
fn providers_scene(s: &mut App, light: bool, selected: &str) {
    scene(s, "providers");
    if light {
        s.appearance = Appearance::Light;
    }
    stage_settings(
        s,
        json!({
            "favorites": [
                {"provider": "opencode", "model": "opencode/big-pickle"},
                {"provider": "opencode", "model": "opencode/beam-free"}
            ],
            "providerModelPreferences": {
                "opencode": {"hiddenModels": ["opencode/flint-40b-free", "opencode/crouton-alpha-free"], "modelOrder": []}
            },
            "providerInstances": {
                "codex_work": {
                    "driver": "codex",
                    "displayName": "Codex (work)",
                    "config": {"homePath": "~/.codex-work"},
                    "environment": [{"name": "OPENAI_BASE_URL", "value": "https://proxy.internal/v1", "sensitive": false}]
                },
                "claudeAgent": {"driver": "claudeAgent", "config": {"customModels": ["claude-sonnet-5-preview"]}}
            }
        }),
    );
    s.ui.settings.provider = Some(selected.into());
}

/// A stored sensitive variable, a secret provider reference, and a stored OpenCode password.
fn providers_secrets(s: &mut App, light: bool, selected: &str) {
    providers_scene(s, light, selected);
    stage_settings(
        s,
        json!({"providerInstances": {
            "codex_work": {
                "driver": "codex",
                "displayName": "Codex (work)",
                "config": {"homePath": "~/.codex-work"},
                "environment": [
                    {"name": "OPENAI_BASE_URL", "value": "https://proxy.internal/v1", "sensitive": false},
                    {"name": "OPENAI_API_KEY", "value": "", "sensitive": true, "valueRedacted": true},
                    {"name": "GITHUB_TOKEN", "value": "", "sensitive": true,
                        "secret": {"provider": "onepassword", "reference": "op://Engineering/GitHub/token"}}
                ]
            },
            "opencode": {"driver": "opencode", "config": {"serverUrl": "http://127.0.0.1:4096", "serverPassword": "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}"}}
        }}),
    );
    s.ui.settings.providers_ui.scene_bottom = selected == "codex_work";
}

fn providers_models(s: &mut App, light: bool) {
    providers_scene(s, light, "opencode");
    s.ui.settings.providers_ui.scene_bottom = true;
}

fn providers_custom_model(s: &mut App, light: bool) {
    providers_scene(s, light, "claudeAgent");
    let ui = &mut s.ui.settings.providers_ui;
    ui.scene_bottom = true;
    ui.adding = true;
    ui.custom = rune::TextEdit::new("claude-sonnet-5-preview".to_owned());
    ui.error = Some("That custom model is already saved.".into());
}

fn providers_delete(s: &mut App, light: bool) {
    providers_scene(s, light, "codex_work");
    s.ui.settings.providers_ui.confirm = Some(("codex_work".into(), false));
}

/// No configuration for the environment: `conn` picks loading, unavailable, or the error.
fn providers_state(s: &mut App, light: bool, conn: s5_net::Conn) {
    scene(s, "providers");
    if light {
        s.appearance = Appearance::Light;
    }
    if let crate::data::Source::Fixture(st) = &mut s.src {
        st.config = None;
        st.conn = conn;
    }
}

fn providers_error(s: &mut App, light: bool) {
    providers_state(s, light, s5_net::Conn::Closed("WebSocket closed before the connection was established (1006)".into()));
}

/// Scenes stage server settings as the optimistic copy a live write would leave.
fn stage_settings(s: &mut App, patch: Value) {
    let mut current = server_settings(s).clone();
    apply_patch(&mut current, &patch);
    s.ui.settings.optimistic_settings = Some(current);
}

fn threads_picker(s: &mut App, light: bool) {
    scene(s, "threads");
    if light {
        s.appearance = Appearance::Light;
    }
    stage_settings(s, json!({"favorites": [{"provider": "opencode", "model": "opencode/big-pickle"}]}));
    models::toggle(s, "defaultModelSelection");
}

fn threads_snooze(s: &mut App, light: bool) {
    scene(s, "threads");
    if light {
        s.appearance = Appearance::Light;
    }
    // A passed "today" option, a duplicate, a same-minute wake, and the 8-option cap.
    stage_settings(
        s,
        json!({
            "fallbackModelSelection": {"instanceId": "opencode", "model": "opencode/big-pickle"},
            "snoozePresets": [
                {"kind": "after", "minutes": 30},
                {"kind": "after", "minutes": 90},
                {"kind": "at", "day": "today", "time": "07:00"},
                {"kind": "at", "day": "tomorrow", "time": "09:00"},
                {"kind": "at", "day": "tomorrow", "time": "09:00"},
                {"kind": "after", "minutes": 2880},
                {"kind": "at", "day": "saturday", "time": "10:30"},
                {"kind": "at", "day": "monday", "time": "09:00"}
            ]
        }),
    );
}

fn browser_profiles_scene(s: &mut App, light: bool, menu: Option<&str>) {
    scene(s, "browser");
    if light {
        s.appearance = Appearance::Light;
    }
    s.client_settings.values.insert(
        "browserProfiles".into(),
        json!([
            {"id": "profile-work", "name": "Work", "kind": "persistent"},
            {"id": "profile-testing", "name": "QA accounts", "kind": "persistent"}
        ]),
    );
    s.client_settings.values.insert("browserDefaultProfileId".into(), json!("profile-work"));
    s.ui.settings.profiles.menu = menu.map(str::to_owned);
}

pub fn on_key(s: &mut App, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if !matches!(s.route, Route::Settings(_)) {
        return false;
    }
    if snapshots::recording(s) {
        return snapshots::on_key(s, e, tx);
    }
    if focuses_search(e, tx.focused().is_some()) {
        let search = &mut s.ui.settings.search;
        search.focused = true;
        search.anchor = 0;
        search.focus = search.text.len();
        return true;
    }
    if crate::chat::details::scripts::settings_editor_open(s) {
        // The action editor captures its shortcut; Escape closes it before Settings.
        return match e.key {
            rune::Key::Escape => crate::chat::details::scripts::escape(s),
            _ => crate::chat::details::scripts::on_key(s, e),
        };
    }
    if matches!(e.key, rune::Key::Escape) {
        if s.ui.settings.models.open.take().is_some()
            || s.ui.settings.icon_picker.take().is_some()
            || accent::close(s)
            || browser_profiles::escape(s)
            || connections::escape(s)
            || devices::escape(s)
            || providers::escape(s)
        {
            return true;
        }
        if let Some(picker) = s.ui.settings.font_pickers.values_mut().find(|picker| picker.open) {
            picker.close();
            return true;
        }
        if s.ui.settings.open_select.take().is_some() || background::escape(s) || storage::escape(s) {
            return true;
        }
        if themes::open_vsx::escape(s) {
            return true;
        }
        if s.ui.settings.theme_import_open {
            s.ui.settings.theme_import_open = false;
            return true;
        }
        if std::mem::take(&mut s.ui.settings.thread_details_open)
            || s.ui.settings.theme_remove.take().is_some()
            || about::escape(s)
        {
            return true;
        }
        if s.ui.settings.environment_scope_open {
            s.ui.settings.environment_scope_open = false;
            return true;
        }
        if s.ui.settings.scope_open {
            s.ui.settings.scope_open = false;
            return true;
        }
        if themes::editor_escape(s)
            || s.ui.settings.archive_menu.take().is_some()
        {
            return true;
        }
        if tasks::escape(s) || secrets::escape(s) || licenses::escape(s) {
            return true;
        }
        if keybindings::escape(s) {
            return true;
        }
        close(s);
        return true;
    }
    false
}

/// Web search fields clear on Escape before Escape leaves Settings.
/// A search field's own Escape: clears its text first. The field sees the key before its editor
/// blurs and hands it on to `on_key`, which would close Settings.
/// Web's find and slash shortcuts: Mod+F, or a bare "/" when nothing has focus.
fn focuses_search(e: &rune::KeyEvent, focused: bool) -> bool {
    let rune::Key::Text(key) = &e.key else { return false };
    let find = key.eq_ignore_ascii_case("f") && e.mods.cmd && !e.mods.alt && !e.mods.shift;
    let slash = key == "/" && !e.mods.cmd && !e.mods.ctrl && !e.mods.alt && !focused;
    find || slash
}

pub fn clear_search_on_escape(search: &mut TextEdit, e: &rune::KeyEvent) -> bool {
    let clear = matches!(e.key, rune::Key::Escape) && !search.text.is_empty();
    if clear {
        search.clear();
    }
    clear
}

#[cfg(test)]
mod patch_tests {
    use super::*;
    #[test]
    fn failed_writes_toast_with_web_titles() {
        assert_eq!(failure_toast("server.updateSettings", true), Some(("Could not update provider instance", "The settings update failed.")));
        assert_eq!(failure_toast("server.updateSettings", false), None, "plain saves keep \"Setting not saved\"");
        assert_eq!(failure_toast("server.upsertKeybinding", false).map(|t| t.0), Some("Unable to save keybinding"));
        assert_eq!(failure_toast("server.removeKeybinding", false).map(|t| t.0), Some("Unable to remove keybinding"));
    }
    #[test]
    fn rapid_scoped_changes_build_on_the_previous_pending_patch() {
        let mut settings = json!({"projectSettingsOverrides":{"p":{"future":true}}});
        for (key, value) in [
            ("defaultAutoPull", json!(true)),
            ("responseStreamingMode", json!("paragraph")),
        ] {
            let patch = scope::override_patch(&settings, "p", key, Some(value));
            apply_patch(&mut settings, &patch);
        }
        assert_eq!(
            settings["projectSettingsOverrides"]["p"],
            json!({"future":true,"defaultAutoPull":true,"responseStreamingMode":"paragraph"})
        );
    }
    #[test]
    fn host_settings_merge_per_kind_and_tokens_per_host() {
        let mut settings = json!({"sourceControlHosts": {
            "github": {"tokens": {"github.com": "a", "ghe.example": "b"}, "hosts": {"github.com": {"enabled": false}}},
            "gitcafe": {"token": "c"}
        }});
        apply_patch(&mut settings, &json!({"sourceControlHosts": {"github": {"tokens": {"GHE.example ": ""}}}}));
        apply_patch(&mut settings, &json!({"sourceControlHosts": {"bitbucket": {"email": "me@example.com"}}}));
        assert_eq!(
            settings["sourceControlHosts"],
            json!({
                "github": {"tokens": {"github.com": "a", "ghe.example": ""}, "hosts": {"github.com": {"enabled": false}}},
                "gitcafe": {"token": "c"},
                "bitbucket": {"email": "me@example.com"}
            })
        );
        // An empty token map clears them all, and `hosts` is replaced whole.
        apply_patch(&mut settings, &json!({"sourceControlHosts": {"github": {"tokens": {}, "hosts": {}}}}));
        assert_eq!(settings["sourceControlHosts"]["github"], json!({"tokens": {}, "hosts": {}}));
    }
    #[test]
    fn visiting_a_page_never_commits_an_untouched_field() {
        // `null` (auto-settle off) shows an empty field; leaving it empty must not write "".
        assert_eq!(input_text(&Value::Null), "");
        assert_eq!(input_text(&json!(3)), "3");
        assert_eq!(parse_input("sidebarAutoSettleAfterDays", &Value::Null, ""), None);
        assert_eq!(parse_input("sidebarAutoSettleAfterDays", &Value::Null, "7"), Some(json!(7)));
        assert_eq!(parse_input("sidebarAutoSettleAfterDays", &json!(3), "91"), None);
        assert_eq!(parse_input("sidebarAutoSettleAfterDays", &json!(3), "2.5"), None);
        assert_eq!(parse_input("workflowSkippedRunsKept", &json!(500), "0"), Some(json!(0)));
        assert_eq!(parse_input("workflowSkippedRunsKept", &json!(500), "10001"), None);
        assert_eq!(parse_input("workflowSkippedRunsKept", &json!(500), "2.5"), None);
        assert_eq!(parse_input("branchNamePrefix", &json!("t3"), "me"), Some(json!("me")));
        assert_eq!(parse_input("reviewGuideInstructions", &json!(""), "  Skip tests\n"), Some(json!("Skip tests")));
    }
    #[test]
    fn a_nested_row_patches_its_whole_parent_object() {
        assert_eq!(nested("sourceControlWritingStyle.mode"), Some(("sourceControlWritingStyle", "mode")));
        assert_eq!(nested("storageCleanup.enabled"), Some(("storageCleanup", "enabled")));
        assert_eq!(nested("sourceControlWritingStyleX"), None);
        // The server may store the legacy instructions string or omit default fields.
        assert_eq!(
            complete_object("sourceControlWritingStyle", json!("Be brief")),
            json!({"mode":"custom","customInstructions":"Be brief","followChangeRequestTemplates":true})
        );
        assert_eq!(
            complete_object("sourceControlWritingStyle", json!({"mode":"conventional_commits"})),
            json!({"mode":"conventional_commits","customInstructions":"","followChangeRequestTemplates":true})
        );
    }
    #[test]
    fn failures_read_as_sentences_not_cause_json() {
        let die = json!([{"_tag":"Die","defect":"Expected \"Infinity\" at [\"patch\"]"}]);
        assert_eq!(
            failure_message("server.updateSettings", "Mac", &die),
            "Setting not saved. Could not save on Mac: The save failed. Try reconnecting and saving again."
        );
        let managed = json!([{"_tag":"Fail","error":{"_tag":"ServerSettingsError","settingsPath":"/s.json","operation":"write-managed-setting","managedSetting":"Providers","managedBy":"Acme"}}]);
        assert_eq!(
            failure_message("server.updateSettings", "Mac", &managed),
            "Setting not saved. Could not save on Mac: Providers is managed by Acme and cannot be changed."
        );
        let write = json!([{"_tag":"Fail","error":{"_tag":"ServerSettingsError","settingsPath":"/s.json","operation":"write"}}]);
        assert!(failure_message("server.updateSettings", "Mac", &write).ends_with("Server settings write failed at /s.json."));
        let typed = json!([{"_tag":"Fail","error":{"_tag":"X","message":"No such task."}}]);
        assert_eq!(failure_message("scheduledTasks.upsert", "Mac", &typed), "No such task.");
        let setup = json!([{"_tag":"Fail","error":{"_tag":"ProviderSetupError","detail":"Sign-in expired."}}]);
        assert_eq!(failure_message("provider.auth.start", "Mac", &setup), "Sign-in expired.");
        assert_eq!(failure_message("provider.auth.start", "Mac", &json!(null)), "Provider sign-in failed. Try again.");
    }
    #[test]
    fn the_reveal_pulse_blinks_twice_then_idles() {
        let steps: Vec<_> = [0, 324, 325, 649, 650, 975, 1299, 1300, 5000].into_iter().map(super::pulse_phase).collect();
        assert_eq!(
            steps,
            [Some(true), Some(true), Some(false), Some(false), Some(true), Some(false), Some(false), None, None],
            "FAILED: on, off, on, off, then done"
        );
    }

    #[test]
    fn escape_clears_a_search_before_closing() {
        let key = |key| rune::KeyEvent { key, mods: Default::default() };
        let mut search = TextEdit::new("theme");
        assert!(!clear_search_on_escape(&mut search, &key(rune::Key::Enter)));
        assert!(clear_search_on_escape(&mut search, &key(rune::Key::Escape)));
        assert_eq!(search.text, "");
        assert!(!clear_search_on_escape(&mut search, &key(rune::Key::Escape)), "empty search lets Escape through");
    }
    #[test]
    fn find_and_slash_focus_the_settings_search() {
        let text = |k: &str, mods: rune::Mods| rune::KeyEvent { key: rune::Key::Text(k.into()), mods };
        let cmd = rune::Mods { cmd: true, ..Default::default() };
        assert!(focuses_search(&text("f", cmd), true), "Mod+F works from anywhere");
        assert!(!focuses_search(&text("f", Default::default()), false));
        assert!(focuses_search(&text("/", Default::default()), false));
        assert!(!focuses_search(&text("/", Default::default()), true), "a focused field keeps its slash");
    }
}

#[cfg(test)]
mod reveal_tests {
    use crate::{App, Route};
    use rune::{Cx, El};

    fn view(s: &App, cx: &mut Cx<App>) -> El {
        crate::shell::view(s, cx, &crate::theme::theme(true))
    }

    #[test]
    fn a_search_result_opens_its_page_scrolled_to_the_setting() {
        let mut app = App::new();
        app.navigate(Route::Settings("general".into()));
        let mut rt = rune::Runtime::new(app, view, (1100., 460.), rune::Env::new(true, 1.));
        let settle = |rt: &mut rune::Runtime<App>| {
            for _ in 0..90 {
                rt.frame(1. / 60.);
            }
        };
        let rect = |rt: &rune::Runtime<App>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
        let in_view = |rt: &rune::Runtime<App>, title: &str| {
            let viewport = rect(rt, "settings-scroll-general").expect("FAILED: the page scrolls");
            let target = rect(rt, &super::title_key(title)).expect("FAILED: the setting's title is keyed");
            let mid = target[1] + target[3] / 2.;
            mid > viewport[1] && mid < viewport[1] + viewport[3]
        };
        settle(&mut rt);
        assert!(!in_view(&rt, "Quit shortcut"), "FAILED: the setting starts below the fold");
        rt.update(|s, _| crate::settings::open_setting(s, "general", "Quit shortcut"));
        settle(&mut rt);
        assert!(in_view(&rt, "Quit shortcut"), "FAILED: opening the result scrolls the setting into view");
        assert!(rt.state.ui.settings.reveal.is_none(), "FAILED: the reveal runs once");
        assert!(!in_view(&rt, "Thread notifications"), "FAILED: the first setting is scrolled away");
        rt.update(|s, _| crate::settings::open_setting(s, "general", "Thread notifications"));
        settle(&mut rt);
        assert!(in_view(&rt, "Thread notifications"), "FAILED: a second result on the same page scrolls too");
        assert!(rt.elements().iter().any(|e| e.focused && e.path.contains("setting-control-thread notifications")));
    }

    /// Web settings this client doesn't draw yet; their results open the page without scrolling.
    const UNBUILT: &[&str] = &[];
    /// Drawn only in other states: the desktop CLI row, the managed host's local environment,
    /// Linked environments and skipped workflow runs behind their Labs flags, Cursor's keychain
    /// usage on macOS, T3 Connect's rows while signed in, and Labs rows behind a server capability.
    const HIDDEN_HERE: &[&str] = &[
        "Agent feedback",
        "Cursor account usage",
        "Fast worktree checkout",
        "Hold webhooks while offline",
        "Linked environments",
        "Local environment",
        "Publish agent activity",
        "Skipped runs kept",
        "t3 command",
    ];

    #[test]
    fn every_search_result_has_a_keyed_setting_to_scroll_to() {
        let mut app = App::new();
        app.navigate(Route::Settings("general".into()));
        let mut rt = rune::Runtime::new(app, view, (1100., 900.), rune::Env::new(true, 1.));
        let mut missing = Vec::new();
        for item in crate::settings::search::items() {
            rt.update(|s, _| {
                s.ui.settings.project = (item.to == "projects").then(|| crate::data::s(&s.state().projects[0], "id").to_owned());
                if item.to == "secrets" {
                    crate::settings::secrets::scene(s, false);
                }
                crate::settings::open_setting(s, &item.to, &item.title);
            });
            rt.frame(1. / 60.);
            let key = super::title_key(super::search::reveal(&item.to, &item.title));
            if !rt.elements().iter().any(|e| e.key.as_deref() == Some(key.as_str())) {
                missing.push(item.title.as_str());
            }
        }
        missing.retain(|title| !HIDDEN_HERE.contains(title));
        missing.sort_unstable();
        assert_eq!(missing, UNBUILT, "FAILED: unkeyed search titles {missing:?}");
    }
}

#[cfg(test)]
mod resource_tests {
    use crate::{App, Route, data::Source};
    use serde_json::json;

    #[test]
    fn switching_environment_moves_the_pages_subscriptions() {
        let mut s = App::new();
        s.src = Source::Live(s5_net::Net::in_memory("http://local.test"));
        s.ui.env.saved.push(crate::env::Saved { id: "box".into(), label: "Box".into(), base: "http://box.test".into(), bearer: String::new() });
        crate::env::park(&mut s, "box", Source::Live(s5_net::Net::in_memory("http://box.test")));
        // Set directly: navigating to Settings would bring this machine back into focus.
        s.route = Route::Settings("devices".into());
        let watching = |s: &mut App, key: &str| crate::env::net_of(s, key).is_some_and(|net| net.watching("subscribeDeviceState", json!({})));
        super::poll(&mut s);
        assert!(watching(&mut s, crate::env::LOCAL));
        crate::env::switch(&mut s, "box");
        super::poll(&mut s);
        assert!(watching(&mut s, "box"), "FAILED: the newly focused environment is subscribed");
        assert!(!watching(&mut s, crate::env::LOCAL), "FAILED: the old environment's subscription is dropped");
    }
}
