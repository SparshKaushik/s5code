//! Web `IssueTrackerSettings`: standalone issue trackers (Linear, Jira) for the settings
//! environment. Each is connected with a credential the server keeps, and the environment's
//! projects are bound to the tracker's scopes so their issues list beside the git host's.

use std::collections::{HashMap, HashSet};

use rune::{Cursor, El, TextEdit, Tx, col, el, icon, row, text};
use serde_json::{Map, Value, json};

use super::super::controls as c;
use crate::data::s as field;
use crate::icons as i;
use crate::kit::{self, Menu, MenuEntry, MenuItem, Placement};
use crate::theme::{self, AlphaMul, T, radius};
use crate::{App, Route};

/// MAX_ISSUE_TRACKER_ADDITIONAL_SCOPES.
const MAX_ADDITIONAL: usize = 250;
const TITLE: &str = "Issue trackers";

#[derive(Default)]
pub struct Ui {
    /// The environment the list was asked of, and its answer once it came.
    asked: Option<String>,
    list: Option<Result<Value, String>>,
    read: Option<(String, u64)>,
    /// Expanded rows, by `row_id`.
    open: HashSet<String>,
    /// Credential drafts by `"{row}/{field}"`; the secret is the field `"secret"`, and the new
    /// account's form is the row `"{row}+add"`.
    drafts: HashMap<String, TextEdit>,
    /// Rows whose "Another account" form is open.
    adding: HashSet<String>,
    /// The form whose connect failed, and why.
    failure: Option<(String, String)>,
    connecting: Option<(String, u64, String)>,
    /// A project's picks shown while their bind saves and the list reads again.
    held: HashMap<(String, String), Vec<String>>,
    binding: Option<(String, u64, String, String)>,
    /// The open scope picker: the row and the project.
    menu: Option<(String, String)>,
    /// The page was showing last poll; coming back reads the list again.
    shown: bool,
}

fn ui(s: &mut App) -> &mut Ui {
    &mut s.ui.settings.source_control.issue_trackers
}

fn row_id(tracker: &Value) -> String {
    format!("{}-{}", field(tracker, "tracker"), field(tracker, "accountId"))
}

fn adding_id(row: &str) -> String {
    format!("{row}+add")
}

/// `issueTrackerBindings`: every project's binding, whichever account it was made with.
pub(crate) fn bindings(list: &Value) -> Map<String, Value> {
    let mut out = list["bindings"].as_object().cloned().unwrap_or_default();
    out.extend(list["accountBindings"].as_object().cloned().unwrap_or_default());
    out
}

fn binding_is_for(binding: &Value, tracker: &Value) -> bool {
    binding["tracker"] == tracker["tracker"] && binding["accountId"].as_str() == tracker["accountId"].as_str()
}

/// `issueTrackerSummary`: the line under a tracker's name.
pub(crate) fn summary(tracker: &Value, bindings: &Map<String, Value>) -> String {
    if tracker["connected"] != true {
        // Mid-sentence case, keeping an acronym: "personal API key", "API token".
        let credential: Vec<String> = field(&tracker["credential"], "label").split(' ').map(|w| if w == w.to_uppercase() { w.to_string() } else { w.to_lowercase() }).collect();
        return format!("Not connected. Add your {} to list its issues.", credential.join(" "));
    }
    let Some(account) = tracker["account"].as_str() else {
        return tracker["detail"].as_str().unwrap_or("The saved credential was rejected.").to_string();
    };
    match bindings.values().filter(|b| binding_is_for(b, tracker)).count() {
        0 => format!(
            "Connected as {account} · no projects linked yet. Link one to a {} {} to list its issues.",
            field(tracker, "displayName"),
            field(tracker, "scopeNoun")
        ),
        1 => format!("Connected as {account} · 1 project linked"),
        n => format!("Connected as {account} · {n} projects linked"),
    }
}

/// `boundIssueTrackerScopes`: the scopes a project reads through this account, primary first.
pub(crate) fn bound(tracker: &Value, binding: Option<&Value>) -> Vec<String> {
    let Some(b) = binding.filter(|b| binding_is_for(b, tracker)) else { return Vec::new() };
    std::iter::once(&b["scope"]).chain(b["additionalScopes"].as_array().into_iter().flatten()).filter_map(Value::as_str).map(str::to_string).collect()
}

/// `issueTrackerBindingFor`: the kept scopes stay in front, so the primary only changes when it
/// is dropped.
pub(crate) fn binding_for(tracker: &Value, current: &[String], scopes: &[String]) -> Value {
    let kept: Vec<&String> = current.iter().filter(|k| scopes.contains(k)).collect();
    let ordered: Vec<&String> = kept.iter().copied().chain(scopes.iter().filter(|k| !kept.contains(k))).collect();
    let Some((scope, rest)) = ordered.split_first() else { return Value::Null };
    let mut out = json!({"tracker": tracker["tracker"], "scope": scope});
    if let Some(account) = tracker["accountId"].as_str() {
        out["accountId"] = json!(account);
    }
    if !rest.is_empty() {
        out["additionalScopes"] = json!(rest);
    }
    out
}

/// `issueTrackerBindInput`: an unbind names the account it leaves.
pub(crate) fn bind_input(project: &str, tracker: &Value, binding: Value) -> Value {
    match tracker["accountId"].as_str() {
        Some(account) if binding.is_null() => json!({"projectId": project, "binding": null, "accountId": account}),
        _ => json!({"projectId": project, "binding": binding}),
    }
}

/// `issueTrackerScopeOptions`: the offered scopes and any bound one the tracker no longer offers;
/// past the limit only the bound stay pickable.
pub(crate) fn scope_options(tracker: &Value, bound: &[String]) -> Vec<(String, String, bool)> {
    let offered: Vec<(String, String)> = tracker["scopes"].as_array().into_iter().flatten().map(|s| (field(s, "key").to_string(), field(s, "name").to_string())).collect();
    let full = bound.len() > MAX_ADDITIONAL;
    let unknown = bound.iter().filter(|k| !offered.iter().any(|(o, _)| o == *k)).map(|k| (k.clone(), k.clone()));
    offered.clone().into_iter().chain(unknown).map(|(key, name)| {
        let addable = !full || bound.contains(&key);
        (key, name, addable)
    }).collect()
}

fn has_teams(tracker: &Value, bindings: &Map<String, Value>) -> bool {
    tracker["scopes"].as_array().is_some_and(|s| !s.is_empty()) || bindings.values().any(|b| binding_is_for(b, tracker))
}

/// The rows: each tracker, then its added accounts.
fn rows(list: &Value) -> Vec<(Value, bool)> {
    let accounts = list["accounts"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut out = Vec::new();
    for tracker in list["trackers"].as_array().into_iter().flatten() {
        let added: Vec<&Value> = accounts.iter().filter(|a| a["tracker"] == tracker["tracker"]).collect();
        // Another account is added from the first one's row, which stays while any is connected.
        let addable = tracker["connected"] == true || !added.is_empty();
        out.push((tracker.clone(), addable));
        out.extend(added.into_iter().map(|a| (a.clone(), false)));
    }
    out
}

/// Why connecting failed, in the tracker's own words (`IssueTrackerConnectionError.detail`).
fn connect_failure(cause: &Value) -> String {
    let reasons = cause.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(cause));
    reasons
        .iter()
        .find_map(|r| {
            let e = if r["_tag"] == "Fail" { &r["error"] } else { r };
            e["detail"].as_str().filter(|d| !d.is_empty()).map(str::to_string)
        })
        .unwrap_or_else(|| crate::shell::palette::error_message(cause, "The request failed."))
}

// ---- requests ---------------------------------------------------------------------------

fn environment(s: &App) -> String {
    super::super::permissions::target(s)
}

fn on_page(s: &App) -> bool {
    matches!(&s.route, Route::Settings(p) if p == "source-control")
}

fn load(s: &mut App) {
    let env = environment(s);
    ui(s).asked = Some(env.clone());
    match crate::env::net_of(s, &env).map(|n| n.request("issueTrackers.list", json!({}))) {
        Some(id) => ui(s).read = Some((env, id)),
        None => {
            let u = ui(s);
            u.read = None;
            u.list = (!crate::host::live()).then(|| crate::pages::fixture("issue-trackers.json")).flatten().map(Ok);
        }
    }
}

fn take(s: &mut App, env: &str, id: u64) -> Option<Result<Value, Value>> {
    crate::env::net_of(s, env).and_then(|n| n.take_reply(id))
}

pub fn poll(s: &mut App) -> bool {
    let mut changed = false;
    let here = on_page(s);
    let env = environment(s);
    if here && ui(s).asked.as_deref() != Some(env.as_str()) {
        *ui(s) = Ui::default();
        load(s);
        changed = true;
    } else if here && !ui(s).shown && ui(s).read.is_none() {
        load(s);
    }
    ui(s).shown = here;
    if let Some((env, id)) = ui(s).read.clone()
        && let Some(reply) = take(s, &env, id)
    {
        let u = ui(s);
        u.read = None;
        match reply {
            Ok(list) => {
                u.list = Some(Ok(list));
                if u.binding.is_none() {
                    u.held.clear();
                }
            }
            // A refresh that fails keeps the list it had.
            Err(e) if u.list.is_none() => u.list = Some(Err(crate::shell::palette::error_message(&e, "The request failed."))),
            Err(_) => u.held.clear(),
        }
        changed = true;
    }
    if let Some((env, id, form)) = ui(s).connecting.clone()
        && let Some(reply) = take(s, &env, id)
    {
        let u = ui(s);
        u.connecting = None;
        match reply {
            Ok(_) => {
                u.drafts.remove(&format!("{form}/secret"));
                if let Some(row) = form.strip_suffix("+add") {
                    u.adding.remove(row);
                    u.drafts.retain(|k, _| !k.starts_with(&format!("{form}/")));
                }
                load(s);
            }
            Err(e) => {
                u.failure = Some((form, connect_failure(&e)));
                load(s);
            }
        }
        changed = true;
    }
    if let Some((env, id, row, project)) = ui(s).binding.clone()
        && let Some(reply) = take(s, &env, id)
    {
        ui(s).binding = None;
        if let Err(e) = reply {
            ui(s).held.remove(&(row, project));
            let detail = crate::shell::palette::error_message(&e, "The request failed.");
            crate::shell::palette::toast_error(s, "Could not link the project", Some(&detail));
        }
        load(s);
        changed = true;
    }
    changed
}

fn retry(s: &mut App) {
    ui(s).list = None;
    load(s);
}

fn tracker_of(s: &App, row: &str) -> Option<Value> {
    let list = s.ui.settings.source_control.issue_trackers.list.as_ref()?.as_ref().ok()?;
    rows(list).into_iter().map(|(t, _)| t).find(|t| row_id(t) == row)
}

fn draft_text(u: &Ui, form: &str, key: &str) -> String {
    u.drafts.get(&format!("{form}/{key}")).map_or_else(String::new, |e| e.text.trim().to_string())
}

/// Saves the credential (or with `token` empty, removes it) for the row, or adds an account
/// from its form.
fn connect(s: &mut App, row: &str, adding: bool, token: Option<String>) {
    let Some(tracker) = tracker_of(s, row) else { return };
    if ui(s).connecting.is_some() {
        return;
    }
    let form = if adding { adding_id(row) } else { row.to_string() };
    let fields: Vec<(String, String)> = tracker["credential"]["fields"].as_array().into_iter().flatten().map(|f| (field(f, "key").to_string(), field(f, "label").to_string())).collect();
    let values: Vec<(String, String)> = {
        let u = ui(s);
        fields.iter().map(|(key, _)| {
            let saved = tracker["fields"][key].as_str().unwrap_or_default().to_string();
            let typed = u.drafts.get(&format!("{form}/{key}")).map(|e| e.text.trim().to_string());
            (key.clone(), typed.unwrap_or(if adding { String::new() } else { saved }))
        }).collect()
    };
    if token.is_some()
        && let Some((_, label)) = fields.iter().zip(&values).find(|(_, (_, v))| v.is_empty()).map(|(f, _)| f)
    {
        ui(s).failure = Some((form, format!("Enter the {} first.", label.to_lowercase())));
        return;
    }
    let mut input = json!({"tracker": tracker["tracker"], "token": token});
    if adding {
        input["addAccount"] = json!(true);
    } else if let Some(account) = tracker["accountId"].as_str() {
        input["accountId"] = json!(account);
    }
    if token.is_some() && !fields.is_empty() {
        input["fields"] = Value::Object(values.into_iter().map(|(k, v)| (k, json!(v))).collect());
    }
    let env = environment(s);
    ui(s).failure = None;
    match crate::env::net_of(s, &env).map(|n| n.request("issueTrackers.connect", input)) {
        Some(id) => ui(s).connecting = Some((env, id, form)),
        None => ui(s).failure = Some((form, "Actions need a connected environment.".into())),
    }
}

fn submit_secret(s: &mut App, row: &str, adding: bool) {
    let form = if adding { adding_id(row) } else { row.to_string() };
    let token = draft_text(ui(s), &form, "secret");
    if !token.is_empty() {
        connect(s, row, adding, Some(token));
    }
}

fn bind(s: &mut App, row: &str, project: &str, scope: &str) {
    let Some(tracker) = tracker_of(s, row) else { return };
    let u = ui(s);
    if u.binding.is_some() {
        return;
    }
    let Some(Ok(list)) = u.list.as_ref() else { return };
    let current = u.held.get(&(row.to_string(), project.to_string())).cloned().unwrap_or_else(|| bound(&tracker, bindings(list).get(project)));
    let mut picks = current.clone();
    match picks.iter().position(|k| k == scope) {
        Some(at) => {
            picks.remove(at);
        }
        None => picks.push(scope.to_string()),
    }
    let binding = binding_for(&tracker, &current, &picks);
    let shown = bound(&tracker, Some(&binding).filter(|b| !b.is_null()));
    let input = bind_input(project, &tracker, binding);
    let env = environment(s);
    match crate::env::net_of(s, &env).map(|n| n.request("issueTrackers.bindProject", input)) {
        Some(id) => {
            let u = ui(s);
            u.held.insert((row.to_string(), project.to_string()), shown);
            u.binding = Some((env, id, row.to_string(), project.to_string()));
        }
        None => crate::shell::palette::toast_error(s, "Could not link the project", Some("Actions need a connected environment.")),
    }
}

// ---- view -------------------------------------------------------------------------------

/// The "Issue trackers" section, keyed for search even while it loads.
pub fn view(s: &App, t: &T) -> Vec<El> {
    let u = &s.ui.settings.source_control.issue_trackers;
    match &u.list {
        None => {
            let body = col().w_full().px(16.0).py(12.0).gap(12.0).child(kit::skeleton(160.0, 16.0, t)).child(el().w_full().h(32.0).radius(6.0).fill(t.c.accent));
            vec![c::section(TITLE, vec![body], t)]
        }
        Some(Err(error)) => {
            let retry = kit::Button::new("Retry").variant("outline").size("xs").on_press(retry).build(t);
            vec![c::section(TITLE, vec![settings_row(t, plain("Could not load issue trackers", t), Some(small(error.clone(), t)), Some(retry))], t)]
        }
        Some(Ok(list)) => {
            let all = bindings(list);
            let accounts = crate::pages::issues::capability(s, &environment(s), "issueTrackerAccounts");
            let rows: Vec<El> = rows(list).into_iter().map(|(tracker, addable)| tracker_row(s, t, &tracker, &all, accounts && addable && tracker["accountId"].is_null())).collect();
            if rows.is_empty() {
                // Nothing to connect; the title stays so search still lands here.
                return vec![el().w_full().key(super::super::title_key(TITLE))];
            }
            vec![c::section(TITLE, rows, t)]
        }
    }
}

fn plain(copy: &str, t: &T) -> El {
    text(copy.to_string()).font(theme::SM_MEDIUM).color(t.c.foreground)
}

fn small(copy: String, t: &T) -> El {
    text(copy).font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground).wrap()
}

fn settings_row(_t: &T, title: El, description: Option<El>, control: Option<El>) -> El {
    let mut copy = col().grow(1.0).min_w(0.0).gap(4.0).child(title);
    if let Some(description) = description {
        copy = copy.child(description);
    }
    let mut out = row().w_full().py(10.0).gap(24.0).center_y().child(copy);
    if let Some(control) = control {
        out = out.child(control);
    }
    out
}

fn can_edit(s: &App) -> bool {
    super::super::permissions::can_on(s, &environment(s), "settings:write")
}

fn tracker_row(s: &App, t: &T, tracker: &Value, all: &Map<String, Value>, can_add: bool) -> El {
    let u = &s.ui.settings.source_control.issue_trackers;
    let id = row_id(tracker);
    let usable = tracker["connected"] == true && tracker["account"].is_string();
    let expanded = u.open.contains(&id);
    let name = field(tracker, "displayName").to_string();
    let mark = el()
        .size(20.0, 20.0)
        .center()
        .child(icon(crate::pages::issues::tracker_icon(field(tracker, "tracker")), 18.0).color(t.c.foreground.alpha_mul(0.8)))
        .child(el().size(8.0, 8.0).radius(radius::FULL).fill(if usable { t.c.success } else { t.c.muted_foreground.alpha_mul(0.35) }).border(2.0, t.c.background).pin(Some(-2.0), Some(-2.0), None, None));
    let mut heading = row().w_full().gap(8.0).center_y().flex_wrap().child(mark).child(text(name.clone()).font(theme::SM_MEDIUM).color(t.c.foreground).truncate());
    if let Some(workspace) = tracker["workspace"].as_str().filter(|w| !w.is_empty()) {
        heading = heading.child(text(workspace.to_string()).font(theme::TEXT_XS).color(t.c.muted_foreground).truncate());
    }
    if tracker["connected"] == true && tracker["account"].is_null() {
        heading = heading.child(kit::badge("Credential rejected", "destructive", "sm", t));
    }
    let toggle = id.clone();
    let chevron = kit::Button::new(format!("Toggle {name} details"))
        .variant("ghost-muted")
        .size("icon-xs")
        .icon(if expanded { &i::CHEVRON_UP } else { &i::CHEVRON_DOWN })
        .on_press(move |s: &mut App| {
            let open = &mut ui(s).open;
            if !open.remove(&toggle) {
                open.insert(toggle.clone());
            }
        })
        .build(t)
        .expanded(expanded);
    let head = row()
        .key(format!("issue-tracker-{id}"))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(col().grow(1.0).min_w(0.0).gap(4.0).child(heading).child(small(summary(tracker, all), t)))
        .child(chevron);
    if !expanded {
        return head;
    }
    let locked = !can_edit(s) || u.connecting.is_some();
    let mut body = col().w_full().px(16.0).pb(16.0).pt(4.0).children(field_rows(s, t, tracker, &id, locked));
    body = body.child(secret_row(s, t, tracker, &id, false, locked));
    if usable {
        body = body.children(project_rows(s, t, tracker, all, &id, !can_edit(s)));
    }
    if can_add {
        body = body.children(add_account(s, t, tracker, &id, locked));
    }
    col().w_full().child(head).child(body)
}

/// `CredentialFieldRows`: what a tracker needs beside its secret, such as a Jira site and email.
fn field_rows(s: &App, t: &T, tracker: &Value, form_row: &str, locked: bool) -> Vec<El> {
    let u = &s.ui.settings.source_control.issue_trackers;
    let adding = form_row.ends_with("+add");
    tracker["credential"]["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let key = format!("{form_row}/{}", field(f, "key"));
            let saved = if adding { "" } else { tracker["fields"][field(f, "key")].as_str().unwrap_or_default() };
            let edit = u.drafts.get(&key).cloned().unwrap_or_else(|| TextEdit::new(saved));
            let owned = key.clone();
            let input = kit::Input::new(&edit)
                .size("sm")
                .placeholder(f["placeholder"].as_str().unwrap_or_default())
                .disabled(locked)
                .on_edit(move |s: &mut App| ui(s).drafts.entry(owned.clone()).or_insert_with(|| edit.clone()))
                .build(t)
                .single_line()
                .key(format!("issue-tracker-field-{key}"))
                .label(field(f, "label").to_string());
            settings_row(t, plain(field(f, "label"), t), None, Some(el().w(224.0).child(input)))
        })
        .collect()
}

fn secret_input(s: &App, t: &T, form: &str, placeholder: &str, locked: bool, rid: &str, adding: bool) -> El {
    let key = format!("{form}/secret");
    let edit = s.ui.settings.source_control.issue_trackers.drafts.get(&key).cloned().unwrap_or_else(|| TextEdit::new(String::new()).secure());
    let (owned, rid) = (key.clone(), rid.to_string());
    kit::Input::new(&edit)
        .size("sm")
        .placeholder(placeholder)
        .disabled(locked)
        .on_edit(move |s: &mut App| ui(s).drafts.entry(owned.clone()).or_insert_with(|| TextEdit::new(String::new()).secure()))
        .on_submit(move |s: &mut App, _: &mut Tx| submit_secret(s, &rid, adding))
        .build(t)
        .single_line()
        .secure()
        .key(format!("issue-tracker-secret-{form}"))
}

fn failure_line(u: &Ui, form: &str, t: &T) -> Option<El> {
    let (at, message) = u.failure.as_ref()?;
    (at == form).then(|| text(message.clone()).font(theme::TEXT_XS.lh(18.0)).color(t.c.destructive).wrap())
}

/// The credential: "Stored on the server.", a link to create one, and Disconnect.
fn secret_row(s: &App, t: &T, tracker: &Value, rid: &str, adding: bool, locked: bool) -> El {
    let u = &s.ui.settings.source_control.issue_trackers;
    let label = field(&tracker["credential"], "label").to_string();
    let mut description = row_desc(t, small("Stored on the server.".into(), t));
    if let Some(url) = tracker["credential"]["helpUrl"].as_str().filter(|u| !u.is_empty()) {
        let url = url.to_string();
        description = description.child(
            row()
                .gap(2.0)
                .center_y()
                .role("link")
                .label("Create one")
                .cursor(Cursor::Pointer)
                .child(text("Create one").font(theme::TEXT_XS).color(t.c.foreground))
                .child(icon(&i::EXTERNAL_LINK, 12.0).color(t.c.muted_foreground))
                .on_press_tx(move |s: &mut App, tx: &mut Tx| crate::panel::pull_requests::open_link(s, tx, &url)),
        );
    }
    let description = col().gap(2.0).child(description).children(failure_line(u, rid, t));
    let connected = tracker["connected"] == true;
    let mut control = row().w(224.0).gap(8.0).center_y().child(secret_input(s, t, rid, if connected { "Stored secret" } else { "Not set" }, locked, rid, adding).grow(1.0).min_w(0.0).label(label.clone()));
    if connected {
        let (owned, name) = (rid.to_string(), field(tracker, "displayName").to_string());
        control = control.child(
            kit::Button::new(format!("Disconnect {name}"))
                .variant("ghost-destructive")
                .size("icon-sm")
                .icon(&i::X)
                .disabled(locked)
                .on_press(move |s: &mut App| connect(s, &owned, false, None))
                .build(t),
        );
    }
    settings_row(t, plain(&label, t), Some(description), Some(control))
}

fn row_desc(_t: &T, first: El) -> El {
    row().gap(4.0).center_y().flex_wrap().child(first)
}

/// `ProjectBindings`: one picker per project of the environment, of the scopes it reads.
fn project_rows(s: &App, t: &T, tracker: &Value, all: &Map<String, Value>, rid: &str, locked: bool) -> Vec<El> {
    let env = environment(s);
    let state = s.state();
    let projects: Vec<&Value> = state.projects.iter().filter(|p| crate::env::of(s, p) == env).collect();
    if projects.is_empty() || !has_teams(tracker, all) {
        return Vec::new();
    }
    let name = field(tracker, "displayName");
    let noun = field(tracker, "scopeNoun");
    let mut out = vec![settings_row(
        t,
        plain("Projects", t),
        Some(small(
            format!("Pick one or more {name} {noun}s for each project. Their issues list beside the repository's own, and agents file new issues in the first one unless asked for another."),
            t,
        )),
        None,
    )];
    for project in projects {
        let title = project["title"].as_str().unwrap_or("Untitled project");
        out.push(settings_row(t, text(title.to_string()).font(theme::TEXT_SM).color(t.c.foreground).truncate(), None, Some(scope_picker(s, t, tracker, all, rid, field(project, "id"), title, locked).build(&kit::theme(t), &mut Vec::new()))));
    }
    out
}

fn picks(s: &App, tracker: &Value, all: &Map<String, Value>, rid: &str, project: &str) -> Vec<String> {
    let u = &s.ui.settings.source_control.issue_trackers;
    u.held.get(&(rid.to_string(), project.to_string())).cloned().unwrap_or_else(|| bound(tracker, all.get(project)))
}

/// The multi-select of a project's scopes; its list mounts through `overlays`.
#[allow(clippy::too_many_arguments)]
fn scope_picker(s: &App, t: &T, tracker: &Value, all: &Map<String, Value>, rid: &str, project: &str, title: &str, locked: bool) -> Menu {
    let u = &s.ui.settings.source_control.issue_trackers;
    let value = picks(s, tracker, all, rid, project);
    let busy = locked || u.binding.is_some() || (u.read.is_some() && !u.held.is_empty());
    let shown = if value.is_empty() {
        "Not bound".to_string()
    } else {
        let names = tracker["scopes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        value.iter().map(|k| names.iter().find(|s| field(s, "key") == k.as_str()).map_or(k.as_str(), |s| field(s, "name"))).collect::<Vec<_>>().join(", ")
    };
    let (r, p) = (rid.to_string(), project.to_string());
    let trigger = rune::row()
        .key(format!("issue-tracker-bind-{rid}-{project}"))
        .w(224.0)
        .h(28.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .border(1.0, t.c.input)
        .role("button")
        .label(format!("{} {} for {title}", field(tracker, "displayName"), field(tracker, "scopeNoun")))
        .child(text(shown).font(theme::TEXT_SM).color(if value.is_empty() { t.c.muted_foreground } else { t.c.foreground }).truncate().grow(1.0).shrink().min_w(0.0))
        .child(icon(&i::CHEVRONS_UP_DOWN, 14.0).color(t.c.muted_foreground));
    let trigger = if busy {
        trigger.disabled(true).opacity(0.64)
    } else {
        trigger.cursor(Cursor::Pointer).hover(t.c.accent.alpha_mul(0.5)).on_press(move |s: &mut App| {
            let u = ui(s);
            let at = (r.clone(), p.clone());
            u.menu = if u.menu.as_ref() == Some(&at) { None } else { Some(at) };
        })
    };
    let entries = scope_options(tracker, &value)
        .into_iter()
        .map(|(key, name, addable)| {
            let (r, p, k) = (rid.to_string(), project.to_string(), key.clone());
            MenuEntry::item(MenuItem::new(format!("{name} ({key})")).checked(value.contains(&key)).disabled(!addable || busy).on_select(move |s: &mut App| bind(s, &r, &p, &k)))
        })
        .collect();
    let open = u.menu.as_ref().is_some_and(|(mr, mp)| mr == rid && mp == project);
    Menu::new(format!("issue-tracker-bind-menu-{rid}-{project}")).trigger(trigger).placement(Placement::BottomEnd).min_width(224.0).open(open).on_close(|s: &mut App| ui(s).menu = None).entries(entries)
}

/// The open scope picker's list, anchored to the trigger the section mounted.
pub fn overlays(s: &App, t: &T, layers: &mut Vec<El>) {
    let u = &s.ui.settings.source_control.issue_trackers;
    let (Some((row, project)), Some(Ok(list))) = (u.menu.as_ref(), u.list.as_ref()) else { return };
    if !on_page(s) {
        return;
    }
    let Some(tracker) = rows(list).into_iter().map(|(t, _)| t).find(|t| row_id(t) == *row) else { return };
    let title = s.state().projects.iter().find(|p| field(p, "id") == project.as_str()).and_then(|p| p["title"].as_str()).unwrap_or("Untitled project").to_string();
    let locked = !can_edit(s);
    scope_picker(s, t, &tracker, &bindings(list), row, project, &title, locked).build(&kit::theme(t), layers);
}

/// `AddAccountRow`: "Add account" opens a second credential form under the first account.
fn add_account(s: &App, t: &T, tracker: &Value, rid: &str, locked: bool) -> Vec<El> {
    let u = &s.ui.settings.source_control.issue_trackers;
    let name = field(tracker, "displayName").to_string();
    if !u.adding.contains(rid) {
        let owned = rid.to_string();
        let add = kit::Button::new("Add account")
            .variant("outline")
            .size("xs")
            .icon(&i::PLUS)
            .disabled(locked)
            .on_press(move |s: &mut App| {
                ui(s).adding.insert(owned.clone());
            })
            .build(t);
        return vec![settings_row(t, plain("Another account", t), Some(small(format!("Connect a second {name} workspace or user."), t)), Some(add))];
    }
    let form = adding_id(rid);
    let mut out = field_rows(s, t, tracker, &form, locked);
    let description = col().gap(2.0).child(small(format!("For the new {name} account."), t)).children(failure_line(u, &form, t));
    let label = field(&tracker["credential"], "label").to_string();
    let owned = rid.to_string();
    let cancel = kit::Button::new("Cancel").variant("ghost").size("xs").disabled(locked).on_press(move |s: &mut App| {
        let u = ui(s);
        u.adding.remove(&owned);
        let prefix = format!("{}/", adding_id(&owned));
        u.drafts.retain(|k, _| !k.starts_with(&prefix));
    }).build(t);
    let control = row_desc(t, secret_input(s, t, &form, "Not set", locked, rid, true).w(224.0).label(label.clone())).child(cancel);
    out.push(settings_row(t, plain(&label, t), Some(description), Some(control)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear(connected: bool, account: Value) -> Value {
        json!({"tracker": "linear", "displayName": "Linear", "scopeNoun": "team", "credential": {"label": "Personal API key"},
            "connected": connected, "account": account, "detail": null, "scopes": [{"key": "ENG", "name": "Engineering"}]})
    }

    #[test]
    fn summaries_follow_the_connection() {
        let none = Map::new();
        assert_eq!(summary(&linear(false, Value::Null), &none), "Not connected. Add your personal API key to list its issues.");
        assert_eq!(summary(&linear(true, Value::Null), &none), "The saved credential was rejected.");
        assert_eq!(summary(&linear(true, json!("mona")), &none), "Connected as mona · no projects linked yet. Link one to a Linear team to list its issues.");
        let bound = bindings(&json!({"bindings": {"p1": {"tracker": "linear", "scope": "ENG"}, "p2": {"tracker": "jira", "scope": "OPS"}},
            "accountBindings": {"p3": {"tracker": "linear", "accountId": "a2", "scope": "DES"}}}));
        assert_eq!(bound.len(), 3);
        assert_eq!(summary(&linear(true, json!("mona")), &bound), "Connected as mona · 1 project linked", "another account's binding is not this one's");
    }

    #[test]
    fn bindings_keep_the_primary_and_unbind_names_the_account() {
        let tracker = json!({"tracker": "linear", "accountId": "a2", "scopes": []});
        let held = json!({"tracker": "linear", "accountId": "a2", "scope": "ENG", "additionalScopes": ["DES"]});
        assert_eq!(bound(&tracker, Some(&held)), ["ENG", "DES"]);
        assert!(bound(&json!({"tracker": "linear"}), Some(&held)).is_empty(), "the first account does not read the second's binding");
        let next = binding_for(&tracker, &["ENG".into(), "DES".into()], &["OPS".into(), "DES".into()]);
        assert_eq!(next, json!({"tracker": "linear", "accountId": "a2", "scope": "DES", "additionalScopes": ["OPS"]}));
        assert!(binding_for(&tracker, &["ENG".into()], &[]).is_null());
        assert_eq!(bind_input("p1", &tracker, Value::Null), json!({"projectId": "p1", "binding": null, "accountId": "a2"}));
        assert_eq!(bind_input("p1", &json!({"tracker": "linear"}), Value::Null), json!({"projectId": "p1", "binding": null}));
    }

    #[test]
    fn scope_options_keep_a_bound_scope_the_tracker_dropped() {
        let options = scope_options(&linear(true, json!("mona")), &["GONE".into()]);
        assert_eq!(options, [("ENG".to_string(), "Engineering".to_string(), true), ("GONE".to_string(), "GONE".to_string(), true)]);
        let full: Vec<String> = (0..=MAX_ADDITIONAL).map(|n| format!("S{n}")).collect();
        assert!(!scope_options(&linear(true, json!("mona")), &full)[0].2, "past the limit only bound scopes stay pickable");
    }

    #[test]
    fn added_accounts_follow_their_tracker() {
        let list = json!({"trackers": [linear(true, json!("mona")), {"tracker": "jira", "connected": false}],
            "accounts": [{"tracker": "linear", "accountId": "a2", "connected": true, "account": "ops"}]});
        let shown: Vec<(String, bool)> = rows(&list).into_iter().map(|(t, add)| (row_id(&t), add)).collect();
        assert_eq!(shown, [("linear-".to_string(), true), ("linear-a2".to_string(), false), ("jira-".to_string(), false)]);
    }

    #[test]
    fn a_connect_failure_reads_the_trackers_words() {
        let cause = json!([{"_tag": "Fail", "error": {"_tag": "IssueTrackerConnectionError", "message": "linear connection failed: bad key", "detail": "bad key"}}]);
        assert_eq!(connect_failure(&cause), "bad key");
    }
}
