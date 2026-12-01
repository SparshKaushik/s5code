//! `/issues` (IssuesPage): the issues every tracker reads for the projects in view, one group
//! per tracker, with the picked issue's detail beside the list (IssueDetailPanel).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::{Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, spacer, text, text_input};
use serde_json::{Map, Value, json};

use crate::data::{s as field, ts};
use crate::env::TAG;
use crate::icons as i;
use crate::kit::{self, Menu, MenuEntry, MenuItem, Placement};
use crate::theme::{self, AlphaMul, T, layout, radius, tw};
use crate::{App, Route};

/// PAGE_SIZE: rows each tracker answers per page.
const PAGE: u64 = 50;
/// The typed query reaches the trackers this long after the last keystroke.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// The web client's localStorage key, in the desktop's own UI store.
const PREFERENCES_KEY: &str = "t3.issues.preferences";
/// The longest remembered host or search.
const TEXT_MAX: usize = 200;
/// ISSUE_LIST_MAX_EXCLUDED_PROJECTS.
const MAX_EXCLUDED: usize = 1_000;
pub(super) const PANEL_W: f32 = 480.0;

type Options = &'static [(&'static str, &'static str, &'static rune::Icon)];
const STATES: Options = &[("open", "Open", &i::CIRCLE_DOT), ("closed", "Closed", &i::CIRCLE_CHECK), ("all", "All", &i::LAYERS)];
const INVOLVEMENTS: Options = &[("all", "Everyone", &i::USERS), ("assigned", "Assigned to me", &i::USER_CHECK), ("authored", "Opened by me", &i::PEN_LINE), ("mentioned", "Mentioning me", &AT_SIGN)];
const SORTS: Options = &[("updated", "Recently updated", &i::CLOCK), ("created", "Newest", &i::CALENDAR_ARROW_DOWN)];

static AT_SIGN: rune::Icon = rune::Icon {
    name: "issue-at-sign",
    view: 24.0,
    body: "<circle cx=\"12\" cy=\"12\" r=\"4\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/><path d=\"M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>",
};
static LINEAR: rune::Icon = rune::Icon {
    name: "issue-tracker-linear",
    view: 100.0,
    body: "<path fill=\"currentColor\" d=\"M1.225 61.523c-.222-.949.908-1.546 1.597-.857l36.512 36.512c.69.69.092 1.82-.857 1.597C20.15 94.612 5.388 79.85 1.225 61.523ZM.002 46.889a.99.99 0 0 0 .29.76l52.062 52.061a.99.99 0 0 0 .76.29c2.765-.169 5.47-.559 8.1-1.152.75-.169 1.014-1.084.47-1.63L2.784 38.32c-.545-.545-1.46-.28-1.63.47A50.229 50.229 0 0 0 .002 46.89ZM4.472 29.34a.99.99 0 0 0 .208 1.104l64.878 64.877a.99.99 0 0 0 1.104.208 50.293 50.293 0 0 0 5.807-3.132.99.99 0 0 0 .154-1.53L9.135 23.38a.99.99 0 0 0-1.53.154 50.29 50.29 0 0 0-3.132 5.807ZM12.293 18.229c-.309-.309-.334-.803-.045-1.13C21.376 6.626 34.637 0 49.45 0 76.869 0 99.1 22.231 99.1 49.65c0 14.813-6.626 28.074-17.099 37.202-.327.29-.821.264-1.13-.045L12.293 18.23Z\"/>",
};
static JIRA: rune::Icon = rune::Icon {
    name: "issue-tracker-jira",
    view: 24.0,
    body: "<path fill=\"currentColor\" d=\"M11.571 11.513H0a5.218 5.218 0 0 0 5.232 5.215h2.13v2.057A5.215 5.215 0 0 0 12.575 24V12.518a1.005 1.005 0 0 0-1.005-1.005zm5.723-5.756H5.736a5.215 5.215 0 0 0 5.215 5.214h2.129v2.058a5.218 5.218 0 0 0 5.215 5.214V6.758a1.001 1.001 0 0 0-1.001-1.001zM23.013 0H11.455a5.215 5.215 0 0 0 5.215 5.215h2.129v2.057A5.215 5.215 0 0 0 24 12.483V1.005A1.001 1.001 0 0 0 23.013 0Z\"/>",
};

#[derive(Clone, PartialEq, Debug)]
pub struct Filters {
    pub status: &'static str,
    pub who: &'static str,
    pub order: &'static str,
    pub host: Option<String>,
    /// Projects left out, as (environment, project id), so a project added later shows.
    pub hidden: Vec<(String, String)>,
}

impl Default for Filters {
    fn default() -> Self {
        Filters { status: "open", who: "all", order: "updated", host: None, hidden: Vec::new() }
    }
}

impl Filters {
    /// The Filters badge: one per narrowed menu.
    fn count(&self) -> usize {
        [self.status != "open", self.who != "all", !self.hidden.is_empty()].iter().filter(|b| **b).count()
    }
}

/// HeldIssuePage: one environment's first page with any "Load more" pages laid over it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    pub answer: Value,
    pub entries: Vec<Value>,
    pub errors: Vec<Value>,
    /// What continuations reported, each beside the cursors it was asked to carry on.
    more_errors: Vec<(Vec<String>, Vec<Value>)>,
    pub cursors: Map<String, Value>,
    /// Why the last "Load more" failed, until a retry works or a new first page arrives.
    pub more_failure: Option<String>,
}

#[derive(Default)]
pub struct Ui {
    pub filters: Filters,
    pub query: rune::TextEdit,
    /// The query sent to the trackers: the typed one once typing pauses, or at once on Enter.
    pub sent_query: String,
    typed: String,
    typed_at: Option<Instant>,
    /// What each environment was last asked; a different set reads again.
    asked: Vec<(String, Value)>,
    pending: Vec<(String, u64)>,
    pub held: Vec<(String, Held)>,
    /// Each environment's failed first page, which keeps the rows it last showed.
    pub errors: Vec<(String, String)>,
    /// "Load more" in flight: the environment, tracker host, request and cursors it carries on.
    more: Option<(String, String, u64, Map<String, Value>)>,
    pub menu: Option<&'static str>,
    pub submenu: Option<&'static str>,
    /// The picked issue, as listed (tagged with its environment).
    pub selected: Option<Value>,
    /// The issue the panel toggle hid, which it reopens.
    hidden_panel: Option<Value>,
    live: super::pull_requests::Live,
    /// The preferences last read or written; `None` until the page first shows.
    saved: Option<Value>,
    pub detail: super::issue_detail::Ui,
}

fn ui(s: &mut App) -> &mut Ui {
    &mut s.ui.pages.issues
}

// ---- presentation -----------------------------------------------------------------------

/// issueTrackerPresentation's name: a git host's own, Linear and Jira, else the kind itself.
pub(crate) fn tracker_name(kind: &str) -> String {
    match kind {
        "github" => "GitHub",
        "gitlab" => "GitLab",
        "bitbucket" => "Bitbucket",
        "azure-devops" => "Azure DevOps",
        "gitcafe" => "GitCafe",
        "forgejo" => "Forgejo",
        "linear" => "Linear",
        "jira" => "Jira",
        other => other,
    }
    .to_string()
}

pub(crate) fn tracker_icon(kind: &str) -> &'static rune::Icon {
    match kind {
        "linear" => &LINEAR,
        "jira" => &JIRA,
        "github" | "gitlab" | "bitbucket" | "azure-devops" | "gitcafe" | "forgejo" => super::pr_row::host_icon(kind),
        _ => &i::TICKET,
    }
}

/// issueStatePresentation: open wears the pull request's open green, completed its merged violet,
/// and closed any other way a draft's grey; the tracker's own state name is the label.
pub(crate) fn state_glyph(t: &T, state: &Value) -> (&'static rune::Icon, Color, String) {
    let name = state["name"].as_str().unwrap_or("Open").to_string();
    if state["category"] != "closed" {
        return (&i::CIRCLE_DOT, super::pull_requests::success(t), name);
    }
    if state["closeReason"].as_str().is_some_and(|r| r != "completed") {
        return (&i::CIRCLE_SLASH, if t.dark { tw::ZINC_400.alpha_mul(0.8) } else { tw::ZINC_500 }, name);
    }
    (&i::CIRCLE_CHECK, if t.dark { tw::VIOLET_300.alpha_mul(0.9) } else { tw::VIOLET_600 }, name)
}

pub(crate) fn state_mark(t: &T, state: &Value, size: f32) -> El {
    let (glyph, ink, label) = state_glyph(t, state);
    el().size(size, size).label(label.clone()).help(label).child(icon(glyph, size).color(ink))
}

fn plural(n: u64, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// formatEnvironmentQueryError for the issue errors, whose messages web derives from their fields.
pub(crate) fn error_text(cause: &Value, fallback: &str) -> String {
    fn tagged(v: &Value) -> Option<&Value> {
        match v {
            Value::Object(m) if m.get("_tag").and_then(Value::as_str).is_some_and(|t| t.starts_with("Issue")) => Some(v),
            Value::Object(m) => m.values().find_map(tagged),
            Value::Array(rows) => rows.iter().find_map(tagged),
            _ => None,
        }
    }
    match tagged(cause) {
        Some(e) if field(e, "_tag") == "IssueUnavailableError" => match field(e, "reason") {
            "tool-missing" => "The tool this tracker is read through is not installed or set up.",
            "unauthenticated" => "This tracker has no working credentials.",
            _ => "Issues cannot be browsed for this project yet.",
        }
        .to_string(),
        Some(e) if field(e, "_tag") == "IssueOperationError" => format!("Issue operation {} failed: {}", field(e, "operation"), field(e, "detail")),
        Some(e) if field(e, "_tag") == "IssueTrackerConnectionError" && !field(e, "detail").is_empty() => field(e, "detail").to_string(),
        _ => crate::shell::palette::error_message(cause, fallback),
    }
}

// ---- pages ------------------------------------------------------------------------------

fn rows(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
}

/// issueEntryKey: one issue across pages and reads.
pub(crate) fn entry_key(e: &Value) -> String {
    format!("{}\0{}\0{}\0{}", field(e, "projectId"), field(e, "host").to_lowercase(), field(e, "scope").to_lowercase(), field(e, "key"))
}

/// The same issue as listed by the same environment.
pub(crate) fn same(a: &Value, b: &Value) -> bool {
    a[TAG] == b[TAG] && entry_key(a) == entry_key(b)
}

fn tracker_key(t: &Value) -> String {
    format!("{} {}", field(t, "tracker"), field(t, "host").to_lowercase())
}

pub(super) fn fresh(answer: Value) -> Held {
    let (entries, errors) = (rows(&answer, "entries"), rows(&answer, "errors"));
    let cursors = answer["nextCursors"].as_object().cloned().unwrap_or_default();
    Held { answer, entries, errors, more_errors: Vec::new(), cursors, more_failure: None }
}

/// mergeIssueListPage: a repeated row takes the newer words; newest updated first.
fn merge_page(held: &[Value], page: &[Value]) -> Vec<Value> {
    if held.is_empty() || page.is_empty() {
        return if held.is_empty() { page.to_vec() } else { held.to_vec() };
    }
    let mut out: Vec<Value> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for e in held.iter().chain(page) {
        match at.get(&entry_key(e)) {
            Some(&n) => out[n] = e.clone(),
            None => {
                at.insert(entry_key(e), out.len());
                out.push(e.clone());
            }
        }
    }
    out.sort_by_key(|e| Reverse(ts(e, "updatedAt").unwrap_or(0)));
    out
}

/// continueIssuePage: the next page laid over the held rows; a failure keeps them and says why.
/// Only the cursors `asked` move, and what an earlier continuation reported for them is replaced.
pub(super) fn continue_page(page: &Held, next: Result<Value, String>, asked: &Map<String, Value>) -> Held {
    let next = match next {
        Ok(next) => next,
        Err(failure) => return Held { more_failure: Some(failure), ..page.clone() },
    };
    let mut more_errors: Vec<(Vec<String>, Vec<Value>)> = page.more_errors.iter().filter(|(keys, _)| !keys.iter().any(|k| asked.contains_key(k))).cloned().collect();
    let reported = rows(&next, "errors");
    if !reported.is_empty() {
        more_errors.push((asked.keys().cloned().collect(), reported));
    }
    let mut cursors: Map<String, Value> = page.cursors.iter().filter(|(k, _)| !asked.contains_key(k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, v) in next["nextCursors"].as_object().into_iter().flatten() {
        cursors.insert(k.clone(), v.clone());
    }
    let errors = rows(&page.answer, "errors").into_iter().chain(more_errors.iter().flat_map(|(_, e)| e.iter().cloned())).collect();
    Held { answer: page.answer.clone(), entries: merge_page(&page.entries, &rows(&next, "entries")), errors, more_errors, cursors, more_failure: None }
}

/// issueCursorsForHost: one tracker host's cursors, so its "Load more" leaves the others be.
pub(super) fn cursors_for_host(cursors: &Map<String, Value>, host: &str) -> Map<String, Value> {
    let prefix = format!("{host} ");
    cursors.iter().filter(|(k, _)| k.starts_with(&prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// One tracker's rows from every environment, the projects it could not read, and the
/// environments that hold more of it.
#[derive(Debug)]
pub(super) struct Group {
    pub tracker: Value,
    pub rows: Vec<Value>,
    pub errors: Vec<(String, String)>,
    pub more: Vec<String>,
}

/// groupIssues: rows per tracker, deduplicated by URL across environments, narrowed here by the
/// search where the tracker can't search, each project's error under its own tracker. `host`
/// keeps one tracker host; `hidden` projects are left out (older servers still answer them).
pub(super) fn groups(held: &[(String, Held)], query: &str, projects: &[Value], sort: &str, host: Option<&str>, hidden: &[(String, String)]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    let mut listed: HashSet<String> = HashSet::new();
    let needle = query.to_lowercase();
    let host = host.map(str::to_lowercase);
    for (env, page) in held {
        let hides = |e: &Value| hidden.iter().any(|(he, hp)| he == env && hp.as_str() == field(e, "projectId"));
        for tracker in page.answer["trackers"].as_array().into_iter().flatten() {
            if host.as_ref().is_some_and(|h| *h != field(tracker, "host").to_lowercase()) {
                continue;
            }
            let key = tracker_key(tracker);
            let at = match out.iter().position(|g| tracker_key(&g.tracker) == key) {
                Some(at) => at,
                None => {
                    out.push(Group { tracker: tracker.clone(), rows: Vec::new(), errors: Vec::new(), more: Vec::new() });
                    out.len() - 1
                }
            };
            let group = &mut out[at];
            if group.tracker["configured"] != true && tracker["configured"] == true {
                group.tracker = tracker.clone();
            }
            let prefix = format!("{} ", field(tracker, "host"));
            if page.cursors.keys().any(|c| c.starts_with(&prefix)) && !group.more.contains(env) {
                group.more.push(env.clone());
            }
        }
        for e in page.entries.iter().filter(|e| !hides(e)) {
            let Some(group) = out.iter_mut().find(|g| tracker_key(&g.tracker) == tracker_key(e)) else { continue };
            let searchable = group.tracker["capabilities"]["search"] == true;
            if !needle.is_empty() && !searchable && !field(e, "title").to_lowercase().contains(&needle) && !field(e, "displayKey").to_lowercase().contains(&needle) {
                continue;
            }
            if !listed.insert(field(e, "url").to_string()) {
                continue;
            }
            let mut row = e.clone();
            row[TAG] = json!(env);
            group.rows.push(row);
        }
        for error in page.errors.iter().filter(|e| !hides(e)) {
            let project = projects.iter().find(|p| field(p, TAG) == env.as_str() && p["id"] == error["projectId"]);
            let key = project.and_then(|p| {
                let identity = &p["repositoryIdentity"];
                let kind = identity["provider"].as_str()?;
                let host = identity["canonicalKey"].as_str()?.split('/').next()?.to_lowercase();
                Some(format!("{kind} {host}"))
            });
            let at = key.and_then(|k| out.iter().position(|g| tracker_key(&g.tracker) == k)).or((!out.is_empty()).then_some(0));
            if let Some(at) = at {
                out[at].errors.push((field(error, "projectTitle").to_string(), field(error, "message").to_string()));
            }
        }
    }
    let date = if sort == "created" { "createdAt" } else { "updatedAt" };
    for group in &mut out {
        group.rows.sort_by_key(|e| Reverse(ts(e, date).unwrap_or(0)));
    }
    out.sort_by_key(|g| tracker_key(&g.tracker));
    out
}

// ---- environments -----------------------------------------------------------------------

pub(crate) fn capability(s: &App, env: &str, name: &str) -> bool {
    crate::env::source(s, env).and_then(|src| src.state().config.as_ref()).is_some_and(|c| c["environment"]["capabilities"][name] == true)
}

/// The environments whose server lists issues, by environment id.
pub(super) fn capable(s: &App) -> Vec<String> {
    super::pull_requests::capable(s).into_iter().filter(|env| capability(s, env, "issues")).collect()
}

/// useIssuesSupported: some environment can list issues.
pub fn supported(s: &App) -> bool {
    !capable(s).is_empty()
}

/// issueFilterProjects: every project of the capable environments, tagged with it. Scratch
/// projects stay, since Settings can bind one to a tracker.
fn filter_projects(s: &App) -> Vec<Value> {
    let mut out = Vec::new();
    for env in capable(s) {
        let Some(src) = crate::env::source(s, &env) else { continue };
        for p in src.state().projects.iter().filter(|p| p.get(TAG).is_none()) {
            let mut p = p.clone();
            p[TAG] = json!(env);
            out.push(p);
        }
    }
    out
}

fn every_hidden(projects: &[Value], hidden: &[(String, String)]) -> bool {
    !projects.is_empty() && projects.iter().all(|p| hidden.iter().any(|(e, id)| e.as_str() == field(p, TAG) && id.as_str() == field(p, "id")))
}

/// The request the toolbar describes, shaped as `issues.list`'s input.
pub(super) fn input(f: &Filters, query: &str) -> Value {
    let mut v = json!({"state": f.status, "involvement": f.who, "limit": PAGE});
    if let Some(host) = &f.host {
        v["host"] = json!(host);
    }
    let query: String = query.trim().chars().take(200).collect();
    if !query.trim().is_empty() {
        v["query"] = json!(query.trim());
    }
    if f.order == "created" {
        v["sort"] = json!("created");
    }
    v
}

/// issueListTargets: each environment leaves out its hidden projects, named from the saved pairs
/// so a read sent before its projects load still leaves them out; one with every project hidden
/// is not read.
pub(super) fn issue_targets(envs: &[String], projects: &[Value], hidden: &[(String, String)], input: &Value) -> Vec<(String, Value)> {
    envs.iter()
        .filter_map(|env| {
            let own: Vec<&Value> = projects.iter().filter(|p| field(p, TAG) == env.as_str()).collect();
            let is_hidden = |id: &str| hidden.iter().any(|(e, p)| e == env && p.as_str() == id);
            if !own.is_empty() && own.iter().all(|p| is_hidden(field(p, "id"))) {
                return None;
            }
            let excluded: Vec<String> = if own.is_empty() {
                hidden.iter().filter(|(e, _)| e == env).map(|(_, p)| p.clone()).collect()
            } else {
                own.iter().map(|p| field(p, "id")).filter(|id| is_hidden(id)).map(str::to_string).collect()
            };
            let mut v = input.clone();
            if !excluded.is_empty() {
                v["excludeProjectIds"] = json!(excluded.into_iter().take(MAX_EXCLUDED).collect::<Vec<_>>());
            }
            Some((env.clone(), v))
        })
        .collect()
}

pub(super) fn targets(s: &App) -> Vec<(String, Value)> {
    let u = &s.ui.pages.issues;
    let projects = filter_projects(s);
    if every_hidden(&projects, &u.filters.hidden) {
        return Vec::new();
    }
    issue_targets(&capable(s), &projects, &u.filters.hidden, &input(&u.filters, &u.sent_query))
}

// ---- preferences ------------------------------------------------------------------------

fn preferences_store() -> rune::prefs::Prefs {
    if cfg!(test) || rune::is_headless() {
        return rune::prefs::Prefs::memory();
    }
    rune::prefs::Prefs::at(crate::host::t3_home().join("userdata").join("desktop-rune-ui.json"))
}

fn bounded(text: &str) -> String {
    text.chars().take(TEXT_MAX).collect()
}

/// issueListPreferences: the list controls, defaults left out; the selection is not kept.
pub(super) fn preferences(f: &Filters, q: &str) -> Value {
    let mut v = json!({"who": f.who, "status": f.status});
    if !f.hidden.is_empty() {
        v["hideProjects"] = json!(f.hidden.iter().take(MAX_EXCLUDED).map(|(e, p)| [e, p]).collect::<Vec<_>>());
    }
    if let Some(host) = f.host.as_deref().filter(|h| !h.is_empty()) {
        v["host"] = json!(bounded(host));
    }
    if !q.is_empty() {
        v["q"] = json!(bounded(q));
    }
    if f.order == "created" {
        v["order"] = json!("created");
    }
    v
}

/// readIssueListPreferences' decode: `None` when any field is out of its schema.
pub(super) fn restored(v: &Value) -> Option<(Filters, String)> {
    let o = v.as_object()?;
    let pick = |key: &str, options: Options| -> Option<&'static str> {
        let id = o.get(key)?.as_str()?;
        options.iter().map(|x| x.0).find(|x| *x == id)
    };
    let text = |key: &str| -> Option<Option<String>> {
        match o.get(key) {
            None => Some(None),
            Some(Value::String(t)) if t.chars().count() <= TEXT_MAX => Some(Some(t.clone()).filter(|t| !t.is_empty())),
            Some(_) => None,
        }
    };
    let hidden = match o.get("hideProjects") {
        None => Vec::new(),
        Some(Value::Array(pairs)) if pairs.len() <= MAX_EXCLUDED => pairs.iter().map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1)?.as_str()?.to_string()))).collect::<Option<Vec<_>>>()?,
        Some(_) => return None,
    };
    let order = match o.get("order") {
        None => "updated",
        Some(Value::String(order)) if order == "created" => "created",
        Some(_) => return None,
    };
    let filters = Filters { status: pick("status", STATES)?, who: pick("who", INVOLVEMENTS)?, order, host: text("host")?, hidden };
    Some((filters, text("q")?.unwrap_or_default()))
}

fn keep_preferences(u: &mut Ui) {
    if u.saved.is_none() {
        if let Some((filters, q)) = preferences_store().get::<Value>(PREFERENCES_KEY).as_ref().and_then(restored) {
            u.filters = filters;
            u.query.replace_text(&q);
            submit(u);
        }
        u.saved = Some(preferences(&u.filters, &u.sent_query));
        return;
    }
    let now = preferences(&u.filters, &u.sent_query);
    if u.saved.as_ref() != Some(&now) {
        let _ = preferences_store().set(PREFERENCES_KEY, &now);
        u.saved = Some(now);
    }
}

// ---- reads ------------------------------------------------------------------------------

pub fn poll(s: &mut App) -> bool {
    let on = matches!(s.frame_route(), Route::Issues);
    let mut changed = live_refresh(s, on);
    changed |= super::issue_detail::poll(s);
    if !on {
        return changed;
    }
    keep_preferences(ui(s));
    settle_panel(ui(s));
    changed |= debounce(s);
    changed |= land(s);
    let targets = targets(s);
    if ui(s).asked != targets {
        fetch(s, targets, false);
        changed = true;
    }
    want_avatars(s);
    changed
}

fn put(held: &mut Vec<(String, Held)>, env: &str, page: Held) {
    match held.iter_mut().find(|h| h.0 == env) {
        Some(h) => h.1 = page,
        None => held.push((env.to_string(), page)),
    }
}

/// Settles first pages and "Load more"; a failed first page keeps the rows the environment
/// showed, as a query keeps its data.
fn land(s: &mut App) -> bool {
    let mut changed = false;
    for (env, id) in std::mem::take(&mut ui(s).pending) {
        let Some(reply) = super::pull_requests::take(s, &env, id) else {
            ui(s).pending.push((env, id));
            continue;
        };
        changed = true;
        let u = ui(s);
        u.errors.retain(|e| e.0 != env);
        match reply {
            Ok(answer) => put(&mut u.held, &env, fresh(answer)),
            Err(e) => u.errors.push((env, error_text(&e, "The environment request failed."))),
        }
    }
    if let Some((env, host, id, asked)) = ui(s).more.take() {
        match super::pull_requests::take(s, &env, id) {
            None => ui(s).more = Some((env, host, id, asked)),
            Some(reply) => {
                changed = true;
                let next = reply.map_err(|e| error_text(&e, "The next page failed."));
                if let Some(page) = ui(s).held.iter_mut().find(|h| h.0 == env) {
                    page.1 = continue_page(&page.1, next, &asked);
                }
            }
        }
    }
    changed
}

/// Asks every target its first page (`refresh` reads past the trackers' caches). The rows on
/// screen stay until each environment answers.
fn fetch(s: &mut App, targets: Vec<(String, Value)>, refresh: bool) {
    let u = ui(s);
    u.pending.clear();
    u.more = None;
    u.held.retain(|(env, _)| targets.iter().any(|t| t.0 == *env));
    u.errors.retain(|(env, _)| targets.iter().any(|t| t.0 == *env));
    u.asked = targets.clone();
    let mut sent = false;
    for (env, input) in &targets {
        let mut payload = input.clone();
        if refresh {
            payload["refresh"] = json!(true);
        }
        let Some(id) = crate::env::net_of(s, env).map(|net| net.request("issues.list", payload)) else { continue };
        ui(s).pending.push((env.clone(), id));
        sent = true;
    }
    if sent || crate::host::live() {
        return;
    }
    // Fixtures have no server; the recorded answer stands in for each environment.
    if let Some(answer) = super::fixture("issues.json") {
        let u = ui(s);
        for (env, _) in &targets {
            put(&mut u.held, env, fresh(answer.clone()));
        }
    }
}

/// The toolbar's Refresh: every environment reads past its trackers' caches.
fn refresh(s: &mut App) {
    if !ui(s).pending.is_empty() {
        return;
    }
    refresh_lists(s);
}

/// After a write the lists read again past the caches, so the row shows what changed.
pub(super) fn refresh_lists(s: &mut App) {
    if !matches!(s.frame_route(), Route::Issues) {
        ui(s).asked.clear();
        return;
    }
    let targets = targets(s);
    fetch(s, targets, true);
}

/// The banner's and unavailable state's Retry: the list is asked again.
fn retry(s: &mut App) {
    ui(s).asked.clear();
}

/// One tracker group's "Load more" carries on that tracker's scopes only.
fn load_more(s: &mut App, env: &str, host: &str) {
    let u = ui(s);
    if u.more.is_some() {
        return;
    }
    let Some(page) = u.held.iter().find(|h| h.0 == env) else { return };
    let cursors = cursors_for_host(&page.1.cursors, host);
    let Some(mut input) = u.asked.iter().find(|t| t.0 == env).map(|t| t.1.clone()).filter(|_| !cursors.is_empty()) else { return };
    input["cursors"] = Value::Object(cursors.clone());
    let Some(id) = crate::env::net_of(s, env).map(|net| net.request("issues.list", input)) else { return };
    ui(s).more = Some((env.to_string(), host.to_string(), id, cursors));
}

/// useLiveRefresh: while the page shows, it reads again every five minutes of use and on coming
/// back to the window; a list still loading is left to finish.
fn live_refresh(s: &mut App, on: bool) -> bool {
    let (on, now, background) = (on && supported(s), crate::data::now_ms(), s.ui.notify.background);
    let u = ui(s);
    let due = u.live.due(on, now, background);
    if due && u.pending.is_empty() {
        u.asked.clear();
    }
    due
}

pub(super) fn submit(u: &mut Ui) {
    u.sent_query = u.query.text.trim().to_string();
    u.typed = u.query.text.clone();
    u.typed_at = None;
}

/// Sends the typed query once typing pauses; a timer thread repaints when it is due.
fn debounce(s: &mut App) -> bool {
    let waker = s.ui.panel.waker.clone();
    let u = ui(s);
    if u.query.text != u.typed {
        u.typed = u.query.text.clone();
        u.typed_at = Some(Instant::now());
        if let Some(waker) = waker {
            std::thread::spawn(move || {
                std::thread::sleep(DEBOUNCE);
                waker();
            });
        }
    }
    match u.typed_at {
        Some(at) if at.elapsed() >= DEBOUNCE => {
            u.typed_at = None;
            u.sent_query = u.typed.trim().to_string();
            true
        }
        _ => false,
    }
}

/// Starts the avatars the rows and the open detail show.
fn want_avatars(s: &mut App) {
    let waker = s.ui.panel.waker.as_ref();
    let pages = &mut s.ui.pages;
    let listed = pages.issues.held.iter().flat_map(|(_, h)| h.entries.iter());
    let people = listed.flat_map(|e| std::iter::once(&e["author"]).chain(e["assignees"].as_array().into_iter().flatten().take(3)));
    let shown = super::issue_detail::actors(&pages.issues.detail);
    pages.avatars.want(super::avatars::urls(shown.into_iter().chain(people).filter(|a| a.is_object())), waker);
}

// ---- panel ------------------------------------------------------------------------------

/// toggleRightPanel: hides the open issue, or reopens the hidden one.
pub(super) fn toggle_panel(u: &mut Ui) {
    match u.selected.take() {
        Some(e) => u.hidden_panel = Some(e),
        None => u.selected = u.hidden_panel.take(),
    }
}

fn settle_panel(u: &mut Ui) {
    if u.selected.is_some() {
        u.hidden_panel = None;
    }
}

/// Opens `entry` (tagged with its environment) on the page, as a linked issue's row does.
pub(crate) fn open(s: &mut App, entry: Value) {
    ui(s).selected = Some(entry);
    crate::shell::sidebar::go(s, Route::Issues);
}

/// Escape cancels an edit or closes a menu, and otherwise leaves the page, unless a shell
/// overlay is open or the key is held.
fn escape(s: &mut App, repeat: bool) -> bool {
    if super::issue_detail::escape(s) {
        return true;
    }
    let u = ui(s);
    if u.menu.take().is_some() {
        u.submenu = None;
        return true;
    }
    let shell = &s.ui.shell;
    if repeat || shell.palette.open || shell.sidebar.menu.is_some() || shell.confirm.is_open() {
        return false;
    }
    super::back(s);
    true
}

pub fn on_key(s: &mut App, e: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(s.route, Route::Issues) {
        return false;
    }
    ui(s).live.input(crate::data::now_ms());
    if matches!(e.key, rune::Key::Escape) {
        return escape(s, tx.key_repeat());
    }
    if s.ui.shell.palette.open {
        return false;
    }
    if e.is_command('f') && !e.mods.shift && !e.mods.alt {
        let u = ui(s);
        u.query.focused = true;
        u.query.anchor = 0;
        u.query.focus = u.query.text.len();
        return true;
    }
    if crate::panel::shortcut(s, e, "rightPanel.close") {
        if ui(s).selected.is_none() {
            return false;
        }
        if !tx.key_repeat() {
            ui(s).selected = None;
        }
        return true;
    }
    if crate::panel::shortcut(s, e, "rightPanel.toggle") {
        let u = ui(s);
        if u.selected.is_none() && u.hidden_panel.is_none() {
            return false;
        }
        if !tx.key_repeat() {
            toggle_panel(u);
        }
        return true;
    }
    false
}

// ---- view -------------------------------------------------------------------------------

pub fn view(s: &App, cx: &mut rune::Cx<App>, t: &T, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues;
    let main = row().key("main").grow(1.0).shrink().min_w(0.0).h_full().items_stretch().fill(t.c.background).on_pointer_move_local(|s: &mut App, _, tx: &mut Tx| {
        ui(s).live.input(crate::data::now_ms());
        tx.live_only();
    });
    let header = top_bar(s, t, u.selected.is_none() && !crate::panel::owns_title_bar(s, cx));
    let content = col().w_full().max_w(1152.0).px(24.0).pt(24.0).pb(48.0).gap(16.0).child(toolbar(s, t, overlays)).child(body(s, t));
    let scroll = kit::scroll_area("issues-scroll", col().key("issues-scroll").grow(1.0).min_h(0.0).w_full().items_center().scroll(ScrollSpec { stick_bottom: false }).child(content), t);
    let list = col().key("issues-list").grow(1.0).shrink().min_w(0.0).h_full().fill(t.c.background).child(header).child(scroll);
    let main = main.child(list);
    if u.selected.is_none() {
        return main;
    }
    main.child(super::issue_detail::panel(s, t, overlays))
}

fn top_bar(s: &App, t: &T, meets_overlay: bool) -> El {
    let u = &s.ui.pages.issues;
    let title = text("Issues").font(theme::SM_MEDIUM).color(t.c.foreground).truncate().shrink().min_w(0.0);
    row()
        .key("issues-header")
        .w_full()
        .h(layout::TOPBAR_H)
        .shrink()
        .pl(crate::desktop::caption::bar_pl(s, 20.0))
        .pr(crate::desktop::caption::bar_pr(s, 20.0, meets_overlay))
        .gap(8.0)
        .center_y()
        .window_drag()
        .child(row().role("navigation").label("Issues breadcrumb").gap(12.0).center_y().shrink().min_w(0.0).child(title))
        .child(spacer())
        .children((u.selected.is_none() && supported(s)).then(|| panel_control(s, t)))
}

/// PanelLayoutControls' right panel toggle, unavailable until an issue is picked.
fn panel_control(s: &App, t: &T) -> El {
    let u = &s.ui.pages.issues;
    let on = u.selected.is_some();
    let ink = if on { t.c.foreground } else { t.c.muted_foreground };
    let b = el().key("issues-panel-toggle").size(28.0, 28.0).center().radius(layout::CONTROL_RADIUS).label("Toggle right panel").child(icon(&i::PANEL_RIGHT, 16.0).color(ink));
    if !on && u.hidden_panel.is_none() {
        return b.help("Select an issue first").disabled(true).opacity(0.64);
    }
    let shortcut = crate::shell::palette::shortcut_label(s, "rightPanel.toggle");
    let tip = if shortcut.is_empty() { "Toggle right panel".to_string() } else { format!("Toggle right panel ({shortcut})") };
    b.help(tip).hover(t.c.accent).press(t.c.accent).cursor(Cursor::Pointer).on_press(|s: &mut App| toggle_panel(ui(s)))
}

fn toggle_menu(name: &'static str) -> impl Fn(&mut App) + 'static {
    move |s: &mut App| {
        let u = ui(s);
        u.menu = if u.menu == Some(name) { None } else { Some(name) };
        u.submenu = None;
    }
}

fn close_menu(s: &mut App) {
    let u = ui(s);
    u.menu = None;
    u.submenu = None;
}

fn search_field(u: &Ui, t: &T) -> El {
    let typed = u.query.text.trim();
    let busy = !typed.is_empty() && (typed != u.sent_query.trim() || !u.pending.is_empty());
    let placeholder = "Search issues";
    let input = text_input(&u.query, theme::TEXT_SM)
        .key("issues-search-input")
        .single_line()
        .label(placeholder)
        .grow(1.0)
        .min_w(0.0)
        .pl(8.0)
        .color(t.c.foreground)
        .on_edit(|s: &mut App| &mut s.ui.pages.issues.query)
        .on_input_key(|s: &mut App, key: &rune::KeyEvent, _: &mut Tx| {
            if !matches!(key.key, rune::Key::Enter) {
                return false;
            }
            submit(ui(s));
            true
        });
    let hint = (u.query.text.is_empty() && !u.query.is_composing())
        .then(|| row().pin(Some(8.0), Some(0.0), Some(0.0), Some(0.0)).center_y().child(text(placeholder).font(theme::TEXT_SM).color(t.c.placeholder).truncate().shrink().min_w(0.0)));
    row()
        .key("issues-search")
        .grow(1.0)
        .min_w(240.0)
        .h(34.0)
        .radius(8.0)
        .border(1.0, t.c.contrast_input)
        .fill(if t.dark { t.c.input.alpha_mul(0.32) } else { t.c.background })
        .center_y()
        .pl(11.0)
        .pr(8.0)
        .child(super::pull_requests::busy_icon(busy, &i::SEARCH, 16.0).color(t.c.muted_foreground.alpha_mul(0.8)))
        .child(row().grow(1.0).min_w(0.0).h_full().center_y().children(hint).child(input))
}

/// The search, then Sort, Filters, the tracker menu and Refresh, wrapping as they run out of room.
fn toolbar(s: &App, t: &T, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.issues;
    let k = kit::theme(t);
    let open = |name| u.menu == Some(name);
    let sort_trigger = kit::Button::new("Sort").variant("outline").size("default").icon(&i::ARROW_DOWN_UP).on_press(toggle_menu("sort")).build(t).label("Sort issues");
    let mut sort = Menu::new("issues-sort").trigger(sort_trigger).placement(Placement::BottomStart).min_width(200.0).open(open("sort")).on_close(close_menu);
    for &(id, label, glyph) in SORTS {
        sort = sort.item(MenuItem::new(label).icon(glyph).radio(u.filters.order == id).on_select(move |s: &mut App| ui(s).filters.order = id));
    }

    let mut filters_trigger = kit::Button::new("Filters").variant("outline").size("default").icon(&i::LIST_FILTER).on_press(toggle_menu("filters")).build(t);
    let count = u.filters.count();
    if count > 0 {
        filters_trigger = filters_trigger.child(row().h(16.0).px(6.0).radius(radius::FULL).fill(t.c.muted).center().child(text(count.to_string()).font(theme::TEXT_XS).color(t.c.muted_foreground)));
    }
    let filters = Menu::new("issues-filters").trigger(filters_trigger).placement(Placement::BottomEnd).min_width(208.0).open(open("filters")).on_close(close_menu).entries(filter_entries(s));

    let hosts = host_options(u);
    let host_trigger = match u.filters.host.as_deref() {
        Some(host) => {
            let (name, glyph) = hosts.iter().find(|h| field(h, "host") == host).map_or((host.to_string(), &i::PLUG_2 as &'static rune::Icon), |h| (host_label(&hosts, h), tracker_icon(field(h, "tracker"))));
            let tip = format!("Filter by tracker: {name}");
            kit::Button::new(tip.clone()).variant("outline").size("icon").icon(glyph).on_press(toggle_menu("host")).build(t).help(tip)
        }
        None => kit::Button::new("All").variant("outline").size("default").icon(&i::PLUG_2).on_press(toggle_menu("host")).build(t).label("Filter by tracker: All"),
    };
    let host = Menu::new("issues-host").trigger(host_trigger).placement(Placement::BottomStart).min_width(200.0).open(open("host")).on_close(close_menu).entries(host_entries(u));

    let busy = !u.pending.is_empty();
    let refresh = kit::Button::new("Refresh issues").variant("outline").size("icon").icon(if busy { &i::LOADER_CIRCLE } else { &i::REFRESH_CW }).disabled(busy).on_press(refresh).build(t);
    row()
        .key("issues-toolbar")
        .w_full()
        .flex_wrap()
        .gaps(8.0, 8.0)
        .center_y()
        .child(search_field(u, t))
        .child(sort.build(&k, overlays))
        .child(filters.build(&k, overlays))
        .child(host.build(&k, overlays))
        .child(refresh)
}

/// IssueFiltersMenu: State and Involvement, then Projects. Each submenu shows its choice.
fn filter_entries(s: &App) -> Vec<MenuEntry> {
    let u = &s.ui.pages.issues;
    let f = &u.filters;
    let sub = u.submenu;
    let sub_item = |item: MenuItem, value: String, name: &'static str, entries: Vec<MenuEntry>| {
        MenuEntry::item(item.shortcut(value).submenu(entries, sub == Some(name)).submenu_min_width(200.0).on_submenu_change(move |s: &mut App, on| ui(s).submenu = on.then_some(name)))
    };
    let radios = |label: &'static str, name: &'static str, options: Options, current: &str, set: fn(&mut Ui, &'static str)| {
        let (_, value, glyph) = options.iter().find(|o| o.0 == current).copied().unwrap_or(options[0]);
        let mut entries = vec![MenuEntry::Label(label.into())];
        for &(id, title, glyph) in options {
            entries.push(MenuEntry::item(MenuItem::new(title).icon(glyph).radio(current == id).on_select(move |s: &mut App| set(ui(s), id))));
        }
        sub_item(MenuItem::new(label).icon(glyph), value.to_string(), name, entries)
    };
    let mut out = vec![radios("State", "state", STATES, f.status, |u, v| u.filters.status = v), radios("Involvement", "involvement", INVOLVEMENTS, f.who, |u, v| u.filters.who = v)];
    let projects = filter_projects(s);
    if !projects.is_empty() || !f.hidden.is_empty() {
        let value = if f.hidden.is_empty() { "All projects".to_string() } else { format!("{} hidden", f.hidden.len()) };
        out.push(MenuEntry::Separator);
        out.push(sub_item(MenuItem::new("Projects").icon(&i::FOLDER_GIT_2), value, "projects", project_entries(s, &projects)));
    }
    out
}

/// Each project with a check while it is listed; unchecking leaves it out.
fn project_entries(s: &App, projects: &[Value]) -> Vec<MenuEntry> {
    let hidden = &s.ui.pages.issues.filters.hidden;
    let spans = capable(s).len() > 1;
    let mut out = vec![MenuEntry::Label("Projects".into())];
    out.push(MenuEntry::item(MenuItem::new("All projects").checked(hidden.is_empty()).on_select(|s: &mut App| ui(s).filters.hidden.clear())));
    for p in projects {
        let (env, id) = (field(p, TAG).to_string(), field(p, "id").to_string());
        let shown = !hidden.iter().any(|(e, i)| *e == env && *i == id);
        let mut item = MenuItem::new(field(p, "title").to_string()).checked(shown);
        if spans {
            item = item.shortcut(crate::env::label(s, &env));
        }
        out.push(MenuEntry::item(item.on_select(move |s: &mut App| toggle_project(ui(s), &env, &id))));
    }
    out
}

pub(super) fn toggle_project(u: &mut Ui, env: &str, id: &str) {
    let hidden = &mut u.filters.hidden;
    match hidden.iter().position(|(e, p)| e == env && p == id) {
        Some(at) => {
            hidden.remove(at);
        }
        None => hidden.push((env.to_string(), id.to_string())),
    }
}

/// hostOptionsFor: each tracker host once, a readable one preferred, in tracker order.
fn host_options(u: &Ui) -> Vec<Value> {
    let mut trackers: Vec<&Value> = u.held.iter().flat_map(|(_, h)| h.answer["trackers"].as_array().into_iter().flatten()).collect();
    trackers.sort_by_key(|t| tracker_key(t));
    let mut out: Vec<Value> = Vec::new();
    for tracker in trackers {
        match out.iter_mut().find(|h| h["host"] == tracker["host"]) {
            Some(held) if held["configured"] != true && tracker["configured"] == true => *held = tracker.clone(),
            Some(_) => {}
            None => out.push(tracker.clone()),
        }
    }
    out
}

fn host_label(hosts: &[Value], h: &Value) -> String {
    let (name, host) = (tracker_name(field(h, "tracker")), field(h, "host"));
    if hosts.len() > 1 && name == host { host.to_string() } else { format!("{name} ({host})") }
}

fn host_entries(u: &Ui) -> Vec<MenuEntry> {
    let chosen = u.filters.host.clone();
    let mut out = vec![MenuEntry::item(MenuItem::new("All").icon(&i::PLUG_2).radio(chosen.is_none()).on_select(|s: &mut App| ui(s).filters.host = None))];
    let hosts = host_options(u);
    // A remembered host no project is on any more stays listed, so the filter can be taken off.
    if let Some(chosen) = chosen.clone().filter(|c| !hosts.iter().any(|h| field(h, "host") == c.as_str())) {
        out.push(MenuEntry::item(MenuItem::new(chosen).icon(&i::PLUG_2).radio(true)));
    }
    for h in &hosts {
        let host = field(h, "host").to_string();
        let mut item = MenuItem::new(host_label(&hosts, h)).icon(tracker_icon(field(h, "tracker"))).radio(chosen.as_deref() == Some(host.as_str()));
        item = if h["configured"] == true {
            item.on_select(move |s: &mut App| ui(s).filters.host = Some(host.clone()))
        } else {
            item.disabled(true).description(h["detail"].as_str().unwrap_or("Unavailable").to_string())
        };
        out.push(MenuEntry::item(item));
    }
    out
}

fn body(s: &App, t: &T) -> El {
    let u = &s.ui.pages.issues;
    if !supported(s) {
        return state(t, "Issues unavailable", "Update this environment's T3 Code server to browse issues.", None);
    }
    let error = u.errors.first().map(|e| e.1.as_str());
    if u.held.is_empty() {
        if !u.pending.is_empty() {
            return super::pull_requests::ghost(t, 7, None);
        }
        if let Some(error) = error {
            let retry = kit::Button::new("Retry").variant("outline").size("sm").icon(&i::REFRESH_CW).on_press(retry).build(t);
            return state(t, "Could not load issues", error, Some(retry));
        }
    }
    let projects = filter_projects(s);
    if every_hidden(&projects, &u.filters.hidden) {
        let show = kit::Button::new("Show all projects").variant("outline").size("sm").on_press(|s: &mut App| ui(s).filters.hidden.clear()).build(t);
        return state(t, "Every project is hidden", "", Some(show));
    }
    let groups = groups(&u.held, &u.sent_query, &projects, u.filters.order, u.filters.host.as_deref(), &u.filters.hidden);
    if groups.is_empty() {
        return state(t, "No trackers to read", "Add a project whose remote is on a supported tracker.", None);
    }
    let mut out = col().key("issues-groups").w_full().gap(24.0);
    if let Some(error) = error {
        out = out.child(error_banner(t, error));
    }
    let show_tracker = groups.len() > 1;
    let spans = capable(s).len() > 1;
    for group in &groups {
        out = out.child(group_view(s, t, group, show_tracker, spans));
    }
    out
}

fn state(t: &T, title: &str, description: &str, action: Option<El>) -> El {
    let media = super::pull_requests::media(t, &i::CIRCLE_DOT);
    super::pull_requests::state_block(t, media, title, description, row().children(action))
}

fn error_banner(t: &T, error: &str) -> El {
    row()
        .key("issues-error-banner")
        .w_full()
        .gap(12.0)
        .center_y()
        .radius(radius::LG)
        .border(1.0, t.c.warning.alpha_mul(0.3))
        .fill(t.c.warning_surface)
        .px(12.0)
        .py(8.0)
        .child(text(format!("{error} Showing the issues that loaded.")).font(theme::TEXT_XS).color(t.c.warning_foreground).wrap().grow(1.0).shrink())
        .child(kit::Button::new("Retry").variant("outline").size("xs").on_press(retry).build(t))
}

fn group_view(s: &App, t: &T, group: &Group, show_tracker: bool, spans: bool) -> El {
    let u = &s.ui.pages.issues;
    let kind = field(&group.tracker, "tracker");
    let host = field(&group.tracker, "host");
    let name = tracker_name(kind);
    let muted = t.c.muted_foreground;
    let mut rest = String::new();
    if name.to_lowercase() != host {
        rest.push_str(&format!("· {host} "));
    }
    rest.push_str(&format!("· {}", plural(group.tracker["projectCount"].as_u64().unwrap_or(0), "project")));
    let heading = row()
        .w_full()
        .px(12.0)
        .gap(6.0)
        .center_y()
        .role("heading")
        .child(icon(tracker_icon(kind), 14.0).color(muted))
        .child(text(name).font(theme::XS_MEDIUM).color(muted))
        .child(text(rest).font(theme::TEXT_XS).color(muted).truncate().shrink().min_w(0.0));
    let note = |copy: String, ink: Color| text(copy).font(theme::TEXT_SM).color(ink).wrap().px(12.0);
    let mut out = col().key(format!("issues-group-{}", tracker_key(&group.tracker))).w_full().gap(4.0).child(heading);
    let configured = group.tracker["configured"] == true;
    if !configured {
        out = out.child(note(group.tracker["detail"].as_str().unwrap_or("This tracker cannot be read right now.").to_string(), muted));
    }
    for (title, message) in &group.errors {
        out = out.child(text(format!("{title}: {message}")).font(theme::TEXT_XS).color(t.c.destructive).wrap().px(12.0));
    }
    if configured && group.rows.is_empty() && group.errors.is_empty() {
        out = out.child(note(if u.sent_query.is_empty() { "No issues under these filters." } else { "Nothing matches that." }.to_string(), muted));
    }
    let scopes: HashSet<String> = group.rows.iter().map(|e| field(e, "scope").to_lowercase()).collect();
    let mut list = col().w_full().gap(2.0);
    for e in &group.rows {
        list = list.child(issue_row(s, t, e, scopes.len() > 1, show_tracker, spans));
    }
    out = out.child(list);
    for env in &group.more {
        let failure = u.held.iter().find(|h| h.0 == *env).and_then(|h| h.1.more_failure.clone());
        let loading = u.more.as_ref().is_some_and(|m| m.0 == *env && m.1 == host);
        let label = if loading {
            "Loading…"
        } else if failure.is_some() {
            "Retry"
        } else {
            "Load more"
        };
        if let Some(failure) = failure {
            out = out.child(text(failure).font(theme::TEXT_XS).color(t.c.destructive).wrap().px(12.0));
        }
        let (env, host) = (env.clone(), host.to_string());
        out = out.child(kit::Button::new(label).variant("ghost-muted").size("sm").disabled(u.more.is_some()).on_press(move |s: &mut App| load_more(s, &env, &host)).build(t).self_start());
    }
    out
}

/// A label chip in its tracker colour (PullRequestLabelChip).
pub(super) fn label_chip(t: &T, label: &Value, suffix: Option<String>) -> El {
    let hue = rune::color::hex(&format!("#{}", field(label, "color").trim_start_matches('#'))).unwrap_or(t.c.muted_foreground);
    let fg = super::pull_requests::mix(hue, t.c.foreground, if t.dark { 0.45 } else { 0.3 });
    let font = theme::weight(theme::TEXT_3XS, theme::MEDIUM);
    row()
        .h(16.0)
        .px(3.0)
        .gap(4.0)
        .radius(4.0)
        .fill(hue.alpha_mul(if t.dark { 0.12 } else { 0.08 }))
        .center_y()
        .shrink()
        .max_w(160.0)
        .child(text(field(label, "name").to_string()).font(font).color(fg).truncate().shrink())
        .children(suffix.map(|more| text(more).font(font).color(fg)))
}

/// IssueRow: the state glyph, then the key and title over the author, tracker, scope, server,
/// labels and when it last moved.
fn issue_row(s: &App, t: &T, e: &Value, show_scope: bool, show_tracker: bool, spans: bool) -> El {
    let u = &s.ui.pages.issues;
    let selected = u.selected.as_ref().is_some_and(|sel| same(sel, e));
    let muted = t.c.muted_foreground;
    let mut status = row().gap(6.0).center_y().shrink();
    let assignees = e["assignees"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if !assignees.is_empty() {
        let mut faces = row().gap(2.0).center_y();
        for a in assignees.iter().take(3) {
            faces = faces.child(super::avatars::avatar(&s.ui.pages.avatars, a, 14.0, t).help(field(a, "login").to_string()));
        }
        status = status.child(faces);
    }
    let comments = e["commentCount"].as_u64().unwrap_or(0);
    if comments > 0 {
        status = status.child(row().gap(2.0).center_y().label(plural(comments, "comment")).child(icon(&i::MESSAGE_SQUARE, 12.0).color(muted)).child(text(comments.to_string()).font(theme::TEXT_2XS.features("'tnum' 1")).color(muted)));
    }
    let line1 = row()
        .w_full()
        .h(20.0)
        .gap(6.0)
        .center_y()
        .child(text(field(e, "displayKey").to_string()).font(theme::mono(theme::TEXT_XS).features("'tnum' 1")).color(muted))
        .child(text(field(e, "title").to_string()).font(theme::TEXT_SM).color(t.c.foreground).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(status);
    let meta = theme::TEXT_2XS;
    let mut line2 = row().w_full().h(16.0).gap(6.0).center_y();
    if e["author"].is_object() {
        let login = e["author"]["login"].as_str().unwrap_or("ghost").to_string();
        line2 = line2.child(row().gap(4.0).center_y().shrink().max_w(160.0).child(super::avatars::avatar(&s.ui.pages.avatars, &e["author"], 14.0, t)).child(text(login).font(meta).color(muted).truncate().shrink()));
    }
    if show_tracker {
        let kind = field(e, "tracker");
        line2 = line2.child(el().label(tracker_name(kind)).child(icon(tracker_icon(kind), 12.0).color(muted)));
    }
    if show_scope {
        line2 = line2.child(text(field(e, "scope").to_string()).font(meta).color(muted).truncate().shrink());
    }
    if spans {
        let place = crate::env::label(s, field(e, TAG));
        if !place.is_empty() {
            line2 = line2.child(text(place).font(meta).color(muted).truncate().shrink().max_w(128.0));
        }
    }
    let labels = e["labels"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    for (n, label) in labels.iter().take(3).enumerate() {
        let more = (n == 2 && labels.len() > 3).then(|| format!("+{}", labels.len() - 3));
        line2 = line2.child(label_chip(t, label, more));
    }
    if let Some(at) = ts(e, "updatedAt") {
        line2 = line2.child(spacer()).child(text(super::pull_requests::relative(at, s.now_ms)).font(meta.features("'tnum' 1")).color(muted));
    }
    let pick = e.clone();
    let body = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(field(e, "title").to_string())
        .focusable(true)
        .focus_ring(1.0, -1.0, t.c.ring)
        .radius(radius::MD)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(state_mark(t, &e["state"], 16.0).mt(2.0).self_start())
        .child(col().grow(1.0).shrink().min_w(0.0).child(line1).child(line2))
        .on_press(move |s: &mut App| ui(s).selected = Some(pick.clone()));
    row()
        .key(format!("issue-{}-{}", field(e, TAG), entry_key(e).replace('\0', "/")))
        .w_full()
        .radius(radius::MD)
        .fill(if selected { t.c.accent } else { Color::TRANSPARENT })
        .hover(if selected { t.c.accent } else { t.c.accent.alpha_mul(0.6) })
        .center_y()
        .child(body)
}

// ---- scenes -----------------------------------------------------------------------------

/// Turns issues on for the fixture server, which predates them.
pub(super) fn enable(s: &mut App) {
    if let crate::data::Source::Fixture(state) = &mut s.src {
        let caps = &mut state.config.get_or_insert_with(|| json!({}))["environment"]["capabilities"];
        for name in ["issues", "issueLinkedThreads", "issueTrackerAccounts"] {
            caps[name] = json!(true);
        }
    }
}

/// The page over the recorded answer; `pick` adjusts it before it shows.
pub(super) fn scene(s: &mut App, pick: impl Fn(&mut Ui)) {
    crate::scene_clock(s);
    enable(s);
    s.ui.pages.issues = Ui::default();
    s.route = Route::Issues;
    let targets = targets(s);
    let answer = super::fixture("issues.json").unwrap_or(Value::Null);
    let u = ui(s);
    u.saved = Some(preferences(&u.filters, &u.sent_query));
    for (env, _) in &targets {
        put(&mut u.held, env, fresh(answer.clone()));
    }
    // Recorded as already asked, so poll() leaves the scene's state alone.
    u.asked = targets;
    pick(u);
}

/// The scene with the first listed issue open beside the list.
pub(super) fn scene_detail(s: &mut App, pick: impl Fn(&mut super::issue_detail::Ui)) {
    scene(s, |_| {});
    let u = ui(s);
    let first = groups(&u.held, "", &[], "updated", None, &[]).into_iter().flat_map(|g| g.rows).next();
    u.selected = first.clone();
    u.detail.entry = first;
    u.detail.detail = super::fixture("issue-detail.json");
    pick(&mut u.detail);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, updated: &str) -> Value {
        json!({"projectId": "p1", "tracker": "github", "host": "github.com", "scope": "acme/app", "key": key, "displayKey": format!("#{key}"),
            "title": format!("Issue {key}"), "url": format!("https://github.com/acme/app/issues/{key}"), "updatedAt": updated, "createdAt": updated})
    }

    #[test]
    fn the_input_carries_only_the_narrowed_filters() {
        let f = Filters::default();
        assert_eq!(input(&f, "  "), json!({"state": "open", "involvement": "all", "limit": 50}));
        let f = Filters { status: "closed", who: "assigned", order: "created", host: Some("linear.app".into()), hidden: Vec::new() };
        assert_eq!(input(&f, " crash "), json!({"state": "closed", "involvement": "assigned", "limit": 50, "host": "linear.app", "query": "crash", "sort": "created"}));
    }

    #[test]
    fn hidden_projects_leave_their_environment_or_its_read() {
        let p = |env: &str, id: &str| json!({"id": id, "_environment": env});
        let projects = [p("a", "1"), p("a", "2"), p("b", "3")];
        let envs = ["a".to_string(), "b".to_string(), "c".to_string()];
        let hidden = [("a".to_string(), "1".to_string()), ("b".to_string(), "3".to_string()), ("c".to_string(), "9".to_string())];
        let targets = issue_targets(&envs, &projects, &hidden, &json!({"state": "open"}));
        assert_eq!(targets, [("a".to_string(), json!({"state": "open", "excludeProjectIds": ["1"]})), ("c".to_string(), json!({"state": "open", "excludeProjectIds": ["9"]}))], "b hides every project, so it is not read");
        assert!(every_hidden(&projects, &[("a".into(), "1".into()), ("a".into(), "2".into()), ("b".into(), "3".into())]));
        assert!(!every_hidden(&[], &[]));
    }

    #[test]
    fn load_more_lays_its_page_over_the_held_rows_and_keeps_them_on_failure() {
        let first = json!({"trackers": [], "entries": [entry("1", "2026-11-02T00:00:00Z")], "errors": [], "nextCursors": {"github.com acme/app": "c1", "linear.app ENG": "l1"}});
        let held = fresh(first);
        assert_eq!(cursors_for_host(&held.cursors, "github.com").keys().collect::<Vec<_>>(), ["github.com acme/app"]);
        let asked = cursors_for_host(&held.cursors, "github.com");
        let failed = continue_page(&held, Err("rate limited".into()), &asked);
        assert_eq!((failed.entries.len(), failed.more_failure.as_deref()), (1, Some("rate limited")));
        let mut renamed = entry("1", "2026-11-02T00:00:00Z");
        renamed["title"] = json!("Renamed");
        let next = json!({"entries": [entry("2", "2026-11-03T00:00:00Z"), renamed], "errors": [{"projectId": "p1", "projectTitle": "app", "message": "boom"}], "nextCursors": {}});
        let page = continue_page(&failed, Ok(next), &asked);
        let keys: Vec<&str> = page.entries.iter().map(|e| field(e, "key")).collect();
        assert_eq!(keys, ["2", "1"], "newest first, the repeat replaced in place");
        assert_eq!(field(&page.entries[1], "title"), "Renamed");
        assert_eq!(page.cursors.keys().collect::<Vec<_>>(), ["linear.app ENG"], "only the asked cursor moved");
        assert_eq!((page.errors.len(), page.more_failure.clone()), (1, None));
        let retried = continue_page(&page, Ok(json!({"entries": [], "errors": [], "nextCursors": {}})), &asked);
        assert!(retried.errors.is_empty(), "a retry that works takes the earlier continuation's error away");
    }

    #[test]
    fn groups_follow_their_tracker_dedupe_by_url_and_search_locally_where_the_tracker_cannot() {
        let tracker = |kind: &str, host: &str, search: bool, configured: bool| json!({"tracker": kind, "host": host, "projectCount": 1, "configured": configured, "detail": null, "capabilities": {"search": search}});
        let mut linear = entry("ENG-1", "2026-11-04T00:00:00Z");
        linear["tracker"] = json!("linear");
        linear["host"] = json!("linear.app");
        let answer = json!({"trackers": [tracker("linear", "linear.app", false, true), tracker("github", "github.com", true, true)],
            "entries": [entry("1", "2026-11-01T00:00:00Z"), entry("2", "2026-11-03T00:00:00Z"), linear],
            "errors": [{"projectId": "p9", "projectTitle": "ghost", "message": "gone"}], "nextCursors": {"github.com acme/app": "c"}});
        let held = vec![("a".to_string(), fresh(answer.clone())), ("b".to_string(), fresh(answer))];
        let gs = groups(&held, "", &[], "updated", None, &[]);
        assert_eq!(gs.iter().map(|g| tracker_key(&g.tracker)).collect::<Vec<_>>(), ["github github.com", "linear linear.app"]);
        assert_eq!(gs[0].rows.iter().map(|e| field(e, "key")).collect::<Vec<_>>(), ["2", "1"], "the second environment repeats the same URLs");
        assert_eq!(gs[0].rows[0][TAG], "a");
        assert_eq!(gs[0].more, ["a", "b"]);
        assert_eq!(gs[1].errors.len() + gs[0].errors.len(), 2, "an unplaced error lands in the first tracker met");
        let searched = groups(&held, "zzz", &[], "updated", None, &[]);
        assert_eq!((searched[0].rows.len(), searched[1].rows.len()), (2, 0), "github searched on the host; linear is narrowed here");
        let one = groups(&held, "", &[], "updated", Some("Linear.app"), &[("a".into(), "p1".into())]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].rows[0][TAG], "b", "a's rows of a hidden project are left out");
    }

    #[test]
    fn preferences_round_trip_and_reject_out_of_schema_values() {
        let f = Filters { status: "all", who: "mentioned", order: "created", host: Some("github.com".into()), hidden: vec![("e".into(), "p".into())] };
        let saved = preferences(&f, "bug");
        assert_eq!(restored(&saved), Some((f, "bug".to_string())));
        assert_eq!(preferences(&Filters::default(), ""), json!({"who": "all", "status": "open"}));
        assert_eq!(restored(&json!({"who": "everyone", "status": "open"})), None);
        assert_eq!(restored(&json!({"who": "all", "status": "open", "order": "oldest"})), None);
    }

    #[test]
    fn state_glyphs_tell_completed_from_other_closes() {
        let t = crate::theme::theme(false);
        assert!(std::ptr::eq(state_glyph(&t, &json!({"category": "open", "name": "In Review"})).0, &i::CIRCLE_DOT));
        assert!(std::ptr::eq(state_glyph(&t, &json!({"category": "closed", "name": "Done", "closeReason": "completed"})).0, &i::CIRCLE_CHECK));
        assert!(std::ptr::eq(state_glyph(&t, &json!({"category": "closed", "name": "Closed", "closeReason": "not-planned"})).0, &i::CIRCLE_SLASH));
        assert_eq!(state_glyph(&t, &json!({"category": "open", "name": "In Review"})).2, "In Review");
        let unavailable = json!([{"_tag": "Fail", "error": {"_tag": "IssueUnavailableError", "reason": "unauthenticated"}}]);
        assert_eq!(error_text(&unavailable, "x"), "This tracker has no working credentials.");
        assert_eq!(error_text(&json!({"_tag": "IssueOperationError", "operation": "list", "detail": "boom"}), "x"), "Issue operation list failed: boom");
    }

    #[test]
    fn the_scenes_render_the_list_its_states_and_the_detail() {
        let mut s = App::new();
        let scene = |name: &str| super::super::SCENES.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("FAILED: no scene {name}")).1;
        scene("issues")(&mut s);
        assert!(supported(&s), "the scene turns issues on");
        assert!(!s.ui.pages.issues.held.is_empty(), "FAILED: the fixture answer is held");
        poll(&mut s);
        assert_eq!(s.ui.pages.issues.asked, targets(&s), "the scene's read is not asked again");
        let mut rt = rune::Runtime::new(s, crate::view, (1280., 800.), rune::Env::new(true, 1.));
        rt.frame(1. / 60.);
        let keys: Vec<String> = rt.elements().iter().filter_map(|e| e.key.clone()).collect();
        assert!(keys.iter().any(|k| k == "issues-toolbar") && keys.iter().any(|k| k.starts_with("issues-group-")), "FAILED: the toolbar and groups draw");
        for name in ["issues-empty", "issues-error", "issues-unavailable", "issues-hidden", "issues-filters", "issues-detail", "issues-detail-editing"] {
            rt.update(|s, _| scene(name)(s));
            rt.frame(1. / 60.);
        }
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("issue-panel")), "FAILED: the detail panel draws");
    }
}
