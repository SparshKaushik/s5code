//! What the Electron main process gives the app (apps/desktop/src) beyond the web UI: the
//! application menu and its accelerators, app zoom, reload, window chrome, size, position and
//! state, network access (`exposure`) and the single-instance lock. The quit hold is `shell::quit`.
//!
//! macOS uses native menus. Linux and Windows draw the auto-hidden menu inside the window.

#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(unix)]
pub mod cli;
pub mod capture;
pub mod capture_config;
pub mod capture_linux;
#[cfg(windows)]
mod capture_windows;
pub mod exposure;
pub mod policy;
#[cfg(unix)]
pub mod telemetry;
pub mod locale;
pub mod permission_helper;
pub mod recovery;
pub mod shell_path;
pub mod activation;
#[cfg(unix)]
pub mod signals;
pub mod single;
pub mod updates;
pub mod wsl;
#[cfg(target_os = "linux")]
mod url_handler;
#[cfg(windows)]
mod url_handler_windows;
pub mod caption;
mod menu_bar;

use std::cell::Cell;
use std::fmt::Write;

use rune::{App as RuneApp, Cx, El, Key, KeyEvent, Tx, el};

use crate::data::{self, Source};
use crate::{App, Route};

#[cfg(target_os = "macos")]
pub const APP_NAME: &str = "S5 Code";
/// The window's Wayland `app_id` / X11 `WM_CLASS`, the macOS bundle id, and the name of the
/// Linux launcher entry (`assets/<APP_ID>.desktop`), so docks match the window to it.
pub const APP_ID: &str = "in.newsa.s5code.rune-prototype";
/// Electron's `minWidth`/`minHeight`.
pub const MIN_SIZE: (f32, f32) = (840.0, 620.0);
/// Electron's default `width`/`height`.
const DEFAULT_SIZE: (f32, f32) = (1100.0, 780.0);
/// Larger than any title bar or border: the window manager placed the window elsewhere.
const MAX_FRAME_OFFSET: i32 = 200;
const MAX_SIZE: f32 = 8192.0;
const FRAME: &str = "app-frame";
/// The window's content: all of it, or what a Linux client frame's margin leaves.
const CONTENT: &str = "window-content";
#[cfg(target_os = "macos")]
const SETTINGS_TITLE: &str = "Settings…";
#[cfg(target_os = "macos")]
const QUIT_TITLE: &str = "Quit S5 Code";
#[cfg(target_os = "macos")]
const UPDATES_TITLE: &str = "Check for Updates...";
/// Electron's reason for a build without `app-update.yml`: here, one the release workflow didn't
/// stamp with a version (`updates::version`).
pub const NO_UPDATE_FEED: &str = "Automatic updates are not available because no update feed is configured.";
/// Chromium's zoom: each step is half a level, a level is a factor of 1.2.
const ZOOM_STEP: f32 = 0.5;
const ZOOM_LEVELS: (f32, f32) = (-7.5, 8.5);
const SAVE_DEBOUNCE_MS: i64 = 500;
const DEVELOPER_TOOLS: &str = "Toggle Developer Tools";

#[derive(Default)]
pub struct Ui {
    menu_bar: menu_bar::Ui,
    /// The field menu Rune handed over, where it opens, in window points.
    text_menu: Option<((f32, f32), rune::PopupMenu)>,
    /// The bundled server's URL and token, kept for Reload.
    pub server: Option<(String, String)>,
    pub wsl_error: Option<String>,
    #[cfg(windows)]
    pub wsl_only_pending: Option<u64>,
    pub exposure: exposure::State,
    /// Why the bundled server keeps failing before it ever started, for the recovery screen.
    pub startup_failure: Option<crate::host::StartupFailure>,
    /// `localEnvironmentEnabled` is off, so this machine runs no server.
    pub local_off: bool,
    pub activation: activation::State,
    #[cfg(unix)]
    pub cli: cli::State,
    pub updates: updates::Ui,
    zoom_level: f32,
    /// Ctrl + wheel travel not yet turned into a zoom step.
    wheel_zoom: f32,
    /// The window's size as the last view laid it out, for saving.
    window: Cell<Option<[f32; 2]>>,
    /// The content's desktop pixel origin as last reported; unknown on Wayland.
    origin: Option<[i32; 2]>,
    /// The outer position restored at launch, until the first origin shows the frame around it.
    restored: Option<[i32; 2]>,
    /// The window manager's frame: content origin minus outer position.
    frame_offset: Option<[i32; 2]>,
    saved: Option<Bounds>,
    due: Option<(i64, Bounds)>,
    prefs_loaded: bool,
    /// The appearance last handed to the native chrome.
    appearance: Option<crate::Appearance>,
    inspect_frame: Cell<bool>,
    element_tree: Option<String>,
}

/// What a launch restores: the size in points, off macOS and Wayland the outer position in
/// desktop pixels, and whether it was maximized. macOS saves its frame itself
/// (`macos::autosave_frame`).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Bounds {
    size: [f32; 2],
    position: Option<[i32; 2]>,
    maximized: bool,
}

/// Electron's `readPersistableBounds`: a maximized or full-screen window keeps the bounds it
/// restores to, and the maximized flag records how it was left (full screen leaves it as it was).
fn persisted(current: Bounds, saved: Option<Bounds>, fullscreen: bool) -> Bounds {
    match saved {
        Some(saved) if fullscreen => saved,
        Some(saved) if current.maximized => Bounds { maximized: true, ..saved },
        _ => current,
    }
}

thread_local! {
    /// The main window, once it has drawn: its frame's colour scheme goes through it.
    static WINDOW: std::cell::RefCell<Option<rune::WindowHandle>> = const { std::cell::RefCell::new(None) };
    /// Whether the window is full screen and maximized, as the last frame saw it.
    static STATE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

pub(crate) fn with_window<R>(f: impl FnOnce(&rune::WindowHandle) -> R) -> Option<R> {
    WINDOW.with(|w| w.borrow().as_ref().map(f))
}

pub fn is_fullscreen() -> bool {
    STATE.get().0
}

fn is_maximized() -> bool {
    STATE.get().1
}

impl Ui {
    /// The window's size as the last view laid it out.
    pub(crate) fn window_size(&self) -> Option<[f32; 2]> {
        self.window.get()
    }

    pub(crate) fn zoom_factor(&self) -> f32 {
        1.2f32.powf(self.zoom_level)
    }

    fn set_zoom_level(&mut self, level: f32) {
        self.zoom_level = level;
        ZOOM.with(|z| z.set(self.zoom_factor()));
    }
    /// A scene's zoom, which the saved preference must not replace on the first poll.
    pub(crate) fn scene_zoom(&mut self, level: f32) {
        self.prefs_loaded = true;
        self.set_zoom_level(level);
    }
}

thread_local! {
    /// The app zoom, for code that holds window points but no `App`.
    static ZOOM: Cell<f32> = const { Cell::new(1.0) };
}

/// Window points (`PointerPress`, a context menu's anchor) to the zoomed app's layout points.
pub fn from_window(x: f32, y: f32) -> (f32, f32) {
    let k = ZOOM.with(Cell::get);
    (x / k, y / k)
}

/// Window state that outlives a launch: the app zoom everywhere, the window size where Rune
/// can't hand it to AppKit's frame autosave. In the T3 home, so a dev worktree keeps its own.
pub(crate) fn prefs() -> rune::prefs::Prefs {
    if rune::is_headless() {
        return rune::prefs::Prefs::memory();
    }
    rune::prefs::Prefs::at(crate::host::t3_home().join("userdata").join("desktop-rune-window.json"))
}

/// The window's opening size: the last one saved, within the minimum and any screen.
pub fn initial_size() -> (f32, f32) {
    if cfg!(target_os = "macos") {
        return DEFAULT_SIZE;
    }
    restore_size(prefs().get::<[f32; 2]>("windowSize"))
}

/// Where the window opened last, for X11 (Wayland places windows itself).
fn saved_position(prefs: &rune::prefs::Prefs) -> Option<[i32; 2]> {
    if cfg!(target_os = "macos") || rune::is_headless() {
        return None;
    }
    prefs.get("windowPosition")
}

/// The outer position the content origin implies, once the frame around it is known.
fn outer_position(origin: Option<[i32; 2]>, frame_offset: Option<[i32; 2]>) -> Option<[i32; 2]> {
    let [x, y] = origin.filter(|o| *o != [0, 0])?;
    let [dx, dy] = frame_offset.unwrap_or_default();
    Some([x - dx, y - dy])
}

/// The frame a restored window's first origin shows, if it opened where it was asked to.
fn frame_offset(origin: [i32; 2], restored: [i32; 2]) -> Option<[i32; 2]> {
    let offset = [origin[0] - restored[0], origin[1] - restored[1]];
    offset.iter().all(|d| (0..=MAX_FRAME_OFFSET).contains(d)).then_some(offset)
}

/// Electron's `windowFitsWithinDisplay` over the connected displays (origin, size and scale, in
/// desktop pixels): whether the saved window, its points scaled to the display, lies inside one
/// of them with 1 px of slack. A display unplugged since leaves it nowhere to show.
fn fits_a_display(position: [i32; 2], size: (f32, f32), displays: &[((i32, i32), (u32, u32), f64)]) -> bool {
    const TOLERANCE: f64 = 1.0;
    let (x, y) = (f64::from(position[0]), f64::from(position[1]));
    displays.iter().any(|&((dx, dy), (dw, dh), scale)| {
        let (dx, dy, dw, dh) = (f64::from(dx), f64::from(dy), f64::from(dw), f64::from(dh));
        let (w, h) = (f64::from(size.0) * scale, f64::from(size.1) * scale);
        x >= dx - TOLERANCE && y >= dy - TOLERANCE && x + w <= dx + dw + TOLERANCE && y + h <= dy + dh + TOLERANCE
    })
}

/// `resolveInitialMainWindowBounds`: a window restored off every connected display opens at the
/// default size, centered, instead.
fn check_restored_bounds(window: &rune::WindowHandle) {
    let Some(position) = saved_position(&prefs()) else { return };
    let displays: Vec<_> = rune::displays().into_iter().map(|d| (d.position, d.size, d.scale)).collect();
    if displays.is_empty() || fits_a_display(position, initial_size(), &displays) {
        return;
    }
    eprintln!("s5code-rune: saved main window bounds could not be restored; using defaults");
    window.resize_instant(DEFAULT_SIZE);
    window.center();
}

fn restore_size(saved: Option<[f32; 2]>) -> (f32, f32) {
    match saved {
        Some([w, h]) if w.is_finite() && h.is_finite() => (w.clamp(MIN_SIZE.0, MAX_SIZE), h.clamp(MIN_SIZE.1, MAX_SIZE)),
        _ => DEFAULT_SIZE,
    }
}

/// The app's menu, chrome and window behaviour.
pub fn configure(app: RuneApp<App>) -> RuneApp<App> {
    rune::set_app_id(APP_ID);
    // Electron's `trafficLightPosition` under its 52 pt topbar; the titlebar band drags.
    let handle = app.handle();
    let app = app.chrome(rune::Chrome { full_size_content: true, traffic_lights: Some((16.0, 19.0)), drag_regions: false });
    // Off macOS Rune draws the caption buttons over the top bar and keeps the resize edges.
    let app = if cfg!(target_os = "macos") { app } else { app.titlebar(rune::Titlebar::new(caption::HEIGHT)) };
    let app = app
        .on_field_menu(menu_bar::text_menu)
        .on_frame_drawn(move |runtime| {
            if runtime.state.ui.desktop.inspect_frame.replace(false) {
                let tree = element_tree(&runtime.elements());
                handle.update(move |s, _| s.ui.desktop.element_tree = Some(tree));
            }
        });
    if let Some([x, y]) = saved_position(&prefs()) {
        app.handle().set_position((x, y));
    }
    // Electron maximizes a window left maximized before revealing it; Rune's first frame is
    // the earliest the native window takes it.
    let app = app.maximized(!cfg!(target_os = "macos") && prefs().get::<bool>("windowMaximized") == Some(true)).on_ready(|window| {
        WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
    });
    #[cfg(target_os = "linux")]
    url_handler::register();
    #[cfg(windows)]
    url_handler_windows::register();
    // AppKit's frame autosave keeps a macOS window on screen itself.
    #[cfg(not(target_os = "macos"))]
    let app = app.on_window(check_restored_bounds);
    #[cfg(target_os = "macos")]
    let app = mac_menu(app)
        // As Electron on macOS: closing the window keeps the app; the Dock icon reopens it.
        .keep_running()
        .on_window(|window| {
            thread_local! { static FIXED: Cell<bool> = const { Cell::new(false) }; }
            if !FIXED.with(|f| f.replace(true)) {
                macos::fix_menus(SETTINGS_TITLE, UPDATES_TITLE, QUIT_TITLE);
            }
            macos::autosave_frame(window);
            macos::install_open_documents();
        });
    app
}

/// DesktopApplicationMenu.ts's items Rune can make; `macos::fix_menus` does the rest.
#[cfg(target_os = "macos")]
fn mac_menu(app: RuneApp<App>) -> RuneApp<App> {
    use rune::{MenuItem, Shortcut};
    let key = |s: &str| s.parse::<Shortcut>().expect("valid accelerator");
    app.standard_menus()
        .menu_item(MenuItem::new(SETTINGS_TITLE, |s: &mut App, _: &mut Tx| open_settings(s)).id("settings").key_equivalent(key("cmd+,")).keys_first())
        .menu_item(MenuItem::new(UPDATES_TITLE, |s: &mut App, _: &mut Tx| check_for_updates(s)).id("check-for-updates"))
        .menu_item(MenuItem::new(UPDATES_TITLE, |s: &mut App, _: &mut Tx| check_for_updates(s)).id("help-check-for-updates").menu("Help"))
        .menu_item(MenuItem::new(QUIT_TITLE, |s: &mut App, tx: &mut Tx| crate::shell::quit::menu_quit(s, tx)).id("quit").key_equivalent(key("cmd+q")).keys_first())
        .menu_item(MenuItem::new("Close Window", |_: &mut App, tx: &mut Tx| tx.close_window()).id("close-window").menu("File"))
        .menu_item(MenuItem::new("Reload", |s: &mut App, _: &mut Tx| reload(s, false)).id("reload").menu("View").key_equivalent(key("cmd+r")).keys_first())
        .menu_item(MenuItem::new("Force Reload", |s: &mut App, _: &mut Tx| reload(s, true)).id("force-reload").menu("View").key_equivalent(key("cmd+shift+r")).keys_first())
        .menu_item(MenuItem::new(DEVELOPER_TOOLS, toggle_developer_tools).id("developer-tools").menu("View").key_equivalent(key("cmd+alt+i")).keys_first())
        .menu_item(MenuItem::separator().menu("View"))
        .menu_item(MenuItem::new("Actual Size", |s: &mut App, tx: &mut Tx| zoom(s, tx, None)).id("zoom-reset").menu("View").key_equivalent(key("cmd+0")).keys_first())
        .menu_item(MenuItem::new("Zoom In", |s: &mut App, tx: &mut Tx| zoom(s, tx, Some(ZOOM_STEP))).id("zoom-in").menu("View").key_equivalent(key("cmd+=")).keys_first())
        .menu_item(MenuItem::new("Zoom Out", |s: &mut App, tx: &mut Tx| zoom(s, tx, Some(-ZOOM_STEP))).id("zoom-out").menu("View").key_equivalent(key("cmd+-")).keys_first())
}

fn toggle_developer_tools(s: &mut App, tx: &mut Tx) {
    if !tx.key_repeat() && s.ui.desktop.element_tree.take().is_none() {
        s.ui.desktop.inspect_frame.set(true);
        tx.wake_after(std::time::Duration::ZERO);
    }
}

fn element_tree(elements: &[rune::ElementInfo]) -> String {
    let mut tree = String::new();
    let mut depths = Vec::with_capacity(elements.len());
    for element in elements {
        let depth = element.parent.and_then(|parent| depths.get(parent).copied()).map_or(0, |depth: usize| depth + 1);
        depths.push(depth);
        let [x, y, w, h] = element.rect;
        let focus = if element.focused { " (focused)" } else { "" };
        let indent = 2 * depth;
        let _ = writeln!(tree, "{:indent$}{}{focus} [{x:.0}, {y:.0}, {w:.0} × {h:.0}]", "", element.role);
    }
    tree
}

fn developer_tools(s: &App, t: &crate::theme::T) -> Vec<El> {
    let Some(tree) = &s.ui.desktop.element_tree else { return Vec::new() };
    let mut overlays = Vec::new();
    let copy = crate::kit::Button::new("Copy element tree").variant("outline").size("sm").build(t)
        .on_press_tx(|s: &mut App, tx: &mut Tx| {
            if let Some(tree) = &s.ui.desktop.element_tree {
                tx.copy(tree.clone());
            }
        });
    crate::kit::Dialog::new("developer-tools", "Developer Tools")
        .open(true)
        .width(720.0)
        .description("Rune element tree at the time of inspection.")
        .child(rune::col().key("developer-element-tree").w_full().shrink().min_h(0.0).max_h(420.0).scroll_xy()
            .child(rune::text(tree.clone()).font(crate::theme::mono(crate::theme::TEXT_SM)).color(t.c.foreground).selectable(true)))
        .child(rune::row().w_full().justify_end().child(copy))
        .on_close(|s: &mut App| s.ui.desktop.element_tree = None)
        .build(t, &mut overlays);
    overlays
}

pub const SCENES: &[(&str, fn(&mut App))] = &[
    ("desktop-application-menu", menu_bar::scene),
    ("desktop-application-menu-bar", menu_bar::scene_bar),
    ("desktop-application-menu-file", menu_bar::scene_file),
    ("desktop-text-menu", menu_bar::text_menu_scene),
    ("desktop-spelling", menu_bar::spelling_scene),
    ("desktop-developer-tools", |s| {
        crate::scene_clock(s);
        s.ui.desktop.element_tree = Some("window [0, 0, 1100 × 780]\n  navigation [0, 0, 264 × 780]\n    tree [0, 52, 264 × 728]\n  main [264, 0, 836 × 780]\n    textbox (focused) [412, 640, 540 × 90]\n".into());
    }),
];

/// Check for Updates (App and Help menus, About, the command palette): the outcome shows as
/// Electron's menu check shows it.
pub fn check_for_updates(s: &mut App) {
    updates::check(s, true);
}

/// Electron's `showMessageBox` info box on macOS; the app's toast elsewhere, where Rune has no
/// native dialogs.
pub fn show_alert(s: &mut App, title: &str, detail: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = s;
        macos::alert(title, detail);
    }
    #[cfg(not(target_os = "macos"))]
    crate::shell::palette::toast(s, title, Some(detail));
}

fn open_settings(s: &mut App) {
    if !matches!(s.route, Route::Settings(_)) {
        crate::shell::sidebar::go(s, Route::Settings("general".into()));
    }
}

/// View › Reload: Rune has no page to reload, so this reconnects to the server and reloads its
/// state. Force Reload also drops the surfaces' cached UI state; drafts and panels stay.
fn reload(s: &mut App, force: bool) {
    if force {
        let ui = &mut s.ui;
        ui.chat.timeline = Default::default();
        ui.chat.details = Default::default();
        ui.chat.topbar = Default::default();
        ui.chat.home = Default::default();
        ui.search = Default::default();
        ui.shell.palette = Default::default();
        let main_route = ui.pages.main_route.take();
        ui.pages = Default::default();
        ui.pages.main_route = main_route;
        let return_route = ui.settings.return_route.take();
        ui.settings = Default::default();
        ui.settings.return_route = return_route;
    }
    if let (Some((url, token)), Some(waker)) = (reload_target(s), s.ui.panel.waker.clone()) {
        s.src = Source::Live(s5_net::Net::connect(&url, &token, move || waker()));
    }
    let route = s.route.clone();
    s.navigate(route);
}

/// The server on screen (`App::src`): this machine's, or the saved environment switched to.
fn reload_target(s: &App) -> Option<(String, String)> {
    if s.ui.env.active == crate::env::LOCAL {
        return s.ui.desktop.server.clone();
    }
    s.ui.env.saved.iter().find(|e| e.id == s.ui.env.active).map(|e| (e.base.clone(), e.bearer.clone()))
}

/// View › Actual Size (`None`), Zoom In and Zoom Out.
fn zoom(s: &mut App, tx: &mut Tx, step: Option<f32>) {
    let level = step.map_or(0.0, |d| (s.ui.desktop.zoom_level + d).clamp(ZOOM_LEVELS.0, ZOOM_LEVELS.1));
    if level == s.ui.desktop.zoom_level {
        return;
    }
    s.ui.desktop.set_zoom_level(level);
    tx.instant();
    let _ = prefs().set("zoomLevel", &level);
}

/// One wheel notch (40 points, a magnify of 0.2) is one zoom step. Rune hands Ctrl + wheel over as
/// a magnify of `-dy / 200`, so a wheel turned up, which browsers zoom in on, arrives negative.
fn wheel_zoom_step(travel: &mut f32, delta: f32) -> Option<f32> {
    if travel.signum() != delta.signum() {
        *travel = 0.0;
    }
    *travel += delta;
    if travel.abs() < 0.19 {
        return None;
    }
    let step = if *travel < 0.0 { ZOOM_STEP } else { -ZOOM_STEP };
    *travel = 0.0;
    Some(step)
}

/// DesktopApplicationMenu.ts's accelerators Rune handles itself; AppKit's menus take them first on
/// macOS. Numpad 0, + and - arrive as the same characters.
#[derive(Debug, PartialEq)]
enum Accelerator {
    Settings,
    Reload { force: bool },
    Zoom(Option<f32>),
    FullScreen,
    Minimize,
    /// Cmd/Ctrl+W nothing took: it never closes the window.
    Swallow,
}

fn accelerator(e: &KeyEvent, mac: bool) -> Option<Accelerator> {
    if e.key == Key::Function(11) && !mac && !e.mods.cmd && !e.mods.alt && !e.mods.shift {
        return Some(Accelerator::FullScreen);
    }
    let Key::Command(c) = e.key else { return None };
    if e.mods.alt || (mac && e.mods.ctrl) {
        return None;
    }
    let shift = e.mods.shift;
    Some(match c {
        ',' if !shift => Accelerator::Settings,
        'r' => Accelerator::Reload { force: shift },
        '0' if !shift => Accelerator::Zoom(None),
        // CmdOrCtrl+=, CmdOrCtrl+Plus, and Cmd+Shift+= on macOS.
        '=' | '+' => Accelerator::Zoom(Some(ZOOM_STEP)),
        '-' if !shift => Accelerator::Zoom(Some(-ZOOM_STEP)),
        // Window › Minimize's role accelerator, which the auto-hidden menu bar still answers.
        'm' if !shift && !mac => Accelerator::Minimize,
        'w' => Accelerator::Swallow,
        _ => return None,
    })
}

pub fn developer_tools_key(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    if !developer_chord(e, cfg!(target_os = "macos")) {
        return false;
    }
    toggle_developer_tools(s, tx);
    true
}

fn developer_chord(e: &KeyEvent, mac: bool) -> bool {
    matches!(e.key, Key::Command('i' | 'I')) && if mac {
        e.mods.cmd && e.mods.alt && !e.mods.ctrl && !e.mods.shift
    } else {
        e.mods.ctrl && e.mods.shift && !e.mods.logo && !e.mods.alt
    }
}

/// The menu's accelerators, after every surface had the key (the preview panel takes its own
/// reload and zoom first).
pub fn on_key(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(accelerator) = accelerator(e, cfg!(target_os = "macos")) else { return false };
    match accelerator {
        Accelerator::Settings => open_settings(s),
        Accelerator::Reload { force } => reload(s, force),
        Accelerator::Zoom(step) => zoom(s, tx, step),
        Accelerator::FullScreen => tx.toggle_full_screen(),
        Accelerator::Minimize => tx.minimize(),
        Accelerator::Swallow => {}
    }
    true
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let ui = &mut s.ui.desktop;
    let now = data::now_ms();
    let mut changed = false;
    if !ui.prefs_loaded {
        ui.prefs_loaded = true;
        let prefs = prefs();
        let level = prefs.get::<f32>("zoomLevel").unwrap_or(0.0);
        ui.set_zoom_level(if level.is_finite() { level.clamp(ZOOM_LEVELS.0, ZOOM_LEVELS.1) } else { 0.0 });
        ui.restored = saved_position(&prefs);
        ui.frame_offset = prefs.get("windowFrameOffset");
        let maximized = prefs.get::<bool>("windowMaximized") == Some(true);
        ui.saved = prefs.get("windowSize").map(|size| Bounds { size, position: ui.restored, maximized });
        ui.exposure.load();
        #[cfg(unix)]
        ui.cli.load();
        changed = ui.zoom_level != 0.0;
        #[cfg(unix)]
        shell_path::warm(s.ui.panel.waker.clone());
    }
    #[cfg(unix)]
    if !s.ui.desktop.cli.login_path && shell_path::get().is_some() {
        s.ui.desktop.cli.load();
        changed = true;
    }
    changed |= exposure::poll(s);
    changed |= updates::poll(s, tx);
    changed |= activation::poll(s);
    let ui = &mut s.ui.desktop;
    // Electron's `nativeTheme.themeSource`: AppKit's chrome on macOS, the window frame elsewhere
    // once the window exists.
    if ui.appearance != Some(s.appearance) && !rune::is_headless() {
        let dark = match s.appearance {
            crate::Appearance::System => None,
            crate::Appearance::Light => Some(false),
            crate::Appearance::Dark => Some(true),
        };
        #[cfg(target_os = "macos")]
        let applied = {
            macos::set_appearance(dark);
            true
        };
        #[cfg(not(target_os = "macos"))]
        let applied = with_window(|w| w.set_color_scheme(match dark {
            None => rune::ColorScheme::System,
            Some(false) => rune::ColorScheme::Light,
            Some(true) => rune::ColorScheme::Dark,
        })).is_some();
        if applied {
            ui.appearance = Some(s.appearance);
        }
    }
    if let Some(origin) = ui.origin.filter(|o| *o != [0, 0])
        && let Some(restored) = ui.restored.take()
        && let Some(offset) = frame_offset(origin, restored)
        && ui.frame_offset != Some(offset)
    {
        ui.frame_offset = Some(offset);
        let _ = prefs().set("windowFrameOffset", &offset);
    }
    if !cfg!(target_os = "macos") && !rune::is_headless() {
        save_bounds(ui, now, tx);
    }
    changed
}

fn save_bounds(ui: &mut Ui, now: i64, tx: &mut Tx) {
    let Some([w, h]) = ui.window.get() else { return };
    // Until the restored window reports in, its offset is unknown: keep the saved position.
    let position = if ui.restored.is_some() { ui.saved.and_then(|b| b.position) } else { outer_position(ui.origin, ui.frame_offset) };
    let (maximized, fullscreen) = (is_maximized(), is_fullscreen());
    let bounds = persisted(Bounds { size: [w.round(), h.round()], position, maximized }, ui.saved, fullscreen);
    if ui.saved == Some(bounds) {
        ui.due = None;
        return;
    }
    match ui.due {
        Some((due, pending)) if pending == bounds => {
            if now >= due {
                ui.due = None;
                let mut prefs = prefs();
                let saved = prefs.set("windowSize", &bounds.size).is_ok()
                    && bounds.position.is_none_or(|p| prefs.set("windowPosition", &p).is_ok())
                    && prefs.set("windowMaximized", &bounds.maximized).is_ok();
                if saved {
                    ui.saved = Some(bounds);
                }
            } else {
                tx.wake_after(std::time::Duration::from_millis((due - now) as u64));
            }
        }
        _ => {
            ui.due = Some((now + SAVE_DEBOUNCE_MS, bounds));
            tx.wake_after(std::time::Duration::from_millis(SAVE_DEBOUNCE_MS as u64));
        }
    }
}

pub(crate) fn menu_key(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    !cfg!(target_os = "macos") && menu_bar::key(s, e, tx)
}

/// How many window points one app point takes: the zoom times the interface scale.
pub(crate) fn content_scale(s: &App) -> f32 {
    s.ui.desktop.zoom_factor() * crate::settings::fonts::interface_scale(&s.client_settings.values)
}

/// The window's content: the app at its zoom. Zoom draws the app
/// `k` times larger over a window `1/k` the size, as Chromium's zoom factor lays a page out.
pub fn frame(s: &App, cx: &mut Cx<App>, mut app: El, t: &crate::theme::T) -> El {
    let size = cx.layout_size(FRAME);
    s.ui.desktop.window.set(size);
    STATE.set((cx.is_full_screen(), cx.is_maximized()));
    caption::note(cx.chrome_insets());
    let k = content_scale(s);
    let menu_visible = !cfg!(target_os = "macos") && s.ui.desktop.menu_bar.visible;
    let menu_height = if menu_visible { menu_bar::HEIGHT } else { 0.0 };
    if let Some([w, h]) = size
        && (k - 1.0).abs() > 1e-3
    {
        app = app.absolute(0.0, 0.0).size(w / k, (h - menu_height).max(0.) / k).scale(k).origin(0.0, 0.0);
    }
    let mut overlays = Vec::new();
    if !cfg!(target_os = "macos") {
        if menu_visible {
            menu_bar::view(s, t, &mut overlays);
        }
        app = rune::col().w_full().h_full()
            .children(menu_visible.then(|| el().h(menu_height)))
            .child(el().key("app-menu-viewport").w_full().grow(1.).min_h(0.).child(app));
    }
    menu_bar::text_menu_view(s, t, &mut overlays);
    let scale = cx.env().scale;
    let content = el().key(CONTENT).w_full().h_full().child(app).children(developer_tools(s, t)).children(overlays);
    let frame = el().key(FRAME).w_full().h_full().child(content)
        .on_window_focus(|s: &mut App, focused, tx| {
            crate::notify::window_focus(s, focused);
            if !cfg!(target_os = "macos") {
                menu_bar::focus(s, focused, tx);
            }
        });
    if cfg!(target_os = "macos") {
        return frame;
    }
    // Electron's `zoom-changed`: Ctrl + wheel zooms the app off macOS (Chromium skips it there).
    let frame = frame.on_key_up(menu_bar::key_up).on_magnify(|s: &mut App, e, tx: &mut Tx| {
        if let Some(step) = wheel_zoom_step(&mut s.ui.desktop.wheel_zoom, e.delta) {
            zoom(s, tx, Some(step));
        }
        true
    });
    frame.on_screen_layout(move |s: &mut App, [x, y, _, _]| {
        s.ui.desktop.origin = Some([(x * scale).round() as i32, (y * scale).round() as i32]);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ctrl_wheel_notch_is_one_zoom_step() {
        let mut travel = 0.0;
        assert_eq!(wheel_zoom_step(&mut travel, -0.2), Some(ZOOM_STEP), "a notch up zooms in");
        assert_eq!(wheel_zoom_step(&mut travel, 0.2), Some(-ZOOM_STEP));
        assert_eq!(wheel_zoom_step(&mut travel, 0.05), None, "a trackpad's small deltas add up");
        assert_eq!(wheel_zoom_step(&mut travel, 0.05), None);
        assert_eq!(wheel_zoom_step(&mut travel, -0.1), None, "turning back starts over");
        assert_eq!(wheel_zoom_step(&mut travel, -0.1), Some(ZOOM_STEP));
        assert_eq!(travel, 0.0);
    }

    #[test]
    fn menu_accelerators_match_electrons() {
        use Accelerator as A;
        let key = |k: Key, shift: bool, alt: bool| {
            let mut e = KeyEvent::from(k);
            (e.mods.cmd, e.mods.shift, e.mods.alt) = (true, shift, alt);
            e
        };
        let c = |ch: char, shift: bool| key(Key::Command(ch), shift, false);
        for (e, mac, want) in [
            (c(',', false), false, Some(A::Settings)),
            (c(',', true), false, None),
            (c('r', false), false, Some(A::Reload { force: false })),
            (c('r', true), true, Some(A::Reload { force: true })),
            (c('0', false), false, Some(A::Zoom(None))),
            (c('0', true), false, None),
            (c('=', false), false, Some(A::Zoom(Some(ZOOM_STEP)))),
            (c('+', true), true, Some(A::Zoom(Some(ZOOM_STEP)))),
            (c('-', false), false, Some(A::Zoom(Some(-ZOOM_STEP)))),
            (c('-', true), false, None),
            (c('_', true), false, None),
            (c('m', false), false, Some(A::Minimize)),
            (c('m', false), true, None),
            (c('m', true), false, None),
            (c('w', false), false, Some(A::Swallow)),
            (c('i', true), false, None),
            (key(Key::Command('r'), false, true), false, None),
            (KeyEvent::from(Key::Function(11)), false, Some(A::FullScreen)),
            (KeyEvent::from(Key::Function(11)), true, None),
        ] {
            assert_eq!(accelerator(&e, mac), want, "FAILED: {:?} shift={} mac={mac}", e.key, e.mods.shift);
        }
        let mut linux = KeyEvent::from(Key::Command('i'));
        (linux.mods.cmd, linux.mods.ctrl, linux.mods.shift) = (true, true, true);
        assert!(developer_chord(&linux, false));
        assert!(!developer_chord(&linux, true));
        assert!(developer_chord(&key(Key::Command('i'), false, true), true));
        assert!(!developer_chord(&c('i', true), true));
    }

    #[test]
    fn reload_reconnects_the_environment_on_screen() {
        let mut s = App::new();
        s.ui.desktop.server = Some(("http://127.0.0.1:1".into(), "local".into()));
        let remote = crate::env::Saved { id: "a".into(), label: "A".into(), base: "https://a.example".into(), bearer: "remote".into() };
        s.ui.env.saved.push(remote);
        assert_eq!(reload_target(&s), Some(("http://127.0.0.1:1".into(), "local".into())));
        s.ui.env.active = "a".into();
        assert_eq!(reload_target(&s), Some(("https://a.example".into(), "remote".into())));
    }

    #[test]
    fn pointer_menus_map_window_points_into_the_zoomed_app() {
        let mut ui = Ui::default();
        ui.set_zoom_level(1.0);
        let (x, y) = from_window(1200.0, 240.0);
        assert!((x - 1000.0).abs() < 1e-3 && (y - 200.0).abs() < 1e-3);
        ui.set_zoom_level(0.0);
        assert_eq!(from_window(1200.0, 240.0), (1200.0, 240.0));
    }

    #[test]
    fn restored_size_keeps_the_minimum_and_ignores_garbage() {
        assert_eq!(restore_size(None), DEFAULT_SIZE);
        let displays = [((0, 0), (1920, 1080), 1.0), ((1920, 0), (2560, 1440), 2.0)];
        assert!(fits_a_display([100, 50], (1200.0, 800.0), &displays));
        assert!(fits_a_display([-1, 0], (1920.0, 1080.0), &displays), "FAILED: 1 px of slack, as Electron");
        assert!(fits_a_display([1920, 0], (1280.0, 720.0), &displays), "FAILED: points scale to the display's pixels");
        assert!(!fits_a_display([1920, 0], (1300.0, 720.0), &displays));
        assert!(!fits_a_display([5000, 200], (1200.0, 800.0), &displays), "FAILED: a display unplugged since");
        assert!(!fits_a_display([1800, 0], (400.0, 400.0), &displays), "FAILED: straddling two displays isn't inside one");
        assert_eq!(restore_size(Some([1200.0, 800.0])), (1200.0, 800.0));
        assert_eq!(restore_size(Some([300.0, 20000.0])), (MIN_SIZE.0, MAX_SIZE));
        assert_eq!(restore_size(Some([f32::NAN, 800.0])), DEFAULT_SIZE);
    }

    #[test]
    fn a_maximized_or_full_screen_window_keeps_the_bounds_it_restores_to() {
        let normal = Bounds { size: [1100.0, 780.0], position: Some([100, 50]), maximized: false };
        let filled = Bounds { size: [1920.0, 1050.0], position: Some([0, 30]), maximized: true };
        assert_eq!(persisted(filled, Some(normal), false), Bounds { maximized: true, ..normal });
        assert_eq!(persisted(Bounds { maximized: false, ..filled }, Some(normal), true), normal, "full screen leaves the flag as it was");
        assert_eq!(persisted(Bounds { maximized: true, ..filled }, Some(Bounds { maximized: true, ..normal }), true), Bounds { maximized: true, ..normal });
        assert_eq!(persisted(filled, None, false), filled, "nothing saved yet: the maximized size stands in");
        let moved = Bounds { size: [1200.0, 800.0], position: Some([300, 200]), maximized: false };
        assert_eq!(persisted(moved, Some(Bounds { maximized: true, ..normal }), false), moved, "unmaximized: the window's own bounds");
    }

    #[test]
    fn restored_position_learns_the_window_frame_once() {
        // Restored at (100, 50); the title bar puts the content 30 px lower.
        let offset = frame_offset([100, 80], [100, 50]);
        assert_eq!(offset, Some([0, 30]));
        assert_eq!(outer_position(Some([400, 230]), offset), Some([400, 200]), "saves where it restores to");
        assert_eq!(frame_offset([900, 600], [100, 50]), None, "the window manager put it elsewhere");
        assert_eq!(frame_offset([90, 80], [100, 50]), None);
        assert_eq!(outer_position(Some([0, 0]), offset), None, "Wayland hides the position");
        assert_eq!(outer_position(Some([400, 230]), None), Some([400, 230]));
    }
}
