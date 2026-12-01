//! IssueDetailPanel: the picked issue beside the list, with its title and description edits,
//! state, labels, assignees, linked pull requests, activity, comment composer and thread links.

use rune::{Color, Cursor, El, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text};
use serde_json::{Value, json};

use crate::App;
use crate::data::{s as field, ts};
use crate::env::TAG;
use crate::icons as i;
use crate::kit::{self, Menu, MenuEntry, MenuItem, Placement};
use crate::theme::{self, AlphaMul, T, layout, radius};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Write {
    Title,
    Body,
    State,
    Labels,
    Assignees,
    Comment,
    React,
    Link,
    Unlink,
}

#[derive(Default)]
pub struct Ui {
    /// The issue as listed (tagged with its environment); its reference addresses every request.
    pub entry: Option<Value>,
    pub detail: Option<Value>,
    /// The first read failed, so there is nothing to show.
    pub error: Option<String>,
    /// A later read failed over the detail shown.
    pub refresh_error: Option<String>,
    read: Option<(String, u64)>,
    /// "Load older comments" in flight, the comments it put in front, and the cursor after them
    /// (`None` until it first answers, when the detail's own cursor leads).
    older: Option<(String, u64)>,
    pub earlier: Vec<Value>,
    cursor: Option<Option<String>>,
    writes: Vec<(String, u64, Write)>,
    pub title: Option<TextEdit>,
    pub body: Option<TextEdit>,
    pub comment: TextEdit,
    /// The composer replies to the customer rather than leaving an internal note.
    pub public: bool,
    /// The open menu: "state", "labels", "assignees", "audience" or "react:<subject>".
    pub menu: Option<String>,
    candidates: Option<Result<Value, String>>,
    candidates_read: Option<(String, u64)>,
    linked: Option<Result<Value, String>>,
    linked_read: Option<(String, u64)>,
    linked_asked: bool,
    /// The thread picker ("Link issue to a thread") and its search.
    pub picker: bool,
    pub picker_query: TextEdit,
}

fn ui(s: &mut App) -> &mut Ui {
    &mut s.ui.pages.issues.detail
}

/// IssueRef: what every issue request names.
pub(crate) fn reference(e: &Value) -> Value {
    json!({"projectId": e["projectId"], "tracker": e["tracker"], "host": e["host"], "scope": e["scope"], "key": e["key"]})
}

fn env_of(s: &App, e: &Value) -> String {
    e[TAG].as_str().map_or_else(|| s.ui.env.active.clone(), str::to_string)
}

/// `thread.issue.link`, a manual link of `thread` to the issue as `shown`.
pub(crate) fn link_command(shown: &Value, thread: &str) -> Value {
    json!({"type": "thread.issue.link", "threadId": thread, "tracker": shown["tracker"], "host": shown["host"], "scope": shown["scope"], "key": shown["key"],
        "projectId": shown["projectId"], "url": shown["url"], "displayKey": shown["displayKey"], "title": shown["title"], "source": "manual"})
}

pub(crate) fn unlink_command(shown: &Value, thread: &str) -> Value {
    json!({"type": "thread.issue.unlink", "threadId": thread, "tracker": shown["tracker"], "host": shown["host"], "scope": shown["scope"], "key": shown["key"]})
}

/// issueWriteAccess: the client's write scope, the issue inside a project's own scope, what the
/// tracker can do at all, and what it grants this account.
#[derive(Debug, PartialEq)]
pub(crate) struct Access {
    pub blocked: Option<&'static str>,
    pub comment: bool,
    pub edit: bool,
    pub labels: bool,
    pub assignees: bool,
    pub react: bool,
    /// The states the issue can move to; empty when the viewer may not move it.
    pub states: Vec<Value>,
}

pub(crate) fn access(d: &Value, can_write: bool) -> Access {
    let blocked = if !can_write {
        Some("Writing to this tracker needs the source-control write scope.")
    } else if d["writable"] != true {
        Some("This issue is outside every project's own scope, so it is read-only here.")
    } else {
        None
    };
    let may = |capability: &str, permission: &str| blocked.is_none() && d["capabilities"][capability] == true && d["viewerPermissions"][permission] == true;
    let states = if blocked.is_none() && d["viewerPermissions"]["setState"] == true {
        d["states"].as_array().into_iter().flatten().filter(|st| st["name"] != d["state"]["name"]).cloned().collect()
    } else {
        Vec::new()
    };
    Access {
        blocked,
        comment: may("comment", "comment"),
        edit: may("edit", "edit"),
        labels: may("labels", "labels"),
        assignees: may("assignees", "assignees"),
        react: blocked.is_none() && d["capabilities"]["reactions"] == true,
        states,
    }
}

fn capitalized(reason: &str) -> String {
    let words = reason.replace(['-', '_'], " ");
    let words = words.trim();
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// issueEventSentence: what the event did, after its actor.
pub(crate) fn event_sentence(e: &Value) -> String {
    let detail = e["detail"].as_str().filter(|d| !d.is_empty());
    match (field(e, "kind"), detail) {
        ("closed", Some(reason)) => format!("closed this as {}", capitalized(reason).to_lowercase()),
        ("closed", None) => "closed this".into(),
        ("reopened", _) => "reopened this".into(),
        ("labeled", Some(label)) => format!("added the {label} label"),
        ("labeled", None) => "added a label".into(),
        ("unlabeled", Some(label)) => format!("removed the {label} label"),
        ("unlabeled", None) => "removed a label".into(),
        ("assigned", Some(person)) => format!("assigned {person}"),
        ("assigned", None) => "assigned someone".into(),
        ("unassigned", Some(person)) => format!("unassigned {person}"),
        ("unassigned", None) => "unassigned someone".into(),
        ("renamed", Some(title)) => format!("renamed this to “{title}”"),
        ("renamed", None) => "renamed this".into(),
        ("referenced", Some(source)) => format!("referenced this from {source}"),
        ("referenced", None) => "referenced this".into(),
        (_, Some(state)) => format!("moved this to {state}"),
        (_, None) => "changed the state".into(),
    }
}

/// issueLabelsAfterPicks for one toggle: the whole set the tracker writes.
pub(crate) fn labels_after(d: &Value, name: &str) -> Vec<String> {
    let mut names: Vec<String> = d["labels"].as_array().into_iter().flatten().map(|l| field(l, "name").to_string()).collect();
    match names.iter().position(|n| n == name) {
        Some(at) => {
            names.remove(at);
        }
        None => names.push(name.to_string()),
    }
    names
}

/// issueAssigneesAfterPicks for one toggle: people already assigned are written by login, the
/// newly picked by the tracker's own id.
pub(crate) fn assignees_after(d: &Value, candidate: &Value) -> Vec<String> {
    let login = field(candidate, "login").to_lowercase();
    let held: Vec<String> = d["assignees"].as_array().into_iter().flatten().map(|a| field(a, "login").to_string()).collect();
    if held.iter().any(|h| h.to_lowercase() == login) {
        return held.into_iter().filter(|h| h.to_lowercase() != login).collect();
    }
    let id = candidate["id"].as_str().unwrap_or(field(candidate, "login")).to_string();
    held.into_iter().chain(std::iter::once(id)).collect()
}

/// Everyone the panel draws a face for.
pub(super) fn actors(u: &Ui) -> Vec<&Value> {
    let Some(d) = u.detail.as_ref() else { return Vec::new() };
    let list = |key: &'static str| d[key].as_array().into_iter().flatten();
    std::iter::once(&d["author"])
        .chain(list("assignees"))
        .chain(u.earlier.iter().chain(list("comments")).map(|c| &c["author"]))
        .chain(list("events").map(|e| &e["actor"]))
        .collect()
}

// ---- reads and writes -------------------------------------------------------------------

pub fn poll(s: &mut App) -> bool {
    let shown = s.ui.pages.issues.selected.clone();
    let moved = match (&shown, s.ui.pages.issues.detail.entry.as_ref()) {
        (Some(a), Some(b)) => !super::issues::same(a, b),
        (None, None) => false,
        _ => true,
    };
    let mut changed = false;
    if moved {
        *ui(s) = Ui { entry: shown.clone(), ..Ui::default() };
        if let Some(e) = shown {
            load(s, &e, false);
        }
        changed = true;
    }
    changed |= settle(s);
    want_extras(s);
    changed
}

fn load(s: &mut App, e: &Value, refresh: bool) {
    let env = env_of(s, e);
    let mut input = reference(e);
    if refresh {
        input["refresh"] = json!(true);
    }
    match crate::env::net_of(s, &env).map(|net| net.request("issues.detail", input)) {
        Some(id) => ui(s).read = Some((env, id)),
        None if !crate::host::live() => ui(s).detail = super::fixture("issue-detail.json"),
        None => ui(s).error = Some("Actions need a connected environment.".into()),
    }
}

fn settle(s: &mut App) -> bool {
    let mut changed = false;
    if let Some((env, id)) = ui(s).read.clone()
        && let Some(reply) = super::pull_requests::take(s, &env, id)
    {
        changed = true;
        let u = ui(s);
        u.read = None;
        match reply {
            Ok(detail) => {
                u.detail = Some(detail);
                u.error = None;
                u.refresh_error = None;
                u.earlier.clear();
                u.cursor = None;
            }
            Err(e) => {
                let message = super::issues::error_text(&e, "The issue could not be read.");
                if u.detail.is_some() {
                    u.refresh_error = Some(message);
                } else {
                    u.error = Some(message);
                }
            }
        }
    }
    if let Some((env, id)) = ui(s).older.clone()
        && let Some(reply) = super::pull_requests::take(s, &env, id)
    {
        changed = true;
        ui(s).older = None;
        match reply {
            Ok(page) => {
                let u = ui(s);
                let mut comments = page["comments"].as_array().cloned().unwrap_or_default();
                comments.extend(std::mem::take(&mut u.earlier));
                u.earlier = comments;
                u.cursor = Some(page["nextCursor"].as_str().map(str::to_string));
            }
            Err(e) => {
                let detail = super::issues::error_text(&e, "The tracker refused it.");
                crate::shell::palette::toast_error(s, "Older comments could not be read", Some(&detail));
            }
        }
    }
    for (env, id, kind) in std::mem::take(&mut ui(s).writes) {
        let Some(reply) = super::pull_requests::take(s, &env, id) else {
            ui(s).writes.push((env, id, kind));
            continue;
        };
        changed = true;
        match reply {
            Ok(_) => written(s, kind),
            Err(e) => {
                let hint = if matches!(kind, Write::Link | Write::Unlink) { "The server refused it." } else { "The tracker refused it." };
                let detail = super::issues::error_text(&e, hint);
                crate::shell::palette::toast_error(s, failure_title(kind), Some(&detail));
            }
        }
    }
    if let Some((env, id)) = ui(s).candidates_read.clone()
        && let Some(reply) = super::pull_requests::take(s, &env, id)
    {
        changed = true;
        let u = ui(s);
        u.candidates_read = None;
        u.candidates = Some(reply.map_err(|e| super::issues::error_text(&e, "The tracker refused it.")));
    }
    if let Some((env, id)) = ui(s).linked_read.clone()
        && let Some(reply) = super::pull_requests::take(s, &env, id)
    {
        changed = true;
        let u = ui(s);
        u.linked_read = None;
        u.linked = Some(reply.map_err(|e| super::issues::error_text(&e, "The server refused it.")));
    }
    changed
}

/// The threads linked to the issue, where the server reads them, and the label and assignee
/// candidates once their picker opens.
fn want_extras(s: &mut App) {
    let Some(e) = ui(s).entry.clone() else { return };
    let env = env_of(s, &e);
    if !ui(s).linked_asked && super::issues::capability(s, &env, "issueLinkedThreads") {
        ui(s).linked_asked = true;
        let input = json!({"tracker": e["tracker"], "host": e["host"], "scope": e["scope"], "key": e["key"]});
        if let Some(id) = crate::env::net_of(s, &env).map(|net| net.request("issues.linkedThreads", input)) {
            ui(s).linked_read = Some((env.clone(), id));
        }
    }
    let u = ui(s);
    let picking = u.menu.as_deref().is_some_and(|m| m == "labels" || m == "assignees");
    if !picking || u.candidates.is_some() || u.candidates_read.is_some() {
        return;
    }
    let input = json!({"projectId": e["projectId"], "tracker": e["tracker"], "host": e["host"], "scope": e["scope"]});
    match crate::env::net_of(s, &env).map(|net| net.request("issues.candidates", input)) {
        Some(id) => ui(s).candidates_read = Some((env, id)),
        // Fixtures have no tracker: the issue's own labels and people stand in.
        None => {
            let u = ui(s);
            let d = u.detail.clone().unwrap_or_default();
            let people: Vec<Value> = d["assignees"].as_array().into_iter().flatten().map(|a| json!({"login": a["login"], "name": a["name"], "id": a["login"]})).collect();
            u.candidates = Some(Ok(json!({"labels": d["labels"], "assignees": people, "truncated": false})));
        }
    }
}

fn writing(u: &Ui, kind: Write) -> bool {
    u.writes.iter().any(|w| w.2 == kind)
}

fn failure_title(kind: Write) -> &'static str {
    match kind {
        Write::Title | Write::Body => "The issue could not be updated",
        Write::State => "The state could not be changed",
        Write::Labels => "Could not change labels",
        Write::Assignees => "Could not change assignees",
        Write::Comment => "The comment could not be posted",
        Write::React => "The reaction could not be saved",
        Write::Link => "Could not link the issue",
        Write::Unlink => "Could not unlink the issue",
    }
}

/// Sends `method` for the shown issue with `extra` beside its reference; one write of a kind at a time.
fn write(s: &mut App, method: &str, extra: Value, kind: Write) {
    if writing(ui(s), kind) {
        return;
    }
    let Some(e) = ui(s).entry.clone() else { return };
    let env = env_of(s, &e);
    let mut input = reference(&e);
    if let (Some(base), Value::Object(more)) = (input.as_object_mut(), extra) {
        base.extend(more);
    }
    match crate::env::net_of(s, &env).map(|net| net.request(method, input)) {
        Some(id) => ui(s).writes.push((env, id, kind)),
        None => crate::shell::palette::toast_error(s, failure_title(kind), Some("Actions need a connected environment.")),
    }
}

/// A write landed: its draft closes, the detail reads again past the tracker's cache, and a change
/// the list shows reads the list again too.
fn written(s: &mut App, kind: Write) {
    let u = ui(s);
    match kind {
        Write::Title => u.title = None,
        Write::Body => u.body = None,
        Write::Comment => u.comment = TextEdit::default(),
        Write::Link => u.picker = false,
        _ => {}
    }
    if matches!(kind, Write::Link | Write::Unlink) {
        u.linked_asked = false;
        return;
    }
    let Some(e) = u.entry.clone() else { return };
    load(s, &e, true);
    if matches!(kind, Write::Title | Write::Body | Write::State | Write::Labels | Write::Assignees) {
        super::issues::refresh_lists(s);
    }
}

fn change_link(s: &mut App, thread: &str, unlink: bool) {
    let kind = if unlink { Write::Unlink } else { Write::Link };
    let u = ui(s);
    if u.writes.iter().any(|w| matches!(w.2, Write::Link | Write::Unlink)) {
        return;
    }
    let Some(e) = u.entry.clone() else { return };
    let shown = u.detail.clone().unwrap_or_else(|| e.clone());
    let env = env_of(s, &e);
    let command = if unlink { unlink_command(&shown, thread) } else { link_command(&shown, thread) };
    match crate::env::net_of(s, &env).map(|net| net.dispatch(command)) {
        Some(id) => ui(s).writes.push((env, id, kind)),
        None => crate::shell::palette::toast_error(s, failure_title(kind), Some("Actions need a connected environment.")),
    }
}

fn next_cursor(u: &Ui) -> Option<String> {
    match &u.cursor {
        Some(after) => after.clone(),
        None => u.detail.as_ref()?["commentsCursor"].as_str().map(str::to_string),
    }
}

fn load_older(s: &mut App) {
    let u = ui(s);
    if u.older.is_some() {
        return;
    }
    let (Some(cursor), Some(e)) = (next_cursor(u), u.entry.clone()) else { return };
    let env = env_of(s, &e);
    let mut input = reference(&e);
    input["cursor"] = json!(cursor);
    if let Some(id) = crate::env::net_of(s, &env).map(|net| net.request("issues.comments", input)) {
        ui(s).older = Some((env, id));
    }
}

fn refresh(s: &mut App) {
    let Some(e) = ui(s).entry.clone() else { return };
    if ui(s).read.is_none() {
        load(s, &e, true);
    }
}

fn start_title(s: &mut App) {
    let title = ui(s).detail.as_ref().map(|d| field(d, "title").to_string()).unwrap_or_default();
    let mut edit = TextEdit::new(title);
    edit.focused = true;
    ui(s).title = Some(edit);
}

fn save_title(s: &mut App) {
    let Some(title) = ui(s).title.as_ref().map(|e| e.text.trim().to_string()) else { return };
    let current = ui(s).detail.as_ref().map(|d| field(d, "title").to_string()).unwrap_or_default();
    if title.is_empty() || title == current {
        ui(s).title = None;
        return;
    }
    write(s, "issues.update", json!({"title": title}), Write::Title);
}

fn start_body(s: &mut App) {
    let body = ui(s).detail.as_ref().map(|d| field(d, "body").to_string()).unwrap_or_default();
    let mut edit = TextEdit::new(body);
    edit.focused = true;
    ui(s).body = Some(edit);
}

fn save_body(s: &mut App) {
    let Some(body) = ui(s).body.as_ref().map(|e| e.text.clone()) else { return };
    write(s, "issues.update", json!({"body": body}), Write::Body);
}

/// IssueCommentComposer's submit; an internal note unless the tracker separates audiences and
/// the reply goes to the customer.
fn post(s: &mut App) {
    let u = ui(s);
    let body = u.comment.text.clone();
    if body.trim().is_empty() || writing(u, Write::Comment) {
        return;
    }
    let mut extra = json!({"body": body});
    if u.detail.as_ref().is_some_and(|d| d["commentAudiences"] == true) {
        extra["audience"] = json!(if u.public { "public" } else { "internal" });
    }
    write(s, "issues.comment", extra, Write::Comment);
}

fn react(s: &mut App, subject: &str, content: &str, reacted: bool) {
    let mut extra = json!({"content": content, "reacted": reacted});
    if !subject.is_empty() {
        extra["subjectId"] = json!(subject);
    }
    ui(s).menu = None;
    write(s, "issues.react", extra, Write::React);
}

fn toggle_label(s: &mut App, name: &str) {
    let Some(d) = ui(s).detail.clone() else { return };
    write(s, "issues.update", json!({"labels": labels_after(&d, name)}), Write::Labels);
}

fn toggle_assignee(s: &mut App, candidate: &Value) {
    let Some(d) = ui(s).detail.clone() else { return };
    write(s, "issues.update", json!({"assignees": assignees_after(&d, candidate)}), Write::Assignees);
}

fn toggle_menu(s: &mut App, name: &str) {
    let u = ui(s);
    u.menu = if u.menu.as_deref() == Some(name) { None } else { Some(name.to_string()) };
}

fn close_menu(s: &mut App) {
    ui(s).menu = None;
}

/// Escape closes a menu or the picker, or cancels an edit.
pub(super) fn escape(s: &mut App) -> bool {
    let u = ui(s);
    if u.menu.take().is_some() {
        return true;
    }
    if std::mem::take(&mut u.picker) {
        return true;
    }
    u.title.take().is_some() || u.body.take().is_some()
}

fn open_url(s: &mut App, tx: &mut Tx, url: &str) {
    if tx.open_url(url).is_err() {
        crate::shell::palette::toast_error(s, "Could not open the link", None);
    }
}

// ---- view -------------------------------------------------------------------------------

pub fn panel(s: &App, t: &T, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let Some(e) = u.entry.as_ref() else { return el() };
    let content = match (&u.detail, &u.error) {
        (Some(d), _) => body(s, t, e, d, overlays),
        (None, Some(error)) => {
            let retry = kit::Button::new("Retry").variant("outline").size("sm").icon(&i::REFRESH_CW).on_press(refresh).build(t);
            col().w_full().padding(24.0).gap(8.0).items_center()
                .child(text("Could not load this issue").font(theme::SM_MEDIUM).color(t.c.foreground))
                .child(text(error.clone()).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap())
                .child(retry)
        }
        (None, None) => ghost(t),
    };
    let scroll = kit::scroll_area("issue-panel-scroll", col().key("issue-panel-scroll").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec { stick_bottom: false }).child(content), t);
    let column = col().grow(1.0).min_w(0.0).h_full().child(header(s, t, e, overlays)).child(el().h(1.0).w_full().fill(t.c.border)).child(scroll);
    row()
        .key("issue-panel")
        .w(super::issues::PANEL_W)
        .shrink()
        .min_w(320.0)
        .h_full()
        .fill(t.c.background)
        .child(el().w(1.0).h_full().fill(t.c.border))
        .child(column)
}

fn ghost(t: &T) -> El {
    let mut out = col().key("issue-panel-ghost").w_full().padding(16.0).gap(12.0).role("status").label("Loading issue");
    for w in [0.7, 0.4, 0.9, 0.85, 0.6] {
        out = out.child(row().w_full().child(el().h(14.0).w_frac(w).radius(4.0).fill(t.c.muted_foreground.alpha_mul(0.15))));
    }
    out
}

/// The panel's top line: the scope and key (opening the issue on its tracker), the state menu,
/// the thread links, Refresh and Close.
fn header(s: &App, t: &T, e: &Value, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let shown = u.detail.as_ref().unwrap_or(e);
    let muted = t.c.muted_foreground;
    let key = field(shown, "displayKey").to_string();
    let url = field(shown, "url").to_string();
    let provider = super::issues::tracker_name(field(shown, "tracker"));
    let open = format!("Open {key} on {provider}");
    let link = row()
        .key("issue-open-on-tracker")
        .h(24.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(radius::MD)
        .role("link")
        .label(open.clone())
        .help(open)
        .cursor(Cursor::Pointer)
        .hover(t.c.accent)
        .child(text(key).font(theme::mono(theme::TEXT_XS)).color(t.c.foreground))
        .child(icon(&i::EXTERNAL_LINK, 12.0).color(muted))
        .on_press_tx(move |s: &mut App, tx: &mut Tx| open_url(s, tx, &url));
    let mut bar = row()
        .key("issue-panel-header")
        .w_full()
        .h(layout::TOPBAR_H)
        .shrink()
        .pl(16.0)
        .pr(crate::desktop::caption::bar_pr(s, 12.0, true))
        .gap(6.0)
        .center_y()
        .window_drag()
        .child(super::issues::state_mark(t, &shown["state"], 16.0))
        .child(text(field(shown, "scope").to_string()).font(theme::TEXT_XS).color(muted).truncate().shrink().min_w(0.0))
        .child(link)
        .child(spacer());
    if let Some(d) = u.detail.as_ref() {
        bar = bar.child(state_menu(s, t, d, overlays));
    }
    bar = bar.children(thread_links(s, t, e, overlays));
    let busy = u.read.is_some();
    bar.child(kit::Button::new("Refresh issue").variant("ghost").size("icon-xs").icon(if busy { &i::LOADER_CIRCLE } else { &i::REFRESH_CW }).disabled(busy).on_press(refresh).build(t))
        .child(kit::Button::new("Close issue").variant("ghost").size("icon-xs").icon(&i::X).on_press(|s: &mut App| s.ui.pages.issues.selected = None).build(t))
}

fn can_write(s: &App, e: &Value) -> bool {
    crate::settings::permissions::can_on(s, &env_of(s, e), "source-control:write")
}

fn menu_open(u: &Ui, name: &str) -> bool {
    u.menu.as_deref() == Some(name)
}

/// The state chip, a menu of the states it can move to where the viewer may move it.
fn state_menu(s: &App, t: &T, d: &Value, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let Some(e) = u.entry.as_ref() else { return el() };
    let states = access(d, can_write(s, e)).states;
    let (glyph, ink, name) = super::issues::state_glyph(t, &d["state"]);
    let chip = row().key("issue-state").h(24.0).px(8.0).gap(4.0).center_y().radius(radius::FULL).border(1.0, t.c.border).child(icon(glyph, 14.0).color(ink)).child(text(name.clone()).font(theme::TEXT_XS).color(t.c.foreground));
    if states.is_empty() {
        return chip.label(name);
    }
    let busy = writing(u, Write::State);
    let trigger = chip
        .child(icon(&i::CHEVRON_DOWN, 12.0).color(t.c.muted_foreground))
        .role("button")
        .label(format!("State: {name}. Change state"))
        .cursor(Cursor::Pointer)
        .hover(t.c.accent)
        .on_press(|s: &mut App| toggle_menu(s, "state"));
    let entries = states
        .iter()
        .map(|st| {
            let target = field(st, "name").to_string();
            let (glyph, _, label) = super::issues::state_glyph(t, st);
            MenuEntry::item(MenuItem::new(label).icon(glyph).disabled(busy).on_select(move |s: &mut App| {
                close_menu(s);
                write(s, "issues.setState", json!({"state": target}), Write::State);
            }))
        })
        .collect();
    Menu::new("issue-state-menu").trigger(trigger).placement(Placement::BottomEnd).min_width(180.0).open(menu_open(u, "state")).on_close(close_menu).entries(entries).build(&kit::theme(t), overlays)
}

/// IssueThreadLinks: the threads linked to the issue (opening the palette on them), and the
/// thread picker that links it to another or unlinks one.
fn thread_links(s: &App, t: &T, e: &Value, overlays: &mut Vec<El>) -> Vec<El> {
    let u = &s.ui.pages.issues.detail;
    let env = env_of(s, e);
    let mut out = Vec::new();
    if super::issues::capability(s, &env, "issueLinkedThreads") {
        let threads = match &u.linked {
            Some(Ok(v)) => v["threads"].as_array().map_or(0, Vec::len),
            _ => 0,
        };
        let failed = matches!(u.linked, Some(Err(_)));
        if threads > 0 || failed {
            let label = super::pr_meta::linked_label(threads);
            let count = if failed { "?".to_string() } else { threads.to_string() };
            out.push(kit::Button::new(count).variant("ghost").size("xs").icon(&i::MESSAGE_SQUARE).on_press(open_linked_search).build(t).label(label.clone()).help(format!("{label}. Search in the command palette.")));
        }
    }
    if crate::settings::permissions::can_on(s, &env, "orchestration:operate") {
        let busy = u.writes.iter().any(|w| matches!(w.2, Write::Link | Write::Unlink));
        out.push(
            kit::Button::new("Link to thread")
                .variant("ghost")
                .size("icon-xs")
                .icon(&i::LINK_2)
                .disabled(busy)
                .on_press(|s: &mut App| {
                    let u = ui(s);
                    u.picker = true;
                    u.picker_query = TextEdit::default();
                    u.picker_query.focused = true;
                })
                .build(t)
                .help("Link to thread"),
        );
        link_dialog(s, t, &env, overlays);
    }
    out
}

fn linked_ids(u: &Ui) -> Vec<&str> {
    match &u.linked {
        Some(Ok(v)) => v["threads"].as_array().into_iter().flatten().map(|th| field(th, "id")).collect(),
        _ => Vec::new(),
    }
}

/// Web opens the palette on the issue's URL with these threads as its results.
fn open_linked_search(s: &mut App) {
    let u = &s.ui.pages.issues.detail;
    let Some(e) = u.entry.clone() else { return };
    let url = u.detail.as_ref().map_or_else(|| field(&e, "url").to_string(), |d| field(d, "url").to_string());
    let threads = match &u.linked {
        Some(Ok(v)) => v["threads"].as_array().cloned(),
        _ => None,
    };
    let env = env_of(s, &e);
    crate::shell::palette::open_linked(s, &url, &env, threads);
}

/// "Link issue to a thread": the environment's active threads; a linked one unlinks from here.
fn link_dialog(s: &App, t: &T, env: &str, overlays: &mut Vec<El>) {
    let u = &s.ui.pages.issues.detail;
    if !u.picker {
        return;
    }
    let busy = u.writes.iter().any(|w| matches!(w.2, Write::Link | Write::Unlink));
    let state = s.state();
    let threads: Vec<&Value> = state.threads.iter().filter(|th| crate::env::of(s, th) == env).collect();
    let projects: Vec<&Value> = state.projects.iter().filter(|p| crate::env::of(s, p) == env).collect();
    let linked = linked_ids(u);
    let input = kit::Input::new(&u.picker_query).placeholder("Search threads or projects...").disabled(busy).on_edit(|s: &mut App| &mut ui(s).picker_query).build(t).single_line().key("issue-link-thread-search");
    let candidates = super::pr_meta::link_candidates(&threads, &projects, &u.picker_query.text);
    let mut list = col().key("issue-link-thread-list").w_full().max_h(320.0).scroll(ScrollSpec { stick_bottom: false }).role("listbox").label("Choose a thread");
    if candidates.is_empty() {
        list = list.child(row().w_full().center().px(12.0).py(24.0).child(text("No active threads found.").font(theme::TEXT_SM).color(t.c.muted_foreground)));
    }
    for (thread, project) in candidates {
        let id = field(thread, "id").to_string();
        let title = thread["title"].as_str().filter(|v| !v.is_empty()).unwrap_or("Untitled thread").to_string();
        let here = linked.contains(&id.as_str());
        let names = col().grow(1.0).shrink().min_w(0.0).child(text(title.clone()).font(theme::TEXT_SM).color(t.c.foreground).truncate()).child(text(project).font(theme::TEXT_XS).color(t.c.muted_foreground).truncate());
        let line = row().key(format!("issue-link-thread-{id}")).role("option").label(title).w_full().px(8.0).py(6.0).gap(8.0).center_y().radius(radius::MD).child(icon(&i::MESSAGE_SQUARE, 16.0).color(t.c.foreground)).child(names);
        let line = if here {
            let unlink = id.clone();
            line.child(kit::Button::new("Unlink").variant("ghost").size("xs").icon(&i::UNLINK_2).disabled(busy).on_press(move |s: &mut App| change_link(s, &unlink, true)).build(t).label("Unlink from this thread"))
        } else if busy {
            line.disabled(true).opacity(0.64)
        } else {
            line.cursor(Cursor::Pointer).hover(t.c.accent).focusable(true).focus_highlight(t.c.accent).on_press(move |s: &mut App| change_link(s, &id, false))
        };
        list = list.child(line);
    }
    kit::Dialog::new("issue-link-thread", "Link issue to a thread")
        .width(448.0)
        .open(true)
        .child(col().w_full().gap(8.0).child(input).child(list))
        .on_close(|s: &mut App| ui(s).picker = false)
        .build(t, overlays);
}

fn body(s: &App, t: &T, e: &Value, d: &Value, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let a = access(d, can_write(s, e));
    let mut out = col().key("issue-detail").w_full().px(16.0).pt(16.0).pb(32.0).gap(16.0);
    if let Some(error) = &u.refresh_error {
        out = out.child(
            col()
                .w_full()
                .gap(2.0)
                .radius(radius::LG)
                .border(1.0, t.c.destructive.alpha_mul(0.3))
                .fill(t.c.destructive.alpha_mul(0.06))
                .px(12.0)
                .py(8.0)
                .child(text("Could not refresh this issue").font(theme::XS_MEDIUM).color(t.c.destructive))
                .child(text(error.clone()).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()),
        );
    }
    out.child(title_view(s, t, d, &a))
        .child(meta_line(s, t, d, &a))
        .child(labels_row(s, t, d, &a, overlays))
        .child(assignees_row(s, t, d, &a, overlays))
        .child(description(s, t, d, &a, overlays))
        .children(linked_pull_requests(t, d))
        .child(activity(s, t, d, &a, overlays))
        .child(composer(s, t, d, &a, overlays))
}

fn title_view(s: &App, t: &T, d: &Value, a: &Access) -> El {
    let u = &s.ui.pages.issues.detail;
    if let Some(draft) = &u.title {
        let busy = writing(u, Write::Title);
        let input = kit::Input::new(draft)
            .placeholder("Title")
            .disabled(busy)
            .on_edit(|s: &mut App| ui(s).title.get_or_insert_with(TextEdit::default))
            .on_submit(|s: &mut App, _: &mut Tx| save_title(s))
            .build(t)
            .single_line()
            .key("issue-title-input");
        let buttons = row()
            .gap(8.0)
            .child(kit::Button::new(if busy { "Saving…" } else { "Save" }).size("sm").disabled(busy || draft.text.trim().is_empty()).on_press(save_title).build(t))
            .child(kit::Button::new("Cancel").variant("ghost").size("sm").disabled(busy).on_press(|s: &mut App| ui(s).title = None).build(t));
        return col().w_full().gap(8.0).child(input).child(buttons);
    }
    let shown = text(field(d, "title").to_string()).font(theme::weight(theme::TEXT_LG.lh(26.0), theme::SEMIBOLD)).color(t.c.foreground).wrap().grow(1.0).shrink().min_w(0.0);
    let line = row().key("issue-title").w_full().gap(4.0).items_start().hover_group().child(shown);
    if a.edit { line.child(super::pr_edit::pencil(t, "Edit title", start_title).mt(3.0)) } else { line }
}

fn meta_line(s: &App, t: &T, d: &Value, a: &Access) -> El {
    let muted = t.c.muted_foreground;
    let font = theme::TEXT_XS;
    let mut line = row().w_full().gap(6.0).center_y().flex_wrap();
    if d["author"].is_object() {
        line = line.child(super::avatars::avatar(&s.ui.pages.avatars, &d["author"], 16.0, t)).child(text(field(&d["author"], "login").to_string()).font(theme::XS_MEDIUM).color(t.c.foreground));
    }
    if let Some(at) = ts(d, "createdAt") {
        line = line.child(text(format!("opened {}", super::pull_requests::relative(at, s.now_ms))).font(font).color(muted));
    }
    if let Some(at) = ts(d, "closedAt") {
        line = line.child(text(format!("· closed {}", super::pull_requests::relative(at, s.now_ms))).font(font).color(muted));
    }
    if let Some(why) = a.blocked {
        line = line.child(kit::badge("Read-only", "secondary", "sm", t).help(why.to_string()));
    }
    line
}

/// A picker for the issue's labels or people: each candidate checked while the issue holds it;
/// one pick writes the whole set. Disabled with its reason where the viewer may not change it.
#[allow(clippy::too_many_arguments)]
fn picker(s: &App, t: &T, name: &'static str, label: &str, allowed: bool, reason: String, entries: impl FnOnce(&Value) -> Vec<MenuEntry>, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let button = kit::Button::new(label.to_string()).variant("ghost-muted").size("icon-xs").icon(&i::PENCIL);
    if !allowed {
        return button.disabled(true).build(t).help(reason);
    }
    let trigger = button.on_press(move |s: &mut App| toggle_menu(s, name)).build(t).help(label.to_string());
    let open = menu_open(u, name);
    let list = match (&u.candidates, open) {
        (_, false) => Vec::new(),
        (Some(Ok(c)), true) => entries(c),
        (Some(Err(error)), true) => vec![MenuEntry::Label(error.clone())],
        (None, true) => vec![MenuEntry::Label("Loading…".into())],
    };
    Menu::new(format!("issue-{name}-menu")).trigger(trigger).placement(Placement::BottomEnd).min_width(220.0).open(open).on_close(close_menu).entries(list).build(&kit::theme(t), overlays)
}

fn labels_row(s: &App, t: &T, d: &Value, a: &Access, overlays: &mut Vec<El>) -> El {
    let muted = t.c.muted_foreground;
    let labels = d["labels"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut line = row().key("issue-labels").w_full().gap(6.0).center_y().flex_wrap().child(el().label("Labels").child(icon(&i::TAG, 14.0).color(muted)));
    if labels.is_empty() {
        line = line.child(text("No labels").font(theme::TEXT_XS).color(muted));
    }
    for l in labels {
        line = line.child(super::issues::label_chip(t, l, None));
    }
    if d["capabilities"]["labels"] != true {
        return line;
    }
    let busy = writing(&s.ui.pages.issues.detail, Write::Labels);
    let reason = a.blocked.unwrap_or("Changing labels needs triage access on this tracker.").to_string();
    let held: Vec<String> = labels.iter().map(|l| field(l, "name").to_string()).collect();
    line.child(picker(
        s,
        t,
        "labels",
        "Change labels",
        a.labels,
        reason,
        |c| {
            let mut out: Vec<MenuEntry> = c["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| {
                    let name = field(l, "name").to_string();
                    let checked = held.contains(&name);
                    MenuEntry::item(MenuItem::new(name.clone()).checked(checked).disabled(busy).on_select(move |s: &mut App| toggle_label(s, &name)))
                })
                .collect();
            if out.is_empty() {
                out.push(MenuEntry::Label("No labels on this tracker".into()));
            }
            out
        },
        overlays,
    ))
}

fn assignees_row(s: &App, t: &T, d: &Value, a: &Access, overlays: &mut Vec<El>) -> El {
    let muted = t.c.muted_foreground;
    let people = d["assignees"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut line = row().key("issue-assignees").w_full().gap(6.0).center_y().flex_wrap().child(el().label("Assignees").child(icon(&i::USERS, 14.0).color(muted)));
    if people.is_empty() {
        line = line.child(text("No one assigned").font(theme::TEXT_XS).color(muted));
    }
    for p in people {
        line = line.child(row().gap(4.0).center_y().child(super::avatars::avatar(&s.ui.pages.avatars, p, 16.0, t)).child(text(field(p, "login").to_string()).font(theme::TEXT_XS).color(t.c.foreground)));
    }
    if d["capabilities"]["assignees"] != true {
        return line;
    }
    let busy = writing(&s.ui.pages.issues.detail, Write::Assignees);
    let reason = a.blocked.unwrap_or("Changing assignees needs triage access on this tracker.").to_string();
    let held: Vec<String> = people.iter().map(|p| field(p, "login").to_lowercase()).collect();
    line.child(picker(
        s,
        t,
        "assignees",
        "Change assignees",
        a.assignees,
        reason,
        |c| {
            let mut out: Vec<MenuEntry> = c["assignees"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    let login = field(p, "login").to_string();
                    let shown = match p["name"].as_str().filter(|n| !n.is_empty() && *n != login) {
                        Some(name) => format!("{login} ({name})"),
                        None => login.clone(),
                    };
                    let candidate = p.clone();
                    MenuEntry::item(MenuItem::new(shown).checked(held.contains(&login.to_lowercase())).disabled(busy).on_select(move |s: &mut App| toggle_assignee(s, &candidate)))
                })
                .collect();
            if out.is_empty() {
                out.push(MenuEntry::Label("No one to assign".into()));
            }
            out
        },
        overlays,
    ))
}

fn section_title(t: &T, title: String) -> El {
    text(title).font(theme::XS_MEDIUM).color(t.c.muted_foreground)
}

fn description(s: &App, t: &T, d: &Value, a: &Access, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let mut head = row().w_full().gap(6.0).center_y().hover_group().child(section_title(t, "Description".into()));
    if a.edit && u.body.is_none() {
        head = head.child(super::pr_edit::pencil(t, "Edit description", start_body));
    }
    let content = match &u.body {
        Some(draft) => {
            let busy = writing(u, Write::Body);
            let area = super::pr_edit::area(t, "issue-body-input".into(), draft, 6.0, "Description".into(), "Add a description")
                .disabled(busy)
                .on_edit(|s: &mut App| ui(s).body.get_or_insert_with(TextEdit::default))
                .on_input_key(|s: &mut App, e: &rune::KeyEvent, _: &mut Tx| {
                    if !super::pr_edit::submits(e) {
                        return false;
                    }
                    save_body(s);
                    true
                });
            let buttons = row()
                .gap(8.0)
                .child(kit::Button::new(if busy { "Saving…" } else { "Save" }).size("sm").disabled(busy).on_press(save_body).build(t))
                .child(kit::Button::new("Cancel").variant("ghost").size("sm").disabled(busy).on_press(|s: &mut App| ui(s).body = None).build(t));
            col().w_full().gap(8.0).child(area).child(buttons)
        }
        None => match field(d, "body").trim() {
            "" => text("No description provided.").font(theme::TEXT_SM).color(t.c.muted_foreground),
            body => super::pr_detail::markdown(t, body),
        },
    };
    col().key("issue-description").w_full().gap(8.0).child(head).child(content).children(reactions(s, t, "", &d["reactions"], a.react, overlays))
}

/// The reaction pills, each toggling the viewer's own, and the menu adding another.
fn reactions(s: &App, t: &T, subject: &str, list: &Value, can_react: bool, overlays: &mut Vec<El>) -> Option<El> {
    let shown = list.as_array().map(Vec::as_slice).unwrap_or(&[]);
    if shown.is_empty() && !can_react {
        return None;
    }
    let busy = writing(&s.ui.pages.issues.detail, Write::React);
    let mut bar = row().gap(4.0).center_y().flex_wrap();
    for r in shown {
        let content = field(r, "content").to_string();
        let reacted = r["viewerHasReacted"] == true;
        let count = r["count"].as_u64().unwrap_or(0);
        let emoji = super::pr_edit::REACTIONS.iter().find(|x| x.0 == content).map_or(content.as_str(), |x| x.1).to_string();
        let mut pill = row()
            .key(format!("issue-reaction-{subject}-{content}"))
            .h(24.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .radius(radius::FULL)
            .border(1.0, if reacted { t.c.primary.alpha_mul(0.6) } else { t.c.border.alpha_mul(0.7) })
            .fill(if reacted { t.c.primary.alpha_mul(0.1) } else { t.c.muted.alpha_mul(0.4) })
            .role("button")
            .label(format!("{content}, {count}"))
            .help(super::pr_edit::reaction_tooltip(r))
            .child(text(emoji).font(theme::TEXT_XS))
            .child(text(count.to_string()).font(theme::TEXT_XS.features("'tnum' 1")).color(if reacted { t.c.foreground } else { t.c.muted_foreground }));
        if can_react && !busy {
            let subject = subject.to_string();
            pill = pill.cursor(Cursor::Pointer).hover(t.c.primary.alpha_mul(0.12)).on_press(move |s: &mut App| react(s, &subject, &content, !reacted));
        }
        bar = bar.child(pill);
    }
    if !can_react {
        return Some(bar);
    }
    let name = format!("react:{subject}");
    let open = menu_open(&s.ui.pages.issues.detail, &name);
    let toggle = name.clone();
    let trigger = row()
        .key(format!("issue-reaction-add-{subject}"))
        .h(24.0)
        .px(6.0)
        .center_y()
        .radius(radius::FULL)
        .border(1.0, t.c.border.alpha_mul(0.7))
        .hover(t.c.accent.alpha_mul(0.5))
        .cursor(Cursor::Pointer)
        .role("button")
        .label("Add a reaction")
        .help("Add a reaction")
        .child(icon(&i::SMILE_PLUS, 14.0).color(t.c.muted_foreground))
        .on_press(move |s: &mut App| toggle_menu(s, &toggle));
    let entries = super::pr_edit::REACTIONS
        .iter()
        .map(|&(content, emoji, label)| {
            let reacted = shown.iter().any(|r| field(r, "content") == content && r["viewerHasReacted"] == true);
            let subject = subject.to_string();
            MenuEntry::item(MenuItem::new(format!("{emoji}  {label}")).checked(reacted).disabled(busy).on_select(move |s: &mut App| react(s, &subject, content, !reacted)))
        })
        .collect();
    let menu = Menu::new(format!("issue-react-menu-{subject}")).trigger(trigger).placement(Placement::BottomStart).min_width(180.0).open(open).on_close(close_menu).entries(entries).build(&kit::theme(t), overlays);
    Some(bar.child(menu))
}

/// The pull requests the tracker links to the issue, each opening as a pull request link does.
fn linked_pull_requests(t: &T, d: &Value) -> Option<El> {
    let prs = d["linkedPullRequests"].as_array().filter(|p| !p.is_empty())?;
    let mut out = col().key("issue-linked-prs").w_full().gap(4.0).child(section_title(t, "Linked pull requests".into()));
    for pr in prs {
        let url = field(pr, "url").to_string();
        let (glyph, ink) = super::pull_requests::state_glyph(t, pr);
        let mut line = row()
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(radius::MD)
            .hover(t.c.accent.alpha_mul(0.6))
            .cursor(Cursor::Pointer)
            .role("link")
            .label(field(pr, "title").to_string())
            .child(icon(glyph, 16.0).color(ink))
            .child(text(field(pr, "title").to_string()).font(theme::TEXT_SM).color(t.c.foreground).truncate().shrink().min_w(0.0))
            .child(spacer());
        if pr["closesIssue"] == true {
            line = line.child(kit::badge("Closes this issue", "secondary", "sm", t));
        }
        line = line
            .child(text(format!("{}#{}", field(pr, "repository"), pr["number"])).font(theme::mono(theme::TEXT_2XS)).color(t.c.muted_foreground))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| crate::panel::pull_requests::open_link(s, tx, &url));
        out = out.child(line);
    }
    Some(out)
}

/// The comments and the tracker's events, oldest first, behind "Load older comments".
fn activity(s: &App, t: &T, d: &Value, a: &Access, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let comments = u.earlier.iter().chain(d["comments"].as_array().into_iter().flatten()).map(|c| (true, c));
    let events = d["events"].as_array().into_iter().flatten().map(|e| (false, e));
    let mut items: Vec<(bool, &Value)> = comments.chain(events).collect();
    items.sort_by_key(|(_, v)| ts(v, "createdAt").unwrap_or(0));
    let mut out = col().key("issue-activity").w_full().gap(8.0).child(section_title(t, format!("Activity ({})", items.len())));
    if next_cursor(u).is_some() {
        let loading = u.older.is_some();
        out = out.child(kit::Button::new(if loading { "Loading…" } else { "Load older comments" }).variant("ghost-muted").size("sm").disabled(loading).on_press(load_older).build(t).self_start());
    }
    if items.is_empty() {
        return out.child(text("Nothing has happened here yet.").font(theme::TEXT_SM).color(t.c.muted_foreground));
    }
    for (comment, v) in items {
        out = out.child(if comment { comment_view(s, t, v, a.react, overlays) } else { event_view(s, t, v) });
    }
    out
}

fn comment_view(s: &App, t: &T, c: &Value, can_react: bool, overlays: &mut Vec<El>) -> El {
    let muted = t.c.muted_foreground;
    let login = c["author"]["login"].as_str().unwrap_or("ghost").to_string();
    let mut head = row().w_full().gap(6.0).center_y().child(super::avatars::avatar(&s.ui.pages.avatars, &c["author"], 16.0, t)).child(text(login).font(theme::XS_MEDIUM).color(t.c.foreground));
    if let Some(at) = ts(c, "createdAt") {
        head = head.child(text(super::pull_requests::relative(at, s.now_ms)).font(theme::TEXT_XS).color(muted));
    }
    if c["internal"] == true {
        head = head.child(kit::badge("Internal note", "warning", "sm", t));
    }
    let internal = c["internal"] == true;
    col()
        .key(format!("issue-comment-{}", field(c, "id")))
        .w_full()
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(radius::LG)
        .border(1.0, if internal { t.c.warning.alpha_mul(0.3) } else { t.c.border })
        .fill(if internal { t.c.warning_surface } else { Color::TRANSPARENT })
        .child(head)
        .child(super::pr_detail::markdown(t, field(c, "body")))
        .children(reactions(s, t, field(c, "id"), &c["reactions"], can_react, overlays))
}

fn event_view(s: &App, t: &T, e: &Value) -> El {
    let muted = t.c.muted_foreground;
    let actor = e["actor"]["login"].as_str().unwrap_or("Someone");
    let mut line = row().w_full().px(12.0).gap(6.0).center_y().child(el().size(6.0, 6.0).radius(radius::FULL).fill(muted.alpha_mul(0.5))).child(
        text(format!("{actor} {}", event_sentence(e))).font(theme::TEXT_XS).color(muted).wrap().shrink().min_w(0.0),
    );
    if let Some(at) = ts(e, "createdAt") {
        line = line.child(spacer()).child(text(super::pull_requests::relative(at, s.now_ms)).font(theme::TEXT_2XS).color(muted));
    }
    line
}

/// IssueCommentComposer: Cmd/Ctrl+Enter posts; where the tracker separates audiences a menu picks
/// between an internal note (the default) and a reply to the customer.
fn composer(s: &App, t: &T, d: &Value, a: &Access, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues.detail;
    let busy = writing(u, Write::Comment);
    let placeholder = if a.comment { "Leave a comment" } else { a.blocked.unwrap_or("Comments are not available on this tracker.") };
    let field_el = super::pr_edit::area(t, "issue-comment-input".into(), &u.comment, 3.0, "Leave a comment".into(), placeholder)
        .disabled(!a.comment || busy)
        .on_edit(|s: &mut App| &mut ui(s).comment)
        .on_input_key(|s: &mut App, e: &rune::KeyEvent, _: &mut Tx| {
            if !super::pr_edit::submits(e) {
                return false;
            }
            post(s);
            true
        });
    let mut actions = row().w_full().gap(8.0).center_y();
    if d["commentAudiences"] == true && a.comment {
        let label = if u.public { "Reply to customer" } else { "Internal note" };
        let trigger = kit::Button::new(label).variant("outline").size("sm").on_press(|s: &mut App| toggle_menu(s, "audience")).build(t).label(format!("Audience: {label}"));
        let entries = vec![
            MenuEntry::item(MenuItem::new("Internal note").radio(!u.public).on_select(|s: &mut App| {
                ui(s).public = false;
                close_menu(s);
            })),
            MenuEntry::item(MenuItem::new("Reply to customer").radio(u.public).on_select(|s: &mut App| {
                ui(s).public = true;
                close_menu(s);
            })),
        ];
        actions = actions.child(Menu::new("issue-audience-menu").trigger(trigger).placement(Placement::TopStart).min_width(180.0).open(menu_open(u, "audience")).on_close(close_menu).entries(entries).build(&kit::theme(t), overlays));
    }
    let post_button = kit::Button::new(if busy { "Posting…" } else { "Comment" }).size("sm").disabled(!a.comment || busy || u.comment.text.trim().is_empty()).on_press(post).build(t);
    let fill = if d["commentAudiences"] == true && !u.public && a.comment { t.c.warning_surface } else { Color::TRANSPARENT };
    col().key("issue-composer").w_full().gap(8.0).radius(radius::LG).fill(fill).child(field_el).child(actions.child(spacer()).child(post_button))
}

/// Scene state: the description and title being edited, with the labels picker open.
pub(super) fn scene_editing(u: &mut Ui) {
    let d = u.detail.clone().unwrap_or_default();
    u.title = Some(TextEdit::new(field(&d, "title")));
    u.menu = Some("labels".into());
    u.candidates = Some(Ok(json!({"labels": d["labels"], "assignees": [], "truncated": false})));
    u.comment = TextEdit::new("Looks like the redirect drops the query string.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail() -> Value {
        json!({"title": "Crash", "state": {"category": "open", "name": "Open"}, "writable": true,
            "capabilities": {"comment": true, "edit": true, "labels": true, "assignees": false, "reactions": true},
            "viewerPermissions": {"setState": true, "comment": true, "edit": false, "labels": true, "assignees": true},
            "states": [{"category": "open", "name": "Open"}, {"category": "closed", "name": "Closed", "closeReason": "completed"}],
            "labels": [{"name": "bug", "color": "d73a4a"}], "assignees": [{"login": "Octo"}]})
    }

    #[test]
    fn write_access_follows_the_scope_the_issue_and_the_tracker() {
        let a = access(&detail(), true);
        assert_eq!((a.blocked, a.comment, a.edit, a.labels, a.assignees, a.react), (None, true, false, true, false, true));
        assert_eq!(a.states.iter().map(|s| field(s, "name")).collect::<Vec<_>>(), ["Closed"], "the current state is not offered");
        let denied = access(&detail(), false);
        assert_eq!(denied.blocked, Some("Writing to this tracker needs the source-control write scope."));
        assert!(!denied.comment && !denied.react && denied.states.is_empty());
        let mut outside = detail();
        outside["writable"] = json!(false);
        assert!(access(&outside, true).blocked.is_some_and(|b| b.contains("read-only")));
    }

    #[test]
    fn picks_write_the_whole_set() {
        let d = detail();
        assert_eq!(labels_after(&d, "bug"), Vec::<String>::new());
        assert_eq!(labels_after(&d, "ui"), ["bug", "ui"]);
        assert_eq!(assignees_after(&d, &json!({"login": "octo", "id": "U1"})), Vec::<String>::new(), "a held login matches regardless of case");
        assert_eq!(assignees_after(&d, &json!({"login": "cat", "id": "U2"})), ["Octo", "U2"], "the held by login, the new by id");
    }

    #[test]
    fn events_read_as_sentences() {
        let ev = |kind: &str, detail: Value| json!({"kind": kind, "detail": detail});
        assert_eq!(event_sentence(&ev("closed", json!("not_planned"))), "closed this as not planned");
        assert_eq!(event_sentence(&ev("closed", Value::Null)), "closed this");
        assert_eq!(event_sentence(&ev("labeled", json!("bug"))), "added the bug label");
        assert_eq!(event_sentence(&ev("renamed", json!("New"))), "renamed this to “New”");
        assert_eq!(event_sentence(&ev("state-changed", json!("In Review"))), "moved this to In Review");
        assert_eq!(event_sentence(&ev("state-changed", Value::Null)), "changed the state");
    }

    #[test]
    fn thread_link_commands_carry_the_issue_key() {
        let e = json!({"tracker": "linear", "host": "linear.app", "scope": "ENG", "key": "ENG-1", "projectId": "p", "url": "https://linear.app/x/issue/ENG-1", "displayKey": "ENG-1", "title": "Crash"});
        let link = link_command(&e, "t1");
        assert_eq!((link["type"].as_str(), link["source"].as_str(), link["title"].as_str()), (Some("thread.issue.link"), Some("manual"), Some("Crash")));
        let unlink = unlink_command(&e, "t1");
        assert_eq!(unlink, json!({"type": "thread.issue.unlink", "threadId": "t1", "tracker": "linear", "host": "linear.app", "scope": "ENG", "key": "ENG-1"}));
        assert_eq!(reference(&e), json!({"projectId": "p", "tracker": "linear", "host": "linear.app", "scope": "ENG", "key": "ENG-1"}));
    }
}
