use crate::{
    App, data, icons, kit,
    theme::{self, AlphaMul, T},
};
use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, icon, row, text, text_input};
use serde_json::{Value, json};
use super::Surface;
use super::file_preview::{self as fp, Kind};
use super::file_viewers::{self as viewers, Viewer};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// The web's `FileSaveCoordinator` debounce.
const DEBOUNCE: Duration = Duration::from_millis(500);
/// The web's `PROJECT_PATH_SEARCH_DEBOUNCE_MS`-style pause before a search goes out.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const SEARCH_LIMIT: usize = 200;
/// The code size (web's `--diffs-font-size`) on Pierre's fixed 20 px lines.
fn code(t: &T) -> TextStyle {
    theme::mono(TextStyle::new(t.code, 400.).lh(20.))
}

/// A write in flight (`id`), or queued behind one to the same file (`None`).
struct Write {
    id: Option<u64>,
    environment: String,
    cwd: String,
    path: String,
    contents: String,
}

pub struct Ui {
    /// Each loaded folder's entries (`projects.listEntries`), by folder path ("" is the root).
    dirs: HashMap<String, Vec<Value>>,
    /// Folder listings in flight.
    listings: Vec<(u64, String)>,
    expanded: HashSet<String>,
    /// Expand all: folders that load while it is on open too.
    expand_all: bool,
    query: TextEdit,
    search_due: Option<Instant>,
    searching: Option<(u64, String)>,
    /// `projects.searchEntries` for the query: matches and whether more exist.
    found: Option<(String, Vec<Value>, bool)>,
    /// A row's right-click menu: the path and where it opened.
    menu: Option<(String, (f32, f32))>,
    pub(super) selected: String,
    environment: String,
    cwd: String,
    reading: Option<u64>,
    editor: TextEdit,
    /// What the server has, as last read or confirmed.
    saved: String,
    /// The newest contents handed to a write, so an unchanged draft isn't written twice.
    sent: String,
    truncated: bool,
    numbers: String,
    /// Bumped on every text change, for the wrapped gutter's cache.
    rev: u64,
    /// `numbers` laid out beside wrapped lines, for (rev, width, cell width).
    gutter: std::cell::RefCell<Option<((u64, u32, u32), String)>>,
    columns: usize,
    due: Option<Instant>,
    writes: Vec<Write>,
    /// Drafts whose write failed or waits for write access, by environment, cwd and path.
    unsaved: HashMap<(String, String, String), String>,
    /// Whether the open file's environment could write when last polled.
    writable: bool,
    /// The open path is a folder: its read said `path_not_file`, or a trail leads below it.
    folder: bool,
    /// The host folder the explorer lists (`hostFolderPath`); `None` lists the workspace.
    root: Option<String>,
    /// Scroll the breadcrumbs to the deepest crumb, then to the current one (web's effect on
    /// every path or trail change).
    reveal_crumb: bool,
    /// A breadcrumb's folder menu: the crumb it opened from and the folder it lists.
    crumb_menu: Option<(String, String)>,
    /// Folder listings that failed, and folders the workspace index lists only in part.
    listing_failed: HashMap<String, String>,
    partial: HashSet<String>,
    /// Scroll the open path's tree row and breadcrumb into view once its folder lists.
    reveal_row: bool,
    /// The explorer's width while its handle drags.
    explorer_drag: Option<f32>,
    save_error: Option<String>,
    error: Option<String>,
    /// Why the open file could not be read; the tree's own failures stay in `error`.
    read_failure: Option<ReadFailure>,
    /// The search match to mark and centre in the open file.
    pub(super) line: Option<usize>,
    pub(super) reveal: bool,
    pub(super) viewer: Option<Viewer>,
    image: Option<Image>,
    /// Decodes previews off the UI thread, as the sidebar's favicons do.
    images: Option<rune::ImageCache>,
    /// The open file's rendered/source choice; `None` follows its kind (tables render).
    rendered: Option<bool>,
    /// Word wrap toggled away from the `wordWrap` setting.
    wrap: Option<bool>,
    copied: Option<Instant>,
    byte_length: u64,
    /// No text to show: a binary read, or a format Rune cannot draw.
    binary: bool,
    table: Option<fp::Table>,
    notebook: Option<Result<fp::Notebook, String>>,
    /// The open file's asset URL in flight and what it is for.
    asset: Option<(u64, AssetUse)>,
    /// Why the last Save file download failed, set off the UI thread.
    save_failed: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

enum AssetUse {
    External,
    Save(std::path::PathBuf),
}

type Download = std::sync::Arc<std::sync::Mutex<Option<Option<Vec<u8>>>>>;

/// An image file shown as a picture, from a served asset URL rather than `projects.readFile`.
struct Image {
    request: Option<u64>,
    url: Option<String>,
    download: Download,
    decoded: Option<rune::Image>,
    zoom: Option<f32>,
    /// SVGs rasterize at twice their own size, so they draw at half their pixel size.
    svg: bool,
    failed: bool,
}

/// `WORKSPACE_IMAGE_PREVIEW_EXTENSIONS` (packages/shared/src/mediaPreview.ts).
const IMAGE_EXTENSIONS: [&str; 13] = [".avif", ".bmp", ".gif", ".ico", ".heic", ".heif", ".jpeg", ".jpg", ".png", ".svg", ".tif", ".tiff", ".webp"];

fn is_image(path: &str) -> bool {
    let path = path.to_lowercase();
    IMAGE_EXTENSIONS.iter().any(|e| path.ends_with(e))
}

#[derive(Debug, PartialEq)]
struct ReadFailure {
    message: String,
    attempted: Option<String>,
    cwd: String,
}

fn failure(cause: &Value) -> &Value {
    cause.as_array().and_then(|c| c.iter().find(|r| r["_tag"] == "Fail")).map_or(cause, |r| &r["error"])
}

/// What the web's failed file preview shows: the message, the path the server tried, and the
/// workspace it read from.
fn read_failure(cause: &Value, cwd: &str) -> ReadFailure {
    let error = failure(cause);
    ReadFailure {
        message: read_error(cause),
        attempted: error["resolvedPath"].as_str().or(error["operationPath"].as_str()).map(str::to_owned),
        cwd: error["cwd"].as_str().unwrap_or(cwd).to_owned(),
    }
}

/// `filePreviewReadErrorMessage`, from the `ProjectReadFileError` in a failed reply's cause.
fn read_error(cause: &Value) -> String {
    let error = failure(cause);
    match error["failure"].as_str() {
        Some("path_not_file") => "The path is a directory or special file, not a regular file.".into(),
        Some("binary_file") => "The file is binary and cannot be displayed as text.".into(),
        Some("workspace_path_outside_root") => "The requested path is outside the workspace.".into(),
        Some("resolved_path_outside_root") => "The path resolves to a location outside the workspace.".into(),
        Some("operation_failed") if error["operation"] == "realpath-workspace-root" => "The workspace folder could not be accessed.".into(),
        Some("operation_failed") => "The file could not be accessed or read. It may be missing or inaccessible.".into(),
        _ => crate::shell::palette::error_message(cause, "The file could not be read."),
    }
}
impl Default for Ui {
    fn default() -> Self {
        Self {
            dirs: HashMap::new(),
            listings: vec![],
            expanded: HashSet::new(),
            expand_all: false,
            query: TextEdit::new(""),
            search_due: None,
            searching: None,
            found: None,
            menu: None,
            selected: String::new(),
            environment: String::new(),
            cwd: String::new(),
            reading: None,
            editor: TextEdit::new(""),
            saved: String::new(),
            sent: String::new(),
            truncated: false,
            numbers: String::new(),
            rev: 0,
            gutter: Default::default(),
            columns: 0,
            due: None,
            writes: vec![],
            unsaved: HashMap::new(),
            writable: true,
            folder: false,
            root: None,
            reveal_crumb: false,
            crumb_menu: None,
            listing_failed: HashMap::new(),
            partial: HashSet::new(),
            reveal_row: false,
            explorer_drag: None,
            save_error: None,
            error: None,
            read_failure: None,
            line: None,
            reveal: false,
            viewer: None,
            image: None,
            images: None,
            rendered: None,
            wrap: None,
            copied: None,
            byte_length: 0,
            binary: false,
            table: None,
            notebook: None,
            asset: None,
            save_failed: Default::default(),
        }
    }
}

/// Lists one folder's entries into the tree.
pub fn load(app: &mut App, directory: String) {
    let Some(cwd) = tree_cwd(app) else {
        return;
    };
    let ui = &mut app.ui.panel.files;
    if ui.listings.iter().any(|(_, d)| *d == directory) {
        return;
    }
    if let Some(id) = app.src.net().map(|n| n.request("projects.listEntries", json!({"cwd":cwd,"directoryPath":directory}))) {
        app.ui.panel.files.listings.push((id, directory));
    }
    app.ui.panel.files.error = None;
}

/// Where the explorer lists from: the open host folder, else the workspace.
fn tree_cwd(app: &App) -> Option<String> {
    app.ui.panel.files.root.clone().or_else(|| super::workspace(app))
}

/// Points the explorer at a host folder or back at the workspace, starting its tree afresh as web
/// remounts `FileBrowserPanel` for a new cwd.
fn set_root(app: &mut App, root: Option<String>) {
    let ui = &mut app.ui.panel.files;
    if ui.root == root {
        return;
    }
    ui.root = root;
    ui.dirs.clear();
    ui.listings.clear();
    ui.expanded.clear();
    ui.expand_all = false;
    ui.listing_failed.clear();
    ui.partial.clear();
    ui.query = TextEdit::new("");
    ui.found = None;
    ui.searching = None;
    ui.search_due = None;
    ui.error = None;
    load(app, String::new());
}

/// `joinHostPath`: a host folder's entry as the host path it opens.
fn join_host(folder: &str, relative: &str) -> String {
    let windows = folder.starts_with("\\\\") || matches!(folder.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic());
    let sep = if windows { "\\" } else { "/" };
    let base = if folder.ends_with(sep) { folder.to_owned() } else { format!("{folder}{sep}") };
    base + &relative.split('/').collect::<Vec<_>>().join(sep)
}

/// `isListableHostFolder`: a UNC server lists no folder; its shares do.
fn listable_host(path: &str) -> bool {
    let unc_server = path.strip_prefix("\\\\").is_some_and(|rest| !rest.is_empty() && !rest.contains(['\\', '/']));
    host_path(path) && !unc_server
}

/// `trailChildOf`: the crumb below `folder` on the trail, as the host tree's selected entry.
fn trail_child(folder: &str, trail: &str) -> Option<String> {
    let list = crumbs("", trail);
    let at = list.iter().position(|c| c.path == crumb_path_of(folder))?;
    list.get(at + 1).map(|c| c.label.clone())
}

/// Opens or closes a folder, listing it the first time.
fn toggle_dir(app: &mut App, path: String) {
    let ui = &mut app.ui.panel.files;
    if ui.expanded.remove(&path) {
        ui.expand_all = false;
        return;
    }
    ui.expanded.insert(path.clone());
    if !ui.dirs.contains_key(&path) {
        load(app, path);
    }
}

/// `toggleAllDirectories`: collapses when every known folder is open, else opens them all.
fn toggle_all(app: &mut App) {
    let ui = &mut app.ui.panel.files;
    let known = known_dirs(&ui.dirs);
    if ui.expand_all || known.iter().all(|d| ui.expanded.contains(d)) {
        ui.expand_all = false;
        ui.expanded.clear();
        return;
    }
    ui.expand_all = true;
    let missing: Vec<String> = known.iter().filter(|d| !ui.dirs.contains_key(*d)).cloned().collect();
    ui.expanded.extend(known);
    for dir in missing {
        load(app, dir);
    }
}

fn known_dirs(dirs: &HashMap<String, Vec<Value>>) -> Vec<String> {
    dirs.values().flatten().filter(|e| e["kind"] == "directory").map(|e| data::s(e, "path").to_string()).collect()
}

/// One visible tree row.
#[derive(Debug, PartialEq)]
struct Row {
    path: String,
    depth: usize,
    dir: bool,
    open: bool,
}

/// The tree's visible rows: folders first, then names, descending into open, loaded folders.
fn rows(dirs: &HashMap<String, Vec<Value>>, expanded: &dyn Fn(&str) -> bool) -> Vec<Row> {
    fn walk(dirs: &HashMap<String, Vec<Value>>, expanded: &dyn Fn(&str) -> bool, dir: &str, depth: usize, out: &mut Vec<Row>) {
        let Some(entries) = dirs.get(dir) else { return };
        let mut entries: Vec<(&str, bool)> = entries.iter().map(|e| (data::s(e, "path"), e["kind"] == "directory")).collect();
        entries.sort_by_key(|(path, dir)| (!dir, name(path).to_lowercase()));
        for (path, is_dir) in entries {
            let open = is_dir && expanded(path);
            out.push(Row { path: path.to_string(), depth, dir: is_dir, open });
            if open {
                walk(dirs, expanded, path, depth + 1, out);
            }
        }
    }
    let mut out = vec![];
    walk(dirs, expanded, "", 0, &mut out);
    out
}

/// A host folder's search, as Pierre's tree filters what it has listed: no ranking, just each
/// entry whose path (a folder's ending in `/`) holds the trimmed, lowercased query, with `\`
/// read as `/`. The tree keeps its own order.
fn listed_matches(dirs: &HashMap<String, Vec<Value>>, query: &str) -> Vec<Value> {
    let query = query.trim().replace('\\', "/").to_lowercase();
    if query.is_empty() {
        return vec![];
    }
    dirs.values()
        .flatten()
        .filter(|e| {
            let slash = if e["kind"] == "directory" { "/" } else { "" };
            format!("{}{slash}", data::s(e, "path")).to_lowercase().contains(&query)
        })
        .cloned()
        .collect()
}

/// Search matches as a tree (`buildTreeEntries`): each match under its folders, all open.
fn search_tree(found: &[Value]) -> HashMap<String, Vec<Value>> {
    let mut dirs: HashMap<String, Vec<Value>> = HashMap::new();
    let mut seen = HashSet::new();
    let mut add = |path: &str, kind: &str, dirs: &mut HashMap<String, Vec<Value>>| {
        if seen.insert(path.to_string()) {
            let parent = path.rsplit_once('/').map_or("", |(p, _)| p).to_string();
            dirs.entry(parent).or_default().push(json!({"path": path, "kind": kind}));
        }
    };
    for entry in found {
        let path = data::s(entry, "path");
        let mut at = 0;
        while let Some(i) = path[at..].find('/') {
            add(&path[..at + i], "directory", &mut dirs);
            at += i + 1;
        }
        add(path, if entry["kind"] == "directory" { "directory" } else { "file" }, &mut dirs);
    }
    dirs
}

/// Web's localStorage `t3code.fileExplorerOpen` and `t3code.fileExplorerWidth`.
pub(crate) const EXPLORER_OPEN_KEY: &str = "fileExplorerOpen";
pub(crate) const EXPLORER_WIDTH_KEY: &str = "fileExplorerWidth";

/// One breadcrumb: its label and the path it stands for ("" is the workspace root).
#[derive(Debug, PartialEq)]
struct Crumb {
    label: String,
    path: String,
}

/// `isHostPath`: an absolute or home-relative path, outside the workspace's own paths.
fn host_path(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with('/') || path.starts_with("~/") || path.starts_with("\\\\") || matches!(b, [d, b':', ..] if d.is_ascii_alphabetic())
}

/// `fileBreadcrumbs`: the workspace, then each folder down to `trail`. A host path has no
/// workspace crumb and keeps its own root and separator.
fn crumbs(project: &str, trail: &str) -> Vec<Crumb> {
    let host = host_path(trail);
    let b = trail.as_bytes();
    let windows = trail.starts_with("\\\\") || matches!(b, [d, b':', ..] if d.is_ascii_alphabetic());
    let sep = if windows { "\\" } else { "/" };
    let root = if trail.starts_with("\\\\") { "\\\\" } else if trail.starts_with('/') { "/" } else { "" };
    let parts: Vec<&str> = trail.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let mut out = if host { vec![] } else { vec![Crumb { label: project.to_owned(), path: String::new() }] };
    for (i, part) in parts.iter().enumerate() {
        let path = format!("{root}{}", parts[..=i].join(sep));
        // A bare drive means its current folder and a bare `~` is no host path; use their roots.
        let path = if path.len() == 2 && path.ends_with(':') { format!("{path}\\") } else if host && path == "~" { "~/".into() } else { path };
        out.push(Crumb { label: (*part).to_owned(), path });
    }
    out
}

/// `breadcrumbPathOf`: the crumb spelling of `path`, so trailing separators still match.
fn crumb_path_of(path: &str) -> String {
    crumbs("", path).pop().map_or_else(|| path.to_owned(), |c| c.path)
}

/// `retainedBreadcrumbTrail`: moving up keeps the crumbs below; anything else starts over.
fn retained_trail(trail: Option<&str>, path: &str) -> String {
    let at = crumb_path_of(path);
    match trail {
        Some(trail) if crumbs("", trail).iter().any(|c| c.path == at) => trail.to_owned(),
        _ => path.to_owned(),
    }
}

/// One row of a breadcrumb's folder menu.
#[derive(Debug, PartialEq)]
struct Child {
    label: String,
    path: String,
    dir: bool,
    ignored: bool,
}

/// `fileBreadcrumbChildren`: a folder's own entries, folders first, in natural order.
fn crumb_children(entries: &[Value], dir: &str) -> Vec<Child> {
    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
    let mut out: Vec<Child> = entries
        .iter()
        .filter_map(|e| {
            let path = data::s(e, "path");
            let label = path.strip_prefix(prefix.as_str())?;
            (!label.is_empty() && !label.contains('/')).then(|| Child { label: label.to_owned(), path: path.to_owned(), dir: e["kind"] == "directory", ignored: e["ignored"] == true })
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| crate::settings::natural_cmp(&a.label.to_lowercase(), &b.label.to_lowercase())));
    out
}

/// "Back to …" in a crumb's menu: the folder above `dir`, while it stays inside the crumb's own.
fn crumb_back(root: &str, dir: &str) -> Option<String> {
    if dir.is_empty() || dir == root {
        return None;
    }
    let parent = dir.rsplit_once('/').map_or("", |(p, _)| p);
    (root.is_empty() || parent == root || parent.starts_with(&format!("{root}/"))).then(|| parent.to_owned())
}

/// `navigateFolder`'s tabs: the target takes the source's place, after it when the source (a file)
/// stays; a target already open is shown where it is. Opening a folder tab drops the bare Files tab.
fn arrange(surfaces: &[Surface], source: Surface, target: Surface, keep_source: bool) -> Vec<Surface> {
    let existing = target != source && surfaces.contains(&target);
    let mut out = vec![];
    for &surface in surfaces {
        if surface == source {
            if keep_source {
                out.push(surface);
            }
            if !existing {
                out.push(target);
            }
        } else if existing || !matches!(target, Surface::Tab(_)) || surface != Surface::Files {
            out.push(surface);
        }
    }
    out
}

/// A breadcrumb's folder: it replaces the open folder, or opens beside the open file. The trail
/// keeps the way back down; "" is the Files surface.
fn navigate_folder(app: &mut App, crumb: String) {
    let Some(source) = app.ui.panel.active else { return };
    let Some(here) = crumb_path(app) else { return };
    let trail = crumb_trail(app, &here);
    let path = if crumb_path_of(&trail) == crumb { trail.clone() } else { crumb };
    let trail = retained_trail(Some(trail.as_str()), &path);
    let ui = &app.ui.panel.files;
    let keep_source = !ui.selected.is_empty() && !ui.folder;
    let target = if path.is_empty() {
        Surface::Files
    } else {
        let scope = app.ui.panel.stash_key.clone();
        Surface::Tab(app.ui.panel.tabs.intern(&scope, super::tabs::Target::File(path.clone())))
    };
    let key = (app.ui.panel.stash_key.clone(), target);
    if trail == path {
        app.ui.panel.trails.remove(&key);
    } else {
        app.ui.panel.trails.insert(key, trail);
    }
    app.ui.panel.files.crumb_menu = None;
    app.ui.panel.files.reveal_crumb = true;
    app.ui.panel.surfaces = arrange(&app.ui.panel.surfaces, source, target, keep_source);
    super::activate(app, target);
    app.ui.panel.tabs.reveal = Some(target);
}

/// The path the breadcrumbs stand at: the open file or folder, or the workspace once a trail
/// leads back down from it. `None` hides them.
fn crumb_path(app: &App) -> Option<String> {
    let ui = &app.ui.panel.files;
    if !ui.selected.is_empty() {
        Some(ui.selected.clone())
    } else {
        active_trail(app).map(|_| String::new())
    }
}

/// The trail of the surface on show, kept in the panel state with its tabs.
fn active_trail(app: &App) -> Option<&str> {
    let panel = &app.ui.panel;
    panel.trails.get(&(panel.stash_key.clone(), panel.active?)).map(String::as_str)
}

/// A tab opened afresh starts without a trail, as a new web surface does.
pub(super) fn forget_trail(app: &mut App, surface: Surface) {
    let key = (app.ui.panel.stash_key.clone(), surface);
    app.ui.panel.trails.remove(&key);
}

fn crumb_trail(app: &App, path: &str) -> String {
    retained_trail(active_trail(app), path)
}

/// The explorer row standing for the open path: the path, or in a host folder the trail's entry
/// directly below it.
fn tree_selected(app: &App) -> String {
    let ui = &app.ui.panel.files;
    match &ui.root {
        Some(root) => trail_child(root, &crumb_trail(app, &ui.selected)).unwrap_or_default(),
        None => ui.selected.clone(),
    }
}

fn open_crumb_menu(app: &mut App, root: String) {
    let ui = &mut app.ui.panel.files;
    if ui.crumb_menu.as_ref().is_some_and(|(r, _)| *r == root) {
        ui.crumb_menu = None;
        return;
    }
    ui.crumb_menu = Some((root.clone(), root.clone()));
    if !ui.dirs.contains_key(&root) {
        load(app, root);
    }
}

fn crumb_menu_dir(app: &mut App, dir: String) {
    let ui = &mut app.ui.panel.files;
    let Some(menu) = ui.crumb_menu.as_mut() else { return };
    menu.1 = dir.clone();
    if !ui.dirs.contains_key(&dir) || ui.listing_failed.contains_key(&dir) {
        load(app, dir);
    }
}

/// `FileExplorerPane`'s bounds: 160 up to 560, leaving the file at least 256.
fn explorer_width(w: f32, row: f32) -> f32 {
    w.clamp(160., (row - 256.).min(560.).max(160.))
}

/// The resize handle's keys: Left widens and Right narrows by 16, Home and End go to the bounds.
fn explorer_step(key: &Key, w: f32, row: f32) -> Option<f32> {
    let next = match key {
        Key::Left => w + 16.,
        Key::Right => w - 16.,
        Key::Home => 0.,
        Key::End => f32::MAX,
        _ => return None,
    };
    Some(explorer_width(next, row))
}

fn explorer_open(app: &App) -> bool {
    app.client_settings.values.get(EXPLORER_OPEN_KEY).and_then(Value::as_bool).unwrap_or(true)
}

fn explorer_shown_width(app: &App) -> f32 {
    let saved = app.client_settings.values.get(EXPLORER_WIDTH_KEY).and_then(Value::as_f64).map(|w| w as f32);
    explorer_width(app.ui.panel.files.explorer_drag.or(saved).unwrap_or(256.), app.ui.panel.width)
}

fn save_explorer_width(app: &mut App, w: f32) {
    app.client_settings.values.insert(EXPLORER_WIDTH_KEY.into(), json!(w.round()));
    app.client_settings.save();
}

/// Web's `projectName`: the project's title, else its folder's name.
fn project_name(app: &App) -> String {
    let project = match &app.route {
        crate::Route::Thread(id) => app.state().threads.iter().find(|v| v["id"] == *id)
            .and_then(|th| app.state().projects.iter().find(|p| p["id"] == th["projectId"])),
        _ => crate::chat::home::draft_project(app),
    };
    project.map(|p| data::s(p, "title").to_owned()).filter(|t| !t.is_empty())
        .unwrap_or_else(|| name(app.ui.panel.files.cwd.trim_end_matches('/')).to_owned())
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `serializeComposerFileLink`: `[name](path)` with the label escaped and the path encoded.
fn file_link(path: &str) -> String {
    let label = name(path).replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
    let mut dest = String::new();
    for b in path.bytes() {
        match b {
            b'(' | b')' | b'#' | b'?' | b'\\' => dest.push_str(&format!("%{b:02X}")),
            b if b.is_ascii_alphanumeric() || b"-_.!~*';:@&=+$,/".contains(&b) => dest.push(b as char),
            b => dest.push_str(&format!("%{b:02X}")),
        }
    }
    format!("[{label}]({dest})")
}

fn search_changed(app: &mut App, tx: &mut Tx) {
    let ui = &mut app.ui.panel.files;
    if ui.query.text.trim().is_empty() {
        ui.search_due = None;
        ui.found = None;
    } else {
        ui.search_due = Some(Instant::now() + SEARCH_DEBOUNCE);
        tx.wake_after(SEARCH_DEBOUNCE);
    }
}

fn search(app: &mut App) {
    // Host folders search only what is listed (`useProjectPathSearch` with no cwd).
    if app.ui.panel.files.root.is_some() {
        app.ui.panel.files.search_due = None;
        return;
    }
    let Some(cwd) = super::workspace(app) else {
        return;
    };
    let query: String = app.ui.panel.files.query.text.trim().chars().take(256).collect();
    let request = app.src.net().map(|n| n.request("projects.searchEntries", json!({"cwd":cwd,"query":query,"limit":SEARCH_LIMIT})));
    let ui = &mut app.ui.panel.files;
    ui.search_due = None;
    ui.searching = request.map(|id| (id, query));
}

fn read(app: &mut App, path: String) {
    read_at(app, path, None);
}

fn read_at(app: &mut App, path: String, line: Option<usize>) {
    flush(app);
    viewers::close(app);
    let Some(cwd) = super::workspace(app) else {
        return;
    };
    let kind = fp::kind(&path);
    let html_rendered = kind == Kind::Html && line.is_none() && crate::settings::value(app, "renderBrowserFile") != false;
    let viewer = viewers::Mode::for_file(kind, &path, html_rendered).and_then(|mode| Viewer::start(app, mode, &cwd, &path));
    let image = is_image(&path).then(|| Image {
        request: asset_request(app, &cwd, &path),
        url: None,
        download: Download::default(),
        decoded: None,
        zoom: None,
        svg: false,
        failed: false,
    });
    let request = if kind.reads_text() && viewer.is_none() {
        app.src.net().map(|n| n.request("projects.readFile", json!({"cwd":cwd,"relativePath":path})))
    } else {
        None
    };
    let implied = active_trail(app).is_some();
    let ui = &mut app.ui.panel.files;
    ui.binary = image.is_none() && !kind.reads_text();
    ui.rendered = match kind {
        Kind::Html => Some(html_rendered),
        Kind::Markdown | Kind::Mermaid if line.is_some() => Some(false),
        _ => None,
    };
    ui.viewer = viewer;
    ui.asset = None;
    ui.image = image;
    ui.folder = implied;
    ui.reveal_row = true;
    ui.reveal_crumb = true;
    ui.crumb_menu = None;
    ui.selected = path;
    ui.environment = app.ui.env.active.clone();
    ui.line = line;
    ui.reveal = line.is_some();
    ui.read_failure = None;
    ui.cwd = cwd;
    ui.reading = request;
    ui.error = None;
    ui.save_error = None;
    show(ui, String::new(), false);
}

/// An `assets.createUrl` for a workspace file, which serves its bytes over HTTP.
fn asset_request(app: &mut App, cwd: &str, path: &str) -> Option<u64> {
    let absolute = format!("{}/{}", cwd.trim_end_matches('/'), path);
    let resource = match super::context(app) {
        Some((thread, _)) => json!({"_tag":"workspace-file","threadId":thread,"path":absolute}),
        None => json!({"_tag":"draft-workspace-file","cwd":cwd,"path":absolute}),
    };
    app.src.net().map(|n| n.request("assets.createUrl", json!({"resource":resource})))
}

pub(super) fn asset_url(src: &data::Source, reply: &Value) -> String {
    format!("{}{}", src.net_ref().map(|n| n.base_url().trim_end_matches('/').to_owned()).unwrap_or_default(), data::s(reply, "relativeUrl"))
}

/// Fetches the open file's URL to open it elsewhere or save it.
fn use_asset(app: &mut App, purpose: AssetUse) {
    let (cwd, path) = (app.ui.panel.files.cwd.clone(), app.ui.panel.files.selected.clone());
    if path.is_empty() {
        return;
    }
    app.ui.panel.files.asset = asset_request(app, &cwd, &path).map(|id| (id, purpose));
}

/// "Save file": a copy of the file wherever the user picks, as web's download does.
pub(super) fn save_as(app: &mut App, tx: &mut Tx) {
    if let Some(super::tabs::Target::Attachment(id)) = super::active_target(app) {
        if let Some((url, name)) = crate::chat::timeline::attachments::panel_file(app, id) {
            crate::chat::timeline::media::save_attachment(app, url.to_owned(), name.to_owned(), tx);
        }
        return;
    }
    let name = fp::file_name(&app.ui.panel.files.selected).to_owned();
    let options = rune::FileDialogOptions { title: "Save file".into(), file_name: Some(name), ..Default::default() };
    tx.save_file(options, |app: &mut App, picked: rune::FileDialogResult, _| {
        if let Ok(Some(path)) = picked {
            use_asset(app, AssetUse::Save(path.into()));
        }
    });
}

pub(super) fn copy_contents(app: &mut App, tx: &mut Tx) {
    let contents = viewers::full_text(app).unwrap_or(&app.ui.panel.files.editor.text).to_owned();
    tx.copy(contents);
    app.ui.panel.files.copied = Some(Instant::now());
    tx.wake_after(COPIED_FOR);
}

const COPIED_FOR: Duration = Duration::from_secs(2);

pub(super) fn rendered_on(ui: &Ui) -> bool {
    ui.rendered.unwrap_or(matches!(fp::kind(&ui.selected), Kind::Table(_) | Kind::Mermaid))
}

fn toggle_rendered(app: &mut App) {
    flush(app);
    let ui = &app.ui.panel.files;
    if fp::kind(&ui.selected) == Kind::Html {
        let (path, turn_on) = (ui.selected.clone(), !rendered_on(ui));
        app.client_settings.values.insert("renderBrowserFile".into(), json!(turn_on));
        app.client_settings.save();
        read(app, path);
        return;
    }
    let ui = &mut app.ui.panel.files;
    ui.rendered = Some(!rendered_on(ui));
    prepare(ui);
}

pub(super) fn wrap_on(app: &App) -> bool {
    app.ui.panel.files.wrap.unwrap_or_else(|| crate::settings::value(app, "wordWrap").as_bool() != Some(false))
}

/// `toLocaleString` for a byte count.
pub(super) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Parses the rendered views the open file's text feeds, once per read or toggle.
fn prepare(ui: &mut Ui) {
    let kind = fp::kind(&ui.selected);
    ui.table = match kind {
        Kind::Table(delimiter) => Some(fp::parse_delimited(&ui.editor.text, delimiter, 2000, 30, 2000)),
        _ => None,
    };
    ui.notebook = (kind == Kind::Notebook).then(|| fp::notebook(&ui.editor.text));
}

/// Opens `path` (relative to the workspace) in the Files surface, opening its folders in the tree
/// (`loadFileAncestors`), and marks 1-based `line` once it loads.
pub fn open(app: &mut App, path: String, line: Option<usize>) {
    if host_path(&path) {
        read_at(app, path.clone(), line);
        if app.ui.panel.files.folder {
            open_folder(app, path);
        }
        return;
    }
    set_root(app, None);
    let mut at = 0;
    let mut folders = vec![String::new()];
    while let Some(i) = path[at..].find('/') {
        folders.push(path[..at + i].to_string());
        at += i + 1;
    }
    for folder in folders {
        if !folder.is_empty() {
            app.ui.panel.files.expanded.insert(folder.clone());
        }
        if !app.ui.panel.files.dirs.contains_key(&folder) {
            load(app, folder);
        }
    }
    read_at(app, path.clone(), line);
    if app.ui.panel.files.folder {
        open_folder(app, path);
    }
}

/// A folder opened in its own tab shows the explorer with it open and selected.
fn open_folder(app: &mut App, path: String) {
    app.ui.panel.files.folder = true;
    app.ui.panel.files.reveal_row = true;
    if host_path(&path) {
        set_root(app, Some(path));
        return;
    }
    let ui = &mut app.ui.panel.files;
    ui.expanded.insert(path.clone());
    if !ui.dirs.contains_key(&path) {
        load(app, path);
    }
}

/// The bytes of 1-based `line` in `text`, without its newline.
fn line_range(text: &str, line: usize) -> Option<std::ops::Range<usize>> {
    let mut start = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i + 1 == line {
            return Some(start..start + l.len());
        }
        start += l.len() + 1;
    }
    None
}

pub(super) fn reveal_line(app: &mut App, path: &str, line: usize) {
    if app.ui.panel.files.selected != path {
        return;
    }
    let kind = fp::kind(path);
    if kind == Kind::Html && app.ui.panel.files.viewer.is_some() {
        read_at(app, path.to_owned(), Some(line));
    }
    let ui = &mut app.ui.panel.files;
    if matches!(kind, Kind::Markdown | Kind::Mermaid) {
        ui.rendered = Some(false);
        prepare(ui);
    }
    ui.line = Some(line);
    ui.reveal = true;
}

pub(super) fn back_to_tree(app: &mut App) {
    flush(app);
    viewers::close(app);
    let ui = &mut app.ui.panel.files;
    ui.selected.clear();
    ui.folder = false;
    ui.crumb_menu = None;
    ui.reveal_crumb = true;
    ui.line = None;
    ui.reveal = false;
    ui.image = None;
    ui.read_failure = None;
    ui.reading = None;
    ui.save_error = None;
    ui.binary = false;
    ui.asset = None;
    show(ui, String::new(), false);
    set_root(app, None);
}

/// Puts server contents in the editor, resuming a draft that failed to save.
fn show(ui: &mut Ui, contents: String, truncated: bool) {
    let queued = ui.writes.iter().rfind(|write| write.environment == ui.environment && write.cwd == ui.cwd && write.path == ui.selected)
        .map(|write| write.contents.clone());
    let draft = ui.unsaved.remove(&(ui.environment.clone(), ui.cwd.clone(), ui.selected.clone()));
    ui.truncated = truncated;
    ui.sent = queued.clone().unwrap_or_else(|| contents.clone());
    ui.editor = TextEdit::new(queued.or(draft).unwrap_or_else(|| contents.clone()));
    ui.saved = contents;
    ui.due = None;
    measure(ui);
    prepare(ui);
}

fn measure(ui: &mut Ui) {
    ui.rev += 1;
    let text = &ui.editor.text;
    let lines = text.split('\n').count();
    let digits = lines.to_string().len();
    ui.numbers = (1..=lines)
        .map(|n| format!("{n:>digits$}"))
        .collect::<Vec<_>>()
        .join("\n");
    ui.columns = text
        .split('\n')
        .map(|line| line.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum())
        .max()
        .unwrap_or(0);
}

pub(crate) fn menu_editor(s: &App, search: bool) -> Option<&TextEdit> {
    let ui = &s.ui.panel.files;
    let editor = if search { &ui.query } else { &ui.editor };
    editor.focused.then_some(editor)
}

pub(crate) fn menu_edit(s: &mut App, search: bool, tx: &mut Tx, apply: impl FnOnce(&mut TextEdit, &mut Tx)) {
    if menu_editor(s, search).is_none() {
        return;
    }
    let ui = &mut s.ui.panel.files;
    let editor = if search { &mut ui.query } else { &mut ui.editor };
    let previous = editor.text.clone();
    apply(editor, tx);
    if previous != editor.text {
        if search {
            search_changed(s, tx);
        } else {
            changed(s, tx);
        }
    }
}

fn changed(app: &mut App, tx: &mut Tx) {
    let ui = &mut app.ui.panel.files;
    measure(ui);
    ui.due = Some(Instant::now() + DEBOUNCE);
    tx.wake_after(DEBOUNCE);
}

pub fn selected(app: &App) -> String {
    app.ui.panel.files.selected.clone()
}

/// Writes the open file's draft now instead of after the debounce.
pub fn flush(app: &mut App) {
    let ui = &mut app.ui.panel.files;
    ui.due = None;
    if ui.selected.is_empty() || ui.reading.is_some() || ui.truncated || ui.editor.text == ui.sent {
        return;
    }
    ui.sent = ui.editor.text.clone();
    let write = Write {
        id: None,
        environment: ui.environment.clone(),
        cwd: ui.cwd.clone(),
        path: ui.selected.clone(),
        contents: ui.sent.clone(),
    };
    queue(app, write);
}

/// One ordered write queue per file, like the web's save sessions.
fn queue(app: &mut App, mut write: Write) {
    let ui = &mut app.ui.panel.files;
    let same = |w: &Write| w.environment == write.environment && w.cwd == write.cwd && w.path == write.path;
    ui.writes.retain(|w| !(w.id.is_none() && same(w)));
    if !ui.writes.iter().any(same) {
        let payload = json!({"cwd":write.cwd,"relativePath":write.path,"contents":write.contents});
        let writable = can_write(app, &write.environment);
        let Some(id) = crate::env::net_of(app, &write.environment).filter(|_| writable).map(|n| n.request("projects.writeFile", payload)) else {
            app.ui.panel.files.unsaved.insert((write.environment, write.cwd, write.path), write.contents);
            return;
        };
        write.id = Some(id);
    }
    app.ui.panel.files.writes.push(write);
}

/// `canPersist`: the session's `filesystem:write`. Only the focused environment's session is known,
/// so writes to another one go out as before.
fn can_write(app: &App, environment: &str) -> bool {
    environment != app.ui.env.active || crate::chat::details::access(app, "filesystem:write") == crate::chat::details::Access::Granted
}

/// `subscribeWritable`: when the open file's environment regains write access, its held draft goes
/// back on the debounce. Other held drafts resume when their file reopens.
fn resume_writes(app: &mut App, tx: &mut Tx) -> bool {
    let writable = can_write(app, &app.ui.panel.files.environment);
    let ui = &mut app.ui.panel.files;
    let regained = writable && !ui.writable;
    ui.writable = writable;
    let key = (ui.environment.clone(), ui.cwd.clone(), ui.selected.clone());
    let Some(draft) = regained.then(|| ui.unsaved.remove(&key)).flatten() else { return false };
    if ui.editor.text != draft {
        ui.editor = TextEdit::new(draft);
        measure(ui);
    }
    ui.sent = ui.saved.clone();
    ui.due = Some(Instant::now() + DEBOUNCE);
    tx.wake_after(DEBOUNCE);
    true
}

/// Leaves the current thread's files, still finishing their writes.
pub fn reset(app: &mut App) {
    flush(app);
    viewers::close(app);
    let old = std::mem::take(&mut app.ui.panel.files);
    app.ui.panel.files.writes = old.writes;
    app.ui.panel.files.unsaved = old.unsaved;
}

/// An edit not yet confirmed by the server: the Files tab shows a dot.
pub fn pending(app: &App) -> bool {
    let ui = &app.ui.panel.files;
    !ui.writes.is_empty() || !ui.unsaved.is_empty() || ui.editor.text != ui.saved
}

pub(super) fn pending_path(app: &App, path: &str) -> bool {
    let ui = &app.ui.panel.files;
    let Some(cwd) = super::workspace(app) else { return false };
    (ui.selected == path && ui.editor.text != ui.saved)
        || ui.writes.iter().any(|w| w.environment == app.ui.env.active && w.cwd == cwd && w.path == path)
        || ui.unsaved.contains_key(&(app.ui.env.active.clone(), cwd, path.to_owned()))
}

pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let mut changed = viewers::poll(app) | resume_writes(app, tx);
    for (id, dir) in app.ui.panel.files.listings.clone() {
        let Some(reply) = app.src.net().and_then(|n| n.take_reply(id)) else { continue };
        let ui = &mut app.ui.panel.files;
        ui.listings.retain(|(v, _)| *v != id);
        match reply {
            Ok(v) => {
                let entries = v["entries"].as_array().cloned().unwrap_or_default();
                let more: Vec<String> = if ui.expand_all {
                    entries.iter().filter(|e| e["kind"] == "directory").map(|e| data::s(e, "path").to_string()).collect()
                } else {
                    vec![]
                };
                ui.listing_failed.remove(&dir);
                if v["truncated"] == true {
                    ui.partial.insert(dir.clone());
                } else {
                    ui.partial.remove(&dir);
                }
                ui.dirs.insert(dir, entries);
                ui.expanded.extend(more.iter().cloned());
                let unloaded: Vec<String> = more.into_iter().filter(|d| !ui.dirs.contains_key(d)).collect();
                for dir in unloaded {
                    load(app, dir);
                }
            }
            Err(e) => {
                ui.listing_failed.insert(dir, e.to_string());
                ui.error = Some(e.to_string());
            }
        }
        changed = true;
    }
    if let Some((id, query)) = app.ui.panel.files.searching.clone()
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        let ui = &mut app.ui.panel.files;
        ui.searching = None;
        match reply {
            Ok(v) => ui.found = Some((query, v["entries"].as_array().cloned().unwrap_or_default(), v["truncated"] == true)),
            Err(e) => ui.error = Some(e.to_string()),
        }
        changed = true;
    }
    if app.ui.panel.files.searching.is_none() && app.ui.panel.files.search_due.is_some_and(|due| Instant::now() >= due) {
        search(app);
    }
    if let Some(id) = app.ui.panel.files.asset.as_ref().map(|a| a.0)
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        let purpose = app.ui.panel.files.asset.take().map(|a| a.1);
        match (reply, purpose) {
            (Ok(v), Some(AssetUse::External)) => {
                let _ = tx.open_url(&asset_url(&app.src, &v));
            }
            (Ok(v), Some(AssetUse::Save(path))) => {
                let url = asset_url(&app.src, &v);
                let (failed, wake) = (app.ui.panel.files.save_failed.clone(), app.ui.panel.waker.clone());
                std::thread::spawn(move || {
                    if let Err(e) = save_download(&url, &path) {
                        *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                        if let Some(wake) = wake {
                            wake();
                        }
                    }
                });
            }
            (Err(e), Some(AssetUse::Save(_))) => crate::shell::palette::toast(app, "Could not save file", Some(&e.to_string())),
            (Err(e), _) => crate::shell::palette::toast(app, "Could not open file", Some(&e.to_string())),
            (Ok(_), None) => {}
        }
        changed = true;
    }
    let failed = app.ui.panel.files.save_failed.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(e) = failed {
        crate::shell::palette::toast(app, "Could not save file", Some(&e));
        changed = true;
    }
    let mut load_full = None;
    let mut folder = None;
    let is_thread = matches!(app.frame_route(), crate::Route::Thread(_));
    let ui = &mut app.ui.panel.files;
    if let Some(id) = ui.reading
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        ui.reading = None;
        match reply {
            Ok(v) => {
                ui.folder = false;
                ui.byte_length = v["byteLength"].as_u64().unwrap_or(0);
                show(ui, data::s(&v, "contents").into(), v["truncated"] == true);
                if ui.truncated && is_thread {
                    let kind = fp::kind(&ui.selected);
                    let delimiter = match kind { Kind::Table(d) => Some(d), _ => None };
                    if matches!(kind, Kind::Text | Kind::Table(_)) {
                        load_full = Some((viewers::Mode::Large(delimiter), ui.cwd.clone(), ui.selected.clone()));
                    }
                }
                if ui.editor.text != ui.sent {
                    ui.due = Some(Instant::now() + DEBOUNCE);
                    tx.wake_after(DEBOUNCE);
                }
            }
            Err(e) if failure(&e)["failure"] == "binary_file" => ui.binary = true,
            Err(e) if failure(&e)["failure"] == "path_not_file" => folder = Some(ui.selected.clone()),
            Err(e) => ui.read_failure = Some(read_failure(&e, &ui.cwd)),
        }
        changed = true;
    }
    if let Some(image) = ui.image.as_mut()
        && let Some(id) = image.request
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        image.request = None;
        match reply {
            Ok(v) => {
                let url = asset_url(&app.src, &v);
                image.url = Some(url.clone());
                let (out, wake) = (image.download.clone(), app.ui.panel.waker.clone());
                std::thread::spawn(move || {
                    *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(download(&url));
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            }
            Err(_) => image.failed = true,
        }
        changed = true;
    }
    if let Some(image) = ui.image.as_mut()
        && let Some(bytes) = image.download.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        match (bytes, app.ui.panel.waker.clone()) {
            (Some(bytes), Some(waker)) => {
                let cache = ui.images.get_or_insert_with(|| rune::ImageCache::new(waker));
                image.svg = is_svg(&bytes);
                image.decoded = Some(cache.load(bytes));
            }
            _ => image.failed = true,
        }
        changed = true;
    }
    let mut done = vec![];
    for (i, w) in ui.writes.iter().enumerate() {
        if let Some(id) = w.id
            && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
        {
            done.push((i, reply));
        }
    }
    for (i, reply) in done.into_iter().rev() {
        let w = ui.writes.remove(i);
        let open = w.environment == ui.environment && w.cwd == ui.cwd && w.path == ui.selected;
        let key = (w.environment.clone(), w.cwd.clone(), w.path.clone());
        match reply {
            Ok(_) => {
                ui.unsaved.remove(&key);
                if open {
                    ui.saved = w.contents;
                    ui.save_error = None;
                }
            }
            Err(e) => {
                if open {
                    if ui.reading.is_some() {
                        ui.unsaved.insert(key, w.contents);
                    }
                    ui.sent = ui.saved.clone();
                    ui.save_error = Some(format!("Couldn't save {}: {e}", w.path));
                } else {
                    ui.unsaved.insert(key, w.contents);
                }
            }
        }
        changed = true;
    }
    let next: Vec<usize> = (0..ui.writes.len())
        .filter(|&i| {
            let w = &ui.writes[i];
            w.id.is_none()
                && !ui.writes.iter().any(|o| o.id.is_some() && o.environment == w.environment && o.cwd == w.cwd && o.path == w.path)
        })
        .collect();
    if let Some((mode, cwd, path)) = load_full {
        app.ui.panel.files.viewer = Viewer::start(app, mode, &cwd, &path);
    }
    if let Some(path) = folder {
        open_folder(app, path);
    }
    let ui = &app.ui.panel.files;
    if ui.reveal && ui.reading.is_none() && super::files_showing(app)
        && !ui.viewer.as_ref().is_some_and(Viewer::reveals_after_layout)
    {
        if let Some((table, line)) = ui.table.as_ref().zip(ui.line).filter(|_| rendered_on(ui)) {
            fp::reveal_table(table, line, tx);
        } else {
            tx.instant();
            tx.scroll_center("file-line");
        }
        app.ui.panel.files.reveal = false;
        changed = true;
    }
    let showing = super::files_showing(app);
    let row = tree_selected(app);
    let ui = &app.ui.panel.files;
    let parent = row.rsplit_once('/').map_or("", |(p, _)| p);
    if ui.reveal_row && !row.is_empty() && ui.dirs.contains_key(parent) && showing {
        tx.scroll_center(format!("files-row-{row}"));
        app.ui.panel.files.reveal_row = false;
        changed = true;
    }
    if app.ui.panel.files.reveal_crumb && showing {
        // FileBreadcrumbs: the trail's end first, then the crumb standing for the open path.
        if let Some(path) = crumb_path(app) {
            let trail = crumbs("", &crumb_trail(app, &path));
            if let Some(last) = trail.last() {
                tx.scroll_into_view_in("files-crumbs", format!("files-crumb-{}", last.path));
            }
            tx.scroll_into_view_in("files-crumbs", format!("files-crumb-{}", crumb_path_of(&path)));
        }
        app.ui.panel.files.reveal_crumb = false;
        changed = true;
    }
    for i in next.into_iter().rev() {
        let w = app.ui.panel.files.writes.remove(i);
        queue(app, w);
    }
    if app.ui.panel.files.due.is_some_and(|due| Instant::now() >= due) {
        flush(app);
        changed = true;
    }
    changed
}

/// Relists the loaded folders, searches again and re-reads the open file
/// (`onRefreshSelectedFile`), keeping a draft.
pub(super) fn refresh(s: &mut App) {
    let dirs: Vec<String> = s.ui.panel.files.dirs.keys().cloned().collect();
    for dir in if dirs.is_empty() { vec![String::new()] } else { dirs } {
        load(s, dir);
    }
    if !s.ui.panel.files.query.text.trim().is_empty() {
        search(s);
    }
    let ui = &s.ui.panel.files;
    if !ui.selected.is_empty() && ui.writes.is_empty() && ui.editor.text == ui.saved {
        let (path, line) = (ui.selected.clone(), ui.line);
        read_at(s, path, line);
    }
}

fn on_key(s: &mut App, e: &KeyEvent, _: &mut Tx) -> bool {
    if matches!(e.key, Key::Escape) {
        s.ui.panel.files.editor.focused = false;
        return true;
    }
    false
}

/// PNG, JPEG, GIF (its first frame), WebP, BMP, ICO and TIFF decode; SVG rasterizes like the
/// sidebar's favicons. AVIF and HEIC fail to the "Open in browser" fallback.
fn download(url: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    ureq::get(url).call().ok()?.into_reader().take(50 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Streams a served file to `path`, as web's Save file downloads it.
fn save_download(url: &str, path: &std::path::Path) -> Result<(), String> {
    let mut reader = ureq::get(url).call().map_err(|e| e.to_string())?.into_reader();
    let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    std::io::copy(&mut reader, &mut file).map(drop).map_err(|e| e.to_string())
}

/// SVG text or gzipped SVGZ, which the image cache rasterizes at twice the drawing's own size.
fn is_svg(bytes: &[u8]) -> bool {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    bytes[start..].starts_with(b"<") || bytes.starts_with(&[0x1f, 0x8b])
}

fn read_failure_view(f: &ReadFailure, t: &T) -> El {
    let line = |content: El| row().w_full().justify_center().child(content.shrink());
    let mut body = col().w_full().gap(12.).px(24.).py(24.).child(line(text(f.message.clone()).font(theme::TEXT_XS).color(t.c.destructive).wrap()));
    if let Some(path) = &f.attempted {
        body = body.child(
            col()
                .w_full()
                .center()
                .child(text("Attempted path").font(theme::TEXT_XS).color(t.c.muted_foreground))
                .child(text(path.clone()).font(theme::mono(theme::TEXT_XS)).color(t.c.foreground).wrap_anywhere().selectable(true)),
        );
    }
    let folder = format!("Workspace folder: {}. Check the link's path or locate the file in Files.", f.cwd);
    body = body.child(line(text(folder).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().selectable(true)));
    col().grow(1.).min_h(0.).justify_center().child(body)
}

fn fit_image([w, h]: [f32; 2], [width, height]: [f32; 2]) -> f32 {
    1.0_f32.min((width - 32.0).max(1.0) / w.max(1.0)).min((height - 32.0).max(1.0) / h.max(1.0))
}

fn image_zoom(scale: f32, factor: f32) -> f32 {
    (scale * factor).clamp(0.05, 8.0)
}

fn set_image_zoom(app: &mut App, zoom: Option<f32>) {
    if let Some(image) = app.ui.panel.files.image.as_mut() {
        image.zoom = zoom;
    }
}

fn image_view(image: &Image, viewport: Option<[f32; 2]>, t: &T) -> El {
    let decoded = image.decoded.as_ref().filter(|d| d.is_ready());
    if image.failed || decoded.is_some_and(|d| d.error().is_some()) {
        let mut notice = col().grow(1.).center().gap(12.).padding(24.).child(text("Unable to load workspace image.").font(theme::TEXT_XS).color(t.c.destructive_foreground));
        if let Some(url) = image.url.clone() {
            notice = notice.child(
                kit::Button::new("Open in browser")
                    .icon(&icons::EXTERNAL_LINK)
                    .variant("outline")
                    .size("xs")
                    .build(t)
                    .on_press_tx(move |_: &mut App, tx: &mut Tx| {
                        let _ = tx.open_url(&url);
                    }),
            );
        }
        return notice;
    }
    let size = decoded.map(|image_data| {
        let (w, h) = image_data.pixels().size();
        let k = if image.svg { 0.5 } else { 1.0 };
        [w as f32 * k, h as f32 * k]
    });
    let viewport = viewport.unwrap_or([320.0, 560.0]);
    let scale = image.zoom.or_else(|| size.map(|size| fit_image(size, viewport))).unwrap_or(1.0);
    let dimensions = size.map_or_else(|| "Loading image…".into(), |[w, h]| format!("{} × {}", grouped(w as u64), grouped(h as u64)));
    let action = |name, glyph, disabled, active, f: fn(&mut App)| {
        kit::icon_button(glyph, name).variant(if active { "secondary" } else { "ghost" }).size("icon-xs")
            .disabled(disabled).on_press(f).build(t).help(name)
    };
    let step = |name, glyph, factor, disabled| {
        kit::icon_button(glyph, name).variant("ghost").size("icon-xs").disabled(disabled)
            .on_press(move |app: &mut App| set_image_zoom(app, Some(image_zoom(scale, factor))))
            .build(t).help(name)
    };
    let controls = row().w_full().min_h(40.0).px(12.0).py(4.0).gap(8.0).center_y().flex_wrap()
        .child(text(dimensions).font(theme::TEXT_XS).color(t.c.muted_foreground).grow(1.0))
        .child(row().gap(4.0).center_y()
            .child(step("Zoom out", &icons::MINUS, 1.0 / 1.25, size.is_none() || scale <= 0.05))
            .child(row().min_w(40.0).center().child(text(format!("{:.0}%", scale * 100.0)).font(theme::TEXT_XS).color(t.c.muted_foreground)))
            .child(step("Zoom in", &icons::PLUS, 1.25, size.is_none() || scale >= 8.0))
            .child(action("Fit image", &icons::SCAN, false, image.zoom.is_none(), |app| set_image_zoom(app, None)))
            .child(action("Actual image size", &icons::MAXIMIZE, false, image.zoom == Some(1.0), |app| set_image_zoom(app, Some(1.0)))));
    let picture = match (decoded, size) {
        (Some(decoded), Some([width, height])) => {
            let [w, h] = [width * scale, height * scale];
            row().center().padding(16.0).w((w + 32.0).max(viewport[0])).h((h + 32.0).max(viewport[1]))
                .child(el().size(w, h).pixels_fit(decoded.pixels(), rune::SurfaceFit::Fit))
        }
        _ => col().size(viewport[0], viewport[1]).center().child(kit::Spinner::new().size("lg").tone("muted").build(&kit::theme(t))),
    };
    col().grow(1.0).min_h(0.0)
        .child(controls)
        .child(el().w_full().h(1.0).fill(t.c.border.alpha_mul(0.6)))
        .child(el().key("file-image-viewport").grow(1.0).min_h(0.0).min_w(0.0).scroll_xy().child(picture))
}

/// `laid_out` is the editor's width from the last frame, for the wrapped gutter.
/// Web's `readOnly` editor: a truncated preview, or a connection without `filesystem:write`.
fn read_only(app: &App) -> bool {
    app.ui.panel.files.truncated || crate::chat::details::access(app, "filesystem:write") == crate::chat::details::Access::Denied
}

fn editor(ui: &Ui, t: &T, wrap: bool, laid_out: Option<f32>, read_only: bool) -> El {
    let lang = ui.selected.rsplit('.').next();
    let spans = rune_kit::syntax::SyntaxTheme::neutral(t.dark)
        .spans(&rune_kit::syntax::highlight(lang, &ui.editor.text), 0);
    let font = code(t);
    let cell = rune::text::advance("MMMMMMMMMM", font) / 10.;
    let width = (ui.columns + 2) as f32 * cell;
    let mark = ui.line.and_then(|n| line_range(&ui.editor.text, n)).map(|range| rune::TextHighlight::new(range, t.c.primary.alpha_mul(0.25)).key("file-line"));
    let code = if read_only {
        text(&ui.editor.text)
            .key("file-editor")
            .font(font)
            .color(t.c.contrast_foreground)
            .spans(spans)
    } else {
        text_input(&ui.editor, font).spellcheck(false)
            .key("file-editor")
            .on_secondary_press(crate::desktop::text_menu("file-editor"))
            .label(&ui.selected)
            .color(t.c.contrast_foreground)
            .caret(t.c.contrast_foreground, t.c.primary.alpha_mul(0.3))
            .spans(spans)
            .on_edit(|s: &mut App| &mut s.ui.panel.files.editor)
            .on_input_change(changed)
            .on_submit(|s: &mut App, tx| {
                s.ui.panel.files.editor.insert("\n");
                changed(s, tx);
            })
            .on_input_key(on_key)
    };
    let code = code.text_highlights(mark);
    if wrap {
        // The editor's right padding is not text.
        let numbers = match laid_out.map(|w| w - 12.) {
            Some(width) if width > cell => wrapped_gutter(ui, font, cell, width),
            _ => ui.numbers.clone(),
        };
        return scroll(
            row()
                .w_full()
                .py(8.)
                .child(text(numbers).font(font).color(t.c.muted_foreground).pl(12.).pr(16.))
                .child(code.wrap().grow(1.).min_w(0.).pr(12.)),
        );
    }
    el().grow(1.).min_h(0.).min_w(0.).scroll_xy().child(
        row()
            .py(8.)
            .child(
                text(&ui.numbers)
                    .font(font)
                    .color(t.c.muted_foreground)
                    .pl(12.)
                    .pr(16.),
            )
            .child(code.min_w(width).grow(1.).pr(12.)),
    )
}

/// CodeMirror's gutter under lineWrapping: each line's number on its first visual row, blank
/// rows beside its continuations.
fn wrapped_numbers(text: &str, rows: impl Fn(&str) -> usize) -> String {
    let digits = text.split('\n').count().to_string().len();
    let mut out = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{:>digits$}", i + 1));
        for _ in 1..rows(line).max(1) {
            out.push('\n');
        }
    }
    out
}

/// How many 20 px rows `line` wraps to at `width`. Lines that fit by their cell count skip
/// shaping; the rest measure as the editor lays them out.
fn visual_rows(line: &str, font: TextStyle, cell: f32, width: f32) -> usize {
    let cells: usize = line.chars().map(|c| if c == '\t' { 8 } else { 1 }).sum();
    if cells as f32 * cell <= width {
        return 1;
    }
    let (_, height) = rune::text::measure(line, &[], font, Some(width));
    (height / 20.).round().max(1.) as usize
}

fn wrapped_gutter(ui: &Ui, font: TextStyle, cell: f32, width: f32) -> String {
    let key = (ui.rev, width.to_bits(), cell.to_bits());
    let mut cache = ui.gutter.borrow_mut();
    if let Some((k, numbers)) = cache.as_ref()
        && *k == key
    {
        return numbers.clone();
    }
    let numbers = wrapped_numbers(&ui.editor.text, |line| visual_rows(line, font, cell, width));
    *cache = Some((key, numbers.clone()));
    numbers
}

/// The field `workspace.focusNext` lands on: the search, or the open file's editor. `None`
/// while neither is drawn (a truncated file shows as plain text).
pub(super) fn field_focused(app: &App) -> Option<bool> {
    let ui = &app.ui.panel.files;
    if ui.selected.is_empty() || ui.folder {
        Some(ui.query.focused)
    } else {
        (!ui.truncated).then_some(ui.editor.focused)
    }
}
pub(super) fn focus_field(app: &mut App, on: bool) {
    let ui = &mut app.ui.panel.files;
    let search = ui.selected.is_empty() || ui.folder;
    ui.query.focused = on && search;
    ui.editor.focused = on && !search && !ui.truncated;
}

/// The breadcrumb bar: the path, then the open file's actions and the explorer toggle.
fn subheader(app: &App, path: &str, wrap: bool, t: &T) -> El {
    let ui = &app.ui.panel.files;
    let button = |label: &str, glyph: &'static rune::Icon| kit::Button::new(label).icon(glyph).variant("ghost-muted").size("icon-xs");
    let mut header = row().h(40.).px(8.).gap(4.).center_y().w_full().child(crumbs_view(app, path, t));
    if ui.selected.is_empty() || ui.folder {
        return header;
    }
    let kind = fp::kind(&ui.selected);
    let text_shown = ui.reading.is_none() && !ui.binary && ui.read_failure.is_none() && kind.reads_text();
    let rendered = rendered_on(ui);
    if (text_shown || kind == Kind::Html) && let Some(mode) = kind.rendered_mode() {
        let label = fp::toggle_label(mode, rendered);
        header = header.child(button(label, if rendered { &icons::CODE } else { &icons::EYE }).on_press(toggle_rendered).build(t).help(label));
    }
    if text_shown && kind != Kind::Notebook && !(rendered && kind.rendered_mode().is_some()) {
        let label = if wrap { "Disable word wrap" } else { "Enable word wrap" };
        header = header.child(
            button(label, &icons::TEXT_WRAP)
                .on_press(move |s: &mut App| s.ui.panel.files.wrap = Some(!wrap))
                .build(t)
                .help(label),
        );
    }
    if kind.opens_in_browser() {
        let label = "Open file in preview browser";
        let path = ui.selected.clone();
        header = header.child(button(label, &icons::GLOBE).on_press(move |s: &mut App| super::preview::open_file(s, &path)).build(t).help(label));
    }
    if text_shown && ui.viewer.is_none() {
        let copied = ui.copied.is_some_and(|at| at.elapsed() < COPIED_FOR);
        let (label, glyph) = if copied { ("Copied", &icons::CHECK) } else { ("Copy contents", &icons::COPY) };
        header = header.child(button(label, glyph).build(t).on_press_tx(copy_contents).help(label));
    }
    let preparing = matches!(ui.asset, Some((_, AssetUse::Save(_))));
    let label = if preparing { "Preparing file\u{2026}" } else { "Save file" };
    header = header.child(button(label, &icons::DOWNLOAD).build(t).on_press_tx(save_as).help(label));
    if !host_path(&ui.selected) {
        let open = explorer_open(app);
        let label = if open { "Hide file explorer" } else { "Show file explorer" };
        header = header.child(crate::panel::diff::toggle(t, "files-explorer-toggle", label, &icons::FOLDER_TREE, open, move |s: &mut App| {
            s.client_settings.values.insert(EXPLORER_OPEN_KEY.into(), json!(!open));
            s.client_settings.save();
        }));
    }
    header
}

/// `FileBreadcrumbs`: each folder navigates, each chevron lists its folder; a host path has no
/// chevron menus, and only its listable folders navigate.
fn crumbs_view(app: &App, path: &str, t: &T) -> El {
    let ui = &app.ui.panel.files;
    let project = project_name(app);
    let host = host_path(path);
    let list = crumbs(&project, &crumb_trail(app, path));
    let here = crumb_path_of(path);
    let current = list.iter().position(|c| c.path == here);
    let muted = t.c.muted_foreground;
    let mut strip = row().key("files-crumbs").h_full().grow(1.).min_w(0.).center_y().scroll_x().scroll_edge_fade(16.).role("navigation").label("File path");
    for (i, crumb) in list.iter().enumerate() {
        let tip = if crumb.path.is_empty() { project.clone() } else { crumb.path.clone() };
        let label = text(crumb.label.clone()).font(theme::TEXT_XS).single_line().truncate().max_w(160.);
        let item = row().key(format!("files-crumb-{}", crumb.path)).h(20.).px(2.).radius(4.).center_y().help(tip);
        let item = if Some(i) == current {
            item.child(label.font(theme::XS_MEDIUM).color(t.c.foreground))
        } else if host && !listable_host(&crumb.path) {
            item.child(label.color(muted))
        } else {
            let to = crumb.path.clone();
            let descendant = current.is_some_and(|c| i > c);
            item.cursor(rune::Cursor::Pointer)
                .focusable(true)
                .focus_ring(2., -2., t.c.ring)
                .role("button")
                .label(crumb.label.clone())
                .hover(t.c.accent)
                .child(label.color(if descendant { muted.alpha_mul(0.7) } else { muted }))
                .on_press(move |s: &mut App| navigate_folder(s, to.clone()))
        };
        strip = strip.child(item);
        if i + 1 == list.len() {
            continue;
        }
        let chevron = icon(&icons::CHEVRON_RIGHT, 14.).size(14., 14.).color(muted.alpha_mul(0.6));
        if host {
            strip = strip.child(chevron.mx(4.));
            continue;
        }
        let root = crumb.path.clone();
        let open = ui.crumb_menu.as_ref().is_some_and(|(r, _)| *r == crumb.path);
        strip = strip.child(
            row()
                .key(format!("files-crumb-menu-{}", crumb.path))
                .size(16., 20.)
                .mx(2.)
                .radius(4.)
                .center()
                .cursor(rune::Cursor::Pointer)
                .focusable(true)
                .focus_ring(2., -2., t.c.ring)
                .role("button")
                .label(format!("Browse {}", crumb.label))
                .expanded(open)
                .fill(if open { t.c.accent } else { rune::Color::TRANSPARENT })
                .hover(t.c.accent)
                .child(chevron)
                .on_press(move |s: &mut App| open_crumb_menu(s, root.clone())),
        );
    }
    strip
}

/// `FileBrowserPanel`'s bar: refresh, search, and expand or collapse every folder.
fn explorer_header(ui: &Ui, t: &T) -> El {
    let host = ui.root.is_some();
    let button = |label: &str, glyph: &'static rune::Icon| kit::Button::new(label).icon(glyph).variant("ghost-muted").size("icon-xs");
    let reload = button("Refresh workspace files", &icons::REFRESH_CW).on_press(refresh).build(t).help("Refresh files");
    let search = text_input(&ui.query, theme::TEXT_SM).spellcheck(false)
        .key("files-search")
        .on_secondary_press(crate::desktop::text_menu("files-search"))
        .label("Search files")
        .single_line()
        .h(28.)
        .px(8.)
        .py(4.)
        .grow(1.)
        .min_w(0.)
        .radius(6.)
        .color(t.c.foreground)
        .placeholder("Search files", t.c.muted_foreground)
        .on_edit(|s: &mut App| &mut s.ui.panel.files.query)
        .on_input_change(search_changed)
        .on_input_key(|s: &mut App, e: &KeyEvent, tx: &mut Tx| {
            if e.key != Key::Escape {
                return false;
            }
            let ui = &mut s.ui.panel.files;
            ui.query = TextEdit::new("");
            search_changed(s, tx);
            true
        });
    let mut header = row().h(40.).px(8.).gap(4.).center_y().w_full().child(reload).child(search);
    let known = known_dirs(&ui.dirs);
    if !known.is_empty() && !host {
        let all_open = ui.expand_all || known.iter().all(|d| ui.expanded.contains(d));
        let (label, glyph) = if all_open { ("Collapse all folders", &icons::CHEVRONS_DOWN_UP) } else { ("Expand all folders", &icons::CHEVRONS_UP_DOWN) };
        header = header.child(button(label, glyph).on_press(toggle_all).build(t).help(label));
    }
    header
}

/// `FileExplorerPane` with `FileBrowserPanel`: the bar, then the tree or why it could not list.
fn explorer(app: &App, t: &T) -> El {
    let ui = &app.ui.panel.files;
    let body = match &ui.error {
        Some(error) => scroll(
            row()
                .w_full()
                .padding(16.)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .on_press(|s: &mut App| {
                    s.ui.panel.files.error = None;
                    refresh(s);
                })
                .child(text(format!("{error} Click to retry.")).font(theme::TEXT_XS).color(t.c.destructive).wrap().grow(1.)),
        ),
        None => tree(app, t),
    };
    col().grow(1.).min_h(0.).min_w(0.).role("region").label("File explorer")
        .child(explorer_header(ui, t))
        .child(el().h(1.).w_full().fill(t.c.border.alpha_mul(0.6)))
        .child(body)
}

/// The explorer's left edge, so moving left widens it; the width is saved once the drag ends.
fn explorer_handle(t: &T) -> El {
    el().key("files-explorer-resize")
        .w(1.)
        .self_stretch()
        .fill(t.c.border.alpha_mul(0.6))
        .cursor(rune::Cursor::ResizeColumn)
        .role("separator")
        .label("Resize file explorer")
        .focusable(true)
        .on_key(|s: &mut App, e: &KeyEvent, _: &mut Tx| {
            if e.mods.alt || e.mods.ctrl || e.mods.cmd || e.mods.logo {
                return false;
            }
            let Some(w) = explorer_step(&e.key, explorer_shown_width(s), s.ui.panel.width) else { return false };
            save_explorer_width(s, w);
            true
        })
        .on_drag(|s: &mut App, d: &mut rune::Drag, _: &mut Tx| {
            if d.cancelled() {
                s.ui.panel.files.explorer_drag = None;
                return;
            }
            match d.phase {
                rune::Phase::Down => d.data = explorer_shown_width(s),
                rune::Phase::Move => s.ui.panel.files.explorer_drag = Some(explorer_width(d.data - d.dx, s.ui.panel.width)),
                rune::Phase::Up => {
                    if let Some(w) = s.ui.panel.files.explorer_drag.take() {
                        save_explorer_width(s, w);
                    }
                }
            }
        })
}

fn tree(app: &App, t: &T) -> El {
    let ui = &app.ui.panel.files;
    let root = ui.root.clone();
    let selected = tree_selected(app);
    let status = |label: &str| row().px(12.).py(4.).child(text(label.to_string()).font(theme::TEXT_XS).color(t.c.muted_foreground));
    let mut list = col().w_full().py(4.);
    let query = ui.query.text.trim();
    let (visible, loading) = if query.is_empty() {
        (rows(&ui.dirs, &|p| ui.expanded.contains(p)), !ui.dirs.contains_key(""))
    } else if root.is_some() {
        let found = listed_matches(&ui.dirs, query);
        (rows(&search_tree(&found), &|_| true), false)
    } else {
        match &ui.found {
            Some((_, found, truncated)) => {
                if *truncated {
                    list = list.child(status("More matches available. Refine your search."));
                }
                (rows(&search_tree(found), &|_| true), ui.searching.is_some() || ui.search_due.is_some())
            }
            None => (vec![], true),
        }
    };
    if loading {
        list = list.child(status("Loading files\u{2026}"));
    } else if visible.is_empty() && !query.is_empty() {
        list = list.child(status("No matching files."));
    }
    for r in visible {
        let selected = r.path == selected;
        let glyph = match (r.dir, r.open) {
            (true, true) => icon(&icons::FOLDER_OPEN, 14.).size(14., 14.).color(t.c.muted_foreground),
            (true, false) => icon(&icons::FOLDER, 14.).size(14., 14.).color(t.c.muted_foreground),
            _ => crate::panel::diff::file_icon(&r.path, 14., t.dark),
        };
        let mut line = row()
            .key(format!("files-row-{}", r.path))
            .w_full()
            .h(26.)
            .pl(8. + r.depth as f32 * 12.)
            .pr(8.)
            .gap(6.)
            .center_y()
            .cursor(rune::Cursor::Pointer)
            .focusable(true)
            .role(if r.dir { "button" } else { "link" })
            .label(&r.path)
            .hover(t.c.accent)
            .child(if r.dir {
                icon(if r.open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.).size(12., 12.).color(t.c.muted_foreground)
            } else {
                el().size(12., 12.)
            })
            .child(glyph)
            .child(text(name(&r.path).to_string()).font(theme::TEXT_XS).color(t.c.contrast_foreground).single_line().truncate().grow(1.).min_w(0.));
        if selected {
            line = line.fill(t.c.accent);
        }
        // A host folder's rows are relative to it; what they open and mention is the host path.
        let full = root.as_deref().map_or_else(|| r.path.clone(), |root| join_host(root, &r.path));
        let (path, menu_path, drag_path) = (r.path.clone(), full.clone(), full.clone());
        let dir = r.dir;
        line = line
            .on_drag(move |s: &mut App, drag, tx| {
                if drag.phase == rune::Phase::Up && !drag.cancelled() && drag.dx.hypot(drag.dy) > 4.0
                    && crate::chat::composer::drop_file_mention(s, &file_link(&drag_path), drag.window_position())
                {
                    return;
                }
                tx.live_only();
            })
            .on_press(move |s: &mut App| if dir { toggle_dir(s, path.clone()) } else { super::open_file(s, full.clone()) })
            .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _: &mut Tx| {
                s.ui.panel.files.menu = Some((menu_path.clone(), (at.x, at.y)));
            });
        list = list.child(line);
    }
    scroll(list)
}

/// A row's right-click menu: Copy mention, Add to chat.
pub fn overlays(app: &App, t: &T, out: &mut Vec<El>) {
    viewers::overlays(app, t, out);
    crumb_menu(app, t, out);
    let Some((path, (x, y))) = app.ui.panel.files.menu.clone() else {
        return;
    };
    let link = file_link(&path);
    let (copy_link, chat_link, copied) = (link.clone(), link, path.clone());
    let entries = vec![
        kit::MenuEntry::item(kit::MenuItem::new("Copy mention").on_select_tx(move |s: &mut App, tx: &mut Tx| {
            s.ui.panel.files.menu = None;
            tx.copy(copy_link.clone());
            crate::shell::palette::toast(s, "Mention copied", Some(&copied));
        })),
        kit::MenuEntry::item(kit::MenuItem::new("Add to chat").on_select(move |s: &mut App| {
            s.ui.panel.files.menu = None;
            crate::chat::composer::append_with_chips(s, &format!("{chat_link} "), &[], " ");
        })),
    ];
    kit::Menu::new("files-menu")
        .native(true)
        .width(198.)
        .entries(entries)
        .open(true)
        .at(x, y)
        .on_close(|s: &mut App| s.ui.panel.files.menu = None)
        .overlay(&kit::theme(t), out);
}

/// `editor_width` is the "file-editor" field's width on the last frame.
pub fn view(app: &App, t: &T, editor_width: Option<f32>, image_viewport: Option<[f32; 2]>) -> El {
    let ui = &app.ui.panel.files;
    let access = crate::chat::details::access(app, "filesystem:read");
    if access != crate::chat::details::Access::Granted {
        let message = if access == crate::chat::details::Access::Pending { "Checking file access..." } else { "This connection cannot read host files." };
        return col().grow(1.).min_h(0.).child(text(message).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap().padding(16.));
    }
    let wrap = wrap_on(app);
    let file = !ui.selected.is_empty() && !ui.folder;
    let mut surface = col().grow(1.).min_h(0.);
    if let Some(path) = crumb_path(app) {
        surface = surface.child(subheader(app, &path, wrap, t)).child(el().h(1.).w_full().fill(t.c.border.alpha_mul(0.6)));
    }
    if let Some(error) = &ui.save_error {
        surface = surface.child(
            row()
                .w_full()
                .px(12.)
                .py(6.)
                .fill(t.c.warning_surface)
                .child(
                    text(error)
                        .font(theme::TEXT_2XS)
                        .color(t.c.warning_foreground)
                        .wrap()
                        .grow(1.),
                ),
        );
        surface = surface.child(el().h(1.).w_full().fill(t.c.warning.alpha_mul(0.2)));
    }
    if !ui.selected.is_empty() && !host_path(&ui.selected)
        && crate::chat::details::access(app, "filesystem:write") == crate::chat::details::Access::Denied
    {
        surface = surface
            .child(row().w_full().px(12.).py(6.).child(text("Read-only connection. Unsaved edits are kept until write access returns.").font(theme::TEXT_2XS).color(t.c.muted_foreground).wrap().grow(1.)))
            .child(el().h(1.).w_full().fill(t.c.border));
    }
    if !file {
        return surface.child(explorer(app, t));
    }
    if ui.truncated && ui.image.is_none() && !ui.binary && ui.viewer.is_none() {
        let notice = format!("Preview limited to the first 1 MB of a {} byte file.", grouped(ui.byte_length));
        surface = surface
            .child(row().w_full().px(12.).py(6.).fill(t.c.warning_surface).child(text(notice).font(theme::TEXT_2XS).color(t.c.warning_foreground).wrap().grow(1.)))
            .child(el().h(1.).w_full().fill(t.c.warning.alpha_mul(0.2)));
    }
    let content = if let Some(failure) = &ui.read_failure {
        read_failure_view(failure, t)
    } else if let Some(image) = &ui.image {
        image_view(image, image_viewport, t)
    } else {
        file_body(app, ui, wrap, editor_width, t)
    };
    let mut body = row().grow(1.).min_h(0.).w_full().items_stretch().child(col().grow(1.).min_w(0.).min_h(0.).child(content));
    if explorer_open(app) && !host_path(&ui.selected) {
        body = body
            .child(explorer_handle(t))
            .child(col().w(explorer_shown_width(app)).min_h(0.).self_stretch().child(explorer(app, t)));
    }
    surface.child(body)
}

/// The widest row's label, the icon and indicator beside it and the menu's padding, at least 200.
/// Web's `MenuPopup`: as wide as its widest row, at least 10rem and at most the window less 2rem,
/// where a note wraps. `rows` are each row's text and the room its padding and icons take.
fn crumb_menu_width(rows: &[(f32, f32)], window: Option<f32>) -> f32 {
    let widest = rows.iter().map(|(text, chrome)| text.ceil() + chrome).fold(160., f32::max);
    window.map_or(widest, |w| widest.min((w - 32.).max(160.)))
}

/// `BreadcrumbMenuContent`: the crumb's folder, browsable down and back up to it.
fn crumb_menu(app: &App, t: &T, out: &mut Vec<El>) {
    use kit::{MenuEntry, MenuItem};
    let ui = &app.ui.panel.files;
    let Some((root, dir)) = ui.crumb_menu.clone() else { return };
    let back = crumb_back(&root, &dir);
    let left = back.clone();
    let go_back = move |s: &mut App, e: &KeyEvent, _: &mut Tx| {
        let Some(parent) = left.clone().filter(|_| e.key == Key::Left) else { return false };
        crumb_menu_dir(s, parent);
        true
    };
    let item = |item: MenuItem| MenuEntry::item(item.on_key(go_back.clone()));
    let mut entries = vec![];
    // Web's menu sizes to its rows; each row's text and chrome go here as it is added: a note's
    // padding, a row with an icon, a row with an icon and a trailing mark.
    const NOTE: f32 = 28.;
    const ICON: f32 = 50.;
    const BOTH: f32 = 76.;
    let mut rows: Vec<(f32, f32)> = vec![];
    let mut size = |label: &str, chrome: f32| rows.push((rune::text::measure(label, &[], theme::TEXT_SM, None).0, chrome));
    if let Some(parent) = back {
        let label = if parent.is_empty() { project_name(app) } else { name(&parent).to_owned() };
        size(&format!("Back to {label}"), ICON);
        entries.push(item(MenuItem::new(format!("Back to {label}")).icon(&icons::ARROW_LEFT).on_select(move |s: &mut App| crumb_menu_dir(s, parent.clone()))));
        entries.push(MenuEntry::Separator);
    }
    let data = ui.dirs.get(&dir);
    let failed = ui.listing_failed.contains_key(&dir);
    let loading = ui.listings.iter().any(|(_, d)| *d == dir);
    let partial = ui.partial.contains(&dir);
    let retry = |label: &str| {
        let dir = dir.clone();
        item(MenuItem::new(label).icon(&icons::REFRESH_CW).on_select(move |s: &mut App| load(s, dir.clone())))
    };
    let note = |label: &str| item(MenuItem::new(label).disabled(true).wrap());
    let state = match data {
        None if loading => Some("Loading folder\u{2026}"),
        None if failed => Some("Retry loading folder"),
        None if !partial => Some("This folder is no longer available."),
        _ => None,
    };
    if let Some(label) = state {
        size(label, if loading || failed { ICON } else { NOTE });
    }
    match data {
        None if loading => entries.push(item(MenuItem::new("Loading folder\u{2026}").leading(kit::Spinner::new().size("sm").tone("muted").build(&kit::theme(t))).disabled(true).wrap())),
        None if failed => entries.push(retry("Retry loading folder")),
        None if !partial => entries.push(note("This folder is no longer available.")),
        _ => {
            let children = crumb_children(data.map_or(&[][..], Vec::as_slice), &dir);
            if children.is_empty() {
                let label = if partial { "No entries from this folder are available in the partial workspace index." } else { "This folder is empty." };
                size(label, NOTE);
                entries.push(note(label));
            }
            for child in &children {
                size(&child.label, BOTH);
            }
            for child in children {
                let glyph = if child.dir { icon(&icons::FOLDER, 14.).size(14., 14.).color(t.c.muted_foreground) } else { crate::panel::diff::file_icon(&child.path, 14., t.dark) };
                let path = child.path.clone();
                let entry = MenuItem::new(child.label.clone()).leading(glyph).tooltip(child.path.clone());
                let entry = if child.ignored { entry.label_color(t.c.muted_foreground) } else { entry };
                entries.push(item(if child.dir {
                    entry.trailing(icon(&icons::CHEVRON_RIGHT, 14.).size(14., 14.).color(t.c.muted_foreground)).on_select(move |s: &mut App| crumb_menu_dir(s, path.clone()))
                } else {
                    entry.radio(child.path == ui.selected).on_select(move |s: &mut App| {
                        s.ui.panel.files.crumb_menu = None;
                        super::open_file(s, path.clone());
                    })
                }));
            }
        }
    }
    if failed && data.is_some() {
        size("Refresh failed. Retry", ICON);
        entries.push(MenuEntry::Separator);
        entries.push(retry("Refresh failed. Retry"));
    }
    if partial {
        size("Some workspace entries are not shown.", NOTE);
        entries.push(MenuEntry::Separator);
        entries.push(note("Some workspace entries are not shown."));
    }
    kit::Menu::new("files-crumb")
        .anchor(format!("files-crumb-menu-{root}"))
        .placement(kit::Placement::BottomStart)
        .min_width(crumb_menu_width(&rows, app.ui.desktop.window_size().map(|[w, _]| w)))
        .entries(entries)
        .open(true)
        .on_close(|s: &mut App| s.ui.panel.files.crumb_menu = None)
        .overlay(&kit::theme(t), out);
}

/// The open file: its rendered view, the editor, or "No preview" for what Rune can't draw.
fn file_body(app: &App, ui: &Ui, wrap: bool, width: Option<f32>, t: &T) -> El {
    let kind = fp::kind(&ui.selected);
    if ui.reading.is_some() {
        return editor(ui, t, wrap, width, read_only(app));
    }
    let no_preview = |reason: Option<&str>| {
        fp::no_preview(fp::file_name(&ui.selected), reason, t, |s: &mut App, _: &mut Tx| use_asset(s, AssetUse::External), save_as)
    };
    if let Some(viewer) = &ui.viewer {
        if viewer.loading_full_text() {
            let first_screen = match &ui.table {
                Some(table) if rendered_on(ui) => fp::table(table, ui.line, t),
                _ => editor(ui, t, wrap, width, read_only(app)),
            };
            return col().grow(1.0).min_h(0.0).child(first_screen)
                .child(row().w_full().padding(8.0).child(text("Loading the rest of the file…").font(theme::TEXT_XS).color(t.c.muted_foreground)));
        }
        return viewer.view(app, rendered_on(ui), wrap, t);
    }
    if ui.binary {
        return no_preview(None);
    }
    match (kind, &ui.table, &ui.notebook) {
        (Kind::Notebook, _, Some(Ok(notebook))) => fp::notebook_view(app, &ui.selected, notebook, notebook.cells.len(), t, |_, _, _| el()),
        (Kind::Notebook, _, Some(Err(e))) => no_preview(Some(e.as_str())),
        (Kind::Markdown, ..) if rendered_on(ui) => fp::markdown(app, &ui.selected, &ui.editor.text, t),
        (Kind::Table(_), Some(table), _) if rendered_on(ui) => fp::table(table, ui.line, t),
        (Kind::Mermaid, ..) if rendered_on(ui) => match crate::chat::timeline::markdown::diagram(&ui.editor.text, t) {
            Some(diagram) => fp::diagram(diagram),
            None => no_preview(Some("This diagram type can't be drawn here.")),
        },
        _ => editor(ui, t, wrap, width, read_only(app)),
    }
}

fn scroll(content: El) -> El {
    col()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
}

pub(super) fn image_fixture(app: &mut App) {
    use std::io::Cursor;
    preview_fixture(app, "reports/architecture.png", "", false);
    let picture = image::RgbaImage::from_fn(1440, 1024, |x, y| {
        let blue = (110.0 + 80.0 * (x as f32 / 105.0).sin()) as u8;
        let green = (120.0 + 70.0 * (y as f32 / 60.0).cos()) as u8;
        image::Rgba([35, green, blue, 255])
    });
    let mut png = Cursor::new(Vec::new());
    if picture.write_to(&mut png, image::ImageFormat::Png).is_err() { return }
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    let decoded = cache.load(png.into_inner());
    let deadline = Instant::now() + Duration::from_secs(4);
    while !decoded.is_ready() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ui = &mut app.ui.panel.files;
    ui.images = Some(cache);
    ui.image = Some(Image {
        request: None, url: None, download: Download::default(), decoded: Some(decoded),
        zoom: None, svg: false, failed: false,
    });
}

pub fn fixture(app: &mut App) {
    let v: Value = serde_json::from_str(include_str!("../../fixtures/panel/files.json")).unwrap();
    app.ui.panel.files.dirs.insert(String::new(), v["entries"].as_array().unwrap().clone());
}

/// A file open in a preview mode, `rendered` or as source.
pub fn preview_fixture(app: &mut App, path: &str, contents: &str, rendered: bool) {
    fixture(app);
    let ui = &mut app.ui.panel.files;
    ui.selected = path.into();
    ui.cwd = "/repo".into();
    ui.binary = !fp::kind(path).reads_text();
    ui.rendered = Some(rendered);
    ui.byte_length = contents.len() as u64;
    show(ui, contents.into(), false);
}

/// A recorded file open in the editor; `edit` types into it, `error` fails its save.
pub fn edit_fixture(app: &mut App, edit: Option<&str>, error: bool) {
    fixture(app);
    let v: Value =
        serde_json::from_str(include_str!("../../fixtures/panel/file-edit.json")).unwrap();
    let ui = &mut app.ui.panel.files;
    ui.selected = data::s(&v, "relativePath").into();
    ui.cwd = "/repo".into();
    show(ui, data::s(&v, "contents").into(), v["truncated"] == true);
    if let Some(edit) = edit {
        let at = ui.editor.text.find("  return").unwrap_or(0);
        ui.editor.text.insert_str(at, edit);
        ui.editor.focused = true;
        measure(ui);
    }
    if error {
        ui.save_error = Some(format!(
            "Couldn't save {}: Permission denied (os error 13)",
            ui.selected
        ));
    }
}

/// Breadcrumb and explorer scenes over the edit fixture, with `src` listed and open: `case` picks
/// the folder tab, a crumb menu's state, or the explorer hidden.
pub fn crumbs_fixture(app: &mut App, case: &str) {
    edit_fixture(app, None, false);
    let entries = json!([
        {"path": "src/lib", "kind": "directory"},
        {"path": "src/panel", "kind": "directory"},
        {"path": "src/index.ts", "kind": "file"},
        {"path": "src/terminals.ts", "kind": "file"},
        {"path": "src/types.ts", "kind": "file"},
        {"path": "src/types.test.ts", "kind": "file", "ignored": true}
    ]);
    if case == "folder" {
        let key = (app.ui.panel.stash_key.clone(), app.ui.panel.active.unwrap_or(Surface::Files));
        let trail = app.ui.panel.files.selected.clone();
        app.ui.panel.trails.insert(key, trail);
    }
    if case == "host" {
        let key = (app.ui.panel.stash_key.clone(), app.ui.panel.active.unwrap_or(Surface::Files));
        app.ui.panel.trails.insert(key, "/home/me/notes/todo.md".into());
    }
    let ui = &mut app.ui.panel.files;
    ui.dirs.insert("src".into(), entries.as_array().cloned().unwrap_or_default());
    ui.expanded.insert("src".into());
    let menu = |root: &str, dir: &str| Some((root.to_owned(), dir.to_owned()));
    match case {
        "folder" => {
            ui.selected = "src".into();
            ui.folder = true;
        }
        "host" => {
            ui.dirs.clear();
            ui.expanded.clear();
            let listed = json!([
                {"path": "drafts", "kind": "directory"},
                {"path": "archive", "kind": "directory"},
                {"path": "todo.md", "kind": "file"},
                {"path": "ideas.md", "kind": "file"}
            ]);
            ui.dirs.insert(String::new(), listed.as_array().cloned().unwrap_or_default());
            ui.root = Some("/home/me/notes".into());
            ui.selected = "/home/me/notes".into();
            ui.folder = true;
        }
        "menu" => ui.crumb_menu = menu("src", "src"),
        "menu-loading" => {
            ui.listings.push((0, "src/panel".into()));
            ui.crumb_menu = menu("src", "src/panel");
        }
        "menu-retry" => {
            ui.listing_failed.insert("src/lib".into(), "Network error".into());
            ui.crumb_menu = menu("src", "src/lib");
        }
        "menu-gone" => ui.crumb_menu = menu("src", "src/old"),
        "menu-long" => {
            ui.dirs.insert("src/panel".into(), vec![]);
            ui.partial.insert("src/panel".into());
            ui.crumb_menu = menu("src", "src/panel");
        }
        "menu-partial" => {
            ui.listing_failed.insert("src".into(), "Network error".into());
            ui.partial.insert("src".into());
            ui.crumb_menu = menu("src", "src");
        }
        "hidden" => {
            app.client_settings.values.insert(EXPLORER_OPEN_KEY.into(), json!(false));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_read_only_without_filesystem_write() {
        let mut app = App::new();
        assert!(!read_only(&app), "a fixture has every scope");
        crate::chat::details::set_session(&mut app, Some(Ok(json!({"authenticated": true, "scopes": ["filesystem:read"], "auth": {"serverUpdateScope": "environment:maintain"}}))));
        assert!(read_only(&app));
        crate::chat::details::set_session(&mut app, Some(Ok(json!({"authenticated": true, "scopes": ["filesystem:read", "filesystem:write"], "auth": {"serverUpdateScope": "environment:maintain"}}))));
        assert!(!read_only(&app));
        app.ui.panel.files.truncated = true;
        assert!(read_only(&app), "a truncated preview never edits");
    }

    #[test]
    fn breadcrumbs_keep_their_trail_and_list_a_folder_like_the_web() {
        let paths = |trail: &str| -> Vec<(String, String)> { crumbs("repo", trail).into_iter().map(|c| (c.label, c.path)).collect() };
        let pair = |l: &str, p: &str| (l.to_owned(), p.to_owned());
        assert_eq!(paths("src/panel/files.rs"), [pair("repo", ""), pair("src", "src"), pair("panel", "src/panel"), pair("files.rs", "src/panel/files.rs")]);
        assert_eq!(paths("/home/me/a.txt"), [pair("home", "/home"), pair("me", "/home/me"), pair("a.txt", "/home/me/a.txt")], "a host path has no workspace crumb");
        assert_eq!(paths("C:\\work\\a.ts")[0], pair("C:", "C:\\"), "a bare drive is its root");
        assert_eq!(crumb_path_of("src/"), "src");
        assert_eq!(retained_trail(Some("src/panel/files.rs"), "src"), "src/panel/files.rs", "moving up keeps the crumbs below");
        assert_eq!(retained_trail(Some("src/panel/files.rs"), ""), "src/panel/files.rs");
        assert_eq!(retained_trail(Some("src/panel/files.rs"), "docs"), "docs", "going elsewhere starts over");
        assert_eq!(retained_trail(None, "src"), "src");

        let entries = json!([{"path":"src/b10.rs","kind":"file"},{"path":"src/b9.rs","kind":"file"},{"path":"src/Lib","kind":"directory"},{"path":"src/lib/deep.rs","kind":"file"},{"path":"srcx","kind":"file"}]);
        let children: Vec<(String, bool)> = crumb_children(entries.as_array().unwrap(), "src").into_iter().map(|c| (c.label, c.dir)).collect();
        assert_eq!(children, [("Lib".to_owned(), true), ("b9.rs".to_owned(), false), ("b10.rs".to_owned(), false)], "folders first, numbers in order");
        assert_eq!(crumb_back("src", "src/panel"), Some("src".to_owned()));
        assert_eq!(crumb_back("src", "src"), None, "a crumb's menu stops at its own folder");
        assert_eq!(crumb_back("", "src"), Some(String::new()));
        assert_eq!(crumb_menu_width(&[(40., 28.)], Some(1440.)), 160., "at least 10rem");
        assert_eq!(crumb_menu_width(&[(40., 28.), (470.4, 28.)], Some(1440.)), 499., "as wide as its widest row, past the old 480");
        assert_eq!(crumb_menu_width(&[(900., 28.)], Some(600.)), 568., "at most the window less 2rem, where notes wrap");
        assert_eq!(crumb_menu_width(&[(900., 28.)], None), 928.);
        assert_eq!(crumb_menu_width(&[(900., 28.)], Some(100.)), 160.);
        let ignored = json!([{"path":"src/dist","kind":"directory","ignored":true},{"path":"src/a.rs","kind":"file"}]);
        let dimmed: Vec<(String, bool)> = crumb_children(ignored.as_array().unwrap(), "src").into_iter().map(|c| (c.label, c.ignored)).collect();
        assert_eq!(dimmed, [("dist".to_owned(), true), ("a.rs".to_owned(), false)]);

        assert_eq!(join_host("/home/me", "notes/a.md"), "/home/me/notes/a.md");
        assert_eq!(join_host("/", "etc"), "/etc");
        assert_eq!(join_host("C:\\work", "src/a.ts"), "C:\\work\\src\\a.ts");
        assert_eq!(join_host("\\\\server\\share\\", "a.txt"), "\\\\server\\share\\a.txt");
        assert!(listable_host("/home/me") && listable_host("C:\\") && listable_host("\\\\server\\share"));
        assert!(!listable_host("\\\\server"), "a UNC server lists no folder");
        assert!(!listable_host("src/panel"), "a workspace path is no host folder");
        assert_eq!(trail_child("/home/me", "/home/me/notes/a.md").as_deref(), Some("notes"));
        assert_eq!(trail_child("/home/me/", "/home/me/notes/a.md").as_deref(), Some("notes"));
        assert_eq!(trail_child("/home/me/notes/a.md", "/home/me/notes/a.md"), None);
        assert_eq!(trail_child("/srv", "/home/me/notes/a.md"), None);

        let mut listed = HashMap::new();
        listed.insert(String::new(), json!([{"path":"Notes","kind":"directory"},{"path":"todo.md","kind":"file"}]).as_array().cloned().unwrap());
        listed.insert("Notes".to_owned(), json!([{"path":"Notes/plan.md","kind":"file"},{"path":"Notes/old","kind":"directory"}]).as_array().cloned().unwrap());
        let found = |query: &str| -> Vec<String> {
            let mut paths: Vec<String> = listed_matches(&listed, query).iter().map(|e| data::s(e, "path").to_owned()).collect();
            paths.sort();
            paths
        };
        assert_eq!(found("NO"), ["Notes", "Notes/old", "Notes/plan.md"], "the whole path holds the query, as Pierre's tree matches");
        assert_eq!(found(" .MD "), ["Notes/plan.md", "todo.md"]);
        assert_eq!(found("notes\\p"), ["Notes/plan.md"], "a backslash reads as a slash");
        assert_eq!(found("old/"), ["Notes/old"], "a folder's path ends in a slash");
        assert!(found("ld/p").is_empty(), "no fuzzy or subsequence matches");
    }

    #[test]
    fn a_crumb_opens_its_folder_beside_a_file_or_in_place_of_a_folder() {
        let (files, a, b, c) = (Surface::Files, Surface::Tab(1), Surface::Tab(2), Surface::Tab(3));
        assert_eq!(arrange(&[a, b], a, c, true), [a, c, b], "the file stays and its folder opens after it");
        assert_eq!(arrange(&[a, b], a, c, false), [c, b], "a folder gives way");
        assert_eq!(arrange(&[a, b], a, b, false), [b], "a target already open is shown where it is");
        assert_eq!(arrange(&[files, a], a, c, false), [c], "a folder tab replaces the bare Files tab");
        assert_eq!(arrange(&[a, b], a, files, false), [files, b], "the workspace crumb is the Files tab");
    }

    #[test]
    fn the_explorer_resizes_within_web_bounds() {
        assert_eq!((explorer_width(100., 1000.), explorer_width(900., 1000.), explorer_width(300., 500.)), (160., 560., 244.));
        assert_eq!(explorer_width(300., 300.), 160., "never under its minimum");
        let step = |key: Key| explorer_step(&key, 256., 1000.);
        assert_eq!((step(Key::Left), step(Key::Right), step(Key::Home), step(Key::End)), (Some(272.), Some(240.), Some(160.), Some(560.)));
        assert_eq!(step(Key::Up), None);
    }

    #[test]
    fn drafts_wait_for_write_access_and_resume_when_it_returns() {
        let session = |scopes: &[&str]| Some(Ok(json!({"authenticated": true, "scopes": scopes, "auth": {"serverUpdateScope": "environment:maintain"}})));
        let mut app = App::new();
        let tx = &mut Tx::default();
        let ui = &mut app.ui.panel.files;
        (ui.environment, ui.cwd, ui.selected) = (app.ui.env.active.clone(), "/repo".into(), "a.ts".into());
        show(ui, "server".into(), false);
        ui.editor.text = "draft".into();
        let key = (app.ui.env.active.clone(), "/repo".to_owned(), "a.ts".to_owned());

        crate::chat::details::set_session(&mut app, session(&["filesystem:read"]));
        assert!(!resume_writes(&mut app, tx), "losing access resumes nothing");
        flush(&mut app);
        let ui = &app.ui.panel.files;
        assert!(ui.writes.is_empty(), "no write goes out without filesystem:write");
        assert_eq!(ui.unsaved.get(&key).map(String::as_str), Some("draft"));
        assert!(pending(&app));

        crate::chat::details::set_session(&mut app, session(&["filesystem:read", "filesystem:write"]));
        assert!(resume_writes(&mut app, tx));
        let ui = &app.ui.panel.files;
        assert!(ui.unsaved.is_empty() && ui.due.is_some(), "the held draft goes back on the debounce");
        assert_eq!((ui.editor.text.as_str(), ui.sent.as_str()), ("draft", "server"));
        assert!(!resume_writes(&mut app, tx), "only the change resumes");

        let ui = &mut app.ui.panel.files;
        ui.environment = "elsewhere".into();
        crate::chat::details::set_session(&mut app, session(&["filesystem:read"]));
        assert!(can_write(&app, "elsewhere"), "another environment's scopes are not this session's");
    }

    #[test]
    fn line_numbers_and_width_follow_the_text() {
        let mut ui = Ui::default();
        show(&mut ui, "a\n\tbc\n".into(), false);
        assert_eq!(ui.numbers, "1\n2\n3");
        assert_eq!(ui.columns, 6);
        let mut ui = Ui::default();
        show(&mut ui, (0..10).map(|_| "x\n").collect(), false);
        assert!(ui.numbers.starts_with(" 1\n 2\n"), "{:?}", ui.numbers);
    }

    #[test]
    fn a_search_match_marks_its_whole_line() {
        let text = "one\ntwo words\n\nlast";
        assert_eq!(line_range(text, 1), Some(0..3));
        assert_eq!(&text[line_range(text, 2).unwrap()], "two words");
        assert_eq!(line_range(text, 3), Some(14..14));
        assert_eq!(&text[line_range(text, 4).unwrap()], "last");
        assert_eq!(line_range(text, 5), None);
    }

    #[test]
    fn the_wrapped_gutter_numbers_each_lines_first_row() {
        let rows = |line: &str| line.len().div_ceil(4);
        assert_eq!(wrapped_numbers("ab\nabcdefghij\n\nxyz", rows), "1\n2\n\n\n3\n4");
        let long = (0..12).map(|_| "x").collect::<Vec<_>>().join("\n");
        assert_eq!(wrapped_numbers(&long, |_| 1).lines().next(), Some(" 1"), "numbers right-align to the widest");
    }

    #[test]
    fn previews_parse_on_read_and_follow_their_kind_defaults() {
        let mut ui = Ui { selected: "data.csv".into(), ..Ui::default() };
        show(&mut ui, "a,b\n1,2\n".into(), false);
        assert!(rendered_on(&ui), "tables open rendered");
        assert_eq!(ui.table.as_ref().map(|t| t.rows.len()), Some(2));
        ui.editor.text.push_str("3,4\n");
        ui.rendered = Some(false);
        ui.rendered = Some(!rendered_on(&ui));
        prepare(&mut ui);
        assert_eq!(ui.table.as_ref().map(|t| t.rows.len()), Some(3), "toggling back renders the edited source");
        ui.selected = "README.md".into();
        ui.rendered = None;
        assert!(!rendered_on(&ui), "markdown opens as source");
        ui.selected = "flow.mmd".into();
        assert!(rendered_on(&ui), "Mermaid opens as its diagram");
        ui.selected = "nb.ipynb".into();
        show(&mut ui, r#"{"nbformat":4,"cells":[]}"#.into(), false);
        assert!(matches!(ui.notebook, Some(Ok(_))) && ui.table.is_none());
        assert_eq!((grouped(999), grouped(1_048_576), grouped(12_345_678)), ("999".into(), "1,048,576".into(), "12,345,678".into()));
    }

    #[test]
    fn image_fit_respects_both_axes_and_never_enlarges_the_image() {
        assert_eq!(fit_image([200.0, 100.0], [132.0, 132.0]), 0.5);
        assert_eq!(fit_image([100.0, 200.0], [132.0, 132.0]), 0.5);
        assert_eq!(fit_image([50.0, 50.0], [132.0, 132.0]), 1.0);
        assert_eq!(image_zoom(0.05, 0.8), 0.05);
        assert_eq!(image_zoom(8.0, 1.25), 8.0);
    }

    #[test]
    fn images_preview_and_read_failures_read_like_the_web() {
        assert!(is_image("assets/Logo.PNG") && is_image("a.svg") && !is_image("png.ts"));
        let cause = json!([{"_tag":"Fail","error":{"_tag":"ProjectReadFileError","failure":"binary_file","message":"Failed to read workspace file 'a.bin'."}}]);
        assert_eq!(read_error(&cause), "The file is binary and cannot be displayed as text.");
        let cause = json!([{"_tag":"Fail","error":{"failure":"operation_failed","operation":"realpath-workspace-root","message":"x"}}]);
        assert_eq!(read_error(&cause), "The workspace folder could not be accessed.");
        let cause = json!([{"_tag":"Fail","error":{"failure":"resolved_path_outside_root","cwd":"/w","resolvedPath":"/etc/passwd"}}]);
        let failure = read_failure(&cause, "/fallback");
        assert_eq!((failure.attempted.as_deref(), failure.cwd.as_str()), (Some("/etc/passwd"), "/w"));
        assert_eq!(read_failure(&json!({"message":"x"}), "/fallback").cwd, "/fallback");
        assert_eq!(read_error(&json!({"message":"network worker stopped"})), "network worker stopped");
    }

    #[test]
    fn gif_webp_and_bmp_previews_decode_and_svg_is_sniffed() {
        let picture = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 10, 10, 255])));
        for format in [image::ImageFormat::Gif, image::ImageFormat::WebP, image::ImageFormat::Bmp] {
            let mut bytes = std::io::Cursor::new(Vec::new());
            picture.write_to(&mut bytes, format).expect("encodes");
            let decoded = image::load_from_memory(bytes.get_ref()).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            assert_eq!((decoded.width(), decoded.height()), (3, 2), "{format:?}");
            assert!(!is_svg(bytes.get_ref()));
        }
        assert!(is_svg(b"  <svg xmlns='http://www.w3.org/2000/svg'/>"));
    }

    #[test]
    fn the_tree_lists_folders_first_and_search_shows_matches_under_their_folders() {
        let entries = |v: Value| v.as_array().unwrap().clone();
        let mut dirs = HashMap::new();
        dirs.insert(String::new(), entries(json!([{"path":"b.ts","kind":"file"},{"path":"src","kind":"directory"},{"path":"A.md","kind":"file"},{"path":"lib","kind":"directory"}])));
        dirs.insert("src".to_string(), entries(json!([{"path":"src/main.rs","kind":"file"}])));
        let view = |open: &[&str]| -> Vec<(String, usize)> { rows(&dirs, &|p| open.iter().any(|o| *o == p)).into_iter().map(|r| (r.path, r.depth)).collect() };
        let at = |p: &str, d: usize| (p.to_string(), d);
        assert_eq!(view(&[]), [at("lib", 0), at("src", 0), at("A.md", 0), at("b.ts", 0)]);
        // An open folder that hasn't loaded shows no children yet.
        assert_eq!(view(&["src", "lib"]), [at("lib", 0), at("src", 0), at("src/main.rs", 1), at("A.md", 0), at("b.ts", 0)]);
        assert_eq!(known_dirs(&dirs).len(), 2);

        let found = search_tree(&entries(json!([{"path":"src/a/x.rs","kind":"file"},{"path":"src/b.rs","kind":"file"}])));
        let rows: Vec<(String, usize, bool)> = rows(&found, &|_| true).into_iter().map(|r| (r.path, r.depth, r.dir)).collect();
        assert_eq!(
            rows,
            [("src".into(), 0, true), ("src/a".into(), 1, true), ("src/a/x.rs".into(), 2, false), ("src/b.rs".into(), 1, false)]
        );
    }

    #[test]
    fn mentions_match_the_web_file_link() {
        assert_eq!(file_link("src/main.rs"), "[main.rs](src/main.rs)");
        assert_eq!(file_link("docs/a b (1)#?.md"), "[a b (1)#?.md](docs/a%20b%20%281%29%23%3F.md)");
        assert_eq!(file_link("x/[n]é.md"), "[\\[n\\]é.md](x/%5Bn%5D%C3%A9.md)");
    }

    #[test]
    fn a_failed_draft_resumes_when_the_file_reopens() {
        let mut ui = Ui::default();
        ui.cwd = "/repo".into();
        ui.selected = "a.ts".into();
        ui.unsaved
            .insert((String::new(), "/repo".into(), "a.ts".into()), "draft".into());
        show(&mut ui, "server".into(), false);
        assert_eq!(ui.editor.text, "draft");
        assert_eq!(ui.saved, "server");
        assert_eq!(ui.sent, "server");
        assert!(ui.unsaved.is_empty());

        ui.environment = "remote".into();
        ui.writes.push(Write { id: Some(1), environment: "local".into(), cwd: "/repo".into(), path: "a.ts".into(), contents: "local draft".into() });
        show(&mut ui, "remote server".into(), false);
        assert_eq!(ui.editor.text, "remote server");
        ui.environment = "local".into();
        show(&mut ui, "local server".into(), false);
        assert_eq!(ui.editor.text, "local draft");
        assert_eq!(ui.sent, "local draft");
        assert_eq!(ui.saved, "local server");
    }
}
