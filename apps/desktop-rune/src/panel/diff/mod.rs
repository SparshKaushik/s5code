//! The Diff surface, ported from web's DiffPanel: a scope picker over the same review and
//! checkpoint RPCs, the header's view toggles, and the diff with an optional file tree.
pub(crate) mod comments;
pub(crate) mod file_menu;
pub(crate) mod file_icons;
pub(crate) mod find;
pub(crate) mod state;
pub(crate) mod view;

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Color, Cursor, El, Icon, ScrollSpec, Span, TextEdit, Tx, col, el, icon, rich, row, text};
use rune_kit::diff::{FileDiff, FileStatus};
use serde_json::{Value, json};

pub use state::DiffMode;
use state::DiffState;

use crate::{
    App, data, icons, kit,
    theme::{self, AlphaMul, T},
};

/// lucide `chevrons-down-up`, which the icon set lacks.
static CHEVRONS_DOWN_UP: Icon = Icon {
    name: "chevrons-down-up",
    view: 24.0,
    body: r#"<path d="m7 20 5-5 5 5M7 4l5 5 5-5" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

const SCOPE_KEY: &str = "panel-diff-scope";
/// Files fetched one by one after a cut patch; past this the size-limit banner stays.
const FILE_FETCH_LIMIT: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// "Changes": the branch against its base.
    Branch,
    /// "Uncommitted": the working tree.
    Unstaged,
    Commit(String),
    /// One turn's checkpoint diff; `None` follows the latest turn.
    Turn(Option<u64>),
    /// One file_change item's recorded patch ("Open diff" in its inspector).
    ToolCall { thread: String, item: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expand {
    /// More of the gap's bottom, above the hunk after it.
    Up,
    /// More of the gap's top, below the hunk before it.
    Down,
    All,
}

/// pierre's `expansionLineCount`.
pub const EXPAND_STEP: u32 = 100;

#[derive(Clone, Debug, PartialEq)]
struct Turn {
    count: u64,
    at: i64,
}

#[derive(Clone, Debug)]
struct Commit {
    sha: String,
    subject: String,
    at: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sub {
    Turns,
    Commits,
}

/// What the view shows besides the files: the refs and subject of the git source.
#[derive(Default)]
struct Source {
    head: Option<String>,
    base: Option<String>,
    subject: Option<String>,
    /// The git source's kind, as `review.getDiffFileContents` takes it.
    kind: Option<String>,
    truncated: bool,
    /// Tracked changes only: the server is still listing untracked files (`preview.incomplete`).
    incomplete: bool,
    /// A file patch fetched to fill an incomplete preview failed (web's `selectedPatchError`).
    failed: bool,
    /// The server listed every file's totals, so they hold even when patches were cut.
    totals: bool,
    /// A tool call that recorded file contents instead of a diff: each label and text.
    content: Vec<(&'static str, String)>,
    /// A patch with no file the parser understood, shown as text with the reason.
    raw: Option<(&'static str, String)>,
}

pub struct Ui {
    pub state: DiffState,
    scope: Scope,
    /// The branch scope's chosen base; `None` is "Automatic".
    base_ref: Option<String>,
    /// Every file of the loaded patch; `state` holds the shown ones.
    files: Vec<FileDiff>,
    source: Source,
    /// The scope whose patch `files` holds.
    shown: Option<Scope>,
    pending: Option<(u64, Scope)>,
    /// The path a header's copy button last copied, and when.
    copied: Option<(String, i64)>,
    error: Option<String>,
    /// What the shown patch was read from, to refetch when it moves.
    seen: u64,
    /// The user folded or opened a file, so reloads keep their choice over the default.
    touched: bool,
    /// Those choices by path, kept while a file is out of the list (hidden, or its patch loading).
    folds: HashMap<String, bool>,
    /// Each thread and scope's fold choices, back when it shows again (`collapsedFileKeysByScopeKey`).
    remembered: HashMap<(String, Scope), HashMap<String, bool>>,
    /// The panel's own wrap and whitespace toggles; until pressed they follow the settings,
    /// which pressing leaves alone (web's DiffPanel seeds local state from them).
    wrap: Option<bool>,
    ignore_ws: Option<bool>,
    menu_open: bool,
    repository_menu: bool,
    repository_path: Option<String>,
    loaded_cwd: Option<String>,
    repository_watch: Option<(String, String)>,
    sub: Option<Sub>,
    commits: Option<Result<(Vec<Commit>, bool), String>>,
    commits_pending: Option<u64>,
    /// Each ref's name, and its remote's name (`Some("")` when the server named none) if remote.
    refs: Vec<(String, Option<String>)>,
    refs_pending: Vec<u64>,
    refs_cwd: String,
    refs_combo: kit::ComboboxState,
    tree_open: bool,
    /// The Changes tree's dragged width; until dragged it takes 40% of the panel.
    pub(super) tree_w: Option<f32>,
    folded_dirs: HashSet<String>,
    /// Per-file patches requested when the whole patch passed the server's size limit.
    file_pending: Vec<(u64, Scope, FileStat)>,
    /// Files whose own patch failed, until retried (`fileStates`' error).
    failed_files: Vec<FileStat>,
    /// The server's line counts by path, which hold even for a file it cut short.
    counts: HashMap<String, (usize, usize)>,
    /// Files the server still cut short on their own.
    partial: HashSet<String>,
    /// A file to open and scroll to once the chosen scope's patch shows (a changed-files row).
    pub reveal: Option<String>,
    file_menu: file_menu::State,
    /// Each file's new contents by path, loaded to expand its gaps.
    contents: HashMap<String, Rc<[String]>>,
    /// Each file's gaps' shown lines, top and bottom, by path.
    expanded: HashMap<String, HashMap<u32, (u32, u32)>>,
    /// Contents requested, and the expansion to apply once they arrive.
    contents_pending: Vec<(u64, Scope, String, usize, Expand)>,
    comment: Option<comments::Draft>,
    comment_edit: TextEdit,
    /// Where comments sent from here sit, by context id (a record only has review indexes).
    anchors: HashMap<String, (String, state::LineRef)>,
    find: Option<find::Find>,
    find_edit: TextEdit,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            state: DiffState::new(vec![]),
            scope: Scope::Branch,
            base_ref: None,
            files: vec![],
            source: Source::default(),
            shown: None,
            pending: None,
            copied: None,
            error: None,
            seen: 0,
            touched: false,
            folds: HashMap::new(),
            remembered: HashMap::new(),
            wrap: None,
            ignore_ws: None,
            menu_open: false,
            repository_menu: false,
            repository_path: None,
            loaded_cwd: None,
            repository_watch: None,
            sub: None,
            commits: None,
            commits_pending: None,
            refs: vec![],
            refs_pending: vec![],
            refs_cwd: String::new(),
            refs_combo: Default::default(),
            tree_open: false,
            tree_w: None,
            folded_dirs: HashSet::new(),
            file_pending: vec![],
            failed_files: vec![],
            counts: HashMap::new(),
            partial: HashSet::new(),
            reveal: None,
            file_menu: Default::default(),
            contents: HashMap::new(),
            expanded: HashMap::new(),
            contents_pending: vec![],
            comment: None,
            comment_edit: TextEdit::new(""),
            anchors: HashMap::new(),
            find: None,
            find_edit: TextEdit::new(""),
        }
    }
}

fn setting(app: &App, key: &str, default: bool) -> bool {
    app.client_settings.values.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn wrap_on(app: &App) -> bool {
    app.ui.panel.diff.wrap.unwrap_or_else(|| setting(app, "wordWrap", true))
}

fn ignore_ws(app: &App) -> bool {
    app.ui.panel.diff.ignore_ws.unwrap_or_else(|| setting(app, "diffIgnoreWhitespace", true))
}

fn save_setting(app: &mut App, key: &str, value: Value) {
    app.client_settings.values.insert(key.into(), value);
    app.client_settings.save();
}

pub(crate) const HIDE_TESTS_KEY: &str = "diffHideTestFiles";

pub(crate) fn hide_test_files(app: &App) -> bool {
    setting(app, HIDE_TESTS_KEY, false)
}

pub(crate) fn set_hide_test_files(app: &mut App, hide: bool) {
    save_setting(app, HIDE_TESTS_KEY, json!(hide));
    apply(app);
    crate::pages::pr_code::refresh_test_filter(app);
}

/// A new thread starts on "Changes"; the view preferences stay.
pub fn reset(app: &mut App, previous: &str) {
    let mut old = std::mem::take(&mut app.ui.panel.diff);
    remember(&mut old, previous);
    if let Some((environment, cwd)) = old.repository_watch.take()
        && let Some(net) = crate::env::net_of(app, &environment)
    {
        net.unwatch_vcs(&cwd);
    }
    let ui = &mut app.ui.panel.diff;
    ui.tree_open = old.tree_open;
    ui.remembered = old.remembered;
}

/// Keeps the shown scope's fold choices for when it shows again.
fn remember(ui: &mut Ui, thread: &str) {
    let Some(shown) = ui.shown.clone() else { return };
    capture(&mut ui.folds, &ui.state, ui.touched);
    if !ui.folds.is_empty() {
        ui.remembered.insert((thread.to_owned(), shown), std::mem::take(&mut ui.folds));
    }
}

/// Starts `scope` from its remembered fold choices, or the default.
fn recall(ui: &mut Ui, thread: &str, scope: &Scope) {
    ui.touched = false;
    ui.folds = ui.remembered.get(&(thread.to_owned(), scope.clone())).cloned().unwrap_or_default();
}

/// The git card's "Changes" row (`openChangesFromThreadPanel` selects the branch scope).
/// The panel loads it when it activates.
pub fn open_changes(app: &mut App) {
    app.ui.panel.diff.repository_path = None;
    choose(app, Scope::Branch);
}

pub(super) fn open_repository(app: &mut App, path: String) {
    app.ui.panel.diff.repository_path = Some(path);
    choose(app, Scope::Branch);
}

/// A turn stays chosen when newer turns land, as web pins the run it opened.
pub fn open_turn(app: &mut App, count: u64) {
    choose(app, Scope::Turn(Some(count)));
}

/// A file_change item's "Open diff". The panel loads it when it activates.
pub fn open_tool_call(app: &mut App, thread: String, item: String) {
    choose(app, Scope::ToolCall { thread, item });
}

/// "Latest turn" pins the newest turn now; with none yet it follows the first to land.
fn latest_turn(app: &App) -> Scope {
    Scope::Turn(turns(app).first().map(|t| t.count))
}

fn choose(app: &mut App, scope: Scope) {
    let thread = app.ui.panel.thread.clone();
    let ui = &mut app.ui.panel.diff;
    ui.menu_open = false;
    ui.sub = None;
    if ui.scope != scope {
        remember(ui, &thread);
        recall(ui, &thread, &scope);
        ui.scope = scope;
    }
}

fn select(app: &mut App, scope: Scope) {
    choose(app, scope);
    load(app);
}

fn thread_folder_is_repo(app: &App) -> Option<bool> {
    if crate::workspaces::repositories::project_is_worktree(app) == Some(false) {
        return Some(false);
    }
    let (_, cwd) = super::diff_context(app)?;
    app.state().vcs.get(&cwd).and_then(|v| v["local"]["isRepo"].as_bool())
}

fn git_scope(scope: &Scope) -> bool {
    matches!(scope, Scope::Branch | Scope::Unstaged | Scope::Commit(_))
}

fn selected_repository(app: &App) -> Option<crate::workspaces::repositories::Repository> {
    if !git_scope(&app.ui.panel.diff.scope) {
        return None;
    }
    let requested = app.ui.panel.diff.repository_path.as_deref();
    let plain = thread_folder_is_repo(app) == Some(false);
    if requested.is_none() && !plain {
        return None;
    }
    let targets = crate::workspaces::repositories::diff_targets(app);
    targets.iter().find(|repo| Some(repo.path.as_str()) == requested).cloned()
        .or_else(|| plain.then(|| targets.into_iter().next()).flatten())
}

pub(super) fn repository_cwd(app: &App) -> Option<String> {
    selected_repository(app).map(|repo| repo.cwd)
}

pub(super) fn is_repo(app: &App) -> Option<bool> {
    if selected_repository(app).is_some() || (!git_scope(&app.ui.panel.diff.scope)
        && !crate::workspaces::repositories::diff_targets(app).is_empty())
    {
        return Some(true);
    }
    thread_folder_is_repo(app)
}

fn repository_file(app: &App, file: &str) -> Option<String> {
    let cwd = repository_cwd(app)?;
    let root = app.state().vcs.get(&cwd).and_then(|v| v["local"]["workingTree"]["rootPath"].as_str()).unwrap_or(&cwd);
    let relative = file_menu::resolve_diff_path(file, Some(root), None)?;
    Some(format!("{}/{relative}", root.trim_end_matches(['/', '\\'])))
}

fn context(app: &App) -> Option<(String, String)> {
    let (thread, cwd) = super::diff_context(app)?;
    Some((thread, repository_cwd(app).unwrap_or(cwd)))
}

fn release_repository_watch(app: &mut App) {
    if let Some((environment, cwd)) = app.ui.panel.diff.repository_watch.take()
        && let Some(net) = crate::env::net_of(app, &environment)
    {
        net.unwatch_vcs(&cwd);
    }
}

fn sync_repository_watch(app: &mut App) {
    let desired = if visible(app) { repository_cwd(app).map(|cwd| (app.ui.env.active.clone(), cwd)) } else { None };
    if app.ui.panel.diff.repository_watch == desired {
        return;
    }
    release_repository_watch(app);
    if let Some((environment, cwd)) = &desired
        && let Some(net) = crate::env::net_of(app, environment)
    {
        // Status watches the thread's root independently and may already own this path.
        if !net.state().vcs.contains_key(cwd) {
            net.watch_vcs(cwd);
            app.ui.panel.diff.repository_watch = desired;
        }
    }
}

/// The thread's turns with a checkpoint, newest first, one per turn count.
fn turns(app: &App) -> Vec<Turn> {
    let rows = super::diff_context(app)
        .and_then(|(id, _)| app.state().thread_views.get(&id))
        .and_then(|v| v.projection["checkpoints"].as_array().cloned())
        .unwrap_or_default();
    turn_list(&rows)
}

fn turn_list(rows: &[Value]) -> Vec<Turn> {
    let mut by_count: HashMap<u64, i64> = HashMap::new();
    for r in rows {
        let Some(count) = r["checkpointTurnCount"].as_u64().or(r["appRunOrdinal"].as_u64()) else { continue };
        let at = data::iso_ms(data::s(r, "capturedAt")).unwrap_or(0);
        let entry = by_count.entry(count).or_insert(at);
        *entry = (*entry).max(at);
    }
    let mut list: Vec<Turn> = by_count.into_iter().map(|(count, at)| Turn { count, at }).collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then(b.at.cmp(&a.at)));
    list
}

fn turn_of(scope: &Scope, turns: &[Turn]) -> Option<u64> {
    match scope {
        Scope::Turn(Some(n)) if turns.iter().any(|t| t.count == *n) => Some(*n),
        Scope::Turn(_) => turns.first().map(|t| t.count),
        _ => None,
    }
}

/// `review.getDiffPreview` for a git scope, as DiffPanel builds it, with the patch inline.
fn preview_request(cwd: &str, scope: &Scope, base_ref: Option<&str>, ignore_ws: bool) -> Value {
    let mut req = json!({ "cwd": cwd, "ignoreWhitespace": ignore_ws });
    if let Some(base) = base_ref.filter(|_| matches!(scope, Scope::Branch | Scope::Commit(_))) {
        req["baseRef"] = json!(base);
    }
    match scope {
        Scope::Commit(sha) => req["commitSha"] = json!(sha),
        Scope::Unstaged => req["sourceKind"] = json!("working-tree"),
        _ => req["sourceKind"] = json!("branch-range"),
    }
    req
}

fn source_kind(scope: &Scope) -> &'static str {
    match scope {
        Scope::Unstaged => "working-tree",
        Scope::Commit(_) => "commit",
        _ => "branch-range",
    }
}

/// What a scope's patch depends on: the working tree for git scopes, the turn for turn scopes.
fn signature(app: &App, scope: &Scope) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    scope.hash(&mut h);
    ignore_ws(app).hash(&mut h);
    app.ui.panel.diff.base_ref.hash(&mut h);
    match scope {
        Scope::Turn(_) => turn_of(scope, &turns(app)).hash(&mut h),
        Scope::ToolCall { .. } => {}
        _ => {
            if let Some((_, cwd)) = context(app) {
                cwd.hash(&mut h);
                let local = app.state().vcs.get(&cwd).and_then(|v| v["local"].as_object().cloned()).unwrap_or_default();
                for (k, v) in local.iter().filter(|(k, _)| !k.ends_with("At")) {
                    (k, v.to_string()).hash(&mut h);
                }
            }
        }
    }
    h.finish()
}

pub fn load(app: &mut App) {
    sync_settings(app);
    let Some((thread, cwd)) = context(app) else { return };
    let scope = app.ui.panel.diff.scope.clone();
    sync_repository_watch(app);
    let previous = app.ui.panel.diff.loaded_cwd.as_deref();
    if previous.is_some_and(|path| path != cwd) {
        let ui = &mut app.ui.panel.diff;
        ui.shown = None;
        ui.pending = None;
        ui.error = None;
        ui.source = Source::default();
        ui.files.clear();
        ui.counts.clear();
        ui.base_ref = None;
        ui.refs_combo.open = false;
        ui.commits = None;
        ui.commits_pending = None;
        ui.contents_pending.clear();
        ui.folds.clear();
        ui.touched = false;
        ui.folded_dirs.clear();
        file_menu::dismiss(&mut ui.file_menu);
        apply(app);
    }
    app.ui.panel.diff.loaded_cwd = Some(cwd.clone());
    let ignore_ws = ignore_ws(app);
    let request = match &scope {
        Scope::Turn(_) => turn_of(&scope, &turns(app)).map(|n| {
            ("orchestration.getTurnDiff", json!({ "threadId": thread, "fromTurnCount": n.saturating_sub(1), "toTurnCount": n, "ignoreWhitespace": ignore_ws }))
        }),
        Scope::ToolCall { thread, item } => Some(("orchestration.getTurnItem", json!({ "threadId": thread, "itemId": item }))),
        _ => Some(("review.getDiffPreview", preview_request(&cwd, &scope, app.ui.panel.diff.base_ref.as_deref(), ignore_ws))),
    };
    app.ui.panel.diff.seen = signature(app, &scope);
    app.ui.panel.diff.file_pending.clear();
    app.ui.panel.diff.failed_files.clear();
    if matches!(scope, Scope::Branch) && app.ui.panel.diff.refs_cwd != cwd {
        load_refs(app, &cwd);
    }
    let Some((method, payload)) = request else {
        let ui = &mut app.ui.panel.diff;
        ui.pending = None;
        ui.shown = Some(scope);
        ui.files.clear();
        ui.source = Source::default();
        apply(app);
        return;
    };
    let id = app.src.net().map(|net| {
        net.watch_vcs(&cwd);
        net.request(method, payload)
    });
    let ui = &mut app.ui.panel.diff;
    match id {
        Some(id) => ui.pending = Some((id, scope)),
        // Scenes have no connection; their fixture fills the files.
        None => ui.shown = Some(scope),
    }
}

fn load_refs(app: &mut App, cwd: &str) {
    let ui_cwd = cwd.to_string();
    let ids: Vec<u64> = app
        .src
        .net()
        .map(|net| {
            ["local", "remote"]
                .iter()
                .map(|kind| net.request("vcs.listRefs", json!({ "cwd": cwd, "includeMatchingRemoteRefs": true, "refKind": kind, "limit": 100 })))
                .collect()
        })
        .unwrap_or_default();
    let ui = &mut app.ui.panel.diff;
    ui.refs.clear();
    ui.refs_pending = ids;
    ui.refs_cwd = ui_cwd;
}

fn load_commits(app: &mut App) {
    let Some((_, cwd)) = context(app) else { return };
    let mut req = json!({ "cwd": cwd });
    if let Some(base) = &app.ui.panel.diff.base_ref {
        req["baseRef"] = json!(base);
    }
    app.ui.panel.diff.commits_pending = app.src.net().map(|net| net.request("review.getBranchCommits", req));
}

/// Puts the loaded files into the view, dropping tests when they are hidden.
fn apply(app: &mut App) {
    let default_collapsed = setting(app, "diffFilesCollapsed", true);
    let hide_tests = hide_test_files(app);
    let ui = &mut app.ui.panel.diff;
    let files: Vec<FileDiff> = ui.files.iter().filter(|f| !hide_tests || !is_test_file(f.path())).cloned().collect();
    let collapsed = collapsed_for(&mut ui.folds, &ui.state, ui.touched, &files, default_collapsed);
    ui.state.set_files(files, &collapsed);
    sync_extras(app);
}

/// Hands the view the loaded contents and expansions of its files.
fn sync_extras(app: &mut App) {
    let ui = &mut app.ui.panel.diff;
    ui.state.expandable = matches!(ui.shown, Some(Scope::Branch | Scope::Unstaged | Scope::Commit(_)));
    if ui.contents.is_empty() && (0..ui.state.files().len()).all(|f| !ui.state.loaded(f)) {
        return;
    }
    let paths: Vec<String> = ui.state.files().iter().map(|f| f.path().to_owned()).collect();
    let contents = paths.iter().map(|p| ui.contents.get(p).cloned()).collect();
    let expanded = paths.iter().map(|p| ui.expanded.get(p).cloned().unwrap_or_default()).collect();
    ui.state.set_extras(contents, expanded);
}

/// A separator's expand buttons: loads the file the first time, then shows more of the gap.
pub fn expand(app: &mut App, f: usize, h: usize, how: Expand) {
    let ui = &app.ui.panel.diff;
    let Some(file) = ui.state.files().get(f) else { return };
    if ui.contents.contains_key(file.path()) {
        grow(&mut app.ui.panel.diff, f, h, how);
        sync_extras(app);
        return;
    }
    let Some((_, cwd)) = context(app) else { return };
    let Some(scope) = ui.shown.clone() else { return };
    let change = match file.status {
        FileStatus::Added => "new",
        FileStatus::Deleted => "deleted",
        FileStatus::Renamed | FileStatus::Copied if file.hunks.is_empty() => "rename-pure",
        FileStatus::Renamed | FileStatus::Copied => "rename-changed",
        FileStatus::Modified => "change",
    };
    let path = file.path().to_owned();
    let req = json!({
        "cwd": cwd,
        "sourceKind": ui.source.kind.clone().unwrap_or_else(|| source_kind(&scope).to_owned()),
        "changeType": change,
        "baseRef": ui.source.base,
        "headRef": ui.source.head,
        "oldPath": file.old_path.clone().unwrap_or_else(|| path.clone()),
        "newPath": path,
    });
    let Some(id) = app.src.net().map(|net| net.request("review.getDiffFileContents", req)) else { return };
    app.ui.panel.diff.contents_pending.push((id, scope, path, h, how));
}

fn grow(ui: &mut Ui, f: usize, h: usize, how: Expand) {
    let Some(path) = ui.state.files().get(f).map(|f| f.path().to_owned()) else { return };
    let n = ui.state.gap_len(f, h);
    let (top, bottom) = ui.state.gap_shown(f, h);
    let shown = match how {
        Expand::All => (n, 0),
        Expand::Down => (top + EXPAND_STEP, bottom),
        Expand::Up => (top, bottom + EXPAND_STEP),
    };
    ui.expanded.entry(path).or_default().insert(h as u32, shown);
}

/// The review section comments belong to, as web names it.
fn section(app: &App) -> (String, String) {
    let ui = &app.ui.panel.diff;
    match &ui.scope {
        Scope::Branch => ("branch".into(), "Changes".into()),
        Scope::Unstaged => ("unstaged".into(), "Uncommitted".into()),
        Scope::Commit(sha) => (format!("commit:{sha}"), ui.source.subject.clone().unwrap_or_else(|| format!("Commit {}", short(sha)))),
        Scope::Turn(_) => {
            let n = turn_of(&ui.scope, &turns(app)).unwrap_or(0);
            (format!("turn:{n}"), format!("Turn {n}"))
        }
        Scope::ToolCall { thread, item } => (format!("tool-call:{thread}:{item}"), "Tool call".into()),
    }
}

fn collapsed_for(folds: &mut HashMap<String, bool>, shown: &DiffState, touched: bool, files: &[FileDiff], default: bool) -> Vec<String> {
    capture(folds, shown, touched);
    files.iter().map(|f| f.path()).filter(|p| folds.get(*p).copied().unwrap_or(default)).map(str::to_string).collect()
}

/// Records the shown files' folds once the user has changed any.
fn capture(folds: &mut HashMap<String, bool>, shown: &DiffState, touched: bool) {
    if touched {
        let collapsed = shown.collapsed_paths();
        for f in shown.files() {
            folds.insert(f.path().to_string(), collapsed.iter().any(|p| p == f.path()));
        }
    }
}

fn take(app: &mut App, id: u64) -> Option<Result<Value, Value>> {
    app.src.net().and_then(|n| n.take_reply(id))
}

fn message(e: &Value) -> String {
    e["message"].as_str().map(str::to_string).unwrap_or_else(|| e.to_string())
}

/// Opens and scrolls to the file `reveal` names once its scope's patch is shown.
pub fn reveal(app: &mut App, tx: &mut rune::Tx) -> bool {
    let ui = &mut app.ui.panel.diff;
    if ui.reveal.is_none() || ui.pending.is_some() || ui.shown.as_ref() != Some(&ui.scope) {
        return false;
    }
    let path = ui.reveal.take().unwrap_or_default();
    let Some(i) = ui.state.files().iter().position(|f| f.path() == path) else { return false };
    ui.touched = true;
    ui.state.set_collapsed(i, false);
    ui.state.scroll_to_file(i, tx);
    true
}

fn visible(app: &App) -> bool {
    app.ui.shell.panel_open && app.ui.panel.active == Some(super::Surface::Diff)
}

pub fn poll(app: &mut App) -> bool {
    sync_repository_watch(app);
    let mut changed = file_menu::poll(app);
    if visible(app) && git_scope(&app.ui.panel.diff.scope)
        && app.ui.panel.diff.loaded_cwd.is_some()
        && context(app).map(|(_, cwd)| cwd) != app.ui.panel.diff.loaded_cwd
    {
        load(app);
        changed = true;
    }
    if let Some(id) = app.ui.panel.diff.commits_pending
        && let Some(reply) = take(app, id)
    {
        let ui = &mut app.ui.panel.diff;
        ui.commits_pending = None;
        ui.commits = Some(reply.map(|v| (commit_list(&v), v["truncated"].as_bool().unwrap_or(false))).map_err(|e| message(&e)));
        changed = true;
    }
    for id in app.ui.panel.diff.refs_pending.clone() {
        if let Some(reply) = take(app, id) {
            let ui = &mut app.ui.panel.diff;
            ui.refs_pending.retain(|v| *v != id);
            if let Ok(v) = reply {
                for r in v["refs"].as_array().into_iter().flatten() {
                    let name = data::s(r, "name").to_string();
                    if !name.is_empty() && !ui.refs.iter().any(|(n, _)| *n == name) {
                        let remote = r["isRemote"].as_bool().unwrap_or(false).then(|| data::s(r, "remoteName").to_string());
                        ui.refs.push((name, remote));
                    }
                }
            }
            changed = true;
        }
    }
    if let Some((id, scope)) = app.ui.panel.diff.pending.clone()
        && let Some(reply) = take(app, id)
    {
        let thread = app.ui.panel.thread.clone();
        let ui = &mut app.ui.panel.diff;
        ui.pending = None;
        if scope != ui.scope {
            return true;
        }
        if ui.shown.as_ref() != Some(&scope) {
            recall(ui, &thread, &scope);
        }
        ui.shown = Some(scope.clone());
        let mut missing = vec![];
        ui.counts.clear();
        ui.partial.clear();
        ui.contents.clear();
        ui.expanded.clear();
        ui.contents_pending.clear();
        match reply {
            Ok(v) => {
                ui.error = None;
                let (patch, mut source, meta) = match scope {
                    Scope::Turn(_) => (v["diff"].as_str().unwrap_or("").to_string(), Source::default(), vec![]),
                    Scope::ToolCall { .. } => {
                        let (patch, truncated) = tool_patch(&v["item"]);
                        let (content, cut) = tool_content(&v["item"]);
                        (patch, Source { truncated: truncated || cut, content, ..Source::default() }, vec![])
                    }
                    _ => {
                        let src = git_source(&v, &scope);
                        let opt = |k: &str| src[k].as_str().filter(|v| !v.is_empty()).map(str::to_string);
                        let source = Source {
                            head: opt("headRef"),
                            base: opt("baseRef"),
                            subject: opt("commitSubject"),
                            kind: opt("kind"),
                            truncated: src["truncated"].as_bool().unwrap_or(false),
                            incomplete: v["incomplete"].as_bool().unwrap_or(false),
                            totals: src["files"].is_array(),
                            ..Source::default()
                        };
                        (src["diff"].as_str().unwrap_or("").to_string(), source, file_stats(&src))
                    }
                };
                let mut files = rune_kit::diff::parse(&patch);
                if files.is_empty() && !patch.trim().is_empty() {
                    source.raw = Some(("Unsupported diff format. Showing raw patch.", patch.clone()));
                }
                if (source.truncated || source.incomplete) && !meta.is_empty() {
                    missing = incomplete(&files, &meta);
                    files.retain(|f| !missing.iter().any(|m| m.path == f.path()));
                    source.truncated = missing.len() > FILE_FETCH_LIMIT;
                    missing.truncate(FILE_FETCH_LIMIT);
                }
                ui.counts = meta.into_iter().map(|m| (m.path, (m.additions, m.deletions))).collect();
                files.sort_by(|a, b| a.path().cmp(b.path()));
                ui.files = files;
                ui.source = source;
            }
            Err(e) => {
                ui.error = Some(message(&e));
                ui.files.clear();
                ui.source = Source::default();
            }
        }
        apply(app);
        fetch_files(app, &scope, missing);
        return true;
    }
    for (id, scope, stat) in app.ui.panel.diff.file_pending.clone() {
        let Some(reply) = take(app, id) else { continue };
        let ui = &mut app.ui.panel.diff;
        ui.file_pending.retain(|(v, ..)| *v != id);
        changed = true;
        if scope != ui.scope {
            continue;
        }
        file_answered(ui, &scope, stat, reply);
        apply(app);
    }
    for (id, scope, path, h, how) in app.ui.panel.diff.contents_pending.clone() {
        let Some(reply) = take(app, id) else { continue };
        let ui = &mut app.ui.panel.diff;
        ui.contents_pending.retain(|p| p.0 != id);
        changed = true;
        if ui.shown.as_ref() != Some(&scope) {
            continue;
        }
        match reply {
            Ok(v) => {
                let lines: Rc<[String]> = v["newContents"].as_str().unwrap_or("").lines().map(str::to_owned).collect();
                ui.contents.insert(path.clone(), lines);
                sync_extras(app);
                let ui = &mut app.ui.panel.diff;
                if let Some(f) = ui.state.files().iter().position(|f| f.path() == path) {
                    grow(ui, f, h, how);
                }
                sync_extras(app);
            }
            Err(e) => crate::shell::palette::toast_error(app, "Could not expand the diff", Some(&message(&e))),
        }
    }
    changed |= comments::sync(app) | find::refresh(app, view::Host::Panel);
    if visible(app) && app.ui.panel.diff.pending.is_none() && app.ui.panel.diff.shown.is_some() {
        let scope = app.ui.panel.diff.scope.clone();
        if signature(app, &scope) != app.ui.panel.diff.seen {
            load(app);
            changed = true;
        }
    }
    changed
}

/// web's `toolCallDiff` content: with no recorded diff, the file's recorded contents before and
/// after (an add or delete with an empty diff reads as empty content), and whether any was cut.
fn tool_content(item: &Value) -> (Vec<(&'static str, String)>, bool) {
    const CUT: &str = "\n… output truncated for transport";
    let diff = item["diffStr"].as_str();
    if diff.is_some_and(|d| !d.strip_suffix(CUT).unwrap_or(d).trim().is_empty()) {
        return (vec![], false);
    }
    let op = data::s(&item["changes"][0], "operation");
    let empty = diff.map(|d| d.strip_suffix(CUT).unwrap_or(d)).filter(|d| d.is_empty()).map(|_| "");
    let before = item["oldStr"].as_str().or(if op == "delete" { empty } else { None });
    let after = item["newStr"].as_str().or(if op == "add" { empty } else { None });
    let mut cut = false;
    let mut out = vec![];
    for (label, text) in [("Recorded content before", before), ("Recorded content after", after)] {
        if let Some(text) = text {
            cut |= text.ends_with(CUT);
            out.push((label, text.strip_suffix(CUT).unwrap_or(text).to_string()));
        }
    }
    (out, cut)
}

/// web's `toolCallDiff`: a file_change item's recorded patch made whole, and whether the server
/// cut it short. Codex can record a file's added or deleted contents, or bare hunks.
fn tool_patch(item: &Value) -> (String, bool) {
    const CUT: &str = "\n… output truncated for transport";
    let recorded = data::s(item, "diffStr");
    let truncated = recorded.ends_with(CUT);
    let patch = recorded.strip_suffix(CUT).unwrap_or(recorded);
    if patch.is_empty() {
        return (String::new(), truncated);
    }
    let change = &item["changes"][0];
    let op = data::s(change, "operation");
    let raw_op = op == "add" || op == "delete";
    if patch.starts_with("diff --git ") || patch.starts_with("--- ") {
        if !raw_op {
            return (patch.to_owned(), truncated);
        }
        let files = rune_kit::diff::parse(patch);
        let whole = !files.is_empty()
            && files.iter().all(|file| {
                let path = file.path().replace('\\', "/");
                !file.hunks.is_empty()
                    && item["changes"].as_array().into_iter().flatten().any(|rec| {
                        let recorded = data::s(rec, "path").replace('\\', "/");
                        let kinds = match data::s(rec, "operation") {
                            "add" => file.deletions() == 0,
                            "delete" => file.additions() == 0,
                            _ => true,
                        };
                        kinds && (recorded == path || recorded.ends_with(&format!("/{path}")))
                    })
            });
        if whole {
            return (patch.to_owned(), truncated);
        }
    }
    let mut body = patch.to_owned();
    if raw_op || !patch.trim_start().starts_with("@@ ") {
        if !raw_op {
            return (patch.to_owned(), truncated);
        }
        let final_newline = patch.ends_with('\n');
        let mut lines: Vec<&str> = patch.split('\n').collect();
        if final_newline {
            lines.pop();
        }
        let added = op == "add";
        let range = format!("1,{}", lines.len());
        let mark = if added { '+' } else { '-' };
        let (old, new) = if added { ("0,0", range.as_str()) } else { (range.as_str(), "0,0") };
        let marked: Vec<String> = lines.iter().map(|l| format!("{mark}{l}")).collect();
        let eof = if final_newline { "" } else { "\\ No newline at end of file\n" };
        body = format!("@@ -{old} +{new} @@\n{}\n{eof}", marked.join("\n"));
    }
    let name = data::s(item, "fileName");
    let quote = |p: String| serde_json::to_string(&p).unwrap_or(p);
    let old = quote(format!("a/{}", change["oldPath"].as_str().unwrap_or(name)));
    let new = quote(format!("b/{}", change["path"].as_str().unwrap_or(name)));
    let before = if op == "add" { "/dev/null" } else { old.as_str() };
    let after = if op == "delete" { "/dev/null" } else { new.as_str() };
    (format!("diff --git {old} {new}\n--- {before}\n+++ {after}\n{}", body.trim_start()), truncated)
}

fn commit_list(v: &Value) -> Vec<Commit> {
    v["commits"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| Commit { sha: data::s(c, "sha").to_string(), subject: data::s(c, "subject").to_string(), at: data::iso_ms(data::s(c, "committedAt")).unwrap_or(0) })
        .collect()
}

/// The source a git scope reads, as web picks it by kind.
fn git_source(v: &Value, scope: &Scope) -> Value {
    let kind = source_kind(scope);
    v["sources"].as_array().and_then(|s| s.iter().find(|s| s["kind"] == kind)).cloned().unwrap_or(Value::Null)
}

#[derive(Clone, Debug, PartialEq)]
struct FileStat {
    path: String,
    previous: Option<String>,
    additions: usize,
    deletions: usize,
}

fn file_stats(src: &Value) -> Vec<FileStat> {
    src["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| FileStat {
            path: data::s(f, "path").to_string(),
            previous: f["previousPath"].as_str().map(str::to_string),
            additions: f["additions"].as_u64().unwrap_or(0) as usize,
            deletions: f["deletions"].as_u64().unwrap_or(0) as usize,
        })
        .filter(|f| !f.path.is_empty())
        .collect()
}

/// The files a cut patch lacks or holds only part of, by the server's counts.
fn incomplete(files: &[FileDiff], meta: &[FileStat]) -> Vec<FileStat> {
    meta.iter()
        .filter(|m| !files.iter().any(|f| f.path() == m.path && f.additions() == m.additions && f.deletions() == m.deletions))
        .cloned()
        .collect()
}

/// One file's own patch: in among the others, or kept aside with its retry.
fn file_answered(ui: &mut Ui, scope: &Scope, stat: FileStat, reply: Result<Value, Value>) {
    match reply {
        Ok(v) => {
            let src = git_source(&v, scope);
            for file in rune_kit::diff::parse(src["diff"].as_str().unwrap_or("")) {
                if src["truncated"].as_bool().unwrap_or(false) {
                    ui.partial.insert(file.path().to_string());
                }
                ui.files.retain(|f| f.path() != file.path());
                ui.files.push(file);
            }
            ui.files.sort_by(|a, b| a.path().cmp(b.path()));
            ui.failed_files.retain(|f| f.path != stat.path);
            ui.source.failed = !ui.failed_files.is_empty();
        }
        Err(_) => {
            ui.source.truncated = true;
            ui.source.failed = true;
            if !ui.failed_files.iter().any(|f| f.path == stat.path) {
                ui.failed_files.push(stat);
            }
        }
    }
}

/// DiffFileStatus' "Retry loading diff": asks for that file's patch again.
fn retry_file(app: &mut App, path: &str) {
    let ui = &mut app.ui.panel.diff;
    let Some(n) = ui.failed_files.iter().position(|f| f.path == path) else { return };
    let stat = ui.failed_files.remove(n);
    let scope = ui.scope.clone();
    fetch_files(app, &scope, vec![stat]);
}

/// Asks for each file's own patch, as web's lazy per-file loads do (`input.file`).
fn fetch_files(app: &mut App, scope: &Scope, files: Vec<FileStat>) {
    let Some((_, cwd)) = context(app) else { return };
    let ignore_ws = ignore_ws(app);
    let base = app.ui.panel.diff.base_ref.clone();
    let mut ids = vec![];
    if let Some(net) = app.src.net() {
        for f in files {
            let mut req = preview_request(&cwd, scope, base.as_deref(), ignore_ws);
            req["file"] = json!({ "path": f.path, "previousPath": f.previous, "sourceKind": source_kind(scope) });
            ids.push((net.request("review.getDiffPreview", req), scope.clone(), f));
        }
    }
    app.ui.panel.diff.file_pending.extend(ids);
}

/// `isTestFile` from `changedFileKind.ts`: tests and their mocks, never generated files.
pub fn is_test_file(path: &str) -> bool {
    const LOCKFILES: &[&str] = &[
        "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "bun.lockb", "bun.lock", "Cargo.lock", "Gemfile.lock",
        "poetry.lock", "composer.lock", "go.sum", "Pipfile.lock", "uv.lock", "flake.lock", "mix.lock", "pubspec.lock",
        "Podfile.lock", "packages.lock.json", "gradle.lockfile",
    ];
    const GENERATED_DIRS: &[&str] = &["node_modules", "dist", "build", "generated", "__generated__", "vendor", ".next", "out", "target"];
    const MOCK_DIRS: &[&str] = &["__mocks__", "__fixtures__", "__snapshots__", "fixtures", "mocks", "stubs", "fakes", "testdata", "test-data", "test_data"];
    const TEST_DIRS: &[&str] = &["__tests__", "__test__", "cypress", "e2e", "evals", "spec", "specs", "test", "tests"];
    let parts: Vec<&str> = path.split('/').collect();
    let (name, dirs) = parts.split_last().map(|(n, d)| (*n, d)).unwrap_or((path, &[]));
    let lower = name.to_ascii_lowercase();
    if LOCKFILES.contains(&name) || lower.contains(".generated.") || lower.contains(".gen.") || lower.ends_with(".min.js") || dirs.iter().any(|d| GENERATED_DIRS.contains(d)) {
        return false;
    }
    let stem_tags = |tags: &[&str], sep: char| {
        let mut pieces = lower.split('.');
        let first = pieces.next().unwrap_or("");
        let rest: Vec<&str> = pieces.collect();
        // A tag before the extension (`a.test.ts`), or after `_` in the stem (`a_test.go`).
        (rest.len() >= 2 && tags.contains(&rest[rest.len() - 2]))
            || (sep == '_' && rest.len() == 1 && first.rsplit_once('_').is_some_and(|(_, t)| tags.contains(&t)))
    };
    let mock_name = ["mock", "fixture", "stub", "fake"].iter().any(|p| {
        name.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', '.']) || rest.starts_with(|c: char| c.is_ascii_uppercase()))
    });
    if lower.ends_with(".snap") || stem_tags(&["mock", "mocks", "fixture", "fixtures", "stub", "stubs", "fake", "fakes"], '.') || mock_name || dirs.iter().any(|d| MOCK_DIRS.contains(d)) {
        return true;
    }
    let class_test = name.rsplit_once('.').is_some_and(|(stem, ext)| {
        ["java", "kt", "kts", "scala", "groovy", "cs", "php", "swift", "m"].contains(&ext) && (stem.ends_with("Test") || stem.ends_with("Tests") || stem.ends_with("Spec"))
    });
    stem_tags(&["test", "spec", "e2e", "eval"], '.')
        || stem_tags(&["test", "spec"], '_')
        || (lower.starts_with("test_") && lower.ends_with(".py"))
        || lower == "conftest.py"
        || lower.starts_with("vitest.setup.")
        || lower.starts_with("jest.setup.")
        || class_test
        || dirs.iter().any(|d| TEST_DIRS.contains(d))
}

/// `formatCompactDiffCount`.
fn compact(n: usize) -> String {
    let short = |v: f64, unit: &str| if v < 10.0 { format!("{}{unit}", format!("{v:.1}").trim_end_matches(".0")) } else { format!("{}{unit}", v.round()) };
    match n {
        0..1000 => n.to_string(),
        1000..999_500 => short(n as f64 / 1e3, "k"),
        _ => short(n as f64 / 1e6, "m"),
    }
}

/// One row of the file tree: a folder (with chains of single folders joined) or a file.
#[derive(Debug, PartialEq)]
pub(crate) struct TreeRow {
    pub(crate) depth: u32,
    pub(crate) label: String,
    /// The folder's full path, for folding it.
    pub(crate) dir: Option<String>,
    pub(crate) file: Option<usize>,
}

#[derive(Default)]
struct Node {
    name: String,
    children: Vec<Node>,
    file: Option<usize>,
}

pub(crate) fn tree_rows(paths: &[&str], folded: &HashSet<String>) -> Vec<TreeRow> {
    let mut root = Node::default();
    for (i, path) in paths.iter().enumerate() {
        let mut node = &mut root;
        let parts: Vec<&str> = path.split('/').collect();
        for (d, part) in parts.iter().enumerate() {
            let leaf = d + 1 == parts.len();
            let at = node.children.iter().position(|c| c.name == *part && c.file.is_none() && !leaf);
            let at = match at {
                Some(at) => at,
                None => {
                    node.children.push(Node { name: part.to_string(), children: vec![], file: leaf.then_some(i) });
                    node.children.len() - 1
                }
            };
            node = &mut node.children[at];
        }
    }
    fn walk(node: &Node, prefix: &str, depth: u32, folded: &HashSet<String>, out: &mut Vec<TreeRow>) {
        for child in &node.children {
            if let Some(file) = child.file {
                out.push(TreeRow { depth, label: child.name.clone(), dir: None, file: Some(file) });
                continue;
            }
            let (mut label, mut dir) = (child.name.clone(), child);
            while dir.children.len() == 1 && dir.children[0].file.is_none() {
                dir = &dir.children[0];
                label = format!("{label}/{}", dir.name);
            }
            let path = if prefix.is_empty() { label.clone() } else { format!("{prefix}/{label}") };
            let open = !folded.contains(&path);
            out.push(TreeRow { depth, label, dir: Some(path.clone()), file: None });
            if open {
                walk(dir, &path, depth + 1, folded, out);
            }
        }
    }
    let mut out = vec![];
    walk(&root, "", 0, folded, &mut out);
    out
}

pub(crate) fn all_dirs(paths: &[&str]) -> HashSet<String> {
    tree_rows(paths, &HashSet::new()).into_iter().filter_map(|r| r.dir).collect()
}

fn scope_label(ui: &Ui, turns: &[Turn]) -> String {
    match &ui.scope {
        Scope::Branch => "Changes".into(),
        Scope::Unstaged => "Uncommitted".into(),
        Scope::Commit(sha) => ui.source.subject.clone().filter(|_| ui.shown.as_ref() == Some(&ui.scope)).unwrap_or_else(|| format!("Commit {}", short(sha))),
        Scope::Turn(n) => match turn_of(&ui.scope, turns) {
            Some(c) if n.is_none() || turns.first().map(|t| t.count) == Some(c) => "Latest turn".into(),
            Some(c) => format!("Turn {c}"),
            None => "Latest turn".into(),
        },
        Scope::ToolCall { .. } => "Tool call".into(),
    }
}

/// `projectCommitUrl`: the code host's page for `sha`, from the project's repository identity.
fn commit_url(identity: &Value, sha: &str) -> Option<String> {
    let (host, repository) = identity["canonicalKey"].as_str()?.split_once('/')?;
    let route = match identity["provider"].as_str()? {
        "github" if repository.split('/').count() == 2 => "commit",
        "gitlab" => "-/commit",
        "bitbucket" => "commits",
        "gitcafe" | "forgejo" | "azure-devops" => "commit",
        _ => return None,
    };
    let base = match identity["webUrl"].as_str() {
        Some(web) => web.to_string(),
        None => format!("{}/{repository}", web_origin(host, identity["locator"]["remoteUrl"].as_str().unwrap_or("").trim())),
    };
    let base = base.split(['?', '#']).next()?;
    let (scheme, rest) = base.split_once("://")?;
    if host.is_empty() || !matches!(scheme, "http" | "https") {
        return None;
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let path = path.trim_end_matches('/');
    let path = if path.is_empty() { String::new() } else { format!("{path}/") };
    Some(format!("{scheme}://{authority}/{path}{route}/{}", sha.to_lowercase()))
}

/// `remoteWebOrigin`: an HTTP remote on `host` names the web origin, port included; SSH does not.
fn web_origin(host: &str, remote: &str) -> String {
    let http = remote.split_once("://").filter(|(scheme, _)| matches!(*scheme, "http" | "https"));
    if let Some((scheme, rest)) = http {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h).to_lowercase();
        let name = authority.split(':').next().unwrap_or("");
        if authority.eq_ignore_ascii_case(host) || name.eq_ignore_ascii_case(host) {
            return format!("{scheme}://{authority}");
        }
    }
    format!("https://{host}")
}

/// A commit's short SHA, linked to its host page when the project has one.
fn sha_link(app: &App, t: &T, sha: &str) -> El {
    let label = short(sha).to_string();
    let muted = t.c.muted_foreground;
    let identity = match &app.route {
        crate::Route::Thread(id) => {
            let selected = selected_repository(app);
            let project = app.state().threads.iter().find(|v| v["id"] == *id).and_then(|thread| app.state().projects.iter().find(|p| p["id"] == thread["projectId"]));
            if let Some(repo) = &selected {
                app.state().projects.iter().find(|p| (p["repositoryIdentity"]["rootPath"] == repo.path
                    || p["workspaceRoot"] == repo.path) && crate::env::of(app, p) == app.ui.env.active)
            } else {
                project
            }.map(|p| &p["repositoryIdentity"])
        },
        _ => None,
    };
    let Some(url) = identity.and_then(|i| commit_url(i, sha)) else {
        return text(label).font(theme::MONO_XS).color(muted);
    };
    let n = label.len();
    rich(label.clone(), vec![Span::new(0, n).underline(muted)])
        .font(theme::MONO_XS)
        .color(muted)
        .cursor(Cursor::Pointer)
        .role("link")
        .label(format!("Open commit {label}"))
        .help(url.clone())
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            let ui = &mut s.ui.panel.diff;
            (ui.menu_open, ui.sub) = (false, None);
            super::terminal::open_web(s, tx, &url, false);
        })
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// "9:00 AM" in local time, or "09:00" under the 24-hour setting (`formatShortTimestamp`).
fn clock(app: &App, ms: i64) -> String {
    let hour12 = crate::desktop::locale::hour12(app.client_settings.values.get("timestampFormat").and_then(Value::as_str));
    clock_at(data::Zone::Local.wall(ms), hour12)
}

fn clock_at(wall: i64, hour12: bool) -> String {
    let mins = wall.rem_euclid(86_400_000) / 60_000;
    let (h, m) = (mins / 60, mins % 60);
    if hour12 {
        format!("{}:{m:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "AM" } else { "PM" })
    } else {
        format!("{h:02}:{m:02}")
    }
}

/// A header toggle: ghost `sm` button that shows pressed with the accent fill.
pub(crate) fn toggle(t: &T, key: &str, label: &str, glyph: &'static Icon, on: bool, act: impl Fn(&mut App) + 'static) -> El {
    let fg = t.c.contrast_foreground;
    row()
        .key(key)
        .size(28.0, 28.0)
        .radius(8.0)
        .center()
        .fill(if on { t.c.accent } else { Color::TRANSPARENT })
        .hover(t.c.accent)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.c.ring)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .checked(on)
        .child(icon(glyph, 14.0).color(fg).opacity(0.8))
        .on_press(act)
}

fn icon_button(t: &T, key: &str, label: &str, glyph: &'static Icon, act: impl Fn(&mut App) + 'static) -> El {
    kit::Button::new(label).icon(glyph).variant("ghost").size("icon-sm").on_press(act).build(t).key(key).help(label.to_owned())
}

/// The stacked / split segmented control.
fn layout_group(app: &App, t: &T) -> El {
    layout_toggle(t, "panel-diff", ("Stacked diff view", "Split diff view"), app.ui.panel.diff.state.mode(), pick_layout)
}

fn pick_layout(s: &mut App, m: DiffMode) {
    s.ui.panel.diff.state.set_mode(m);
    save_layout(s, m);
}

/// The client's `diffLayout`, shared by this panel and a pull request's Code tab.
pub(crate) fn save_layout(app: &mut App, m: DiffMode) {
    save_setting(app, "diffLayout", json!(if m == DiffMode::Split { "split" } else { "stacked" }));
}

/// A stacked / split segmented control over `mode`, keyed `{key}-layout`, `-stacked` and `-split`.
pub(crate) fn layout_toggle(t: &T, key: &str, (stacked, split): (&str, &str), mode: DiffMode, pick: fn(&mut App, DiffMode)) -> El {
    let pressed = if t.dark { t.c.input.alpha_mul(0.72) } else { t.c.background };
    let item = |key: String, label: &str, glyph: &'static Icon, m: DiffMode| {
        let on = mode == m;
        row()
            .key(key)
            .h(24.0)
            .px(10.0)
            .radius(6.0)
            .center()
            .fill(if on { pressed } else { Color::TRANSPARENT })
            .hover(if on { pressed } else if t.dark { t.c.input.alpha_mul(0.32) } else { t.c.background.alpha_mul(0.6) })
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(label.to_owned())
            .checked(on)
            .child(icon(glyph, 14.0).color(if on { t.c.foreground } else { t.c.muted_foreground }))
            .on_press(move |s: &mut App| pick(s, m))
    };
    row()
        .key(format!("{key}-layout"))
        .role("group")
        .label("Diff layout")
        .padding(2.0)
        .gap(2.0)
        .radius(8.0)
        .fill(t.c.input.alpha_mul(0.4))
        .child(item(format!("{key}-stacked"), stacked, &icons::ROWS_3, DiffMode::Unified))
        .child(item(format!("{key}-split"), split, &icons::COLUMNS_2, DiffMode::Split))
}

/// One base-ref row per branch (`buildBaseRefChoices`): a local branch paired with its remote
/// twin, `origin` first, then the remotes no local branch claimed.
#[derive(Debug, PartialEq)]
struct BaseChoice {
    label: String,
    local: Option<String>,
    remote: Option<String>,
}

impl BaseChoice {
    /// The ref the row picks: the remote twin only while it is the chosen base.
    fn value(&self, base: Option<&str>) -> String {
        match (&self.remote, base) {
            (Some(remote), Some(base)) if remote == base => remote.clone(),
            _ => self.local.clone().or(self.remote.clone()).unwrap_or_default(),
        }
    }
}

/// `head` is left out of the local branches, so its remote twin lists as remote-only.
fn base_choices(refs: &[(String, Option<String>)], head: Option<&str>) -> Vec<BaseChoice> {
    let branch = |name: &str, remote: &str| {
        if remote.is_empty() { name.to_string() } else { name.strip_prefix(&format!("{remote}/")).unwrap_or(name).to_string() }
    };
    let remotes: Vec<(&String, &String)> = refs.iter().filter_map(|(n, r)| r.as_ref().map(|r| (n, r))).collect();
    let mut used = HashSet::new();
    let mut choices: Vec<BaseChoice> = refs
        .iter()
        .filter(|(n, r)| r.is_none() && Some(n.as_str()) != head)
        .map(|(local, _)| {
            let matches: Vec<&(&String, &String)> = remotes.iter().filter(|(n, r)| !used.contains(*n) && branch(n, r) == *local).collect();
            let remote = matches.iter().find(|(_, r)| r.as_str() == "origin").or(matches.first()).map(|(n, _)| (*n).clone());
            if let Some(remote) = &remote {
                used.insert(remote.clone());
            }
            BaseChoice { label: local.clone(), local: Some(local.clone()), remote }
        })
        .collect();
    choices.extend(remotes.iter().filter(|(n, _)| !used.contains(*n)).map(|(n, _)| BaseChoice {
        label: (*n).clone(),
        local: None,
        remote: Some((*n).clone()),
    }));
    choices
}

fn refs_combo(app: &App, t: &T, layer: &mut Vec<El>) -> El {
    let ui = &app.ui.panel.diff;
    let choices = base_choices(&ui.refs, ui.source.head.as_deref());
    let mut options = vec![kit::ComboboxOption::new("", "Automatic")];
    let mut pairs = HashMap::new();
    for choice in &choices {
        let value = choice.value(ui.base_ref.as_deref());
        if let (Some(local), Some(remote)) = (&choice.local, &choice.remote) {
            pairs.insert(value.clone(), (choice.label.clone(), local.clone(), remote.clone()));
        } else if choice.remote.is_some() {
            pairs.insert(value.clone(), (choice.label.clone(), String::new(), String::new()));
        }
        options.push(kit::ComboboxOption::new(value, choice.label.clone()));
    }
    let k = kit::theme(t);
    let muted = t.c.muted_foreground;
    let trailing = move |o: &kit::ComboboxOption| {
        let (label, local, remote) = pairs.get(&o.id)?.clone();
        if local.is_empty() {
            return Some(row().w(32.).center_y().justify_end().child(icon(&icons::CHECK, 12.).color(muted)).help("Remote only").label("Remote only"));
        }
        let checked = o.id == remote;
        let switch = kit::Switch::new(checked)
            .label(format!("Use remote version of {label}"))
            .hide_label()
            .size("sm")
            .on_toggle(move |s: &mut App| {
                let ui = &mut s.ui.panel.diff;
                ui.base_ref = Some(if checked { local.clone() } else { remote.clone() });
                ui.commits = None;
                load(s);
            })
            .build(&k);
        Some(row().w(32.).center_y().justify_end().child(switch))
    };
    let column = |label: &str| text(label.to_uppercase()).font(rune::TextStyle { tracking: 0.25, ..theme::weight(theme::TEXT_3XS, theme::MEDIUM) }).color(muted);
    // Lines "Remote" up with the trailing column, which sits before the row's 14px check.
    let columns = row()
        .w_full()
        .pl(12.)
        .pr(34.)
        .pt(8.)
        .pb(6.)
        .center_y()
        .child(column("Branch").grow(1.))
        .child(row().w(32.).justify_end().child(column("Remote")));
    let columns = col().w_full().child(columns).child(el().w_full().h(1.).fill(t.c.border.alpha_mul(0.7)));
    let base = ui.source.base.clone().or(ui.base_ref.clone()).unwrap_or_else(|| "Automatic".into());
    let trigger = row()
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(8.0)
        .center_y()
        .max_w(192.0)
        .min_w(36.0)
        .hover(t.c.accent)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Change comparison target. Currently {base}"))
        .child(text(base).font(theme::XS_MEDIUM).color(t.c.contrast_muted_foreground).single_line().truncate())
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(t.c.contrast_muted_foreground).opacity(0.7));
    kit::Combobox::new("panel-diff-base", &ui.refs_combo, &options, |s: &mut App| &mut s.ui.panel.diff.refs_combo)
        .label("Comparison target")
        .current(Some(ui.base_ref.as_deref().unwrap_or("")))
        .search_placeholder("Search refs...")
        .empty_message("No matching refs.")
        .width(288.0)
        .trigger(trigger)
        .trailing(trailing)
        .header(columns)
        .on_choose(|s: &mut App, id, _| {
            s.ui.panel.diff.refs_combo.close();
            s.ui.panel.diff.base_ref = (!id.is_empty()).then(|| id.to_string());
            s.ui.panel.diff.commits = None;
            load(s);
        })
        .build(&kit::theme(t), layer)
}

/// A file header's counts, each with whether it is the additions. Pierre writes `-d +a`, leaving
/// out a zero side unless both are zero; web swaps in DiffStatLabel's compact `+a -d` while a git
/// source's patches load file by file (`lazySource`).
pub(crate) fn header_counts(ui: &Ui, adds: usize, dels: usize) -> Vec<(bool, String)> {
    let lazy = ui.source.kind.is_some() && (ui.source.truncated || ui.source.incomplete);
    if lazy {
        return vec![(true, format!("+{}", compact(adds))), (false, format!("-{}", compact(dels)))];
    }
    let n = |v: usize| crate::chat::details::thousands(v as u64);
    let mut out = vec![];
    if dels > 0 || adds == 0 {
        out.push((false, format!("-{}", n(dels))));
    }
    if adds > 0 || dels == 0 {
        out.push((true, format!("+{}", n(adds))));
    }
    out
}

/// A file's line counts: the server's when it gave them, else the patch's.
fn counts(ui: &Ui, f: &FileDiff) -> (usize, usize) {
    ui.counts.get(f.path()).copied().unwrap_or((f.additions(), f.deletions()))
}

/// `refs_w`: the refs area's width last frame, for the `@max-[20rem]/diff-refs` query.
fn header(app: &App, t: &T, refs_w: Option<f32>) -> El {
    let ui = &app.ui.panel.diff;
    let turns = turns(app);
    let label = scope_label(ui, &turns);
    let fg = t.c.contrast_secondary_foreground;
    let commit = matches!(ui.scope, Scope::Commit(_));
    let scope = row()
        .key(SCOPE_KEY)
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(8.0)
        .center_y()
        .fill(t.c.secondary)
        .hover(t.c.secondary.alpha_mul(0.9))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.c.ring)
        .role("button")
        .label(format!("Diff scope: {label}"))
        .expanded(ui.menu_open)
        .child(if commit { text(label).font(theme::XS_MEDIUM).color(fg).single_line().truncate().min_w(0.0).shrink() } else { text(label).font(theme::XS_MEDIUM).color(fg).single_line() })
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(fg).opacity(0.7))
        .on_press(|s: &mut App| {
            let ui = &mut s.ui.panel.diff;
            ui.menu_open = !ui.menu_open;
            ui.sub = None;
        });
    let scope = if commit { scope.min_w(0.0).shrink() } else { scope };
    let mut left = row().key("panel-diff-refs").grow(1.0).min_w(0.0).shrink().gap(12.0).center_y().child(scope);
    if let Scope::Commit(sha) = &ui.scope {
        left = left.child(sha_link(app, t, sha).key("panel-diff-sha"));
    }
    let git_ok = is_repo(app) != Some(false);
    if ui.scope == Scope::Branch && git_ok {
        let head = ui.source.head.clone().or_else(|| context(app).and_then(|(_, cwd)| app.state().vcs.get(&cwd).and_then(|v| v["local"]["refName"].as_str().map(str::to_string)))).unwrap_or_else(|| "HEAD".into());
        let base = ui.source.base.clone().or(ui.base_ref.clone()).unwrap_or_else(|| "Automatic".into());
        let mut refs = row().min_w(0.0).shrink().gap(8.0).center_y().label(format!("Comparing {head} against {base}"));
        // Too narrow for both refs: keep the target readable and drop the head, the thread's own branch.
        refs = if refs_w.is_some_and(|w| w < 320.0) {
            refs.child(text("vs").font(theme::TEXT_XS).color(t.c.muted_foreground).help(format!("{head} → {base}")))
        } else {
            refs.child(
                row()
                    .min_w(48.0)
                    .shrink()
                    .gap(8.0)
                    .center_y()
                    .help(format!("{head} → {base}"))
                    .child(text(head).font(theme::TEXT_XS).color(t.c.muted_foreground).single_line().truncate().max_w(192.0).min_w(0.0).shrink())
                    .child(icon(&icons::ARROW_RIGHT, 14.0).color(t.c.muted_foreground).opacity(0.7)),
            )
        };
        left = left.child(refs.child(refs_combo(app, t, &mut vec![])));
    }
    let st = &ui.state;
    let files = st.files();
    let mut right = row().gap(4.0).center_y();
    if !files.is_empty() {
        let (add, del) = files.iter().map(|f| counts(ui, f)).fold((0, 0), |(a, d), (fa, fd)| (a + fa, d + fd));
        right = right.child(
            row()
                .mr(4.0)
                .gap(4.0)
                .child(text(format!("+{}", compact(add))).font(theme::mono(theme::TEXT_2XS)).color(t.c.diff_addition_foreground))
                .child(text(format!("-{}", compact(del))).font(theme::mono(theme::TEXT_2XS)).color(t.c.diff_deletion_foreground)),
        );
    }
    if !matches!(ui.scope, Scope::Turn(_) | Scope::ToolCall { .. }) && git_ok {
        right = right.child(if ui.pending.is_some() {
            let spin = kit::Spinner::new().size("xs").tone("muted").build(&kit::theme(t));
            row().key("panel-diff-refresh").size(28.0, 28.0).center().role("button").label("Refreshing diff").help("Refreshing diff…").child(spin)
        } else {
            icon_button(t, "panel-diff-refresh", "Refresh diff", &icons::REFRESH_CW, load)
        });
    }
    if !files.is_empty() {
        let all = st.all_collapsed();
        right = right.child(icon_button(
            t,
            "panel-diff-collapse",
            if all { "Expand all files" } else { "Collapse all files" },
            if all { &icons::CHEVRONS_UP_DOWN } else { &CHEVRONS_DOWN_UP },
            move |s: &mut App| {
                s.ui.panel.diff.touched = true;
                s.ui.panel.diff.state.set_all_collapsed(!all);
            },
        ));
    }
    right = right.child(layout_group(app, t));
    let wrap = wrap_on(app);
    right = right.child(
        toggle(t, "panel-diff-wrap", if wrap { "Disable line wrapping" } else { "Enable line wrapping" }, &icons::TEXT_WRAP, wrap, move |s: &mut App| {
            s.ui.panel.diff.wrap = Some(!wrap);
            s.ui.panel.diff.state.set_wrap(!wrap);
        })
        .label(if wrap { "Disable diff line wrapping" } else { "Enable diff line wrapping" }),
    );
    let ignore = ignore_ws(app);
    right = right.child(toggle(t, "panel-diff-whitespace", if ignore { "Show whitespace changes" } else { "Hide whitespace changes" }, &icons::PILCROW, ignore, move |s: &mut App| {
        s.ui.panel.diff.ignore_ws = Some(!ignore);
        load(s);
    }));
    let test_count = ui.files.iter().filter(|f| is_test_file(f.path())).count();
    if test_count > 0 {
        let hide = hide_test_files(app);
        let help = if hide {
            let noun = if test_count == 1 { "file" } else { "files" };
            format!("Show {test_count} hidden test {noun}")
        } else {
            "Hide test files".into()
        };
        right = right.child(toggle(t, "panel-diff-tests", &help, &icons::FLASK_CONICAL_OFF, hide, move |s: &mut App| {
            set_hide_test_files(s, !hide);
        }).label("Hide test files"));
    }
    if !ui.files.is_empty() {
        let open = ui.tree_open;
        right = right.child(toggle(t, "panel-diff-tree", if open { "Hide file tree" } else { "Show file tree" }, &icons::FOLDER_TREE, open, move |s: &mut App| {
            s.ui.panel.diff.tree_open = !open;
        }));
    }
    row()
        .key("panel-diff-header")
        .h(40.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .w_full()
        .child(left)
        .child(right)
}

const TREE_FRACTION: f32 = 0.4;

/// Web `PierreEntryIcon` for a file, on every surface that names one: its type's layered icon
/// in web's colours.
pub(crate) fn file_icon(path: &str, size: f32, dark: bool) -> El {
    file_icons::for_path(path).iter().fold(el().size(size, size), |mark, &(glyph, light, night)| {
        mark.child(icon(glyph, size).color(rune::color::hex(if dark { night } else { light }).unwrap_or(tree_muted())).absolute(0.0, 0.0))
    })
}

/// The base glyph of [`file_icon`], for inline pills: a text run's pill draws one icon in one
/// colour, so it takes the type's shape without its layered colours.
pub(crate) fn file_glyph(path: &str) -> &'static Icon {
    file_icons::for_path(path).first().map_or(&crate::icons::FILE, |layer| layer.0)
}

/// `--trees-fg-muted`: the chevron's ink.
fn tree_muted() -> Color {
    rune::color::hex("#84848a").unwrap_or(Color::WHITE)
}

/// Pierre's git lane: the letter, its `--trees-status-*` colour, and its title.
fn git_status(status: FileStatus, dark: bool) -> (&'static str, Color, &'static str) {
    let (letter, light, night, title) = match status {
        FileStatus::Added | FileStatus::Copied => ("A", "#16a994", "#00cab1", "Git status: added"),
        FileStatus::Deleted => ("D", "#ff2e3f", "#ff6762", "Git status: deleted"),
        FileStatus::Renamed => ("R", "#d5a910", "#ffd452", "Git status: renamed"),
        FileStatus::Modified => ("M", "#1ca1c7", "#08c0ef", "Git status: modified"),
    };
    (letter, rune::color::hex(if dark { night } else { light }).unwrap_or(tree_muted()), title)
}

/// `FileExplorerPane`'s bounds: 160 to 560 wide, leaving the diff at least 256.
fn tree_width(w: f32, row: f32) -> f32 {
    let max = (row - 256.0).min(560.0).max(160.0);
    w.clamp(160.0, max)
}

fn tree_pane(app: &App, t: &T) -> El {
    let st = &app.ui.panel.diff.state;
    let ui = &app.ui.panel.diff;
    let paths: Vec<&str> = st.files().iter().map(FileDiff::path).collect();
    let rows = tree_rows(&paths, &ui.folded_dirs);
    let dirs = all_dirs(&paths);
    let current = st.visible_file();
    let mut head = row()
        .h(40.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .w_full()
        .child(text("Files").font(theme::XS_MEDIUM).color(t.c.foreground).px(4.0))
        .child(el().grow(1.0))
        .child(text(paths.len().to_string()).font(theme::TEXT_XS).color(t.c.muted_foreground));
    if !dirs.is_empty() {
        let all_folded = dirs.iter().all(|d| ui.folded_dirs.contains(d));
        head = head.child(
            kit::Button::new(if all_folded { "Expand all folders" } else { "Collapse all folders" })
                .icon(if all_folded { &icons::CHEVRONS_UP_DOWN } else { &CHEVRONS_DOWN_UP })
                .variant("ghost")
                .size("icon-xs")
                .on_press(move |s: &mut App| {
                    let ui = &mut s.ui.panel.diff;
                    if all_folded {
                        ui.folded_dirs.clear();
                    } else {
                        let paths: Vec<&str> = ui.state.files().iter().map(FileDiff::path).collect();
                        ui.folded_dirs = all_dirs(&paths);
                    }
                })
                .build(t),
        );
    }
    // Pierre's compact tree (density 0.8): rows inset 16 left and 10 right, 6.4 padding, 4.8 gaps,
    // 16 icon and 12 git lanes, and 18.7 per level of indent guides.
    let mut list = col().key("panel-diff-tree-rows").w_full().pl(16.0).pr(10.0).py(4.0).role("tree").label("Changed files");
    let lane = |glyph: El, w: f32| row().size(w, 24.0).center().child(glyph);
    for (i, r) in rows.into_iter().enumerate() {
        let base = row().key(format!("t{i}")).h(24.0).pl(6.4 + r.depth as f32 * 18.7).pr(6.4).gap(4.8).radius(6.0).center_y().w_full().cursor(Cursor::Pointer).focusable(true).role("treeitem");
        let line = if let Some(dir) = r.dir {
            let open = !ui.folded_dirs.contains(&dir);
            base.hover(t.c.foreground.alpha(0.07))
                .label(r.label.clone())
                .expanded(open)
                .child(lane(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(tree_muted()), 16.0))
                .child(text(r.label).font(theme::TEXT_XS).color(t.c.foreground).single_line().truncate().min_w(0.0).shrink().grow(1.0))
                // Every folder in a diff holds a change: Pierre's half-strength descendant dot.
                .child(lane(el().size(4.0, 4.0).radius(2.0).fill(git_status(FileStatus::Modified, t.dark).1.alpha_mul(0.5)), 12.0).help("Contains git status items"))
                .on_press(move |s: &mut App| {
                    let folded = &mut s.ui.panel.diff.folded_dirs;
                    if !folded.remove(&dir) {
                        folded.insert(dir.clone());
                    }
                })
        } else {
            let f = r.file.unwrap_or(0);
            let file = &st.files()[f];
            let selected = f == current;
            let (letter, color, title) = git_status(file.status, t.dark);
            let glyph = file_icon(file.path(), 16.0, t.dark);
            base.fill(if selected { t.c.foreground.alpha(0.12) } else { Color::TRANSPARENT })
                .hover(t.c.foreground.alpha(if selected { 0.12 } else { 0.07 }))
                .label(file.path().to_string())
                .child(lane(glyph, 16.0))
                .child(text(r.label).font(theme::TEXT_XS).color(color).single_line().truncate().min_w(0.0).shrink().grow(1.0))
                .child(lane(text(letter).font(theme::weight(theme::TEXT_XS, 600.0)).color(color), 12.0).help(title))
                .on_press_tx(move |s: &mut App, tx| {
                    let ui = &mut s.ui.panel.diff;
                    ui.touched = true;
                    ui.state.set_collapsed(f, false);
                    ui.state.scroll_to_file(f, tx);
                })
        };
        list = list.child(line);
    }
    let pane = col().key("panel-diff-tree");
    let pane = match ui.tree_w {
        Some(w) => pane.w(tree_width(w, app.ui.panel.width)),
        None => pane.w_frac(TREE_FRACTION),
    };
    pane
        .min_w(0.0)
        .min_h(0.0)
        .self_stretch()
        .child(head)
        .child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.6)))
        .child(col().grow(1.0).min_h(0.0).w_full().child(list).scroll(ScrollSpec { stick_bottom: false }))
}

fn body(app: &App, t: &T) -> El {
    let ui = &app.ui.panel.diff;
    let Some(_) = super::diff_context(app) else {
        if !ui.state.files().is_empty() {
            return diff_body(app, t);
        }
        return super::notice(t, "Select a thread to inspect turn diffs.");
    };
    if is_repo(app) == Some(false) && !matches!(ui.scope, Scope::ToolCall { .. }) {
        return super::notice(t, "Turn diffs are unavailable because this project is not a git repository.");
    }
    if matches!(ui.scope, Scope::Turn(_)) && turns(app).is_empty() {
        return super::notice(t, "No completed turns yet.");
    }
    let git = matches!(ui.scope, Scope::Unstaged | Scope::Commit(_) | Scope::Branch);
    if git {
        match crate::chat::details::access(app, "filesystem:read") {
            crate::chat::details::Access::Pending => return super::notice(t, "Checking file access..."),
            crate::chat::details::Access::Denied => return super::notice(t, "This connection cannot read local diffs."),
            crate::chat::details::Access::Granted => {}
        }
    }
    if let Some(error) = &ui.error {
        return col().grow(1.0).min_h(0.0).center().px(20.0).child(text(error.clone()).font(theme::TEXT_2XS).color(t.c.error.alpha_mul(0.8)).wrap());
    }
    if ui.shown.as_ref() != Some(&ui.scope) {
        let label = match ui.scope {
            Scope::Turn(_) => "Loading checkpoint diff...",
            Scope::ToolCall { .. } => "Loading tool call diff...",
            Scope::Unstaged => "Loading uncommitted changes...",
            Scope::Commit(_) => "Loading commit...",
            Scope::Branch => "Loading changes...",
        };
        return super::notice(t, label);
    }
    if ui.state.files().is_empty() && !ui.file_pending.is_empty() && ui.failed_files.is_empty() {
        return super::notice(t, "Loading changes...");
    }
    if ui.state.files().is_empty() && !ui.source.content.is_empty() {
        return banners(app, t).child(recorded_content(app, t));
    }
    if ui.state.files().is_empty()
        && let Some((reason, patch)) = &ui.source.raw
    {
        return banners(app, t).child(raw_patch(app, t, reason, patch));
    }
    if ui.state.files().is_empty() && ui.failed_files.is_empty() {
        return banners(app, t).child(super::notice(t, empty_note(&ui.source)));
    }
    diff_body(app, t)
}

/// An empty selection is "no net changes" only when the server sent the whole patch.
fn empty_note(source: &Source) -> &'static str {
    if source.truncated || source.incomplete { "No patch available for this selection." } else { "No net changes in this selection." }
}

fn incomplete_note(source: &Source) -> &'static str {
    if source.failed {
        "Showing tracked changes. Untracked changes could not be loaded. Refresh to retry."
    } else {
        "Showing tracked changes. Checking untracked files..."
    }
}

/// The notes above the files: untracked files still loading, and a patch cut at the size limit.
fn banners(app: &App, t: &T) -> El {
    let ui = &app.ui.panel.diff;
    let mut out = col().grow(1.0).min_h(0.0).w_full();
    let line = |message: String| {
        col()
            .w_full()
            .child(row().w_full().px(12.0).py(6.0).fill(t.c.muted.alpha_mul(0.4)).child(text(message).font(theme::TEXT_2XS).color(t.c.muted_foreground).wrap()))
            .child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.7)))
    };
    if ui.source.incomplete {
        out = out.child(line(incomplete_note(&ui.source).into()).key("diff-incomplete"));
    }
    if ui.source.truncated {
        let totals = if ui.source.totals && !ui.source.incomplete { " Totals include all changes." } else { "" };
        out = out.child(line(format!("This preview exceeds the size limit. Changes shown are incomplete.{totals}")).key("diff-truncated"));
    }
    out
}

fn mono_block(app: &App, t: &T, body: &str) -> El {
    let block = text(body.to_string()).font(theme::mono(theme::TEXT_2XS)).color(t.c.foreground).selectable(true);
    if wrap_on(app) { block.wrap() } else { block.single_line() }
}

/// A tool call that recorded contents without a diff.
fn recorded_content(app: &App, t: &T) -> El {
    let mut list = col().w_full().gap(12.0).padding(12.0).child(text("The provider recorded file content without a diff.").font(theme::TEXT_XS).color(t.c.muted_foreground));
    for (label, body) in &app.ui.panel.diff.source.content {
        let body = if body.is_empty() { "Empty content." } else { body.as_str() };
        list = list.child(col().w_full().gap(4.0).child(text(*label).font(theme::TEXT_XS).color(t.c.muted_foreground)).child(mono_block(app, t, body)));
    }
    col().key("diff-recorded-content").grow(1.0).min_h(0.0).w_full().child(list).scroll(ScrollSpec { stick_bottom: false })
}

/// A patch the parser could not read, as text.
fn raw_patch(app: &App, t: &T, reason: &str, patch: &str) -> El {
    col()
        .key("diff-raw-patch")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .child(text(reason.to_string()).font(theme::TEXT_2XS).color(t.c.muted_foreground))
        .child(mono_block(app, t, patch))
        .scroll(ScrollSpec { stick_bottom: false })
}

/// Under the files: each file whose patch failed with its retry (DiffFileStatus), then the
/// files still loading (DiffFileLoadingBoundary).
fn file_loads(app: &App, t: &T) -> Option<El> {
    let ui = &app.ui.panel.diff;
    let loading = ui.file_pending.iter().filter(|(_, scope, _)| *scope == ui.scope).count();
    if loading == 0 && ui.failed_files.is_empty() {
        return None;
    }
    let muted = t.c.muted_foreground;
    let rule = || el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.4));
    let mut out = col().key("diff-file-loads").w_full();
    for f in &ui.failed_files {
        let path = f.path.clone();
        let retry = el()
            .key("retry")
            .size(20.0, 20.0)
            .center()
            .radius(4.0)
            .cursor(Cursor::Pointer)
            .hover(t.c.accent)
            .role("button")
            .label("Retry loading diff")
            .help("Retry loading diff")
            .child(icon(&icons::ROTATE_CW, 12.0).color(muted))
            .on_press(move |s: &mut App| retry_file(s, &path));
        let mut header = row()
            .key(format!("diff-failed-{}", f.path))
            .w_full()
            .h(36.0)
            .pl(32.0)
            .pr(12.0)
            .gap(6.0)
            .items_center()
            .child(text(f.path.clone()).font(theme::mono(theme::TEXT_XS)).color(t.c.foreground).truncate_head().min_w(0.0).shrink())
            .child(retry)
            .child(el().grow(1.0));
        if f.additions > 0 {
            header = header.child(text(format!("+{}", f.additions)).font(theme::mono(theme::TEXT_2XS)).color(t.c.diff_addition_foreground));
        }
        if f.deletions > 0 {
            header = header.child(text(format!("-{}", f.deletions)).font(theme::mono(theme::TEXT_2XS)).color(t.c.diff_deletion_foreground));
        }
        out = out.child(header).child(rule());
    }
    if loading > 0 {
        let mut boundary = col().key("diff-loading-boundary").w_full().role("status").label("Loading diff…");
        for n in 0..loading.min(4) {
            let skeleton = row().key(format!("skeleton-{n}")).w_full().h(36.0).pl(32.0).pr(12.0).gap(8.0).items_center().a11y_hidden().child(el().w(160.0).h(10.0).radius(3.0).fill(t.c.muted.alpha_mul(0.8)));
            boundary = boundary.child(skeleton).child(rule());
        }
        out = out.child(boundary);
    }
    Some(out)
}

fn diff_body(app: &App, t: &T) -> El {
    let ui = &app.ui.panel.diff;
    let look = Rc::new(view::Look::new(t));
    let mut main = row().grow(1.0).min_h(0.0).w_full().items_stretch().child(view::build(app, look, file_loads(app, t)));
    if ui.tree_open && !ui.state.files().is_empty() {
        let handle = el()
            .key("panel-diff-tree-resize")
            .w(1.0)
            .self_stretch()
            .fill(t.c.border.alpha_mul(0.6))
            .cursor(Cursor::ResizeColumn)
            .role("separator")
            .label("Resize Changes files")
            .on_drag(|s: &mut App, d, _| {
                let row = s.ui.panel.width;
                if d.phase == rune::Phase::Down {
                    d.data = s.ui.panel.diff.tree_w.unwrap_or(row * TREE_FRACTION);
                }
                if !d.cancelled() {
                    s.ui.panel.diff.tree_w = Some(tree_width(d.data - d.dx, row));
                }
            });
        main = main.child(handle).child(tree_pane(app, t));
    }
    banners(app, t).child(main)
}

pub fn view(app: &App, t: &T, refs_w: Option<f32>) -> El {
    col()
        .grow(1.0)
        .min_h(0.0)
        .child(header(app, t, refs_w))
        .children(repository_picker(app, t))
        .child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.6)))
        .child(body(app, t))
}

const REPOSITORY_PICKER: &str = "panel-diff-repository";

fn repository_picker(app: &App, t: &T) -> Option<El> {
    if !git_scope(&app.ui.panel.diff.scope) || crate::workspaces::repositories::diff_targets(app).is_empty() {
        return None;
    }
    let name = selected_repository(app).map_or_else(|| "Thread folder".to_owned(), |repo| repo.name);
    let button = kit::Button::new(name).variant("outline").size("xs").icon(&icons::FOLDER_GIT_2)
        .on_press(|s: &mut App| {
            s.ui.panel.diff.menu_open = false;
            s.ui.panel.diff.refs_combo.open = false;
            s.ui.panel.diff.repository_menu = !s.ui.panel.diff.repository_menu;
        }).build(t).expanded(app.ui.panel.diff.repository_menu);
    Some(row().w_full().px(8.0).pb(6.0).child(row().key(REPOSITORY_PICKER).child(button)))
}

fn repository_menu(app: &App, t: &T, layer: &mut Vec<El>) {
    if !git_scope(&app.ui.panel.diff.scope) {
        return;
    }
    let targets = crate::workspaces::repositories::diff_targets(app);
    if targets.is_empty() {
        return;
    }
    let selected = selected_repository(app);
    let mut menu = kit::Menu::new("diff-repository-menu").anchor(REPOSITORY_PICKER).width(220.0).open(true)
        .on_close(|s: &mut App| s.ui.panel.diff.repository_menu = false);
    if thread_folder_is_repo(app) != Some(false) {
        menu = menu.item(kit::MenuItem::new("Thread folder").radio(selected.is_none())
            .on_select(|s: &mut App| select_repository(s, None)));
    }
    for repo in targets {
        let path = repo.path;
        let active = selected.as_ref().is_some_and(|repo| repo.path == path);
        menu = menu.item(kit::MenuItem::new(repo.name).radio(active)
            .on_select(move |s: &mut App| select_repository(s, Some(path.clone()))));
    }
    menu.overlay(&kit::theme(t), layer);
}

fn select_repository(app: &mut App, path: Option<String>) {
    let ui = &mut app.ui.panel.diff;
    ui.repository_path = path;
    ui.repository_menu = false;
    if matches!(ui.scope, Scope::Commit(_)) {
        choose(app, Scope::Branch);
    }
    load(app);
}

pub(super) fn scene_repository_menu(app: &mut App) {
    app.ui.panel.diff.repository_menu = true;
}

fn scope_menu(app: &App, t: &T, layer: &mut Vec<El>) {
    use kit::{MenuEntry, MenuItem};
    let ui = &app.ui.panel.diff;
    let turns = turns(app);
    let current = turn_of(&ui.scope, &turns);
    let latest = matches!(ui.scope, Scope::Turn(_)) && current == turns.first().map(|t| t.count);
    let measure = |label: &str, font| rune::text::measure(label, &[], font, None).0.ceil();
    // The submenu sizes to its widest row, as web's does: the menu's padding and border, the
    // item's padding, label, gap-2, time, and the radio's check.
    let turns_w = turns.iter().map(|turn| measure(&format!("Turn {}", turn.count), theme::TEXT_SM) + 8.0 + measure(&clock(app, turn.at), theme::TEXT_XS)).fold(0.0, f32::max) + 60.0;
    let turn_entries: Vec<MenuEntry> = turns
        .iter()
        .map(|turn| {
            let n = turn.count;
            MenuEntry::item(
                MenuItem::new(format!("Turn {n}"))
                    .radio(matches!(ui.scope, Scope::Turn(_)) && current == Some(n))
                    // `ml-auto text-xs tabular-nums text-muted-foreground`, not a shortcut's style.
                    .trailing(text(clock(app, turn.at)).font(theme::TEXT_XS).color(t.c.contrast_muted_foreground))
                    .on_select(move |s: &mut App| {
                        open_turn(s, n);
                        load(s);
                    }),
            )
        })
        .collect();
    let now = data::now_ms();
    let mut commit_entries: Vec<MenuEntry> = vec![];
    let note = |label: String| MenuEntry::item(MenuItem::new(label).disabled(true));
    let access = crate::chat::details::access(app, "filesystem:read");
    match &ui.commits {
        Some(Ok(_)) | None if access == crate::chat::details::Access::Pending => commit_entries.push(note("Checking file access...".into())),
        Some(Ok(_)) | None if access == crate::chat::details::Access::Denied => commit_entries.push(note("This connection cannot read local diffs.".into())),
        None => commit_entries.push(note("Loading commits...".into())),
        Some(Err(e)) => commit_entries.push(note(e.clone())),
        Some(Ok((commits, truncated))) => {
            for c in commits {
                let sha = c.sha.clone();
                commit_entries.push(MenuEntry::item(
                    MenuItem::new(c.subject.clone())
                        .radio(ui.scope == Scope::Commit(sha.clone()))
                        .shortcut(crate::shell::sidebar::logic::relative_label(c.at, now))
                        .trailing(sha_link(app, t, &sha).px(8.0))
                        .on_select(move |s: &mut App| select(s, Scope::Commit(sha.clone()))),
                ));
            }
            if commits.is_empty() {
                commit_entries.push(note("No commits on this branch.".into()));
            } else if *truncated {
                commit_entries.push(note(format!("Showing latest {} commits", commits.len())));
            }
        }
    }
    let sub = ui.sub;
    kit::Menu::new("panel-diff-scope-menu")
        .anchor(SCOPE_KEY)
        .placement(kit::Placement::BottomStart)
        .min_width(180.0)
        .open(true)
        .on_close(|s: &mut App| {
            s.ui.panel.diff.menu_open = false;
            s.ui.panel.diff.sub = None;
        })
        .item(MenuItem::new("Changes").radio(ui.scope == Scope::Branch).on_select(|s: &mut App| select(s, Scope::Branch)))
        .item(MenuItem::new("Uncommitted").radio(ui.scope == Scope::Unstaged).on_select(|s: &mut App| select(s, Scope::Unstaged)))
        .item(MenuItem::new("Latest turn").radio(latest).on_select(|s: &mut App| select(s, latest_turn(s))))
        .item(MenuItem::new("Turn").submenu(turn_entries, sub == Some(Sub::Turns)).submenu_min_width(turns_w.max(160.0)).on_submenu_change(|s: &mut App, on| {
            s.ui.panel.diff.sub = if on { Some(Sub::Turns) } else { None };
        }))
        .item(MenuItem::new("Commits").submenu(commit_entries, sub == Some(Sub::Commits)).submenu_min_width(320.0).on_submenu_change(|s: &mut App, on| {
            s.ui.panel.diff.sub = if on { Some(Sub::Commits) } else { None };
            if on {
                load_commits(s);
            }
        }))
        .overlay(&kit::theme(t), layer);
}

pub fn overlays(app: &App, t: &T) -> Vec<El> {
    let mut layer = vec![];
    let ui = &app.ui.panel.diff;
    if ui.menu_open {
        scope_menu(app, t, &mut layer);
    }
    if ui.repository_menu {
        repository_menu(app, t, &mut layer);
    }
    if ui.refs_combo.open && ui.scope == Scope::Branch {
        refs_combo(app, t, &mut layer);
    }
    layer
}

pub fn fixture(app: &mut App) {
    let value: Value = serde_json::from_str(include_str!("../../../fixtures/panel/diff.json")).unwrap();
    let ui = &mut app.ui.panel.diff;
    let mut files = rune_kit::diff::parse(value["diff"].as_str().unwrap());
    files.sort_by(|a, b| a.path().cmp(b.path()));
    ui.files = files;
    ui.touched = true;
    ui.shown = Some(ui.scope.clone());
    apply(app);
}

pub(super) fn hide_tests_fixture(app: &mut App) {
    fixture(app);
    let patch = "diff --git a/src/greet.test.ts b/src/greet.test.ts\n--- a/src/greet.test.ts\n+++ b/src/greet.test.ts\n@@ -1 +1 @@\n-expect(greet()).toBe('hi')\n+expect(greet()).toBe('hello')\n";
    app.ui.panel.diff.files.extend(rune_kit::diff::parse(patch));
    apply(app);
    app.ui.panel.diff.state.set_all_collapsed(false);
}

/// Several files across folders, every one expanded and the file tree open, for headless scenes.
pub fn tree_fixture(app: &mut App) {
    let mut diff = String::from("diff --git a/src/greet.ts b/src/greet.ts\nindex 1234567..abcdef0 100644\n--- a/src/greet.ts\n+++ b/src/greet.ts\n");
    diff += "@@ -3,4 +3,5 @@\n export function greet(name: string) {\n-  return \"Hello \" + name;\n+  const message = `Hello, ${name}!`;\n+  return message;\n }\n \n";
    diff += "@@ -40,3 +41,3 @@\n export function farewell(name: string) {\n-  return \"Bye \" + name;\n+  return `Goodbye, ${name}.`;\n }\n";
    diff += "diff --git a/src/components/Button.tsx b/src/components/Button.tsx\nnew file mode 100644\n--- /dev/null\n+++ b/src/components/Button.tsx\n@@ -0,0 +1,3 @@\n+export function Button() {\n+  return <button type=\"button\" />;\n+}\n";
    diff += "diff --git a/package.json b/package.json\n--- a/package.json\n+++ b/package.json\n@@ -2,3 +2,3 @@\n   \"name\": \"greeter\",\n-  \"version\": \"1.0.0\",\n+  \"version\": \"1.1.0\",\n   \"type\": \"module\"\n";
    diff += "diff --git a/Cargo.toml b/Cargo.toml\n--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,2 +1,3 @@\n [package]\n name = \"greeter\"\n+edition = \"2024\"\n";
    diff += "diff --git a/.github/workflows/ci.yaml b/.github/workflows/ci.yaml\nnew file mode 100644\n--- /dev/null\n+++ b/.github/workflows/ci.yaml\n@@ -0,0 +1,2 @@\n+name: ci\n+on: push\n";
    diff += "diff --git a/docs/old-guide.md b/docs/old-guide.md\ndeleted file mode 100644\n--- a/docs/old-guide.md\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-# Guide\n-Old.\n";
    diff += "diff --git a/docs/intro.md b/docs/guide.md\nsimilarity index 100%\nrename from docs/intro.md\nrename to docs/guide.md\n";
    let mut files = rune_kit::diff::parse(&diff);
    files.sort_by(|a, b| a.path().cmp(b.path()));
    let ui = &mut app.ui.panel.diff;
    ui.files = files;
    ui.touched = true;
    ui.shown = Some(ui.scope.clone());
    ui.tree_open = true;
    apply(app);
    app.ui.panel.diff.state.set_all_collapsed(false);
}

pub(super) fn test_filter_fixture(app: &mut App, hidden: bool) {
    tree_fixture(app);
    let patch = "diff --git a/src/greet.test.ts b/src/greet.test.ts\n--- a/src/greet.test.ts\n+++ b/src/greet.test.ts\n@@ -1 +1 @@\n-expect(greet('World')).toBe('Hello World');\n+expect(greet('World')).toBe('Hello, World!');\n";
    app.ui.panel.diff.files.extend(rune_kit::diff::parse(patch));
    app.client_settings.values.insert(HIDE_TESTS_KEY.into(), json!(hidden));
    apply(app);
}

/// Three files of forty changed lines each, expanded, so a scroll pins a file's header.
pub fn long_fixture(app: &mut App) {
    let mut diff = String::new();
    for name in ["src/alpha.ts", "src/beta.ts", "src/gamma.ts"] {
        diff += &format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1,40 +1,40 @@\n");
        for n in 1..=40 {
            diff += &format!("-export const value{n} = {n};\n+export const value{n} = {};\n", n * 2);
        }
    }
    let ui = &mut app.ui.panel.diff;
    ui.files = rune_kit::diff::parse(&diff);
    ui.touched = true;
    ui.shown = Some(ui.scope.clone());
    apply(app);
    app.ui.panel.diff.state.set_all_collapsed(false);
}

/// The tree fixture with a binary image, a partial file, a sent review comment and an open
/// draft, for headless scenes.
pub fn review_fixture(app: &mut App) {
    tree_fixture(app);
    let ui = &mut app.ui.panel.diff;
    ui.files.extend(rune_kit::diff::parse("diff --git a/assets/logo.png b/assets/logo.png\nindex 1234567..abcdef0 100644\nBinary files a/assets/logo.png and b/assets/logo.png differ\n"));
    ui.files.sort_by(|a, b| a.path().cmp(b.path()));
    ui.partial.insert("src/greet.ts".into());
    ui.tree_open = false;
    apply(app);
    app.ui.panel.diff.state.set_all_collapsed(false);
    comments::fixture(app);
}

/// The scope menu open on its Turn submenu over three checkpointed turns, for headless scenes.
pub fn turns_fixture(app: &mut App) {
    fixture(app);
    if let Some((thread, _)) = super::diff_context(app)
        && let crate::data::Source::Fixture(state) = &mut app.src
        && let Some(view) = state.thread_views.get_mut(&thread)
    {
        let at = ["2026-03-10T09:12:00Z", "2026-03-10T10:40:00Z", "2026-03-10T11:58:00Z"];
        view.projection["checkpoints"] = at.iter().enumerate().map(|(i, at)| serde_json::json!({"checkpointTurnCount": i + 1, "capturedAt": at})).collect();
    }
    let ui = &mut app.ui.panel.diff;
    (ui.menu_open, ui.sub) = (true, Some(Sub::Turns));
}

/// The fixture as a cut preview still listing untracked files, for headless scenes.
pub fn banners_fixture(app: &mut App) {
    fixture(app);
    let source = &mut app.ui.panel.diff.source;
    source.truncated = true;
    source.incomplete = true;
}

/// The persisted layout setting, which other clients may change too, and the wrap toggle.
fn sync_settings(app: &mut App) {
    let split = app.client_settings.values.get("diffLayout").and_then(Value::as_str) == Some("split");
    let wrap = wrap_on(app);
    let st = &mut app.ui.panel.diff.state;
    st.set_mode(if split { DiffMode::Split } else { DiffMode::Unified });
    st.set_wrap(wrap);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_pills_take_the_file_types_base_glyph() {
        assert_eq!(file_glyph("Dockerfile").name, "file-tree-builtin-docker-0");
        assert_eq!(file_glyph("notes.xyz").name, "file-tree-builtin-default-0", "types keep their shapes");
    }

    #[test]
    fn tree_icons_resolve_in_pierres_order_with_web_overrides_untinted() {
        let mark = |path: &str| file_icons::for_path(path).iter().map(|(glyph, light, dark)| (glyph.name, *light, *dark)).collect::<Vec<_>>();
        // T3's own file names win and carry no token, so they keep the muted icon colour.
        assert_eq!(mark("package.json"), [("file-tree-builtin-npm-0", "#84848a", "#84848a")]);
        assert_eq!(mark("apps/web/tsconfig.json"), [("file-tree-builtin-typescript-0", "#84848a", "#84848a")]);
        assert_eq!(mark("pnpm-lock.yaml").len(), 2);
        // T3's extensions, then Pierre's names, the complete set's overrides and extensions.
        assert_eq!(mark("Cargo.toml")[0].0, "t3-file-icon-toml-0");
        assert_eq!(mark("Dockerfile"), [("file-tree-builtin-docker-0", "#1a85d4", "#69b1ff")]);
        assert_eq!(mark("src/App.tsx")[0].0, "file-tree-builtin-react-0");
        assert_eq!(mark("types/index.d.ts"), [("file-tree-builtin-typescript-0", "#1a85d4", "#69b1ff")]);
        assert_eq!(mark(".github/ci.yaml"), [("file-tree-builtin-yml-0", "#d52c36", "#ff6762")]);
        assert_eq!(mark("notes.xyz"), [("file-tree-builtin-default-0", "#84848a", "#adadb1")]);
    }

    #[test]
    fn tool_call_patches_gain_headers_and_wrap_raw_contents() {
        let item = |diff: &str, op: &str| json!({ "fileName": "src/a.rs", "diffStr": diff, "changes": [{ "path": "src/a.rs", "operation": op }] });
        let hunk = "@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(tool_patch(&item(hunk, "update")).0, format!("diff --git \"a/src/a.rs\" \"b/src/a.rs\"\n--- \"a/src/a.rs\"\n+++ \"b/src/a.rs\"\n{hunk}"));
        let whole = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(tool_patch(&item(whole, "update")).0, whole);
        // An added file's contents become one added hunk; a cut patch says so.
        let (added, cut) = tool_patch(&item("one\ntwo\n… output truncated for transport", "add"));
        assert!(cut);
        assert_eq!(added, "diff --git \"a/src/a.rs\" \"b/src/a.rs\"\n--- /dev/null\n+++ \"b/src/a.rs\"\n@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file\n");
        let files = rune_kit::diff::parse(&added);
        assert_eq!((files.len(), files[0].path(), files[0].additions()), (1, "src/a.rs", 2));
        assert_eq!(tool_patch(&item("", "update")).0, "");
        // Without a diff, the recorded contents show instead; an empty add reads as empty.
        assert_eq!(tool_content(&item(hunk, "update")), (vec![], false));
        let recorded = json!({"diffStr": "", "oldStr": "a", "newStr": "b… output truncated for transport".replace('…', "\n…"), "changes": [{"operation": "update"}]});
        assert_eq!(tool_content(&recorded), (vec![("Recorded content before", "a".into()), ("Recorded content after", "b".into())], true));
        let added = json!({"diffStr": "", "changes": [{"operation": "add"}]});
        assert_eq!(tool_content(&added), (vec![("Recorded content after", String::new())], false));
        assert_eq!(tool_content(&json!({"changes": [{"operation": "add"}]})), (vec![], false), "no diff at all is not empty content");
    }

    #[test]
    fn base_refs_pair_each_branch_with_its_origin_twin() {
        let local = |n: &str| -> (String, Option<String>) { (n.to_string(), None) };
        let remote = |n: &str, r: &str| (n.to_string(), Some(r.to_string()));
        let refs = [local("main"), remote("upstream/main", "upstream"), remote("origin/main", "origin"), remote("origin/release", "origin"), local("wip")];
        let choices = base_choices(&refs, None);
        let rows: Vec<(&str, Option<&str>, Option<&str>)> = choices.iter().map(|c| (c.label.as_str(), c.local.as_deref(), c.remote.as_deref())).collect();
        assert_eq!(
            rows,
            [
                ("main", Some("main"), Some("origin/main")),
                ("wip", Some("wip"), None),
                ("upstream/main", None, Some("upstream/main")),
                ("origin/release", None, Some("origin/release")),
            ]
        );
        assert_eq!(choices[0].value(None), "main");
        assert_eq!(choices[0].value(Some("origin/main")), "origin/main");
        assert_eq!(choices[3].value(Some("main")), "origin/release");
        // The thread's own branch isn't a base; its remote twin still is.
        let labels: Vec<String> = base_choices(&refs, Some("main")).into_iter().map(|c| c.label).collect();
        assert_eq!(labels, ["wip", "upstream/main", "origin/main", "origin/release"]);
    }

    #[test]
    fn git_requests_use_the_worktree_of_the_selected_repository() {
        let mut app = App::new();
        (crate::shell::SCENES[1].1)(&mut app);
        crate::workspaces::repositories::scene(&mut app);
        let targets = crate::workspaces::repositories::diff_targets(&app);
        assert_eq!(targets.len(), 2);
        assert_eq!(selected_repository(&app).unwrap().cwd, targets[0].cwd);
        let (mut net, sent) = s5_net::Net::in_memory_sent("http://local.test");
        *net.state_mut() = app.state().clone();
        app.src = crate::data::Source::Live(net);

        app.ui.panel.diff.scope = Scope::Unstaged;
        select_repository(&mut app, Some(targets[1].path.clone()));
        let (_, method, parameters) = sent.requests().pop().unwrap();
        assert_eq!(method, "review.getDiffPreview");
        assert_eq!(parameters["cwd"], targets[1].cwd);
        assert_eq!(parameters["sourceKind"], "working-tree");
        assert_eq!(repository_file(&app, "src/main.rs"), Some(format!("{}/src/main.rs", targets[1].cwd)));
        assert_eq!(repository_file(&app, "../outside.rs"), None);
    }

    #[test]
    fn git_scopes_ask_for_their_source_like_web() {
        let branch = preview_request("/r", &Scope::Branch, Some("main"), true);
        assert_eq!(branch, json!({ "cwd": "/r", "ignoreWhitespace": true, "baseRef": "main", "sourceKind": "branch-range" }));
        let unstaged = preview_request("/r", &Scope::Unstaged, Some("main"), false);
        assert_eq!(unstaged, json!({ "cwd": "/r", "ignoreWhitespace": false, "sourceKind": "working-tree" }));
        let commit = preview_request("/r", &Scope::Commit("abc".into()), None, true);
        assert_eq!(commit, json!({ "cwd": "/r", "ignoreWhitespace": true, "commitSha": "abc" }));
        assert_eq!(source_kind(&Scope::Commit("abc".into())), "commit");
    }

    #[test]
    fn turns_are_newest_first_once_each_and_a_gone_turn_falls_back_to_latest() {
        let rows = vec![
            json!({ "appRunOrdinal": 1, "capturedAt": "2026-01-01T09:00:00Z" }),
            json!({ "appRunOrdinal": 2, "capturedAt": "2026-01-01T10:00:00Z" }),
            json!({ "appRunOrdinal": 2, "capturedAt": "2026-01-01T10:05:00Z" }),
            json!({ "appRunOrdinal": null }),
        ];
        let turns = turn_list(&rows);
        assert_eq!(turns.iter().map(|t| t.count).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(turns[0].at, data::iso_ms("2026-01-01T10:05:00Z").unwrap());
        assert_eq!(turn_of(&Scope::Turn(None), &turns), Some(2));
        assert_eq!(turn_of(&Scope::Turn(Some(1)), &turns), Some(1));
        assert_eq!(turn_of(&Scope::Turn(Some(9)), &turns), Some(2));
        assert_eq!((clock_at(0, true), clock_at(13 * 3_600_000 + 5 * 60_000, true)), ("12:00 AM".into(), "1:05 PM".into()));
        assert_eq!(clock_at(13 * 3_600_000 + 5 * 60_000, false), "13:05");
        assert_eq!(turn_of(&Scope::Branch, &turns), None);
    }

    #[test]
    fn a_cut_patch_refetches_the_files_it_lacks_or_cut_short() {
        let patch = "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1,2 @@\n-x\n+y\n+z\ndiff --git a/b.ts b/b.ts\nnew file mode 100644\n--- /dev/null\n+++ b/b.ts\n@@ -0,0 +1,3 @@\n+1\n";
        let files = rune_kit::diff::parse(patch);
        let stat = |path: &str, additions, deletions| FileStat { path: path.into(), previous: None, additions, deletions };
        let meta = vec![stat("a.ts", 2, 1), stat("b.ts", 3, 0), stat("c.ts", 4, 0)];
        let paths: Vec<String> = incomplete(&files, &meta).into_iter().map(|f| f.path).collect();
        assert_eq!(paths, vec!["b.ts", "c.ts"]);
        let src = json!({ "files": [{ "path": "n.ts", "previousPath": "o.ts", "additions": 1, "deletions": 2 }] });
        assert_eq!(file_stats(&src), vec![FileStat { path: "n.ts".into(), previous: Some("o.ts".into()), additions: 1, deletions: 2 }]);

        assert_eq!((tree_width(40.0, 800.0), tree_width(300.0, 800.0), tree_width(900.0, 800.0)), (160.0, 300.0, 544.0));
        assert_eq!((tree_width(900.0, 2000.0), tree_width(300.0, 300.0)), (560.0, 160.0));

        let mut source = Source { incomplete: true, ..Source::default() };
        assert_eq!(empty_note(&source), "No patch available for this selection.");
        assert_eq!(incomplete_note(&source), "Showing tracked changes. Checking untracked files...");
        source.failed = true;
        assert!(incomplete_note(&source).contains("Untracked changes could not be loaded. Refresh to retry."));
        assert_eq!(empty_note(&Source::default()), "No net changes in this selection.");
    }

    #[test]
    fn a_files_failed_patch_waits_for_its_retry_then_joins_the_others() {
        let mut ui = Ui::default();
        let scope = Scope::Unstaged;
        let stat = FileStat { path: "big.ts".into(), previous: None, additions: 4, deletions: 1 };
        file_answered(&mut ui, &scope, stat.clone(), Err(json!("timed out")));
        file_answered(&mut ui, &scope, stat.clone(), Err(json!("timed out")));
        assert_eq!(ui.failed_files, vec![stat.clone()], "one retry per file");
        assert!(ui.source.failed);
        let patch = "diff --git a/big.ts b/big.ts\n--- a/big.ts\n+++ b/big.ts\n@@ -1 +1 @@\n-x\n+y\n";
        file_answered(&mut ui, &scope, stat, Ok(json!({"sources": [{"kind": "working-tree", "diff": patch}]})));
        assert!(ui.failed_files.is_empty() && !ui.source.failed);
        assert_eq!(ui.files.iter().map(FileDiff::path).collect::<Vec<_>>(), ["big.ts"]);
    }

    #[test]
    fn a_file_keeps_its_fold_while_out_of_the_list_and_newcomers_take_the_default() {
        let patch = |paths: &[&str]| rune_kit::diff::parse(&paths.iter().map(|p| format!("diff --git a/{p} b/{p}\n--- a/{p}\n+++ b/{p}\n@@ -1 +1 @@\n-x\n+y\n")).collect::<String>());
        let mut folds = HashMap::new();
        let mut state = DiffState::new(vec![]);
        let ab = patch(&["a.ts", "b.ts"]);
        let collapsed = collapsed_for(&mut folds, &state, false, &ab, true);
        state.set_files(ab, &collapsed);
        assert_eq!(state.collapsed_paths(), vec!["a.ts", "b.ts"]);
        state.set_collapsed(0, false);
        let b = patch(&["b.ts"]);
        let collapsed = collapsed_for(&mut folds, &state, true, &b, true);
        state.set_files(b, &collapsed);
        let abc = patch(&["a.ts", "b.ts", "c.ts"]);
        assert_eq!(collapsed_for(&mut folds, &state, true, &abc, true), vec!["b.ts", "c.ts"]);

        // Each thread's scope gets its folds back when it shows again.
        let mut ui = Ui { shown: Some(Scope::Branch), folds, ..Ui::default() };
        remember(&mut ui, "t1");
        recall(&mut ui, "t1", &Scope::Unstaged);
        assert!(ui.folds.is_empty() && !ui.touched);
        recall(&mut ui, "t1", &Scope::Branch);
        assert_eq!(ui.folds.get("a.ts"), Some(&false));
        recall(&mut ui, "t2", &Scope::Branch);
        assert!(ui.folds.is_empty());
    }

    #[test]
    fn test_files_match_web_and_generated_files_never_do() {
        for path in [
            "src/a.test.ts", "src/a.spec.tsx", "pkg/a_test.go", "tests/helpers.rs", "app/__tests__/x.js", "test_api.py",
            "conftest.py", "vitest.setup.ts", "src/FooTest.java", "src/FooSpec.scala", "a/__mocks__/b.ts", "x.snap",
            "src/user.fixture.json", "mockServer.ts", "evals/run.ts",
        ] {
            assert!(is_test_file(path), "{path}");
        }
        for path in ["src/main.rs", "src/latest.ts", "src/contest.py", "pnpm-lock.yaml", "dist/a.test.js", "src/mockingbird.ts", "src/footest.java"] {
            assert!(!is_test_file(path), "{path}");
        }
    }

    #[test]
    fn test_filter_applies_to_both_loaded_diffs_and_survives_workspace_reset() {
        let mut app = App::new();
        app.client_settings.error = Some("Fixture settings are read-only".into());
        test_filter_fixture(&mut app, false);
        app.ui.pages.detail.files = Some(app.ui.panel.diff.files.clone());
        crate::pages::pr_code::refresh_test_filter(&mut app);

        for hidden in [true, false] {
            set_hide_test_files(&mut app, hidden);
            assert_eq!(app.client_settings.values[HIDE_TESTS_KEY], json!(hidden));
            assert_eq!(app.ui.panel.diff.state.files().iter().any(|f| is_test_file(f.path())), !hidden);
            assert_eq!(crate::pages::pr_code::test_file_shown(&app), !hidden);
        }
        set_hide_test_files(&mut app, true);
        reset(&mut app, "thread");
        fixture(&mut app);
        assert!(hide_test_files(&app));
        assert!(app.ui.panel.diff.state.files().iter().all(|f| !is_test_file(f.path())));
    }

    #[test]
    fn the_tree_joins_single_folder_chains_and_folds() {
        let paths = ["README.md", "apps/web/src/a.ts", "apps/web/src/b.ts", "apps/server/c.ts"];
        let rows = tree_rows(&paths, &HashSet::new());
        let shape: Vec<(u32, &str)> = rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
        assert_eq!(shape, vec![(0, "README.md"), (0, "apps"), (1, "web/src"), (2, "a.ts"), (2, "b.ts"), (1, "server"), (2, "c.ts")]);
        assert_eq!(rows[3].file, Some(1));
        let folded = HashSet::from(["apps/web/src".to_string()]);
        let rows = tree_rows(&paths, &folded);
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["README.md", "apps", "web/src", "server", "c.ts"]);
        assert_eq!(all_dirs(&paths), HashSet::from(["apps".to_string(), "apps/web/src".to_string(), "apps/server".to_string()]));
    }

    #[test]
    fn commit_links_follow_the_hosts_routes() {
        let sha = "ABCDEF1234";
        let github = json!({"provider": "github", "canonicalKey": "github.com/s5labs/demo", "locator": {"remoteUrl": "git@github.com:s5labs/demo.git"}});
        assert_eq!(commit_url(&github, sha).as_deref(), Some("https://github.com/s5labs/demo/commit/abcdef1234"));
        let gitlab = json!({"provider": "gitlab", "canonicalKey": "gitlab.example.com/group/sub/repo", "locator": {"remoteUrl": "https://me:secret@gitlab.example.com:8443/group/sub/repo.git"}});
        assert_eq!(commit_url(&gitlab, sha).as_deref(), Some("https://gitlab.example.com:8443/group/sub/repo/-/commit/abcdef1234"));
        let web = json!({"provider": "bitbucket", "canonicalKey": "bitbucket.org/team/repo", "webUrl": "https://bitbucket.org/team/repo/", "locator": {"remoteUrl": ""}});
        assert_eq!(commit_url(&web, sha).as_deref(), Some("https://bitbucket.org/team/repo/commits/abcdef1234"));
        assert_eq!(commit_url(&json!({"canonicalKey": "github.com/a/b", "locator": {"remoteUrl": ""}}), sha), None, "no provider, no link");
        assert_eq!(commit_url(&json!({"provider": "github", "canonicalKey": "github.com/a/b/c"}), sha), None);
        assert_eq!(commit_url(&Value::Null, sha), None);
    }

    #[test]
    fn file_headers_count_like_pierre_unless_patches_load_per_file() {
        let mut ui = Ui::default();
        let shown = |ui: &Ui, a, d| header_counts(ui, a, d).into_iter().map(|(_, s)| s).collect::<Vec<_>>();
        assert_eq!(shown(&ui, 1200, 3), ["-3", "+1,200"], "FAILED: deletions first");
        assert_eq!(shown(&ui, 4, 0), ["+4"]);
        assert_eq!(shown(&ui, 0, 0), ["-0", "+0"], "FAILED: a pure rename shows both zeros");
        ui.source.kind = Some("working-tree".into());
        ui.source.incomplete = true;
        assert_eq!(shown(&ui, 1200, 0), ["+1.2k", "-0"]);
    }

    #[test]
    fn counts_compact_like_web() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1000), "1k");
        assert_eq!(compact(1260), "1.3k");
        assert_eq!(compact(12_400), "12k");
        assert_eq!(compact(999_600), "1m");
        assert_eq!(compact(2_000_000), "2m");
    }
}
