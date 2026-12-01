//! Global command overlay. Navigation stays local; mutations go through Source::net.
use crate::{
    App, Appearance, Route, data, icons, kit,
    theme::{self, AlphaMul, T},
};
use rune::{Cx, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub(crate) mod actions;
pub(crate) mod add_project;
mod scenes;
mod thread_row;
pub use scenes::SCENES;

#[derive(Default)]
pub struct Ui {
    pub open: bool,
    pub query: TextEdit,
    pub selected: usize,
    pub page: String,
    pub gallery: Option<&'static str>,
    pub gallery_edit: TextEdit,
    pub gallery_on: bool,
    pub gallery_menu: bool,
    pub gallery_combo: kit::ComboboxState,
    searches: Vec<(u64, String)>,
    acknowledgements: Vec<u64>,
    message_query: String,
    search_due: Option<i64>,
    message_matches: Vec<serde_json::Value>,
    restart: Option<Restart>,
    /// Pages under the current one, so Escape and Backspace walk back.
    back: Vec<(String, String)>,
    /// Arrow keys picked a row; views without auto-highlight leave Enter to submit until then.
    picked: bool,
    add: add_project::State,
    act: actions::State,
    /// `linkedThreadSearch`: a pull request's linked threads, shown while the query is still the
    /// one the palette opened with: (query, environment, threads).
    linked: Option<(String, String, Vec<serde_json::Value>)>,
    /// `useOrderWhileOpen`: project group keys in the order the project and "New thread in"
    /// lists had when the palette opened; emptied while it is closed.
    order: std::cell::RefCell<[Vec<String>; 2]>,
}
/// A toast button: its label, whether it is the primary one, and what it does.
pub(crate) type ToastAction = crate::shell::toast::Action;
struct Restart {
    thread: String,
    remaining: Vec<String>,
    pending: u64,
    refresh: serde_json::Value,
    refreshed: bool,
}
#[derive(Clone)]
enum Action {
    Navigate(Route),
    Page(&'static str),
    Appearance(&'static str),
    /// A theme for both appearances, or for the one it has (`setThemeHalf`).
    Theme(String, Option<&'static str>),
    PinProject(String, bool),
    /// A project group's pin, set on every member (`toggleProjectGroupPin`).
    PinGroup(Vec<String>, bool),
    Restart(String),
    OpenProject(String),
    AddProject,
    /// "Add project" on one environment, from the environment list.
    AddProjectIn(String),
    NewProject,
    /// The New project page's environment switcher.
    NewProjectIn(String),
    Source(add_project::Source),
    Browse(String),
    TogglePublish,
    Triage,
    NewWithoutProject,
    Find,
    /// "Find on page in browser": the panel's browser opens its find bar.
    FindInBrowser,
    CopyThread,
    CopyPromptLink(String),
    ShareWithGuest(String),
    ToggleThemeEditor,
    /// A settings search result: its page and title.
    Setting(String, String),
    LinkPr(String),
    ShowPrs,
    Files,
    ContentSearch,
    CheckForUpdates,
    OpenFile(String),
    ProjectSettings(String),
    FocusWorkspace(bool),
    /// A linked thread, on the environment that reported it.
    OpenLinked(String, String, String),
    /// A message match: open its thread with find on the matched words.
    FindMessage(String, String),
    /// An action from the open thread's menu.
    Thread(crate::shell::sidebar::ThreadOp, String),
}
enum Trailing {
    None,
    Chevron,
    /// Not ready: a "Setup Required" button that explains why.
    Setup(String),
    Check(bool),
    /// The picked row of a switcher: a check mark.
    Picked,
    /// The theme or appearance in use: "Current" in muted text.
    Current,
    /// A theme row: "Current" when in use, then a 12px preview per appearance it has.
    Theme(bool, serde_json::Value, Vec<&'static str>),
    /// `ProjectPinButton`: a project row's pin, always shown once pinned, else on the highlight.
    /// It writes every member of the project's group together.
    Pin(Vec<String>, bool),
    /// "Create private repository" with several hosts: the host picker (`PROVIDERS` indexes and
    /// the picked one), then the checkbox.
    Host(Vec<usize>, usize, bool),
}
struct SearchTerm {
    value: String,
    weight: f32,
    context: bool,
    keyword: bool,
}
impl SearchTerm {
    fn context(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            weight: 0.25,
            context: true,
            keyword: false,
        }
    }
    fn weighted(value: impl Into<String>, weight: f32) -> Self {
        Self {
            value: value.into(),
            weight,
            context: false,
            keyword: false,
        }
    }
    fn keyword(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            weight: 0.6,
            context: false,
            keyword: true,
        }
    }
}
struct Item {
    title: String,
    group: &'static str,
    glyph: &'static rune::Icon,
    shortcut: String,
    action: Action,
    subtitle: Option<String>,
    description: Option<String>,
    disabled: bool,
    trailing: Trailing,
    brand: Option<usize>,
    highlight: Option<(Vec<(usize, usize)>, Vec<(usize, usize)>)>,
    /// Title bytes from here on are semibold ("New thread in **demo**").
    strong_from: Option<usize>,
    timestamp: Option<String>,
    fields: Vec<SearchTerm>,
    pick: (i64, bool),
    references: Vec<String>,
    usage: f32,
    /// `shortcutCommand` for the jump keys: pressing it runs this row.
    command: Option<String>,
    /// Kept last in its group with no group weight: the thread already open.
    secondary: bool,
    /// The row's thread, as an index into `state().threads` for this frame.
    thread: Option<usize>,
}
/// `pickableProjectGroups` over the sidebar's grouping: one row per project however many machines
/// have it, archived groups out, pinned first. "New thread in…" (`new_thread`) leaves out the
/// scratch project and starts in the open project when the group holds it.
fn project_items(s: &App, new_thread: bool) -> Vec<Item> {
    let state = s.state();
    let by_id = |id: &str| state.projects.iter().find(|p| data::s(p, "id") == id);
    let current = match &s.route {
        Route::Thread(id) => state.threads.iter().find(|v| data::s(v, "id") == id).map(|v| data::s(v, "projectId")),
        Route::Home { project_id } => project_id.as_deref(),
        _ => None,
    };
    let can_pin = actions::can_organize_projects(s);
    let (groups, _) = crate::shell::sidebar::folders::group_of(s);
    let mut groups: Vec<_> = groups.into_iter().filter(|g| !g.archived).collect();
    groups.sort_by_key(|g| !g.pinned);
    // `buildSidebarProjectPickerEntries`: the preferred project leads the unpinned ones.
    let preferred_id = current.map(str::to_owned).or_else(|| crate::chat::home::draft_project(s).map(|p| data::s(p, "id").to_owned()));
    let is_preferred = |g: &crate::shell::sidebar::folders::Group| preferred_id.as_ref().is_some_and(|p| g.members.contains(p));
    if new_thread
        && let Some(at) = groups.iter().position(|g| is_preferred(g) && !g.pinned)
    {
        let preferred = groups.remove(at);
        let pinned = groups.iter().filter(|g| g.pinned).count();
        groups.insert(pinned, preferred);
    }
    // Rows keep the order they had when the palette opened, so a pin cannot move a row (or its
    // jump number) under the pointer; rows that arrive later join at the end.
    if s.ui.shell.palette.open {
        let mut orders = s.ui.shell.palette.order.borrow_mut();
        let order = &mut orders[new_thread as usize];
        groups = keep_order(groups, order, |g| g.key.as_str());
    }
    let scratch_of = |g: &crate::shell::sidebar::folders::Group| by_id(&g.representative).is_some_and(|p| actions::is_scratch_project(s, p));
    let no_project_at = no_project_index(&groups.iter().map(|g| (scratch_of(g), g.pinned, is_preferred(g))).collect::<Vec<_>>());
    let mut out = vec![];
    for g in groups {
        let Some(representative) = by_id(&g.representative) else { continue };
        if new_thread && actions::is_scratch_project(s, representative) {
            continue;
        }
        let target = current.filter(|c| g.members.iter().any(|m| m.as_str() == *c)).unwrap_or(g.representative.as_str()).to_owned();
        let action = if new_thread { Action::Navigate(Route::Home { project_id: Some(target) }) } else { Action::OpenProject(target) };
        let mut row = item(g.label.clone(), "Projects", &icons::FOLDER_GIT_2, "", action);
        // `buildCommandPaletteProjectMetadata`: every member's title, root and location.
        let mut locations: Vec<String> = vec![];
        for member in g.members.iter().filter_map(|m| by_id(m)) {
            let location = crate::env::location(s, member);
            row.fields.push(SearchTerm::weighted(data::s(member, "title"), 0.6));
            row.fields.push(SearchTerm::weighted(data::s(member, "workspaceRoot"), 0.6));
            row.fields.push(SearchTerm::weighted(location.clone(), 0.6));
            if !locations.contains(&location) {
                locations.push(location);
            }
        }
        row.subtitle = Some(if g.members.len() > 1 {
            locations.join(" · ")
        } else {
            format!("{} · {}", crate::env::location(s, representative), data::s(representative, "workspaceRoot"))
        });
        if can_pin {
            row.trailing = Trailing::Pin(g.members.clone(), g.pinned);
        }
        out.push(row);
    }
    // Jump keys follow the project rows as shown; "No project" keeps its own shortcut.
    if new_thread {
        for (n, row) in out.iter_mut().take(9).enumerate() {
            let command = format!("thread.jump.{}", n + 1);
            row.shortcut = shortcut_label(s, &command);
            row.command = Some(command);
        }
    }
    if new_thread && actions::scratch_available(s) {
        let mut none = item("No project", "Projects", &icons::MESSAGE_SQUARE_DASHED, &shortcut_label(s, "chat.newWithoutProject"), Action::NewWithoutProject);
        none.fields = keywords(&["no project", "without project", "none"]);
        out.insert(no_project_at.min(out.len()), none);
    }
    if new_thread && out.is_empty() {
        out.push(item("Add project", "Projects", &icons::FOLDER_PLUS, "", Action::AddProject));
    }
    out
}

/// `keepOrder` then `withArrivedKeys`: `items` sorted into `order` by key, unknown ones after in
/// their own order, and `order` extended with them.
fn keep_order<T>(items: Vec<T>, order: &mut Vec<String>, key: impl Fn(&T) -> &str) -> Vec<T> {
    let rank: std::collections::HashMap<&str, usize> = order.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
    let mut ranked: Vec<(usize, T)> = items.into_iter().enumerate().map(|(i, item)| (rank.get(key(&item)).copied().unwrap_or(order.len() + i), item)).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let arrived: Vec<String> = ranked.iter().map(|(_, item)| key(item)).filter(|k| !rank.contains_key(k)).map(str::to_owned).collect();
    order.extend(arrived);
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// `newThreadNoProjectIndex` over `(scratch, pinned, preferred)` picker entries: a pinned or
/// preferred scratch project keeps its place, else "No project" follows the pinned projects.
fn no_project_index(entries: &[(bool, bool, bool)]) -> usize {
    let projects: Vec<_> = entries.iter().filter(|e| !e.0).collect();
    if let Some(at) = entries.iter().position(|e| e.0)
        && (entries[at].1 || entries[at].2)
    {
        return entries[..at].iter().filter(|e| !e.0).count();
    }
    let pinned = projects.iter().filter(|e| e.1).count();
    (pinned + 1).min(projects.len())
}

fn item(
    title: impl Into<String>,
    group: &'static str,
    glyph: &'static rune::Icon,
    shortcut: &str,
    action: Action,
) -> Item {
    Item {
        title: title.into(),
        group,
        glyph,
        shortcut: shortcut.into(),
        action: action.clone(),
        subtitle: None,
        description: None,
        disabled: false,
        // Only submenus carry a chevron on web.
        trailing: if matches!(action, Action::Page(_)) {
            Trailing::Chevron
        } else {
            Trailing::None
        },
        brand: None,
        highlight: None,
        strong_from: None,
        timestamp: None,
        pick: (0, false),
        references: vec![],
        command: None,
        secondary: false,
        thread: None,
        fields: match &action {
            Action::Theme(..) | Action::Appearance(_) => vec![],
            Action::Restart(_) => [
                "restart", "reset", "reload", "agent", "session", "skills", "plugins", "mcp",
            ]
            .into_iter()
            .map(SearchTerm::keyword)
            .collect(),
            Action::Page("projects") => ["new thread", "project", "pick", "choose", "select"]
                .into_iter()
                .map(SearchTerm::keyword)
                .collect(),
            Action::Navigate(Route::Settings(_)) => {
                ["settings", "preferences", "configuration", "keybindings"]
                    .into_iter()
                    .map(SearchTerm::keyword)
                    .collect()
            }
            Action::Navigate(Route::Home { .. }) => ["new thread", "chat", "create", "draft"]
                .into_iter()
                .map(SearchTerm::keyword)
                .collect(),
            _ => vec![],
        },
        usage: 1.,
    }
}

/// "Change theme": T3 Code, the built-ins, saved themes, then the environment's published ones;
/// the theme the rendered appearance uses is Current.
fn theme_items(s: &App) -> Vec<Item> {
    let dark = s.ui.shell.dark.get();
    let current = s.client_settings.values.get(if dark { "themeDark" } else { "themeLight" }).and_then(serde_json::Value::as_str).unwrap_or("t3-code").to_owned();
    crate::settings::themes::library(s)
        .into_iter()
        .map(|v| {
            let id = data::s(&v, "id").to_owned();
            let modes = crate::settings::themes::modes(&v);
            let half = (modes.len() == 1 && id != "t3-code").then(|| modes[0]);
            let mut row = item(data::s(&v, "label"), "Change theme", &icons::PALETTE, "", Action::Theme(id.clone(), half));
            row.description = half.map(|mode| format!("For {mode} mode"));
            row.fields = keywords(&[data::s(&v, "label"), "theme", "appearance"]);
            row.trailing = Trailing::Theme(id == current, v, modes);
            row
        })
        .collect()
}
/// `notifyThemeSaveFailure` when the client settings file could not take the choice.
fn theme_saved(s: &mut App) -> bool {
    if s.client_settings.error.is_none() {
        return true;
    }
    toast_error(s, "Couldn\u{2019}t save theme selection", Some("Try again."));
    false
}
/// "Change appearance": System, Light and Dark, the saved mode marked Current.
fn appearance_items(s: &App) -> Vec<Item> {
    [("system", "System", &icons::MONITOR, Appearance::System), ("light", "Light", &icons::SUN, Appearance::Light), ("dark", "Dark", &icons::MOON, Appearance::Dark)]
        .into_iter()
        .map(|(mode, label, glyph, appearance)| {
            let mut row = item(label, "Change appearance", glyph, "", Action::Appearance(mode));
            row.fields = keywords(&[label, "appearance", "mode"]);
            if s.appearance == appearance {
                row.trailing = Trailing::Current;
            }
            row
        })
        .collect()
}
fn keywords(terms: &[&str]) -> Vec<SearchTerm> {
    terms.iter().map(|v| SearchTerm::keyword(*v)).collect()
}
/// A configured shortcut as the web's `shortcutLabelForCommand` writes it: ⌃⌥⇧⌘ then the key on
/// mac, "Ctrl+Shift+N" elsewhere.
pub fn shortcut_label(s: &App, command: &str) -> String {
    let binding = s.state().config.as_ref().and_then(|v| v["keybindings"].as_array()).and_then(|rows| {
        rows.iter().find(|v| v["command"] == command && v["when"].is_null()).or_else(|| rows.iter().find(|v| v["command"] == command))
    });
    binding.map_or_else(String::new, |v| format_shortcut(&v["shortcut"], cfg!(target_os = "macos")))
}

fn format_shortcut(k: &serde_json::Value, mac: bool) -> String {
    let yes = |name: &str| k[name].as_bool().unwrap_or(false);
    let key = k["key"].as_str().unwrap_or("");
    let (ctrl, meta) = (yes("ctrlKey") || (yes("modKey") && !mac), yes("metaKey") || (yes("modKey") && mac));
    if !mac {
        let mut parts: Vec<String> = [(ctrl, "Ctrl"), (yes("altKey"), "Alt"), (yes("shiftKey"), "Shift"), (meta, "Meta")]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, name)| name.to_string())
            .collect();
        parts.push(match key {
            " " | "space" => "Space".into(),
            "escape" => "Esc".into(),
            "arrowup" => "Up".into(),
            "arrowdown" => "Down".into(),
            "arrowleft" => "Left".into(),
            "arrowright" => "Right".into(),
            one if one.chars().count() == 1 => one.to_uppercase(),
            word => word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect(),
        });
        return parts.join("+");
    }
    let mut label = String::new();
    for (on, glyph) in [(ctrl, "⌃"), (yes("altKey"), "⌥"), (yes("shiftKey"), "⇧"), (meta, "⌘")] {
        if on {
            label.push_str(glyph);
        }
    }
    label.push_str(&match key {
        "enter" => "↵".into(),
        "escape" => "Esc".into(),
        "arrowup" => "↑".into(),
        "arrowdown" => "↓".into(),
        "arrowleft" => "←".into(),
        "arrowright" => "→".into(),
        "backspace" => "⌫".into(),
        "space" => "Space".into(),
        other => other.to_uppercase(),
    });
    label
}
use crate::shell::toast::{self as stack, Kind, TIMEOUT_MS};

/// Web's `type` for a toast raised without one here, by its title: the success, info and loading
/// toasts web raises with the same titles.
fn kind_of(title: &str) -> Kind {
    const SUCCESS: &[&str] = &[
        "ACP provider configured", "ACP provider disabled", "ACP session deleted", "Added to the composer", "Agent session will restart",
        "Asked in a thread", "Backend added", "Brought back", "Checkout ready", "Keybindings updated", "Logged out of ACP agent",
        "Plan saved to workspace", "Project created", "Provider instance added", "Recording saved", "Revert pull request opened", "Route added",
        "Screenshot saved", "Server deregistered", "Shortcut saved", "Started in background", "T3 Connect enabled", "Thanks for the star!",
        "Update downloaded", "Branch deleted",
    ];
    const SUCCESS_PREFIX: &[&str] = &["Cloned ", "Created ", "Deleted action ", "Imported ", "Linked ", "Published to ", "Started ", "Updated ", "Cleared "];
    const SUCCESS_SUFFIX: &[&str] = &[" copied", " added", " created", " saved", " updated"];
    const INFO: &[&str] = &[
        "Annotation attached to draft", "Linked prompt ready", "Preview is desktop-only", "Process already exited", "Prompt added from a link",
        "Still bringing attached context into this message.", "Still compressing a pasted image.", "The page copied text",
        "This commit is not in the thread's workspace", "This thread is no longer available", "Turn stopped; the agent is still shutting down",
        "Turn stopped; the agent process kept running", "Usage limits are unavailable for this provider", "Your typed text was set aside",
    ];
    const INFO_PREFIX: &[&str] = &["Downloaded ", "Large paste attached as ", "Give "];
    if SUCCESS.contains(&title) || SUCCESS_PREFIX.iter().any(|p| title.starts_with(p)) || SUCCESS_SUFFIX.iter().any(|p| title.ends_with(p)) {
        Kind::Success
    } else if INFO.contains(&title) || INFO_PREFIX.iter().any(|p| title.starts_with(p)) {
        Kind::Info
    } else if title.ends_with('…') || title.ends_with("...") {
        Kind::Loading
    } else {
        Kind::Plain
    }
}
fn raise(s: &mut App, title: &str, description: Option<&str>, kind: Kind, actions: Vec<ToastAction>, timeout: Option<i64>) {
    let mut toast = stack::Toast::new(title, description, kind);
    toast.actions = actions;
    stack::add(s, toast, timeout);
}
pub(crate) fn toast(s: &mut App, title: &str, description: Option<&str>) {
    toast_with(s, title, description, Vec::new());
}
pub(crate) fn toast_with(s: &mut App, title: &str, description: Option<&str>, actions: Vec<ToastAction>) {
    raise(s, title, description, kind_of(title), actions, Some(TIMEOUT_MS));
}
/// A `type: "info"` toast whose title `kind_of` can't know.
pub(crate) fn toast_info(s: &mut App, title: &str, description: Option<&str>) {
    raise(s, title, description, Kind::Info, Vec::new(), Some(TIMEOUT_MS));
}
/// A `type: "warning"` toast; `disabled` greys out its actions.
pub(crate) fn toast_warning(s: &mut App, title: &str, description: Option<&str>, actions: Vec<ToastAction>, disabled: bool) {
    let labels = if disabled { actions.iter().map(|a| a.0.clone()).collect() } else { Vec::new() };
    raise(s, title, description, Kind::Warning, actions, Some(TIMEOUT_MS));
    if let Some(toast) = stack::newest_mut(s) {
        toast.disabled = labels;
    }
}
#[cfg(test)]
pub(crate) fn toast_title(s: &App) -> Option<&str> {
    stack::newest(s).map(|n| n.title.as_str())
}
#[cfg(test)]
pub(crate) fn toast_description(s: &App) -> Option<&str> {
    stack::newest(s).and_then(|n| n.description.as_deref())
}
#[cfg(test)]
pub(crate) fn press_toast_action(s: &mut App, label: &str) {
    let action = stack::newest(s).and_then(|n| n.actions.iter().find(|a| a.0 == label)).map(|a| a.2.clone()).expect("the toast offers that action");
    action(s, &mut Tx::default());
}
/// The newest toast's `label` action reads "Copied!", disabled, for 2 s.
pub(crate) fn toast_copied(s: &mut App, tx: &mut Tx, label: &str) {
    if let Some(id) = stack::newest(s).map(|t| t.id) {
        stack::copied_on(s, tx, id, label);
    }
}
/// An error toast that stays until dismissed (`timeout: 0` on web), so a long hook failure can
/// be read.
/// A toast web raises as `success` whose title varies, so `kind_of` can't know it.
pub(crate) fn toast_success(s: &mut App, title: &str, description: Option<&str>) {
    raise(s, title, description, Kind::Success, Vec::new(), None);
}
pub(crate) fn toast_error(s: &mut App, title: &str, description: Option<&str>) {
    raise(s, title, description, Kind::Error, Vec::new(), None);
}
/// `toast_error` with actions, such as Copy trace ID.
pub(crate) fn toast_error_with(s: &mut App, title: &str, description: Option<&str>, actions: Vec<ToastAction>) {
    raise(s, title, description, Kind::Error, actions, None);
}
/// A plain toast that stays until dismissed (`timeout: 0` on web), for a result worth reading.
pub(crate) fn toast_warning_sticky(s: &mut App, title: &str, description: Option<&str>) {
    raise(s, title, description, Kind::Warning, Vec::new(), None);
}
/// `toast_with` that stays until dismissed (`timeout: 0` on web).
pub(crate) fn toast_sticky_with(s: &mut App, title: &str, description: Option<&str>, actions: Vec<ToastAction>) {
    raise(s, title, description, kind_of(title), actions, None);
}
pub(crate) fn toast_sticky(s: &mut App, title: &str, description: Option<&str>) {
    raise(s, title, description, kind_of(title), Vec::new(), None);
}
/// An error toast that times out like a plain one (web's `type: "error"` without `timeout: 0`).
pub(crate) fn toast_error_brief(s: &mut App, title: &str, description: Option<&str>) {
    raise(s, title, description, Kind::Error, Vec::new(), Some(TIMEOUT_MS));
}
/// Closes the toasts titled `title`.
pub(crate) fn dismiss_toast(s: &mut App, title: &str) {
    stack::close_titled(s, title);
}
pub(crate) fn set_toast_actions(s: &mut App, actions: Vec<ToastAction>) {
    if let Some(toast) = stack::newest_mut(s) {
        toast.actions = actions;
    }
}
/// The first `message` in an Effect cause, else the reply's own text.
pub(crate) fn error_message(error: &serde_json::Value, fallback: &str) -> String {
    fn find(v: &serde_json::Value) -> Option<&str> {
        match v {
            serde_json::Value::Object(map) => map
                .get("message")
                .and_then(|m| m.as_str())
                .filter(|m| !m.is_empty())
                .or_else(|| map.values().find_map(find)),
            serde_json::Value::Array(rows) => rows.iter().find_map(find),
            _ => None,
        }
    }
    find(error)
        .map(str::to_owned)
        .or_else(|| error.as_str().map(str::to_owned))
        .unwrap_or_else(|| fallback.into())
}
fn push_page(s: &mut App, page: &str, query: &str) {
    let ui = &mut s.ui.shell.palette;
    let previous = (std::mem::take(&mut ui.page), ui.query.text.clone());
    ui.back.push(previous);
    ui.page = page.into();
    set_query(s, query);
}
fn pop_page(s: &mut App) {
    let (page, query) = s.ui.shell.palette.back.pop().unwrap_or_default();
    if s.ui.shell.palette.page == "add-clone" {
        s.ui.shell.palette.add.clone = None;
    }
    s.ui.shell.palette.page = page;
    set_query(s, &query);
    add_project::sync_browse(s);
}
fn set_query(s: &mut App, query: &str) {
    let ui = &mut s.ui.shell.palette;
    ui.search_due = None;
    ui.message_matches.clear();
    ui.query = TextEdit::new(query);
    ui.query.focused = true;
    ui.selected = 0;
    ui.picked = false;
}
/// Opens the palette on the add-project sources, as the sidebar's Add project button does.
pub fn open_add_project(s: &mut App) {
    reset(s, true);
    add_project::open(s);
}
/// Opens the palette on "New thread in...", as `chat.new` does with several projects.
pub fn open_new_thread_in(s: &mut App) {
    reset(s, true);
    push_page(s, "projects", "");
}
fn reset(s: &mut App, open: bool) {
    let ui = &mut s.ui.shell.palette;
    ui.open = open;
    ui.page.clear();
    ui.back.clear();
    ui.add.clone = None;
    ui.add.env = None;
    ui.linked = None;
    *ui.order.get_mut() = Default::default();
    set_query(s, "");
}

/// `openCommandPalette({query: url, linkedThreads})` from a pull request's linked-thread count.
pub fn open_linked(s: &mut App, query: &str, env: &str, threads: Option<Vec<serde_json::Value>>) {
    reset(s, true);
    set_query(s, query);
    s.ui.shell.palette.linked = threads.map(|threads| (query.to_owned(), env.to_owned(), threads));
}

/// The linked threads, while the query is the one they were opened with.
fn linked_search(s: &App) -> Option<&(String, String, Vec<serde_json::Value>)> {
    let ui = &s.ui.shell.palette;
    ui.linked.as_ref().filter(|(query, ..)| ui.page.is_empty() && *query == ui.query.text)
}

fn items(s: &App) -> Vec<Item> {
    if let Some(rows) = add_project::raw_items(s) {
        return rows;
    }
    let ui = &s.ui.shell.palette;
    let rows = items_on(s, &ui.page);
    // `filterCommandPaletteGroups`: a submenu with no match falls back to the root search.
    if rows.is_empty() && !matches!(ui.page.as_str(), "" | "files") && !ui.query.text.trim().is_empty() {
        return items_on(s, "");
    }
    rows
}
fn items_on(s: &App, page: &str) -> Vec<Item> {
    let ui = &s.ui.shell.palette;
    if page == "files" {
        return actions::file_items(s);
    }
    let mut out = vec![];
    if page == "add-project" {
        out = add_project::source_items(s);
    }
    if page == "add-environment" {
        out = add_project::environment_items(s);
    }
    if page == "themes" {
        out.extend(theme_items(s));
    }
    if page == "appearance" {
        out.extend(appearance_items(s));
    }
    if page == actions::SNOOZE_PAGE || page == actions::AUTO_SETTLE_PAGE {
        out.extend(actions::thread_submenu_items(s, page));
    }
    let (actions_only, typed) = actions_filter(ui, page);
    if page.is_empty() {
        let project = match &s.route {
            Route::Thread(id) => s
                .state()
                .threads
                .iter()
                .find(|v| data::s(v, "id") == id)
                .map(|v| data::s(v, "projectId")),
            Route::Home { project_id } => project_id.as_deref(),
            _ => None,
        };
        // The open project, else the most recent one, as the web's preferred picker entry.
        if let Some(p) = project
            .and_then(|id| s.state().projects.iter().find(|v| data::s(v, "id") == id))
            .or_else(|| crate::chat::home::draft_project(s))
        {
            // `activeProjectTitle`: the preferred entry's group name, as the sidebar shows it.
            let (groups, by_project) = crate::shell::sidebar::folders::group_of(s);
            let name = by_project.get(data::s(p, "id")).map(|n| groups[*n].label.clone()).unwrap_or_else(|| data::s(p, "title").to_owned());
            let mut row = item(
                format!("New thread in {name}"),
                "Actions",
                &icons::SQUARE_PEN,
                &shortcut_label(s, "chat.newLocal"),
                Action::Navigate(Route::Home {
                    project_id: Some(data::s(p, "id").into()),
                }),
            );
            row.strong_from = Some("New thread in ".len());
            out.push(row);
        }
        if !s.state().projects.is_empty() {
            out.push(item("New thread in...", "Actions", &icons::SQUARE_PEN, "", Action::Page("projects")));
        }
        if actions::scratch_available(s) {
            let mut scratch = item(
                "New thread without a project",
                "Actions",
                &icons::MESSAGE_SQUARE_DASHED,
                &shortcut_label(s, "chat.newWithoutProject"),
                Action::NewWithoutProject,
            );
            scratch.fields = keywords(&["new thread", "no project", "without project", "none", "chat"]);
            out.push(scratch);
        }
        out.extend(actions::thread_items(s));
        if let Route::Thread(id) = &s.route {
            out.push(item(
                "Restart agent session",
                "Actions",
                &icons::ROTATE_CCW,
                "",
                Action::Restart(id.clone()),
            ));
        }
        out.extend(actions::tail_items(s));
        let mut themes = item("Change theme", "Actions", &icons::PALETTE, &shortcut_label(s, "theme.select"), Action::Page("themes"));
        themes.fields = keywords(&["change theme", "appearance", "colors", "palette"]);
        out.push(themes);
        let mut appearance = item("Change appearance", "Actions", &icons::MONITOR, &shortcut_label(s, "appearance.cycle"), Action::Page("appearance"));
        appearance.fields = keywords(&["change appearance", "light", "dark", "system", "mode", "toggle"]);
        out.push(appearance);
        let mut editor = item("Toggle theme editor", "Actions", &icons::PALETTE, &shortcut_label(s, "themeEditor.toggle"), Action::ToggleThemeEditor);
        editor.fields = keywords(&["theme", "appearance", "colors", "palette", "customize"]);
        out.push(editor);
        if crate::pages::workflows::supported(s) {
            let mut workflows = item("Open workflows", "Actions", &icons::WORKFLOW, "", Action::Navigate(Route::Workflows(Default::default())));
            workflows.fields = keywords(&["workflows", "workflow", "runs", "automation", "definitions", "schedule"]);
            out.push(workflows);
        }
        if crate::pages::pull_requests::supported(s) {
            let mut prs = item("Open pull requests", "Actions", &icons::GIT_PULL_REQUEST_ARROW, "", Action::Navigate(Route::PullRequests));
            // Each source control's change request names and label words, then the verbs.
            prs.fields = keywords(&[
                "pull requests", "prs", "pr", "github", "merge requests", "mrs", "mr", "gitlab", "gitcafe", "forgejo", "bitbucket", "azure",
                "devops", "review", "merge", "branch",
            ]);
            out.push(prs);
        }
        if crate::pages::issues::supported(s) {
            let mut issues = item("Open issues", "Actions", &icons::CIRCLE_DOT, "", Action::Navigate(Route::Issues));
            issues.fields = keywords(&["issues", "issue", "bugs", "tracker", "github", "triage"]);
            out.push(issues);
        }
        let mut usage = item("Open usage", "Actions", &icons::CHART_NO_AXES_COLUMN, &shortcut_label(s, "usage.open"), Action::Navigate(Route::Usage));
        usage.fields = keywords(&["usage", "use", "tokens", "cost", "spend", "limits", "stats", "analytics"]);
        out.push(usage);
        for (forward, title, command) in [(true, "Focus Next Workspace Area", "workspace.focusNext"), (false, "Focus Previous Workspace Area", "workspace.focusPrevious")] {
            let mut focus = item(title, "Actions", &icons::MONITOR, &shortcut_label(s, command), Action::FocusWorkspace(forward));
            focus.fields = keywords(&[title, "accessibility", "navigation", "focus", "F6"]);
            out.push(focus);
        }
        let mut settings = item("Open settings", "Actions", &icons::SETTINGS, "", Action::Navigate(Route::Settings("general".into())));
        settings.fields = keywords(&["settings", "preferences", "configuration", "keybindings"]);
        out.push(settings);
        // The current project's group (any group, so an archived project's thread still finds its
        // own), else the first sidebar group, as the web's contextual project group.
        let (groups, by_project) = crate::shell::sidebar::folders::group_of(s);
        let current = project.and_then(|id| by_project.get(id)).map(|n| &groups[*n]);
        if let Some(g) = current.filter(|g| crate::shell::sidebar::folders::can_pin(s, &g.members)) {
            let mut pin = item(
                if g.pinned { "Unpin project" } else { "Pin project" },
                "Actions",
                if g.pinned { &icons::PIN_OFF } else { &icons::PIN },
                "",
                Action::PinGroup(g.members.clone(), !g.pinned),
            );
            pin.description = Some(g.label.clone());
            pin.fields = keywords(&["pin", "unpin", "project", "favorite"]);
            out.push(pin);
        }
        if let Some(g) = current.or_else(|| groups.first()) {
            let mut settings = item("Project settings", "Actions", &icons::FOLDER, "", Action::ProjectSettings(g.representative.clone()));
            settings.description = Some(g.label.clone());
            settings.fields = keywords(&["project", "settings", "name", "icon", "scripts", "model", "workspace", "grouping", "checkout", "remove", "t3.json"]);
            out.push(settings);
        }
        if !actions_only && !typed.trim().is_empty() {
            out.extend(suggestions(s, &out, &normalize_query(typed)));
        }
        let browsing = typed.trim().is_empty();
        let open_thread = match &s.route {
            Route::Thread(id) => Some(id.as_str()),
            _ => None,
        };
        // RECENT_THREAD_LIMIT; the open thread is not a place to go back to. Threads the tag
        // filter hides in the sidebar stay out here too.
        use crate::shell::sidebar::logic::{thread_key, visible_linked};
        let (hidden, hiding) = crate::shell::sidebar::tag_hidden(s);
        let mut threads: Vec<_> = s
            .state()
            .threads
            .iter()
            .enumerate()
            .filter(|(_, v)| v["archivedAt"].is_null() && listed(v) && !(browsing && open_thread == Some(data::s(v, "id"))))
            .filter(|(_, v)| hidden.is_empty() || !hidden.contains(&thread_key(&crate::env::of(s, v), data::s(v, "id"))))
            .collect();
        threads.sort_by_key(|(_, v)| std::cmp::Reverse(recent_use(v)));

        let linked = linked_search(s);
        let limit = if linked.is_some() {
            0
        } else if browsing {
            12
        } else {
            threads.len()
        };
        // `buildLinkedThreadActionItems`: they stand in for the thread search.
        let linked_rows = linked
            .map(|(_, env, rows)| {
                let loaded: std::collections::HashSet<&str> = s.state().threads.iter().filter(|v| crate::env::of(s, v) == *env).map(|v| data::s(v, "id")).collect();
                visible_linked(rows, env, &loaded, &hidden, hiding)
            })
            .unwrap_or_default();
        for thread in &linked_rows {
            let (query, env) = linked.map(|(q, e, _)| (q.as_str(), e.as_str())).unwrap_or_default();
            let title = thread["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Untitled thread");
            let owner = thread["environmentId"].as_str().map(str::to_owned)
                .unwrap_or_else(|| crate::env::environment_id(s, env).unwrap_or_else(|| env.to_owned()));
            let mut row = item(title, "Threads", &icons::MESSAGE_SQUARE, "", Action::OpenLinked(data::s(thread, "id").into(), env.into(), owner));
            row.description = Some(if thread["archivedAt"].is_null() { "Linked thread" } else { "Archived thread" }.into());
            row.fields = vec![SearchTerm::weighted(query, 1.), SearchTerm::weighted(title, 1.)];
            row.references.push(query.into());
            out.push(row);
        }
        for (at, v) in threads.into_iter().take(limit) {
            out.push(item(
                data::s(v, "title"),
                if browsing {
                    "Recent Threads"
                } else {
                    "Threads"
                },
                &icons::MESSAGE_SQUARE,
                "",
                Action::Navigate(Route::Thread(data::s(v, "id").into())),
            ));
            if let Some(row) = out.last_mut() {
                row.thread = Some(at);
                let project = s
                    .state()
                    .projects
                    .iter()
                    .find(|p| data::s(p, "id") == data::s(v, "projectId"))
                    .map(|p| data::s(p, "title"))
                    .unwrap_or("");
                // `ThreadCommandSubtitle`: project, environment, branch, and whether it is open.
                let environment = crate::env::location(s, v);
                let mut parts: Vec<&str> = vec![];
                if !project.is_empty() {
                    parts.extend([project, environment.as_str()]);
                }
                let branch = data::s(v, "branch").trim();
                if !branch.is_empty() {
                    parts.push(branch);
                }
                if matches!(&s.route, Route::Thread(id) if id == data::s(v, "id")) {
                    parts.push("Current thread");
                }
                row.subtitle = (!parts.is_empty()).then(|| parts.join(" · "));
                row.fields.push(SearchTerm::weighted(
                    data::s(v, "branch")
                        .trim_start_matches("t3/")
                        .trim_start_matches("t3code/"),
                    0.6,
                ));
                row.fields.push(SearchTerm::context(project));
                // `threadSearchSubject`: the environment counts once threads span several.
                if crate::env::spans(s) {
                    row.fields.push(SearchTerm::context(environment.clone()));
                }
                row.references.push(data::s(v, "id").into());
                for pr in v["pullRequests"].as_array().into_iter().flatten() {
                    row.fields
                        .push(SearchTerm::weighted(format!("#{}", pr["number"]), 1.));
                    row.fields
                        .push(SearchTerm::weighted(data::s(pr, "title"), 0.5));
                    row.references.push(data::s(pr, "url").into());
                }
                row.pick = active_pick(v, &normalize_query(typed), s.now_ms);
                row.usage = usage_boost(v, s.now_ms);
                // Last in its group: picking the thread already open does nothing.
                row.secondary = open_thread == Some(data::s(v, "id"));
                let at = ["latestUserMessageAt", "updatedAt", "createdAt"].into_iter().find_map(|key| data::ts(v, key));
                row.timestamp = at.map(|at| relative_time(s.now_ms, at));
            }
        }
    }
    if page == "projects" || (!typed.trim().is_empty() && page.is_empty()) {
        out.extend(project_items(s, page == "projects"));
    }
    // `settingsSearchItems`: every setting, described by its page, for the palette's matcher.
    if !typed.trim().is_empty() && page.is_empty() {
        for setting in crate::settings::search::items().iter().filter(|i| crate::settings::search::shown(s, i)) {
            let page = crate::settings::label(&setting.to);
            let mut row = item(setting.title.clone(), "Settings", &icons::SETTINGS, "", Action::Setting(setting.to.clone(), setting.title.clone()));
            row.description = Some(format!("Settings · {page}"));
            row.fields = std::iter::once(page).chain(setting.terms.iter().map(String::as_str)).map(|v| SearchTerm::weighted(v, 0.6)).collect();
            out.push(row);
        }
    }
    if actions_only {
        out.retain(|v| v.group == "Actions");
    }
    let query = normalize_query(typed);
    if !query.is_empty() {
        let rank = |v: &Item, typos: bool| -> Option<(f32, bool, f32)> {
            let thread = matches!(v.action, Action::Navigate(Route::Thread(_)));
            let reference = reference_match(&v.references, &query);
            let normalized = if thread {
                thread_query(&query)
            } else {
                query.clone()
            };
            let query = normalized.as_str();
            let meaningful: Vec<_> = query.split_whitespace().filter(|v| !filler(v)).collect();
            let short = meaningful.join(" ").len() < 4;
            let mut total = 0.;
            let mut count = 0;
            let mut strong = true;
            let mut primary_matches = false;
            let primary = field(&v.title);
            for token in query.split_whitespace() {
                let needle: Vec<_> = token.chars().collect();
                let primary_score = match_token(&primary, &needle, typos, true, thread);
                let mut best = primary_score;
                let mut at_word_start = primary_score >= 0.7;
                primary_matches |= primary_score > 0.;
                for extra in &v.fields {
                    let score = match_token(
                        &field(&extra.value),
                        &needle,
                        typos && !extra.keyword,
                        false,
                        false,
                    );
                    if extra.keyword && score < if short { 1. } else { 0.7 } {
                        continue;
                    }
                    if score >= 0.7 && !extra.context {
                        at_word_start = true;
                    }
                    best = best.max(
                        score
                            * if extra.keyword && short {
                                0.8
                            } else {
                                extra.weight
                            },
                    );
                }
                if best == 0. {
                    if !meaningful.is_empty() && filler(token) {
                        continue;
                    }
                    return reference.then_some((1., true, 1.));
                }
                strong &= at_word_start;
                total += best;
                count += 1;
            }
            if count == 0 {
                return None;
            }
            let name = fold(&v.title);
            let quality = total / count as f32
                + if name == query {
                    0.5
                } else if query.contains(' ') && name.contains(query) {
                    0.25
                } else {
                    0.
                };
            let group_quality = if v.secondary {
                0.
            } else if thread {
                quality.min(1.49)
            } else if !primary_matches {
                quality.min(0.65)
            } else {
                quality
            };
            Some((quality, strong, group_quality))
        };
        let typos = !out
            .iter()
            .any(|v| rank(v, false).is_some_and(|(_, strong, _)| strong));
        let mut groups: Vec<(&str, Vec<(Item, f32, f32)>)> = vec![];
        for v in out {
            if let Some((quality, _, group_quality)) = rank(&v, typos) {
                if let Some((_, rows)) = groups.iter_mut().find(|(group, _)| *group == v.group) {
                    rows.push((v, quality, group_quality));
                } else {
                    groups.push((v.group, vec![(v, quality, group_quality)]));
                }
            }
        }
        let class = |q: f32| {
            if q >= 1.5 {
                3
            } else if q >= 0.7 {
                2
            } else if q >= 0.4 {
                1
            } else {
                0
            }
        };
        groups.sort_by_key(|(_, rows)| {
            std::cmp::Reverse(
                rows.iter()
                    .map(|(_, _, group_quality)| class(*group_quality))
                    .max()
                    .unwrap_or(0),
            )
        });
        // Other groups shorten to 3 rows only when threads match too.
        let threads_match = groups.iter().any(|(_, rows)| rows.iter().any(|(v, _, _)| v.group == "Threads"));
        out = groups
            .into_iter()
            .flat_map(|(_, mut rows)| {
                rows.sort_by(|(a, qa, _), (b, qb, _)| {
                    class(*qb)
                        .min(2)
                        .cmp(&class(*qa).min(2))
                        .then_with(|| {
                            (if b.pick.1 { b.pick.0 } else { 0 })
                                .cmp(&(if a.pick.1 { a.pick.0 } else { 0 }))
                        })
                        .then_with(|| class(*qb).cmp(&class(*qa)))
                        .then_with(|| b.pick.0.cmp(&a.pick.0))
                        .then_with(|| (qb * b.usage).total_cmp(&(qa * a.usage)))
                });
                rows.sort_by_key(|(v, _, _)| v.secondary);
                let limit = if !page.is_empty() {
                    usize::MAX
                } else if rows.first().is_some_and(|(v, _, _)| v.group == "Threads") {
                    20
                } else if threads_match || rows.first().is_some_and(|(v, _, _)| v.group == "Suggestions") {
                    3
                } else {
                    usize::MAX
                };
                rows.into_iter().take(limit).map(|(v, _, _)| v)
            })
            .collect();
        if ui.message_query == query && page.is_empty() && !actions_only && linked_search(s).is_none() {
            let mut hits: Vec<_> = ui.message_matches.iter().collect();
            let subject = |hit: &serde_json::Value| {
                s.state()
                    .threads
                    .iter()
                    .find(|v| v["id"] == hit["threadId"])
            };
            let key = |hit: &serde_json::Value| {
                let quality = hit["quality"].as_f64().unwrap_or(1.) as f32;
                let pick = subject(hit)
                    .map(|v| active_pick(v, &query, s.now_ms).0)
                    .unwrap_or(0);
                let usage = subject(hit).map(|v| usage_boost(v, s.now_ms)).unwrap_or(1.);
                let score = (1. + (1. + hit["hits"].as_f64().unwrap_or(1.) as f32).log2()) * usage;
                (quality, pick, score)
            };
            hits.sort_by(|a, b| {
                let (qa, pa, sa) = key(a);
                let (qb, pb, sb) = key(b);
                (qb >= 0.8)
                    .cmp(&(qa >= 0.8))
                    .then_with(|| pb.cmp(&pa))
                    .then_with(|| qb.total_cmp(&qa))
                    .then_with(|| sb.total_cmp(&sa))
                    .then_with(|| {
                        data::s(b, "messageCreatedAt").cmp(data::s(a, "messageCreatedAt"))
                    })
            });
            for hit in hits.into_iter().take(10) {
                let id = data::s(hit, "threadId");
                if out.iter().any(
                    |v| matches!(&v.action,Action::Navigate(Route::Thread(other)) if other == id),
                ) {
                    continue;
                }
                let thread = subject(hit);
                if thread.is_some_and(|v| !listed(v)) {
                    continue;
                }
                let snippet = data::s(hit, "snippet");
                let mut row = item(
                    thread.map(|v| data::s(v, "title")).unwrap_or("Thread"),
                    "In messages",
                    &icons::MESSAGE_SQUARE,
                    "",
                    Action::FindMessage(id.into(), find_query(snippet, &query)),
                );
                row.subtitle = Some(data::s(hit, "snippet").into());
                out.push(row);
            }
        }
    }
    out
}
/// `formatRelativeTimeLabel`: "just now" under a minute, then "5m ago", "3h ago", "2d ago".
pub(crate) fn relative_time(now: i64, at: i64) -> String {
    let seconds = (now - at).max(0) / 1000;
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86_400);
    if seconds < 60 {
        "just now".into()
    } else if minutes < 60 {
        format!("{minutes}m ago")
    } else if hours < 24 {
        format!("{hours}h ago")
    } else {
        format!("{days}d ago")
    }
}
/// The palette lists top-level threads and forks, not subagents or side chats.
fn listed(thread: &serde_json::Value) -> bool {
    thread["lineage"]["relationshipToParent"] != "subagent" && thread["lineage"]["sideChat"] != true
}

/// `findForMessageMatch`: the snippet's own spelling of the whole query when it appears there,
/// else of its longest word, preferring a whole-word occurrence.
pub(crate) fn find_query(snippet: &str, query: &str) -> String {
    use crate::chat::timeline::find::find_plain;
    let phrase = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(r) = find_plain(snippet, &phrase).into_iter().next().filter(|_| phrase.contains(' ')) {
        return snippet[r].to_string();
    }
    let word = query.split_whitespace().filter(|w| w.chars().count() >= 3).fold("", |a, w| if w.chars().count() > a.chars().count() { w } else { a });
    let word = if word.is_empty() { phrase.as_str() } else { word };
    let ranges = find_plain(snippet, word);
    let whole = ranges.iter().find(|r| !snippet[r.end..].chars().next().is_some_and(char::is_alphanumeric)).or(ranges.first());
    whole.map_or_else(|| word.to_string(), |r| snippet[r.clone()].to_string())
}

/// `openThreadFindOnQuery` on the open thread.
pub(crate) fn open_find(s: &mut App, query: String) {
    let find = &mut s.ui.chat.timeline.find;
    find.edit = rune::TextEdit::new(query);
    find.active = 0;
    crate::chat::timeline::find::open(s);
}

/// `isThreadSearchPending`: message search is debouncing or in flight for a root query.
fn searching_messages(ui: &Ui) -> bool {
    ui.page.is_empty() && !ui.query.text.starts_with('>') && !ui.query.text.trim().is_empty() && (ui.search_due.is_some() || !ui.searches.is_empty())
}

/// A root query starting with ">" searches actions only, by the text after it.
fn actions_filter<'a>(ui: &'a Ui, page: &str) -> (bool, &'a str) {
    match ui.query.text.strip_prefix('>') {
        Some(rest) if page.is_empty() => (true, rest),
        _ => (false, ui.query.text.as_str()),
    }
}
/// `buildNestedSearchItems`: submenu options join the root search as "New thread in demo" or
/// "Change theme: Dracula", unless the query only names the submenu.
fn suggestions(s: &App, top: &[Item], query: &str) -> Vec<Item> {
    let mut out = vec![];
    for parent in top {
        let Action::Page(page) = &parent.action else { continue };
        let children: Vec<Item> = match *page {
            // The submenu's own rows, so names, jump keys and pins carry over.
            "projects" => project_items(s, true).into_iter().filter(|v| !matches!(v.action, Action::AddProject)).collect(),
            "themes" => theme_items(s),
            "appearance" => appearance_items(s),
            page @ (actions::SNOOZE_PAGE | actions::AUTO_SETTLE_PAGE) => actions::thread_submenu_items(s, page),
            _ => continue,
        };
        let Some(prefix) = suggestion_prefix(&parent.title, query) else { continue };
        for mut child in children {
            let title = format!("{prefix}{}", child.title);
            if top.iter().any(|v| v.title == title) {
                continue;
            }
            child.title = title;
            child.group = "Suggestions";
            child.fields = vec![];
            out.push(child);
        }
    }
    out
}
/// "New thread in..." prefixes "New thread in ", "Change theme" prefixes "Change theme: ";
/// none when the query only names the submenu.
fn suggestion_prefix(title: &str, query: &str) -> Option<String> {
    let stem = title.strip_suffix("...").or_else(|| title.strip_suffix('…')).unwrap_or(title);
    if fold(stem).starts_with(query) {
        return None;
    }
    Some(if stem == title { format!("{stem}: ") } else { format!("{} ", stem.trim_end()) })
}
fn filler(token: &str) -> bool {
    [
        "a", "an", "and", "for", "in", "of", "on", "the", "to", "with",
    ]
    .contains(&token)
}
fn fold(source: &str) -> String {
    source
        .chars()
        .map(|c| {
            let normalized: String = c
                .to_string()
                .nfkd()
                .filter(|c| !is_combining_mark(*c))
                .flat_map(char::to_lowercase)
                .map(|c| match c {
                    'ς' => 'σ',
                    '‘' | '’' => '\'',
                    _ => c,
                })
                .collect();
            if normalized.chars().count() == 1 {
                normalized
            } else {
                c.to_lowercase().collect()
            }
        })
        .collect()
}
fn normalize_query(query: &str) -> String {
    fold(
        &query
            .trim_matches(|c: char| {
                c.is_whitespace() || ['"', '\'', '`', '“', '”', '‘', '’'].contains(&c)
            })
            .nfc()
            .collect::<String>(),
    )
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
}
fn limit_utf16(query: &str, limit: usize) -> String {
    let mut result = String::new();
    let mut units = 0;
    for c in query.chars() {
        if units + c.len_utf16() > limit {
            break;
        }
        units += c.len_utf16();
        result.push(c);
    }
    result
}
fn thread_query(query: &str) -> String {
    let mut query = query;
    for prefix in ["pull request", "pull", "pr"] {
        if let Some(rest) = query.strip_prefix(prefix) {
            let rest = rest.trim_start().trim_start_matches('#');
            if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                query = rest;
                break;
            }
        }
    }
    query = query.trim_start_matches('#').trim_start();
    for prefix in ["t3/", "t3code/"] {
        if let Some(rest) = query.strip_prefix(prefix)
            && !rest.is_empty()
        {
            query = rest;
            break;
        }
    }
    query.into()
}
fn reference_match(references: &[String], query: &str) -> bool {
    if query.chars().count() < 8 {
        return false;
    }
    let anywhere = query.chars().any(|c| c.is_ascii_digit());
    let not_cut = |s: &str, at: usize| {
        !s.get(at..)
            .and_then(|s| s.chars().next())
            .is_some_and(|c| c.is_ascii_digit())
    };
    references
        .iter()
        .filter(|v| !v.is_empty())
        .any(|reference| {
            let reference = reference.to_lowercase();
            if anywhere {
                reference
                    .find(query)
                    .is_some_and(|at| not_cut(&reference, at + query.len()))
                    || (query.starts_with(&reference) && not_cut(query, reference.len()))
            } else {
                reference.starts_with(query)
            }
        })
}
fn active_pick(thread: &serde_json::Value, query: &str, now: i64) -> (i64, bool) {
    let mut cut = String::new();
    let mut units = 0;
    for c in query.chars() {
        if units + c.len_utf16() > 32 {
            break;
        }
        units += c.len_utf16();
        cut.push(c);
    }
    let query = cut.trim();
    let prefix = query.encode_utf16().count() >= 3;
    let mut latest = (0, false);
    let mut exact = 0;
    for pick in thread["opens"]["picks"].as_array().into_iter().flatten() {
        let at = pick["at"].as_i64().unwrap_or(0);
        let text = data::s(pick, "query");
        if now - at > 21 * 86_400_000 {
            continue;
        }
        if text == query {
            exact = exact.max(at);
        }
        if (text == query || (prefix && text.starts_with(query))) && at > latest.0 {
            latest = (at, false);
        }
    }
    if exact > 0 { (exact, true) } else { latest }
}
fn activity_at(thread: &serde_json::Value) -> Option<i64> {
    if thread.get("latestUserAuthoredMessageAt").is_none() {
        data::ts(thread, "latestUserMessageAt")
            .or_else(|| data::ts(thread, "updatedAt"))
            .or_else(|| data::ts(thread, "createdAt"))
    } else {
        data::ts(thread, "latestUserAuthoredMessageAt").or_else(|| data::ts(thread, "createdAt"))
    }
}
fn usage_boost(thread: &serde_json::Value, now: i64) -> f32 {
    let decay = |at: i64| 2_f32.powf(-((now - at).max(0) as f32) / (14. * 86_400_000.));
    let recency = activity_at(thread).map(decay).unwrap_or(0.);
    let opens = &thread["opens"];
    let open_score = opens["score"].as_f64().unwrap_or(0.) as f32
        * decay(opens["openedAt"].as_i64().unwrap_or(0));
    (1. + recency + 0.5 * (1. + open_score).log2()).min(2.5)
}
fn recent_use(thread: &serde_json::Value) -> i64 {
    activity_at(thread)
        .unwrap_or(0)
        .max(thread["opens"]["openedAt"].as_i64().unwrap_or(0))
}
fn token_score(source: &str, token: &str, typos: bool, mid_word: bool) -> f32 {
    score_options(source, token, typos, mid_word)
        .map(|score| score - if fold(source) == token { 0.5 } else { 0. })
        .unwrap_or(0.)
}

/// The web leaves a page opened with a query (the Local folder path) once its field is emptied.
fn leave_emptied_page(s: &mut App) -> bool {
    let ui = &s.ui.shell.palette;
    if ui.page != "add-browse" || !ui.query.text.is_empty() {
        return false;
    }
    pop_page(s);
    true
}

/// Request only queries that can search message content; replies are applied after Net drains.
pub fn search_changed(s: &mut App, tx: &mut Tx) {
    if leave_emptied_page(s) {
        return;
    }
    let query = normalize_query(&s.ui.shell.palette.query.text);
    s.ui.shell.palette.picked = false;
    add_project::sync_browse(s);
    actions::files_changed(s, tx);
    s.ui.shell.palette.selected = 0;
    s.ui.shell.palette.search_due = None;
    s.ui.shell.palette.message_matches.clear();
    s.ui.shell.palette.message_query = query.clone();
    if !s.ui.shell.palette.page.is_empty()
        || s.ui.shell.palette.query.text.starts_with('>')
        || !query.split_whitespace().any(|v| {
            v.chars().count() >= 3
                || (v.chars().count() == 2
                    && v.chars().any(
                        |c| matches!(c as u32,0x3040..=0x30ff|0x3400..=0x9fff|0xac00..=0xd7af),
                    ))
        })
    {
        return;
    }
    s.ui.shell.palette.search_due = Some(data::now_ms() + 120);
    tx.wake_after(std::time::Duration::from_millis(120));
}
pub fn poll(s: &mut App) -> bool {
    if s.ui.shell.palette.open {
        add_project::sync_browse(s);
    }
    let mut changed = add_project::poll(s);
    changed |= actions::poll(s);
    let acknowledgements = std::mem::take(&mut s.ui.shell.palette.acknowledgements);
    for id in acknowledgements {
        if s.src.net().and_then(|net| net.take_reply(id)).is_none() {
            s.ui.shell.palette.acknowledgements.push(id);
        }
    }
    if let Some(mut restart) = s.ui.shell.palette.restart.take() {
        match s.src.net().and_then(|net| net.take_reply(restart.pending)) {
            None => s.ui.shell.palette.restart = Some(restart),
            Some(Err(_)) => {
                toast_error_brief(s, "Unable to run command", Some("An unexpected error occurred."));
                changed = true;
            }
            Some(Ok(_)) => {
                if restart.refreshed {
                    toast(s, "Agent session will restart", Some("Your next message starts a fresh session."));
                    changed = true;
                } else if let Some(net) = crate::env::net_for(s, &restart.thread) {
                    restart.pending = if let Some(session) = restart.remaining.pop() {
                        net.dispatch(serde_json::json!({"type":"provider-session.detach","threadId":restart.thread,"providerSessionId":session,"reason":"client-requested"}))
                    } else {
                        restart.refreshed = true;
                        net.request("server.refreshProviders", restart.refresh.clone())
                    };
                    s.ui.shell.palette.restart = Some(restart);
                }
            }
        }
    }
    if s.ui
        .shell
        .palette
        .search_due
        .is_some_and(|due| data::now_ms() >= due)
    {
        s.ui.shell.palette.search_due = None;
        let query = s.ui.shell.palette.message_query.clone();
        let raw =
            s.ui.shell
                .palette
                .query
                .text
                .trim_matches(|c: char| {
                    c.is_whitespace() || ['"', '\'', '`', '“', '”', '‘', '’'].contains(&c)
                })
                .to_owned();
        let params = serde_json::json!({"query":limit_utf16(&raw,200),"limit":10});
        for id in crate::env::request_all(s, "orchestration.searchThreads", &params) {
            s.ui.shell.palette.searches.push((id, query.clone()));
        }
    }
    let pending = std::mem::take(&mut s.ui.shell.palette.searches);
    for (id, query) in pending {
        let reply = s.src.net().and_then(|net| net.take_reply(id));
        match reply {
            Some(reply) => {
                if query == s.ui.shell.palette.message_query {
                    // Every environment answers the same query; their matches add up.
                    s.ui.shell.palette.message_matches.extend(
                        reply.ok().and_then(|v| v["matches"].as_array().cloned()).unwrap_or_default(),
                    );
                    changed = true;
                }
            }
            None => s.ui.shell.palette.searches.push((id, query)),
        }
    }
    changed
}
/// Word starts, camel-case boundaries, prefixes, joined words and one-edit typo matching.
/// Mirrors the primary-name pass in packages/shared/src/paletteSearch.ts.
fn score(source: &str, query: &str) -> Option<f32> {
    score_options(source, query, true, true)
}
struct SearchField {
    text: Vec<char>,
    starts: Vec<bool>,
}
fn field(source: &str) -> std::rc::Rc<SearchField> {
    use std::{
        cell::RefCell,
        collections::{HashMap, VecDeque},
        rc::Rc,
    };
    struct Cache {
        values: HashMap<String, Rc<SearchField>>,
        order: VecDeque<String>,
    }
    thread_local! {static CACHE:RefCell<Cache>=RefCell::new(Cache {values:HashMap::new(),order:VecDeque::new()});}
    CACHE.with(|cache|{
        let mut cache=cache.borrow_mut();
        if let Some(field)=cache.values.get(source) {return field.clone();}
        let chars:Vec<_>=source.chars().collect();
        let starts=chars.iter().enumerate().map(|(i,c)| {
            let prev=i.checked_sub(1).map(|j|chars[j]);
            let apostrophe=matches!(prev,Some('\''|'’')) && i>=2 && chars[i-2].is_alphanumeric();
            !apostrophe && (c.is_alphanumeric() || !c.is_ascii()) && (i==0 || !chars[i-1].is_alphanumeric()
                || (chars[i-1].is_lowercase() && c.is_uppercase())
                || (i+1<chars.len() && chars[i-1].is_uppercase() && c.is_uppercase() && chars[i+1].is_lowercase())
                || chars[i-1].is_numeric()!=c.is_numeric() || matches!(*c as u32,0x3040..=0x30ff|0x3400..=0x4dbf|0x4e00..=0x9fff|0xf900..=0xfaff))
        }).collect();
        let field=Rc::new(SearchField {text:fold(source).chars().collect(),starts});
        if cache.order.len()>=100_000 && let Some(oldest)=cache.order.pop_front() {cache.values.remove(&oldest);}
        cache.order.push_back(source.into());cache.values.insert(source.into(),field.clone());field
    })
}
fn match_token(
    field: &SearchField,
    token: &[char],
    typos: bool,
    primary: bool,
    mid_word: bool,
) -> f32 {
    if token.is_empty() {
        return 0.;
    }
    let text = &field.text;
    let mut best: f32 = 0.;
    for i in 0..text.len() {
        if !text[i..].starts_with(token) {
            continue;
        }
        if field.starts[i] || !token[0].is_alphanumeric() {
            let end = i + token.len();
            let whole = end == text.len() || field.starts[end] || !text[end].is_alphanumeric();
            let mut run_end = end;
            while run_end < text.len() && text[run_end].is_alphanumeric() {
                run_end += 1;
            }
            best = best.max(if whole {
                1.
            } else {
                0.7 + 0.2 * token.len() as f32 / (run_end - i) as f32
            });
            if best == 1. {
                return best;
            }
        } else if mid_word && token.len() >= 4 {
            best = best.max(0.3);
        }
    }
    if best <= 0.3 && primary && joined_words(text, &field.starts, token) {
        return 0.6;
    }
    if best > 0.3 || !typos || token.len() < 3 || !token.iter().any(|c| c.is_alphabetic()) {
        return best;
    }
    for i in 0..text.len() {
        if !field.starts[i]
            || !(text[i] == token[0]
                || (token.len() > 3 && text[i] == token[1] && text.get(i + 1) == Some(&token[0])))
        {
            continue;
        }
        let mut run_end = i + 1;
        while run_end < text.len() && text[run_end].is_alphanumeric() {
            run_end += 1;
        }
        let short = token.len() <= 4;
        let lengths = if short {
            vec![token.len(), token.len() + 1]
        } else {
            vec![token.len(), token.len() - 1, token.len() + 1]
        };
        for len in lengths {
            if i + len <= run_end && one_edit(token, &text[i..i + len], short && len == token.len())
            {
                return 0.45;
            }
        }
    }
    best
}
fn score_options(source: &str, query: &str, typos: bool, mid_word: bool) -> Option<f32> {
    let prepared = field(source);
    let mut total = 0.;
    let mut count = 0;
    let meaningful = query.split_whitespace().any(|v| !filler(v));
    for token in query.split_whitespace() {
        let best = match_token(
            &prepared,
            &token.chars().collect::<Vec<_>>(),
            typos,
            true,
            mid_word,
        );
        if best == 0. {
            if meaningful && filler(token) {
                continue;
            }
            return None;
        }
        total += best;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let source = fold(source);
    Some(
        total / count as f32
            + if source == query {
                0.5
            } else if query.contains(' ') && source.contains(query) {
                0.25
            } else {
                0.
            },
    )
}
fn joined_words(field: &[char], starts: &[bool], token: &[char]) -> bool {
    let end = |at: usize| {
        let mut end = at + 1;
        while end < field.len() && !starts[end] && field[end].is_alphanumeric() {
            end += 1;
        }
        end
    };
    for start in 0..field.len() {
        if !starts[start] || token.first() != field.get(start) {
            continue;
        }
        let mut at = start;
        let mut used = 0;
        let mut runs = Vec::new();
        while used < token.len() && at < field.len() {
            let word_end = end(at);
            let length = (token.len() - used).min(word_end - at);
            if field[at..at + length] != token[used..used + length] {
                break;
            }
            runs.push((at, at + length));
            used += length;
            if used == token.len() {
                break;
            }
            at = word_end;
            while at < field.len() && !starts[at] {
                at += 1;
            }
        }
        if used != token.len() || runs.len() < 2 {
            continue;
        }
        let (last_start, last_end) = *runs.last().unwrap();
        if last_end == end(last_start)
            || last_end - last_start >= 3
            || Some(start) == starts.iter().position(|v| *v)
            || runs[..runs.len() - 1].iter().all(|(a, b)| b - a >= 3)
        {
            return true;
        }
    }
    false
}
fn one_edit(a: &[char], b: &[char], swap_only: bool) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[i..], &b[i..]);
    let swap = a.len() > 1 && b.len() > 1 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..];
    swap || (!swap_only
        && (a == b
            || (a.len() > 0 && a[1..] == *b)
            || (b.len() > 0 && *a == b[1..])
            || (a.len() > 0 && b.len() > 0 && a[1..] == b[1..])))
}
fn execute(s: &mut App, action: Action, tx: &mut Tx) {
    match action {
        Action::Page(page) => return push_page(s, page, ""),
        // From the commands, nothing connected goes straight to Connections.
        Action::AddProject if !add_project::any_connected(s) => crate::shell::sidebar::go(s, Route::Settings("connections".into())),
        Action::AddProject => return add_project::open(s),
        Action::AddProjectIn(key) => return add_project::open_in(s, &key),
        Action::NewProject => return add_project::start_new(s),
        Action::NewProjectIn(key) => return add_project::switch_new(s, &key),
        Action::Source(source) => return add_project::choose(s, source),
        Action::Browse(to) => {
            set_query(s, &to);
            return add_project::sync_browse(s);
        }
        Action::TogglePublish => return add_project::toggle_publish(s),
        Action::Files => {
            push_page(s, "files", "");
            actions::open_files(s);
            return tx.wake_after(std::time::Duration::from_millis(1));
        }
        Action::Triage => actions::triage(s),
        Action::NewWithoutProject => actions::new_without_project(s),
        Action::Find => actions::find(s),
        Action::FindInBrowser => crate::panel::preview::open_find(s),
        Action::ContentSearch => crate::search::open(s),
        Action::CheckForUpdates => crate::desktop::check_for_updates(s),
        Action::CopyThread => {
            actions::copy_thread(s, tx);
        }
        Action::CopyPromptLink(link) => {
            tx.copy(&link);
            toast(s, "Prompt link copied", None);
        }
        Action::ShareWithGuest(thread) => crate::shell::sidebar::share::open_guest(s, &thread),
        Action::Setting(page, title) => crate::settings::open_setting(s, &page, &title),
        Action::ToggleThemeEditor => {
            let dark = s.ui.shell.dark.get();
            crate::settings::themes::toggle_editor(s, dark);
        }
        Action::LinkPr(thread) => actions::open_link(s, thread),
        Action::ShowPrs => actions::show_pull_requests(s),
        Action::Thread(op, thread) => crate::shell::sidebar::run_thread_op(s, op, &thread),
        Action::OpenFile(path) => crate::panel::open_file(s, path),
        Action::Navigate(route) => {
            if let Route::Thread(id) = &route {
                let visited = s
                    .state()
                    .threads
                    .iter()
                    .find(|v| v["id"] == *id)
                    .map(|v| data::s(v, "updatedAt").to_owned());
                let query = limit_utf16(&normalize_query(&s.ui.shell.palette.query.text), 200);
                // Web records a palette open only for a searched pick of another thread.
                let searched = !query.is_empty() && !query.starts_with('>') && s.route != Route::Thread(id.clone());
                if let Some(visited) = visited.filter(|_| searched) {
                    if let Some(at) = data::iso_ms(&visited) {
                        s.ui.shell.sidebar.visits.claim_open(id, at);
                    }
                    if let Some(net) = crate::env::net_for(s, id) {
                        let ack=net.dispatch(serde_json::json!({"type":"thread.visit","threadId":id,"visitedAt":visited,"opened":true,"searchQuery":query}));
                        s.ui.shell.palette.acknowledgements.push(ack);
                    }
                }
            }
            crate::shell::sidebar::go(s, route)
        }
        Action::OpenLinked(thread, via, owner) => {
            crate::chat::linked::open(s, &via, &owner, &thread);
        }
        Action::FindMessage(thread, query) => {
            execute(s, Action::Navigate(Route::Thread(thread)), tx);
            open_find(s, query);
        }
        Action::ProjectSettings(project) => {
            s.ui.settings.project = Some(project);
            crate::shell::sidebar::go(s, Route::Settings("projects".into()))
        }
        Action::Appearance(mode) => {
            crate::settings::update(s, "appearance", serde_json::json!(mode));
            theme_saved(s);
        }
        Action::Theme(id, half) => {
            let keys: &[&str] = match half {
                Some("dark") => &["themeDark"],
                Some(_) => &["themeLight"],
                None => &["themeLight", "themeDark"],
            };
            for key in keys {
                crate::settings::update(s, key, serde_json::json!(id));
            }
            theme_saved(s);
        }
        Action::PinProject(project, pinned) => actions::pin_project(s, &project, pinned),
        Action::PinGroup(members, pinned) => {
            for m in &members {
                actions::pin_project(s, m, pinned);
            }
        }
        Action::FocusWorkspace(forward) => {
            crate::shell::workspace::focus(s, forward);
        }
        Action::OpenProject(project) => {
            let by_creation = crate::settings::threads_by_creation(s);
            let thread = s
                .state()
                .threads
                .iter()
                .filter(|v| {
                    v["projectId"] == project
                        && v["archivedAt"].is_null()
                        && v["lineage"]["parentThreadId"].is_null()
                })
                .max_by_key(|v| if by_creation { data::ts(v, "createdAt").unwrap_or(0) } else { recent_use(v) })
                .map(|v| data::s(v, "id").to_owned());
            let route = thread.map(Route::Thread).unwrap_or(Route::Home {
                project_id: Some(project),
            });
            execute(s, Action::Navigate(route), tx);
        }
        Action::Restart(id) => {
            if s.ui.shell.palette.restart.is_some() {
                return;
            }
            let sessions = s
                .state()
                .thread_views
                .get(&id)
                .and_then(|v| v.projection["providerSessions"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect::<Vec<_>>();
            let thread = s.state().threads.iter().find(|v| data::s(v, "id") == id);
            let project = thread.and_then(|v| {
                s.state()
                    .projects
                    .iter()
                    .find(|p| p["id"] == v["projectId"])
            });
            let refresh = serde_json::json!({
                "instanceId":thread.map(|v|v["modelSelection"]["instanceId"].clone()).unwrap_or(serde_json::Value::Null),
                "cwd":thread.and_then(|v|v["worktreePath"].as_str()).or_else(||project.and_then(|v|v["workspaceRoot"].as_str())),
                "fresh":true
            });
            let refresh: serde_json::Value = refresh
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<serde_json::Map<_, _>>()
                .into();
            if let Some(net) = s.src.net() {
                let mut remaining = sessions;
                remaining.reverse();
                let refreshed = remaining.is_empty();
                let pending = if let Some(session) = remaining.pop() {
                    net.dispatch(serde_json::json!({"type":"provider-session.detach","threadId":id,"providerSessionId":session,"reason":"client-requested"}))
                } else {
                    net.request("server.refreshProviders", refresh.clone())
                };
                s.ui.shell.palette.restart = Some(Restart {
                    thread: id,
                    remaining,
                    pending,
                    refresh,
                    refreshed,
                });
            }
        }
    }
    s.ui.shell.palette.open = false;
}
fn toggle_key(s: &App, e: &KeyEvent) -> bool {
    if let Some(bindings) = s
        .state()
        .config
        .as_ref()
        .and_then(|v| v["keybindings"].as_array())
    {
        return bindings
            .iter()
            .filter(|v| v["command"] == "commandPalette.toggle")
            .any(|v| {
                let k = &v["shortcut"];
                let yes = |name: &str| k[name].as_bool().unwrap_or(false);
                let key = k["key"].as_str().unwrap_or("");
                let matches = match &e.key {
                    Key::Command(c) => key == c.to_string(),
                    Key::Text(c) => key == c,
                    _ => false,
                };
                matches
                    && e.mods.cmd == (yes("modKey") || yes("metaKey"))
                    && e.mods.shift == yes("shiftKey")
                    && e.mods.alt == yes("altKey")
                    && (!yes("ctrlKey") || e.mods.ctrl)
            });
    }
    e.is_command('k') && !e.mods.shift && !e.mods.alt
}
/// Shortcuts the palette owns while closed, which the web also binds outside the terminal.
fn global_shortcut(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    if crate::panel::terminal_active(s) {
        return false;
    }
    if crate::panel::shortcut(s, e, "filePicker.toggle") {
        if s.ui.shell.palette.open && s.ui.shell.palette.page == "files" {
            s.ui.shell.palette.open = false;
        } else {
            reset(s, true);
            execute(s, Action::Files, tx);
        }
        return true;
    }
    if crate::panel::shortcut(s, e, "theme.select") {
        reset(s, true);
        push_page(s, "themes", "");
        return true;
    }
    if crate::panel::shortcut(s, e, "appearance.cycle") {
        let (mode, label) = match s.appearance {
            Appearance::System => ("light", "Light"),
            Appearance::Light => ("dark", "Dark"),
            Appearance::Dark => ("system", "System"),
        };
        crate::settings::update(s, "appearance", serde_json::json!(mode));
        if theme_saved(s) {
            toast(s, &format!("Appearance: {label}"), None);
        }
        return true;
    }
    if crate::panel::shortcut(s, e, "thread.copyReference") && actions::copy_thread(s, tx) {
        s.ui.shell.palette.open = false;
        return true;
    }
    false
}
/// `chat.find` over the open palette on a thread: closes it and opens the find bar, or says the
/// server can't search threads.
fn find_key(s: &mut App, e: &KeyEvent) -> bool {
    if !matches!(s.route, Route::Thread(_)) || !crate::panel::shortcut(s, e, "chat.find") {
        return false;
    }
    s.ui.shell.palette.open = false;
    if actions::supports_thread_find(s) {
        actions::find(s);
    } else {
        toast(s, "Thread search is unavailable on this server.", Some("Update the server to enable it."));
    }
    true
}
pub fn on_key(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    if toggle_key(s, e) {
        let open = !s.ui.shell.palette.open;
        reset(s, open);
        return true;
    }
    if global_shortcut(s, e, tx) {
        return true;
    }
    if !s.ui.shell.palette.open {
        return false;
    }
    let rows = items(s);
    let raw = add_project::raw(s);
    // A jump key runs the row showing it; `thread.pin` toggles the highlighted project's pin.
    if let Some(command) = (1..=9).map(|n| format!("thread.jump.{n}")).find(|c| crate::panel::shortcut(s, e, c)) {
        if let Some(row) = rows.iter().find(|v| v.command.as_deref() == Some(command.as_str()) && !v.disabled) {
            execute(s, row.action.clone(), tx);
            return true;
        }
    }
    if crate::panel::shortcut(s, e, "thread.pin")
        && let Some(Trailing::Pin(members, pinned)) = rows.get(s.ui.shell.palette.selected).map(|v| &v.trailing)
    {
        let pinned = *pinned;
        for project in members {
            actions::pin_project(s, project, !pinned);
        }
        return true;
    }
    if find_key(s, e) {
        return true;
    }
    if e.key == Key::Escape && s.ui.shell.palette.add.host_open {
        s.ui.shell.palette.add.host_open = false;
        return true;
    }
    match &e.key {
        // Web closes from any submenu; only the file search returns to the commands.
        Key::Escape => {
            if s.ui.shell.palette.page == "files" {
                pop_page(s);
            } else {
                s.ui.shell.palette.open = false;
            }
        }
        Key::Backspace if s.ui.shell.palette.query.text.is_empty() && !s.ui.shell.palette.page.is_empty() => pop_page(s),
        key @ (Key::Down | Key::Up) => {
            let ui = &mut s.ui.shell.palette;
            let n = rows.len();
            let down = matches!(key, Key::Down);
            ui.selected = if n == 0 {
                0
            } else if raw && !ui.picked {
                if down { 0 } else { n - 1 }
            } else if down {
                (ui.selected + 1) % n
            } else {
                (ui.selected + n - 1) % n
            };
            ui.picked = n > 0;
        }
        Key::Tab if raw => {
            let ui = &s.ui.shell.palette;
            let highlighted = if ui.picked { rows.get(ui.selected).map(|v| v.action.clone()) } else { None };
            add_project::complete(s, highlighted);
            return true;
        }
        Key::Enter => {
            let ui = &s.ui.shell.palette;
            let row = rows.get(ui.selected).filter(|v| !v.disabled);
            if raw && (!ui.picked || e.mods.cmd || e.mods.ctrl || row.is_none()) {
                add_project::submit(s);
            } else if let Some(row) = row {
                execute(s, row.action.clone(), tx);
            }
            return true;
        }
        _ => return false,
    }
    tx.scroll_into_view(format!("palette-item-{}", s.ui.shell.palette.selected));
    true
}

fn placeholder(s: &App) -> String {
    let ui = &s.ui.shell.palette;
    if ui.page == "files" {
        "Search files…".into()
    } else if ui.page == "add-new" {
        "Project name".into()
    } else if add_project::repository_step(s) {
        match ui.add.clone.as_ref().and_then(|c| c.provider) {
            None => "Enter Git clone URL".into(),
            Some(i) => format!("Enter {} repository ({})", add_project::PROVIDERS[i].label, add_project::PROVIDERS[i].hint),
        }
    } else if add_project::browsing(s) && ui.page.is_empty() {
        "Enter project path (e.g. ~/projects/my-app)".into()
    } else if add_project::browsing(s) {
        "Enter path (e.g. ~/projects/my-app)".into()
    } else if !ui.page.is_empty() {
        "Search...".into()
    } else {
        "Search commands, projects, and threads...".into()
    }
}
fn submit_modifier() -> &'static str {
    if cfg!(target_os = "macos") { "⌘ Enter" } else { "Ctrl Enter" }
}
/// The add-project submit button that sits at the input's end.
fn submit_button(s: &App, t: &T) -> Option<El> {
    let ui = &s.ui.shell.palette;
    let busy = add_project::busy(s);
    let picked_key = if ui.picked { submit_modifier() } else { "Enter" };
    let (label, key, disabled) = if ui.page == "add-new" {
        (if busy { "Creating" } else { "Create" }, picked_key, ui.query.text.trim().is_empty() || busy)
    } else if add_project::repository_step(s) {
        let label = if busy {
            "Working"
        } else if ui.add.clone.as_ref().is_some_and(|c| c.provider.is_none()) {
            "Continue"
        } else {
            "Lookup"
        };
        (label, "Enter", ui.query.text.trim().is_empty() || busy)
    } else if add_project::browsing(s) {
        let confirm = ui.add.clone.as_ref().is_some_and(|c| c.confirm.is_some());
        let create = add_project::will_create(s);
        let label = match (confirm, busy, create) {
            (true, true, _) => "Cloning",
            (true, false, true) => "Create & Clone",
            (true, false, false) => "Clone",
            (false, _, true) => "Create & Add",
            (false, _, false) => "Add",
        };
        (label, picked_key, add_project::view(s).needs_project || (confirm && busy))
    } else {
        return None;
    };
    Some(
        kit::Button::new(label)
            .variant("outline")
            .size("xs")
            .disabled(disabled)
            .on_press(|s: &mut App| {
                add_project::submit(s);
            })
            .build(t)
            .child(kit::kbd(key, t).mr(-2.))
            .key("palette-submit"),
    )
}
fn summary_row(glyph: El, title: String, description: String, t: &T) -> El {
    row()
        .w_full()
        .min_h(32.)
        .px(8.)
        .py(6.)
        .gap(8.)
        .center_y()
        .child(glyph)
        .child(
            col()
                .grow(1.)
                .shrink()
                .child(text(title).font(theme::TEXT_SM).color(t.c.contrast_foreground).truncate())
                .child(
                    text(description)
                        .font(theme::TEXT_XS)
                        .color(t.c.contrast_muted_foreground.alpha_mul(0.85))
                        .truncate(),
                ),
        )
}
/// The repository being cloned, or the project being created, above the rows.
fn summary(s: &App, t: &T) -> Option<El> {
    let ui = &s.ui.shell.palette;
    if ui.page == "add-new" {
        let root = add_project::new_projects_root(s).unwrap_or_default();
        let name = ui.query.text.trim();
        let (title, description) = if name.is_empty() {
            ("New project".to_string(), format!("Goes in {root}"))
        } else {
            (name.to_string(), format!("Creates {}", add_project::clone_destination(&root, &add_project::folder_name(name))))
        };
        let description = description + &add_project::new_project_suffix(s);
        let glyph = icon(&icons::FOLDER_GIT_2, 16.).color(t.c.contrast_icon_muted);
        return Some(col().w_full().padding(8.).pb(0.).child(summary_row(glyph, title, description, t)));
    }
    let flow = ui.add.clone.as_ref().filter(|_| ui.page == "add-clone")?;
    let confirm = flow.confirm.as_ref()?;
    let glyph = flow
        .provider
        .and_then(|i| add_project::brand(i, 16., t.c.contrast_icon_muted))
        .unwrap_or_else(|| icon(&icons::GIT_PULL_REQUEST_ARROW, 16.).color(t.c.contrast_icon_muted));
    let title = confirm.name_with_owner.clone().unwrap_or_else(|| confirm.input.clone());
    Some(
        col()
            .w_full()
            .padding(8.)
            .pb(0.)
            .child(
                row().px(8.).py(6.).child(text("Repository").font(theme::XS_MEDIUM).color(t.c.contrast_muted_foreground)),
            )
            .child(summary_row(glyph, title, confirm.url.clone(), t)),
    )
}
/// What an empty raw view says instead of rows.
fn empty_text(s: &App) -> String {
    let ui = &s.ui.shell.palette;
    if ui.page == "files" {
        return ui.act.files.error.clone().unwrap_or_else(|| actions::files_empty(s).into());
    }
    if add_project::repository_step(s) {
        let url = ui.add.clone.as_ref().is_some_and(|c| c.provider.is_none());
        return if url {
            "Enter a Git clone URL and press Enter to continue."
        } else {
            "Enter a repository path and press Enter to look it up."
        }
        .into();
    }
    if add_project::browsing(s) {
        let confirm = ui.add.clone.as_ref().is_some_and(|c| c.confirm.is_some());
        return if confirm {
            "Choose a destination path and press Enter to clone."
        } else if add_project::view(s).needs_project {
            "Relative paths require an active project."
        } else if add_project::will_create(s) {
            "Press Enter to create this folder and add it as a project."
        } else {
            "No matching commands, projects, or threads."
        }
        .into();
    }
    if actions_filter(ui, &ui.page).0 {
        return "No matching actions.".into();
    }
    if searching_messages(ui) {
        return "Searching thread messages…".into();
    }
    // `CommandPaletteEmptyState`'s default, in submenus too.
    "No matching commands, projects, or threads.".into()
}
fn note(label: String, t: &T) -> El {
    row().w_full().px(16.).py(12.).child(text(label).font(theme::TEXT_SM).color(t.c.contrast_muted_foreground))
}
fn footer(s: &App, rows: &[Item], t: &T) -> El {
    let ui = &s.ui.shell.palette;
    let picked_row = if ui.picked { rows.get(ui.selected) } else { None };
    let action = if ui.page == "files" {
        Some("Open file")
    } else if ui.page == "add-new" {
        Some(match picked_row.map(|v| &v.action) {
            None => "Create",
            Some(Action::TogglePublish) => "Toggle",
            Some(_) => "Select",
        })
    } else if add_project::repository_step(s) {
        Some(if ui.add.clone.as_ref().is_some_and(|c| c.provider.is_none()) { "Continue" } else { "Lookup" })
    } else if add_project::browsing(s) {
        let can_submit = !ui.query.text.trim().is_empty() && !add_project::view(s).needs_project;
        (!can_submit || picked_row.is_some()).then_some("Select")
    } else {
        Some("Select")
    };
    let group = |key: El, label: &str| row().gap(4.).center_y().child(key).child(footer_label(label, t));
    let mut hints = row().gap(12.).center_y().child(
        row()
            .gap(4.)
            .center_y()
            .child(footer_key(Some(&icons::ARROW_UP), "", t))
            .child(footer_key(Some(&icons::ARROW_DOWN), "", t))
            .child(footer_label("Navigate", t)),
    );
    if let Some(action) = action {
        hints = hints.child(group(footer_key(None, "Enter", t), action));
    }
    if !ui.page.is_empty() {
        hints = hints.child(group(footer_key(None, "Backspace", t), "Back"));
    }
    hints = hints.child(group(footer_key(None, "Esc", t), "Close"));
    let mut bar = row()
        .w_full()
        .h(41.)
        .pl(17.)
        .pr(16.)
        .gap(12.)
        .center_y()
        .fill(t.c.contrast_foreground.alpha_mul(0.025))
        .border(1., t.c.contrast_foreground.alpha_mul(0.07))
        .child(hints)
        .child(el().grow(1.));
    if searching_messages(ui) && !add_project::browsing(s) {
        bar = bar.child(text("Searching messages…").font(theme::TEXT_XS).color(t.c.muted_foreground));
    }
    if add_project::browsing(s) && add_project::can_pick_locally(s) {
        let manager = if cfg!(target_os = "macos") {
            "Finder"
        } else if cfg!(target_os = "windows") {
            "File Explorer"
        } else {
            "Files"
        };
        bar = bar.child(
            row()
                .key("palette-open-in-files")
                .role("button")
                .label(format!("Open in {manager}"))
                .px(8.)
                .radius(8.)
                .center_y()
                .cursor(rune::Cursor::Pointer)
                .on_press_tx(add_project::pick_folder)
                .child(text(format!("Open in {manager}")).font(theme::XS_MEDIUM).color(t.c.contrast_muted_foreground)),
        );
    }
    bar
}
type ChildRequests = std::collections::HashMap<String, crate::shell::sidebar::logic::ChildRequest>;

fn row_view(s: &App, i: usize, v: &Item, raw: bool, requests: &ChildRequests, t: &T, layers: &mut Vec<El>) -> El {
    let ui = &s.ui.shell.palette;
    let muted = t.c.contrast_muted_foreground;
    let title = match &v.highlight {
        Some((ranges, _)) => actions::highlighted(&v.title, ranges, theme::TEXT_SM, muted, t.c.contrast_foreground),
        None => match v.strong_from {
            Some(at) => actions::highlighted(&v.title, &[(at, v.title.len())], theme::TEXT_SM, t.c.contrast_foreground, t.c.contrast_foreground),
            None => text(v.title.clone()).font(theme::TEXT_SM).color(t.c.contrast_foreground).truncate(),
        },
    };
    let state = s.state();
    let thread = v.thread.and_then(|at| state.threads.get(at)).map(|value| {
        let request = requests.get(&crate::shell::sidebar::logic::thread_key(&crate::env::of(s, value), crate::data::s(value, "id"))).copied();
        (value, crate::shell::sidebar::logic::Thread::from_shell(value).with_child_request(request))
    });
    // `titleLeadingContent` sits on the title line; `titleTrailingContent` follows the flex-1 title, at the row's end.
    let title = match &thread {
        Some((_, th)) => match thread_row::leading(t, th) {
            Some(leading) => row().gap(6.0).center_y().min_w(0.0).child(leading).child(title.shrink()),
            None => title,
        },
        _ => title,
    };
    let mut label = col().grow(1.).shrink().child(title);
    let rich = thread.as_ref().and_then(|(value, th)| thread_row::subtitle(s, t, value, th, matches!(&s.route, Route::Thread(id) if *id == th.id)));
    if let Some(rich) = rich {
        label = label.child(rich);
    } else if let Some(subtitle) = &v.subtitle {
        label = label.child(text(subtitle).font(theme::TEXT_XS).color(muted).truncate());
    } else if let Some(description) = &v.description {
        let color = muted.alpha_mul(0.7);
        label = label.child(match &v.highlight {
            Some((_, ranges)) => actions::highlighted(description, ranges, theme::TEXT_XS, color, t.c.contrast_foreground),
            None => text(description).font(theme::TEXT_XS).color(color).truncate(),
        });
    }
    let project = match &v.action {
        Action::OpenProject(id) | Action::Navigate(Route::Home { project_id: Some(id) }) => s.state().projects.iter().find(|p| p["id"] == *id),
        _ => None,
    };
    // Web `ProjectFilePicker` shows each file's type icon.
    let file = match &v.action {
        Action::OpenFile(path) => Some(crate::panel::diff::file_icon(path, 16., t.dark)),
        _ => None,
    };
    let glyph = project
        .map(|p| crate::shell::sidebar::favicon::view(s, t, p, 16.))
        .or(file)
        .or_else(|| v.brand.and_then(|b| add_project::brand(b, 16., t.c.contrast_icon_muted)))
        .unwrap_or_else(|| icon(v.glyph, 16.).color(t.c.contrast_icon_muted));
    let selected = ui.selected == i && (!raw || ui.picked);
    let mut entry = row()
        .key(format!("palette-item-{i}"))
        .role("option")
        .label(v.title.clone())
        .w_full()
        .h(if v.subtitle.is_some() {
            50.
        } else if v.description.is_some() {
            48.
        } else {
            32.
        })
        .px(8.)
        .gap(8.)
        .center_y()
        .radius(6.)
        .fill(if selected { t.c.accent } else { rune::Color::TRANSPARENT })
        .child(glyph)
        .child(label);
    if v.disabled {
        entry = entry.opacity(0.64);
    } else {
        let action = v.action.clone();
        entry = entry.hover(t.c.accent).on_press_tx(move |s: &mut App, tx| execute(s, action.clone(), tx));
    }
    if let Some((value, th)) = &thread {
        entry = entry.children(thread_row::trailing(s, t, value, th, &ui.query.text));
    }
    if let Some(timestamp) = &v.timestamp {
        entry = entry.child(text(timestamp).font(theme::TEXT_XS).color(muted));
    }
    if !v.shortcut.is_empty() {
        entry = entry.child(text(v.shortcut.clone()).font(theme::XS_MEDIUM).color(t.c.contrast_secondary_label));
    }
    match &v.trailing {
        Trailing::None => {}
        Trailing::Chevron => entry = entry.child(icon(&icons::CHEVRON_RIGHT, 14.).color(t.c.contrast_icon_muted)),
        Trailing::Setup(hint) => {
            entry = entry.child(
                kit::Button::new("Setup Required")
                    .variant("warning-outline")
                    .size("micro")
                    .on_press(|s: &mut App| {
                        s.ui.shell.palette.open = false;
                        crate::shell::sidebar::go(s, Route::Settings("source-control".into()));
                    })
                    .build(t)
                    .help(hint.clone()),
            )
        }
        Trailing::Picked => entry = entry.child(icon(&icons::CHECK, 14.).color(t.c.contrast_icon_muted)),
        Trailing::Check(on) => entry = entry.child(kit::Checkbox::new(*on).hide_label().build(&kit::theme(t))),
        Trailing::Host(targets, picked, on) => {
            let providers = &add_project::PROVIDERS;
            let kinds: Vec<&str> = targets.iter().map(|i| providers[*i].kind).collect();
            let mut select = kit::Select::new("palette-publish-host", &kinds)
                .label("Host for the new repository")
                .size("xs")
                .variant("ghost")
                .width(0.)
                .align_end()
                .hide_indicator()
                .current(Some(providers[*picked].kind))
                .open(ui.add.host_open && !v.disabled)
                .disabled(v.disabled)
                .on_toggle(|s: &mut App| s.ui.shell.palette.add.host_open ^= true)
                .on_close(|s: &mut App| s.ui.shell.palette.add.host_open = false)
                .on_choose(|s: &mut App, kind: &str, _: &mut Tx| add_project::pick_host(s, kind));
            // Web `NewProjectPublishHostPicker`: each host's mark before its name, no check.
            for i in targets {
                select = select.option_name(providers[*i].kind, providers[*i].name);
                if let Some(mark) = add_project::brand(*i, 14., t.c.contrast_icon_muted) {
                    select = select.option_leading(providers[*i].kind, mark, 14.);
                }
            }
            let k = kit::theme(t);
            entry = entry.child(row().gap(8.).center_y().child(select.build(&k, layers)).child(kit::Checkbox::new(*on).hide_label().build(&k)));
        }
        Trailing::Current => entry = entry.child(text("Current").font(theme::TEXT_XS).color(t.c.contrast_muted_foreground.alpha_mul(0.7))),
        Trailing::Theme(current, theme, modes) => {
            let mut end = row().gap(8.0).center_y();
            if *current {
                end = end.child(text("Current").font(theme::TEXT_XS).color(muted.alpha_mul(0.7)));
            }
            let circles = modes.iter().map(|mode| crate::settings::themes::preview_circle(theme, *mode == "dark", 12.0));
            entry = entry.child(end.child(row().gap(4.0).center_y().children(circles)));
        }
        Trailing::Pin(members, pinned) if *pinned || selected => {
            let (members, pinned) = (members.clone(), *pinned);
            let label = format!("{} {}", if pinned { "Unpin" } else { "Pin" }, v.title);
            let shortcut = shortcut_label(s, "thread.pin");
            let help = if shortcut.is_empty() { label.clone() } else { format!("{label} ({shortcut})") };
            entry = entry.child(
                kit::Button::new(label.clone())
                    .icon(&icons::PIN)
                    .size("icon-xs")
                    .variant("ghost-muted")
                    .on_press(move |s: &mut App| {
                        for project in &members {
                            actions::pin_project(s, project, !pinned);
                        }
                    })
                    .build(t)
                    .key(format!("palette-pin-{i}"))
                    .help(help),
            );
        }
        Trailing::Pin(..) => {}
    }
    entry
}
pub fn overlay(s: &App, cx: &mut Cx<App>, t: &T) -> Vec<El> {
    let mut out = vec![];
    if s.ui.shell.palette.open {
        out.extend(palette(s, t));
    } else if let Ok(mut orders) = s.ui.shell.palette.order.try_borrow_mut()
        && orders.iter().any(|o| !o.is_empty())
    {
        *orders = Default::default();
    }
    actions::link_dialog(s, t, &mut out);
    out.extend(crate::shell::toast::view(s, cx, t));
    out.push(crate::shell::announcer::view(s));
    out.extend(crate::shell::confetti::view(s, cx));
    out
}
fn palette(s: &App, t: &T) -> Vec<El> {
    let ui = &s.ui.shell.palette;
    let rows = items(s);
    let raw = add_project::raw(s);
    let input = text_input(&ui.query, theme::TEXT_SM)
        .key("palette-query")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(34.)
        .py(7.)
        .font(theme::TEXT_SM)
        .color(t.c.contrast_foreground)
        .placeholder(placeholder(s), t.c.contrast_placeholder)
        .on_input_key(on_key)
        .on_edit(|s: &mut App| &mut s.ui.shell.palette.query)
        .on_input_change(search_changed);
    let lead = if !ui.page.is_empty() {
        row()
            .key("palette-back")
            .role("button")
            .label("Back")
            .center()
            .cursor(rune::Cursor::Pointer)
            .on_press(pop_page)
            .child(icon(&icons::ARROW_LEFT, 16.).color(t.c.contrast_icon_muted))
    } else if add_project::browsing(s) {
        icon(&icons::FOLDER_PLUS, 16.).color(t.c.contrast_icon_muted)
    } else {
        icon(&icons::SEARCH, 16.).color(t.c.contrast_icon_muted)
    };
    let submit = submit_button(s, t);
    let mut head = row()
        .w_full()
        .h(48.)
        .pl(17.)
        .pr(if submit.is_some() { 10. } else { 17. })
        .gap(12.)
        .center_y()
        .child(lead)
        .child(input);
    if let Some(submit) = submit {
        head = head.child(submit);
    }
    let mut layers = vec![];
    let mut list = col().w_full().padding(8.);
    let mut group = "";
    let requests = if rows.iter().any(|v| v.thread.is_some()) { crate::shell::sidebar::child_requests(s) } else { ChildRequests::new() };
    for (i, v) in rows.iter().enumerate() {
        if group != v.group {
            group = v.group;
            let heading = if group == actions::FILES_GROUP { actions::heading(s) } else { group.to_string() };
            if !heading.is_empty() {
                list = list.child(
                    row()
                        .w_full()
                        .h(28.)
                        .px(8.)
                        .center_y()
                        .child(text(heading).font(theme::XS_MEDIUM).color(t.c.contrast_muted_foreground)),
                );
            }
        }
        list = list.child(row_view(s, i, v, raw, &requests, t, &mut layers));
    }
    let browse_error = add_project::browsing(s).then(|| add_project::browse_error(s)).flatten();
    if let Some(error) = browse_error {
        list = list.child(note(error, t).role("alert"));
    } else if add_project::browsing(s) && add_project::browse_pending(s) {
        list = list.child(note("Loading folders...".into(), t));
    } else if rows.is_empty() {
        list = list.child(col().w_full().py(40.).center().child(text(empty_text(s)).font(theme::TEXT_SM).color(t.c.contrast_muted_foreground)));
    }
    let tall = ui.page == "files";
    let list = kit::scroll_area(
        "palette-results",
        list.max_h(if tall { 400. } else { 330. }).scroll(ScrollSpec { stick_bottom: false }),
        t,
    );
    let mut panel = col()
        .key("command-palette")
        .role("dialog")
        .label("Command palette")
        .w(576.)
        .max_h(if tall { 490. } else { 420. })
        .radius(16.)
        .clip_rounded(16.)
        .fill(t.c.background.alpha_mul(crate::kit::menu::glass_alpha(0.8)))
        .backdrop_blur(crate::kit::menu::glass_blur(16.))
        .border(1., t.c.contrast_foreground.alpha_mul(0.1))
        .child(head);
    if let Some(summary) = summary(s, t) {
        panel = panel.child(summary);
    }
    let panel = panel
        .child(list)
        .child(footer(s, &rows, t))
        .modal(true, |s: &mut App| s.ui.shell.palette.open = false);
    let mut out = vec![
        kit::motion::scrim(t).key("palette-backdrop"),
        col()
            .key("palette-layer")
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .pt(90.)
            .items_center()
            .transition(rune::Transition::none())
            .child(kit::motion::popup(panel)),
    ];
    out.extend(layers);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_project_sits_where_the_web_puts_it() {
        // (scratch, pinned, preferred), as web's `newThreadNoProjectIndex` cases.
        let e = |pinned, preferred, scratch| (scratch, pinned, preferred);
        assert_eq!(no_project_index(&[e(true, false, false), e(true, false, false), e(false, true, false), e(false, false, false)]), 3);
        assert_eq!(no_project_index(&[e(false, true, false), e(false, false, false), e(false, false, true)]), 1);
        assert_eq!(no_project_index(&[e(false, true, true), e(false, false, false)]), 0, "FAILED: a current scratch project keeps its place");
        assert_eq!(no_project_index(&[e(true, false, false), e(true, false, true), e(false, false, false)]), 1);
    }
    #[test]
    fn a_project_on_several_machines_is_one_palette_row() {
        let mut s = App::new();
        let mut state = crate::data::empty_state();
        state.config = Some(serde_json::json!({"environment": {"capabilities": {"projectOrganization": true}}}));
        let identity = serde_json::json!({"canonicalKey": "github.com/acme/api", "name": "api"});
        let project = |id: &str, root: &str| serde_json::json!({"id": id, "title": "api", "workspaceRoot": root, "repositoryIdentity": identity, "pinnedAt": null, "archivedAt": null});
        let mut remote = project("p2", "/srv/api");
        remote[crate::env::TAG] = "box".into();
        let mut archived = project("p3", "/old");
        archived["repositoryIdentity"] = serde_json::Value::Null;
        archived["archivedAt"] = "2026-01-01T00:00:00Z".into();
        state.projects = vec![project("p1", "/home/me/api"), remote, archived];
        s.src = crate::data::Source::Fixture(state);
        s.ui.env.saved.push(crate::env::Saved { id: "box".into(), label: "Box".into(), base: "https://box".into(), bearer: "t".into() });
        s.route = Route::Home { project_id: Some("p2".into()) };

        let rows = project_items(&s, true);
        assert_eq!(rows.len(), 1, "one row for both machines; the archived project stays out");
        assert_eq!(rows[0].subtitle.as_deref(), Some("Local · Box"));
        assert!(matches!(&rows[0].action, Action::Navigate(Route::Home { project_id: Some(p) }) if p == "p2"), "the open member is where the thread starts");
        assert!(matches!(&rows[0].trailing, Trailing::Pin(members, false) if members == &["p1", "p2"]));
        assert!(rows[0].fields.iter().any(|f| f.value == "/srv/api"), "every member's root is searchable");
    }
    #[test]
    fn emptying_the_folder_path_leaves_the_browse_page_like_the_web() {
        let mut s = App::new();
        push_page(&mut s, "add-project", "");
        push_page(&mut s, "add-browse", "~/");
        assert!(!leave_emptied_page(&mut s), "a path in the field stays");
        set_query(&mut s, "");
        assert!(leave_emptied_page(&mut s));
        assert_eq!(s.ui.shell.palette.page, "add-project");
        assert!(!leave_emptied_page(&mut s), "only the browse page leaves on an empty field");
    }

    #[test]
    fn a_one_appearance_theme_sets_only_its_half_and_a_failed_save_says_so() {
        let mut s = App::new();
        for key in ["themeLight", "themeDark"] {
            s.client_settings.values.insert(key.into(), serde_json::json!("t3-code"));
        }
        let dusk = serde_json::json!({"id":"custom-dusk","label":"Dusk","appearance":"dark","colors":{"accent":"#123456"}});
        s.client_settings.values.insert("customThemes".into(), serde_json::json!([dusk]));
        let rows = theme_items(&s);
        assert_eq!(rows[0].title, "T3 Code", "FAILED: the standard card leads");
        assert!(matches!(&rows[0].trailing, Trailing::Theme(true, _, modes) if modes == &["light", "dark"]));
        let dusk = rows.iter().find(|v| v.title == "Dusk").unwrap();
        assert_eq!(dusk.description.as_deref(), Some("For dark mode"));
        execute(&mut s, dusk.action.clone(), &mut Tx::default());
        let value = |s: &App, key: &str| s.client_settings.values[key].as_str().unwrap().to_owned();
        assert_eq!((value(&s, "themeLight"), value(&s, "themeDark")), ("t3-code".into(), "custom-dusk".into()));
        let grove = rows.iter().find(|v| v.title == "Grove").unwrap().action.clone();
        execute(&mut s, grove.clone(), &mut Tx::default());
        assert_eq!((value(&s, "themeLight"), value(&s, "themeDark")), ("grove".into(), "grove".into()), "FAILED: a two-appearance theme is whole");
        assert_eq!(toast_title(&s), None);
        s.client_settings.error = Some("Could not save client settings: denied".into());
        execute(&mut s, grove, &mut Tx::default());
        assert_eq!(toast_title(&s), Some("Couldn\u{2019}t save theme selection"));
    }

    #[test]
    fn thread_times_read_like_web_and_linked_threads_answer_their_own_query() {
        let minute = 60_000;
        let labels: Vec<_> = [0, 59_000, 5 * minute, 3 * 60 * minute, 2 * 1440 * minute].iter().map(|ago| relative_time(10_000_000_000, 10_000_000_000 - ago)).collect();
        assert_eq!(labels, ["just now", "just now", "5m ago", "3h ago", "2d ago"]);

        let mut s = App::new();
        let url = "https://github.com/acme/api/pull/7";
        let threads = vec![serde_json::json!({"id":"a","title":"","archivedAt":null}), serde_json::json!({"id":"b","title":"Fix","archivedAt":"2026-11-01T00:00:00Z"})];
        open_linked(&mut s, url, "", Some(threads));
        let rows: Vec<_> = items(&s).into_iter().filter(|v| v.group == "Threads").map(|v| (v.title, v.description.unwrap_or_default())).collect();
        assert_eq!(rows, [("Untitled thread".to_owned(), "Linked thread".to_owned()), ("Fix".to_owned(), "Archived thread".to_owned())]);
        set_query(&mut s, "fix");
        assert!(items(&s).iter().all(|v| !matches!(v.action, Action::OpenLinked(..))), "FAILED: a new query drops the linked threads");
    }

    #[test]
    fn rows_keep_their_opening_order_and_new_ones_join_at_the_end() {
        let mut order = vec![];
        assert_eq!(keep_order(vec!["a", "b", "c"], &mut order, |k| *k), ["a", "b", "c"]);
        // Pinning "c" moved it first; the open palette keeps it (and its jump number) in place.
        assert_eq!(keep_order(vec!["c", "a", "d", "b"], &mut order, |k| *k), ["a", "b", "c", "d"]);
        assert_eq!(order, ["a", "b", "c", "d"]);
    }

    #[test]
    fn project_rows_carry_jump_keys_into_new_thread_suggestions() {
        let s = App::new();
        let rows = project_items(&s, true);
        let projects: Vec<_> = rows.iter().filter(|v| matches!(v.action, Action::Navigate(_))).collect();
        assert!(!projects.is_empty());
        for (n, row) in projects.iter().take(9).enumerate() {
            assert_eq!(row.command.as_deref(), Some(format!("thread.jump.{}", n + 1).as_str()));
        }
        assert!(rows.iter().filter(|v| matches!(v.action, Action::NewWithoutProject)).all(|v| v.command.is_none()), "FAILED: No project keeps its own shortcut");
        let top = vec![item("New thread in...", "Actions", &icons::SQUARE_PEN, "", Action::Page("projects"))];
        let first = projects[0].title.clone();
        let suggested = suggestions(&s, &top, &fold(&first));
        let row = suggested.iter().find(|v| v.title == format!("New thread in {first}")).expect("FAILED: the submenu row is suggested");
        assert_eq!((row.group, row.command.as_deref()), ("Suggestions", Some("thread.jump.1")));
    }

    #[test]
    fn a_submenu_query_with_no_match_searches_the_root_like_the_web() {
        let mut s = App::new();
        push_page(&mut s, "appearance", "");
        set_query(&mut s, "dark");
        assert!(items(&s).iter().all(|v| v.group != "Actions"), "FAILED: a submenu match stays scoped");
        set_query(&mut s, "open usage");
        let titles: Vec<_> = items(&s).into_iter().map(|v| v.title).collect();
        assert!(titles.iter().any(|t| t == "Open usage"), "FAILED: no appearance matches, so the root search answers: {titles:?}");
        set_query(&mut s, "");
        assert!(items(&s).iter().all(|v| v.group != "Actions"), "FAILED: an empty query lists the submenu");
    }

    #[test]
    fn the_open_threads_snooze_and_auto_settle_submenus_join_the_palette() {
        let mut s = App::new();
        crate::scene_clock(&mut s);
        let id = s.state().threads.iter().find(|t| t["title"] == "Replay showcase").map(|t| data::s(t, "id").to_owned()).expect("fixture thread");
        s.navigate(Route::Thread(id.clone()));
        let capability = |s: &mut App, on: bool| {
            if let data::Source::Fixture(state) = &mut s.src {
                state.config.get_or_insert_with(|| serde_json::json!({}))["environment"]["capabilities"]["threadAutoSettleOptOut"] = serde_json::json!(on);
            }
        };
        capability(&mut s, false);
        let root = items_on(&s, "");
        let snooze = root.iter().find(|v| v.title == "Snooze").expect("FAILED: Snooze is a submenu row");
        assert!(matches!(snooze.action, Action::Page(actions::SNOOZE_PAGE)) && matches!(snooze.trailing, Trailing::Chevron));
        assert!(!root.iter().any(|v| v.title == "Auto-settle behavior"), "FAILED: auto-settle needs the server capability");

        let presets = items_on(&s, actions::SNOOZE_PAGE);
        assert_eq!(presets.last().map(|v| v.title.as_str()), Some("Custom…"));
        assert!(presets.len() > 1 && presets[0].description.is_some(), "FAILED: presets show their wake time");
        assert!(matches!(presets[0].action, Action::Thread(crate::shell::sidebar::ThreadOp::SnoozeUntil(_), ref t) if *t == id));

        capability(&mut s, true);
        if let data::Source::Fixture(state) = &mut s.src {
            let row = state.threads.iter_mut().find(|t| t["id"] == id.as_str()).unwrap();
            row["autoSettleDisabledAt"] = serde_json::json!("2026-11-01T00:00:00Z");
        }
        assert!(items_on(&s, "").iter().any(|v| v.title == "Auto-settle behavior"));
        let choices = items_on(&s, actions::AUTO_SETTLE_PAGE);
        let titles: Vec<_> = choices.iter().map(|v| v.title.as_str()).collect();
        assert_eq!(titles, ["Follow settings", "Never"]);
        assert!(matches!(choices[1].trailing, Trailing::Picked), "FAILED: an opted-out thread checks Never");
        assert!(matches!(choices[0].action, Action::Thread(crate::shell::sidebar::ThreadOp::SetAutoSettle(true), _)));

        // Submenu parents as the unfiltered root lists them, as the web builds nested search.
        assert!(suggestions(&s, &items_on(&s, ""), "never").iter().any(|v| v.title == "Auto-settle behavior: Never"), "FAILED: root search lists submenu rows");
    }

    #[test]
    fn submenu_suggestions_name_the_submenu_unless_the_query_only_names_it() {
        assert_eq!(suggestion_prefix("New thread in...", "demo").as_deref(), Some("New thread in "));
        assert_eq!(suggestion_prefix("Change theme", "dracula").as_deref(), Some("Change theme: "));
        assert_eq!(suggestion_prefix("New thread in…", "new thread"), None);
        assert_eq!(suggestion_prefix("Change theme", "change"), None);
    }

    #[test]
    fn shortcut_labels_spell_modifiers_out_off_mac() {
        let k = serde_json::json!({ "key": "n", "modKey": true, "shiftKey": true });
        assert_eq!(format_shortcut(&k, false), "Ctrl+Shift+N");
        assert_eq!(format_shortcut(&k, true), "⇧⌘N");
        let k = serde_json::json!({ "key": "arrowleft", "metaKey": true, "altKey": true });
        assert_eq!(format_shortcut(&k, false), "Alt+Meta+Left");
        assert_eq!(format_shortcut(&serde_json::json!({ "key": "enter", "ctrlKey": true }), false), "Ctrl+Enter");
    }
    #[test]
    fn names_match_word_starts_joined_words_and_restricted_typos() {
        for (name, query, expected) in [
            ("GitHub", "githbu", true),
            ("Open settings", "settings", true),
            ("VS Code", "vscode", true),
            ("JSONSchema", "schema", true),
            ("Search", "arch", true),
            ("Model", "del", false),
            ("PR 123", "124", false),
            ("Thread", "xyz", false),
            ("Café déjà", "cafe deja", true),
            ("Julius’s project", "julius's", true),
            ("配置更新", "更新", true),
            ("Open VS Code", "vscode", true),
            ("Fix in thread", "inth", false),
        ] {
            assert_eq!(score(name, query).is_some(), expected, "{name} / {query}");
        }
        assert!(
            score("Settings", "settings").unwrap() > score("Open settings", "settings").unwrap()
        );
    }
    #[test]
    fn context_matches_do_not_outrank_titles_and_commands_reject_mid_word() {
        assert_eq!(token_score("Search", "arch", false, false), 0.);
        assert!(token_score("Search", "arch", false, true) > 0.);
        assert_eq!(token_score("PR 12345", "12346", true, true), 0.);
        assert_eq!(normalize_query(" “Open   settings” "), "open settings");
        let mut s = App::new();
        s.ui.shell.palette.query = TextEdit::new(data::s(&s.state().projects[0], "title"));
        let rows = items(&s);
        assert!(rows.iter().any(|v| v.group == "Threads"));
        assert!(
            rows.iter()
                .filter(|v| v.group == "Threads")
                .all(|v| v.usage >= 1. && v.usage <= 2.5)
        );
    }
    #[test]
    fn picks_expire_and_exact_picks_beat_newer_prefix_picks() {
        let now = 30 * 86_400_000;
        let thread = serde_json::json!({"opens":{"picks":[
            {"query":"settings","at":now-1000},
            {"query":"settings theme","at":now},
            {"query":"expired","at":0}
        ]}});
        assert_eq!(active_pick(&thread, "settings", now), (now - 1000, true));
        assert_eq!(active_pick(&thread, "set", now), (now, false));
        assert_eq!(active_pick(&thread, "se", now), (0, false));
        assert_eq!(active_pick(&thread, "expired", now), (0, false));
        assert_eq!(thread_query("pull request #123"), "123");
        assert_eq!(thread_query("t3/fix-menu"), "fix-menu");
        let mut app = App::new();
        app.ui.shell.palette.page = "appearance".into();
        app.ui.shell.palette.query = TextEdit::new("dark");
        let rows = items(&app);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Dark");
    }
    #[test]
    fn every_setting_and_the_drafts_prompt_links_join_the_palette() {
        let mut s = App::new();
        s.ui.shell.palette.query = TextEdit::new("keep worktrees");
        let rows = items(&s);
        let hit = rows.iter().find(|v| v.group == "Settings" && v.title == "Keep worktrees with local changes").expect("the setting matches");
        assert_eq!(hit.description.as_deref(), Some("Settings · Worktrees"));
        assert!(matches!(&hit.action, Action::Setting(page, title) if page == "worktrees" && title == "Keep worktrees with local changes"));

        let (thread, project) = s
            .state()
            .threads
            .iter()
            .find(|t| !data::s(t, "projectId").is_empty())
            .map(|t| (data::s(t, "id").to_owned(), data::s(t, "projectId").to_owned()))
            .unwrap();
        s.navigate(Route::Thread(thread.clone()));
        s.ui.shell.palette.query = TextEdit::new("");
        let links = |s: &App| items(s).into_iter().filter_map(|v| match v.action { Action::CopyPromptLink(link) => Some((v.title, link)), _ => None }).collect::<Vec<_>>();
        let identity = |s: &mut App, identity: serde_json::Value| {
            if let data::Source::Fixture(state) = &mut s.src {
                state.projects.iter_mut().filter(|p| p["id"] == project.as_str()).for_each(|p| p["repositoryIdentity"] = identity.clone());
            }
        };
        identity(&mut s, serde_json::json!({"canonicalKey": "gitlab.com/acme/app"}));
        assert!(links(&s).is_empty(), "an empty draft has no link");
        s.ui.chat.composer.drafts.entry(thread.clone()).or_default().edit = TextEdit::new("Fix the tests");
        assert_eq!(links(&s), [("Copy prompt link".to_string(), "https://app.s5code.touchtech.club/new?prompt=Fix+the+tests".to_string())]);
        identity(&mut s, serde_json::json!({"canonicalKey": "github.com/acme/app"}));
        let titles: Vec<String> = links(&s).into_iter().map(|(title, _)| title).collect();
        assert_eq!(titles, ["Copy prompt link", "Copy prompt link with repo and model"]);
        assert!(links(&s)[1].1.contains("&repo=acme%2Fapp"));
    }
    #[test]
    fn stale_search_results_are_hidden_after_query_changes() {
        let mut s = App::new();
        s.ui.shell.palette.query = TextEdit::new("needle");
        s.ui.shell.palette.message_query = "old".into();
        s.ui.shell.palette.message_matches =
            vec![serde_json::json!({"threadId":"other","snippet":"old needle"})];
        assert!(!items(&s).iter().any(|v| v.group == "In messages"));
        s.ui.shell.palette.message_query = "needle".into();
        assert!(items(&s).iter().any(|v| v.group == "In messages"));
    }
    #[test]
    fn message_matches_skip_subagents_and_open_find_on_the_snippets_spelling() {
        let mut s = App::new();
        s.ui.shell.palette.query = TextEdit::new("needle");
        s.ui.shell.palette.message_query = "needle".into();
        if let crate::data::Source::Fixture(state) = &mut s.src {
            state.threads.push(serde_json::json!({"id":"sub","title":"Sub","lineage":{"relationshipToParent":"subagent"}}));
        }
        s.ui.shell.palette.message_matches = vec![serde_json::json!({"threadId":"sub","snippet":"a needle"})];
        assert!(!items(&s).iter().any(|v| v.group == "In messages"));
        assert_eq!(find_query("The Quick brown fox", "quick BROWN"), "Quick brown");
        assert_eq!(find_query("Cafeteria near the Café", "the cafe"), "Cafe");
        assert_eq!(find_query("needles and a Needle.", "needle"), "Needle");
        assert_eq!(find_query("nothing here", "zz"), "zz");
    }
    #[test]
    fn find_over_the_open_palette_opens_the_bar_or_says_the_server_cannot() {
        let mut s = App::new();
        let crate::data::Source::Fixture(state) = &mut s.src else { panic!("fixture") };
        state.config = Some(serde_json::json!({"keybindings": [{"command": "chat.find", "shortcut": {"key": "f", "modKey": true}}]}));
        let thread = crate::data::s(&state.threads[0], "id").to_owned();
        let mut press = KeyEvent::from(Key::Command('f'));
        press.mods.cmd = true;
        press.mods.ctrl = !cfg!(target_os = "macos");
        s.ui.shell.palette.open = true;
        assert!(!find_key(&mut s, &press), "FAILED: off a thread the key is not the palette's");
        s.route = Route::Thread(thread);
        assert!(find_key(&mut s, &press));
        assert!(!s.ui.shell.palette.open && !s.ui.chat.timeline.find.open);
        assert_eq!(toast_title(&s), Some("Thread search is unavailable on this server."));
        assert_eq!(toast_description(&s), Some("Update the server to enable it."));
        let crate::data::Source::Fixture(state) = &mut s.src else { panic!("fixture") };
        state.config.as_mut().expect("config")["threadFind"] = serde_json::json!(true);
        s.ui.shell.palette.open = true;
        assert!(find_key(&mut s, &press));
        assert!(!s.ui.shell.palette.open && s.ui.chat.timeline.find.open, "FAILED: a capable server opens the find bar");
    }
    #[test]
    fn configured_shortcut_replaces_default_and_requires_exact_modifiers() {
        let mut s = App::new();
        s.src = crate::data::Source::Fixture({
            let mut state = crate::data::fixture_state();
            state.config = Some(
                serde_json::json!({"keybindings":[{"command":"commandPalette.toggle","shortcut":{"key":"p","modKey":true,"shiftKey":true}}]}),
            );
            state
        });
        let mut e = KeyEvent {
            key: Key::Command('p'),
            mods: rune::Mods {
                cmd: true,
                shift: true,
                ..Default::default()
            },
        };
        assert!(toggle_key(&s, &e));
        e.mods.shift = false;
        assert!(!toggle_key(&s, &e));
        e.key = Key::Command('k');
        assert!(!toggle_key(&s, &e));
    }
}

pub(crate) fn footer_key(glyph: Option<&'static rune::Icon>, label: &str, t: &T) -> El {
    let key = row()
        .role("note")
        .center()
        .h(20.)
        .min_w(20.)
        .px(4.)
        .radius(4.)
        .fill(t.c.contrast_foreground.alpha_mul(0.08));
    match glyph {
        Some(glyph) => key.child(icon(glyph, 12.).color(t.c.contrast_foreground)),
        None => key.child(text(label).font(theme::XS_MEDIUM).color(t.c.contrast_foreground)),
    }
}

pub(crate) fn footer_label(label: &str, t: &T) -> El {
    text(label)
        .font(theme::SM_MEDIUM)
        .color(t.c.contrast_muted_foreground)
}
