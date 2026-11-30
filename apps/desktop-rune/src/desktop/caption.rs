//! The window caption off macOS when Rune drops the system frame (`rune::custom_caption`):
//! Electron 44's `titleBarOverlay` buttons over the top bar's ends, and the resize band the
//! frameless window no longer has. Windows draws `WinCaptionButton`'s buttons; Linux draws
//! `FreedesktopNavButtonProvider`'s, in the desktop's style (Adwaita, or Breeze under a Breeze
//! GTK theme), on the sides and in the order of its button layout, and takes its titlebar
//! click actions.

use std::sync::OnceLock;

use rune::{Color, Cursor, El, Icon, ResizeEdge, Tx, el, icon, row};

use crate::App;
use crate::theme::T;

/// Electron's `TITLEBAR_HEIGHT`.
pub const HEIGHT: f32 = 40.0;
/// `FramelessView`'s `kResizeInsideBoundsSize` and `kResizeAreaCornerSize`: the resize band
/// inside the window, and how far each corner reaches along its edges. Windows keeps only the
/// top one: Rune leaves its sides and bottom to the system frame's borders outside the window.
const EDGE: f32 = 5.0;
const CORNER: f32 = 16.0;
/// `.electron-windows`' `--desktop-window-right-resize-inset`: the page stops short of the right
/// edge on Windows so the resize band there doesn't cover scroll bars.
pub const RIGHT_INSET: f32 = if cfg!(windows) { 6.0 } else { 0.0 };
/// `TITLEBAR_DARK_SYMBOL_COLOR` and `TITLEBAR_LIGHT_SYMBOL_COLOR`.
const SYMBOL: [&str; 2] = ["#f8fafc", "#1f2937"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code, reason = "each platform builds only its own styles")]
enum Style {
    Windows10,
    Windows11,
    Adwaita,
    Breeze,
}

struct Look {
    style: Style,
    /// The buttons at the left end and at the right end, each left to right.
    leading: Vec<Button>,
    trailing: Vec<Button>,
}

/// One button's box and the spacing around it: `ButtonStyle` on Linux, `WinCaptionButton` on
/// Windows (45 DIP buttons a 1 DIP gap apart).
struct Metrics {
    width: f32,
    margin: f32,
    gap: f32,
    end: f32,
}

impl Style {
    fn metrics(self) -> Metrics {
        match self {
            Style::Windows10 | Style::Windows11 => Metrics { width: 45.0, margin: 0.0, gap: 1.0, end: 0.0 },
            Style::Adwaita => Metrics { width: 24.0, margin: 5.0, gap: 3.0, end: 5.0 },
            Style::Breeze => Metrics { width: 18.0, margin: 2.0, gap: 0.0, end: 6.0 },
        }
    }
}

/// One end's overlay width: `FrameViewLayoutLinux` lays each end's buttons out from its end
/// spacing inward, each inside its margins, `gap` apart.
fn overlay_width(style: Style, buttons: usize) -> f32 {
    let m = style.metrics();
    if buttons == 0 { return 0.0 }
    m.end + buttons as f32 * (m.width + 2.0 * m.margin) + (buttons - 1) as f32 * m.gap
}

static LOOK: OnceLock<Look> = OnceLock::new();

fn look() -> &'static Look {
    LOOK.get_or_init(detect)
}

/// Reads the platform's caption look off the first frame's path; the view waits for it only if
/// it hasn't finished.
pub(super) fn prepare() {
    if cfg!(any(windows, target_os = "linux")) {
        std::thread::spawn(look);
    }
}

#[cfg(windows)]
fn detect() -> Look {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    // SAFETY: OSVERSIONINFOW is plain data; all zeroes is a valid value.
    let mut v: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    v.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
    // SAFETY: fills the struct whose size it carries.
    let win11 = unsafe { RtlGetVersion(&mut v) } == 0 && v.dwBuildNumber >= 22000;
    Look { style: if win11 { Style::Windows11 } else { Style::Windows10 }, leading: vec![], trailing: vec![Button::Minimize, Button::Maximize, Button::Close] }
}

#[cfg(not(windows))]
fn detect() -> Look {
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_ascii_lowercase().contains("kde"));
    let ini = gtk_settings_ini();
    let ini = |key: &str| ini.as_deref().and_then(|s| ini_value(s, key));
    let gsettings = |schema: &str, key: &str| {
        let out = std::process::Command::new("gsettings").args(["get", schema, key]).output().ok()?;
        out.status.success().then(|| gsettings_string(&String::from_utf8_lossy(&out.stdout)))
    };
    // GTK reads these from XSettings, which GNOME fills from gsettings and KDE from the same
    // settings.ini it writes for GTK apps.
    let pick = |key: &str, schema: &str, gkey: &str| if kde { ini(key).or_else(|| gsettings(schema, gkey)) } else { gsettings(schema, gkey).or_else(|| ini(key)) };
    let theme = std::env::var("GTK_THEME").ok().map(|t| t.split(':').next().unwrap_or_default().to_owned())
        .or_else(|| pick("gtk-theme-name", "org.gnome.desktop.interface", "gtk-theme"))
        .unwrap_or_default();
    let layout = pick("gtk-decoration-layout", "org.gnome.desktop.wm.preferences", "button-layout");
    // Chromium reads GNOME's titlebar actions, or GTK's own settings without them; KWin keeps
    // Plasma's in kwinrc.
    let actions = if kde {
        let kwinrc = config_file("kwinrc").unwrap_or_default();
        kwin_actions(|section, key| ini_section_value(&kwinrc, section, key))
    } else {
        let wm = "org.gnome.desktop.wm.preferences";
        let action = |click: &str| gsettings(wm, &format!("action-{click}-click-titlebar")).or_else(|| ini(&format!("gtk-titlebar-{click}-click")));
        gnome_actions(action)
    };
    rune::set_frame_actions(actions);
    let (leading, trailing) = parse_layout(layout.as_deref().unwrap_or(DEFAULT_LAYOUT));
    Look { style: style_for_theme(&theme), leading, trailing }
}

/// `SettingsProviderGSettings`: GNOME's `action-*-click-titlebar` (or GTK's
/// `gtk-titlebar-*-click`), each falling back to Chromium's default.
#[cfg(not(windows))]
fn gnome_actions(value: impl Fn(&str) -> Option<String>) -> rune::FrameActions {
    use rune::FrameAction as A;
    let action = |click: &str, default: A| match value(click).as_deref() {
        Some("none") => A::None,
        Some("lower") => A::Lower,
        Some("minimize") => A::Minimize,
        Some("toggle-maximize") => A::ToggleMaximize,
        Some("menu") => A::Menu,
        _ => default,
    };
    let d = rune::FrameActions::DEFAULT;
    rune::FrameActions { double_click: action("double", d.double_click), middle_click: action("middle", d.middle_click), right_click: action("right", d.right_click) }
}

/// KWin's titlebar double-click command and its active titlebar's middle and right buttons,
/// where they name something Chromium can do.
#[cfg(not(windows))]
fn kwin_actions(value: impl Fn(&str, &str) -> Option<String>) -> rune::FrameActions {
    use rune::FrameAction as A;
    let action = |section: &str, key: &str, default: A| match value(section, key).as_deref() {
        Some("Nothing") => A::None,
        Some("Lower") => A::Lower,
        Some("Minimize") => A::Minimize,
        Some("Maximize") => A::ToggleMaximize,
        Some("Operations menu") => A::Menu,
        _ => default,
    };
    let d = rune::FrameActions::DEFAULT;
    rune::FrameActions {
        double_click: action("Windows", "TitlebarDoubleClickCommand", d.double_click),
        middle_click: action("MouseBindings", "CommandActiveTitlebar2", d.middle_click),
        right_click: action("MouseBindings", "CommandActiveTitlebar3", d.right_click),
    }
}

/// GTK's default `gtk-decoration-layout`, and Chromium's button order without one.
#[cfg(not(windows))]
const DEFAULT_LAYOUT: &str = "menu:minimize,maximize,close";

#[cfg(not(windows))]
fn gtk_settings_ini() -> Option<String> {
    config_file("gtk-3.0/settings.ini")
}

#[cfg(not(windows))]
fn config_file(path: &str) -> Option<String> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    std::fs::read_to_string(config.join(path)).ok()
}

/// `key`'s value in the `[section]` of an ini file.
#[cfg(not(windows))]
fn ini_section_value(ini: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    ini.lines().find_map(|line| {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == section;
            return None;
        }
        let (k, v) = line.split_once('=').filter(|_| inside)?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

#[cfg(not(windows))]
fn ini_value(ini: &str, key: &str) -> Option<String> {
    ini.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
    })
}

/// A `gsettings get` string: `'appmenu:close'` in single quotes.
#[cfg(not(windows))]
fn gsettings_string(out: &str) -> String {
    out.trim().trim_matches('\'').to_owned()
}

/// `DetectButtonStyle`: Breeze themes get Breeze's buttons, everything else Adwaita's.
#[cfg(not(windows))]
fn style_for_theme(theme: &str) -> Style {
    if theme.to_ascii_lowercase().starts_with("breeze") { Style::Breeze } else { Style::Adwaita }
}

/// The leading and trailing buttons of a `gtk-decoration-layout` (`leading:trailing`,
/// comma-separated), as Chromium's `ParseButtonLayout` reads it: without a colon every button
/// leads.
#[cfg(not(windows))]
fn parse_layout(layout: &str) -> (Vec<Button>, Vec<Button>) {
    let names = |side: &str| -> Vec<Button> {
        side.split(',')
            .filter_map(|name| match name.trim() {
                "minimize" => Some(Button::Minimize),
                "maximize" => Some(Button::Maximize),
                "close" => Some(Button::Close),
                _ => None,
            })
            .collect()
    };
    let (leading, trailing) = layout.split_once(':').unwrap_or((layout, ""));
    (names(leading), names(&trailing.replace(':', ",")))
}

/// Whether the app draws the caption now: Rune dropped the system frame and the window isn't
/// full screen (Electron hides the overlay there too).
pub fn active() -> bool {
    rune::custom_caption() && !super::is_fullscreen()
}

/// A top bar's right padding in app points: its own `pad`, or, when its right end
/// meets the overlay, `--workspace-native-controls-inset` (the overlay plus 0.75rem).
pub fn bar_pr(s: &App, pad: f32, meets_overlay: bool) -> f32 {
    if !meets_overlay || !active() { return pad }
    let look = look();
    overlay_width(look.style, look.trailing.len()) / super::content_scale(s) + 12.0
}

/// A top bar's left padding in app points: its own `pad`, or, when the collapsed sidebar leaves
/// its left end at the window's, past the traffic lights (or leading buttons) and the floating
/// sidebar toggle (`--workspace-titlebar-content-left`).
pub fn bar_pl(s: &App, pad: f32) -> f32 {
    if !s.ui.shell.sidebar.collapsed {
        return pad;
    }
    let lights = cfg!(target_os = "macos") && !super::is_fullscreen();
    let toggle = crate::shell::sidebar::chrome::brand_left(if lights { 1.0 } else { 0.0 }, leading_inset(s));
    (pad + leading_inset(s)).max(toggle + crate::theme::layout::TITLEBAR_CONTROL + 12.0)
}

/// The leading buttons' width in app points (`titlebar-area-x`), 0 when none lead.
pub fn leading_inset(s: &App) -> f32 {
    if !active() { return 0.0 }
    let look = look();
    overlay_width(look.style, look.leading.len()) / super::content_scale(s)
}

/// The resize band of a `w` by `h` window as `[x, y, width, height]`, corners first so they win
/// where they meet an edge: each corner reaches `CORNER` along both its edges. `top_only`: the
/// top edge and the corners' stretches along it, where the system resizes the other sides.
fn edges(w: f32, h: f32, top_only: bool) -> Vec<(ResizeEdge, [f32; 4])> {
    use ResizeEdge as E;
    let r = EDGE.max(RIGHT_INSET);
    let (long_x, long_y) = ((w - 2.0 * CORNER).max(0.0), (h - 2.0 * CORNER).max(0.0));
    if top_only {
        return vec![(E::NorthWest, [0.0, 0.0, CORNER, EDGE]), (E::NorthEast, [w - CORNER, 0.0, CORNER, EDGE]), (E::North, [CORNER, 0.0, long_x, EDGE])];
    }
    vec![
        (E::NorthWest, [0.0, 0.0, CORNER, EDGE]),
        (E::NorthWest, [0.0, 0.0, EDGE, CORNER]),
        (E::NorthEast, [w - CORNER, 0.0, CORNER, EDGE]),
        (E::NorthEast, [w - r, 0.0, r, CORNER]),
        (E::SouthWest, [0.0, h - EDGE, CORNER, EDGE]),
        (E::SouthWest, [0.0, h - CORNER, EDGE, CORNER]),
        (E::SouthEast, [w - CORNER, h - EDGE, CORNER, EDGE]),
        (E::SouthEast, [w - r, h - CORNER, r, CORNER]),
        (E::North, [CORNER, 0.0, long_x, EDGE]),
        (E::South, [CORNER, h - EDGE, long_x, EDGE]),
        (E::West, [0.0, CORNER, EDGE, long_y]),
        (E::East, [w - r, CORNER, r, long_y]),
    ]
}

/// Electron's frameless Linux window under a compositor (`ElectronFrameViewLayoutLinux`):
/// Chromium's restored frame insets, the union of the active shadow's extents and the 10 DIP
/// resize band around the content, which alone takes the pointer.
pub const CLIENT_FRAME: rune::ClientFrame = rune::ClientFrame { insets: [16.0, 10.0, 16.0, 32.0], input: 10.0 };
/// `GetCornerRadiusMetric(kHigh)`, on all four corners while there is a margin.
const FRAME_RADIUS: f32 = 8.0;
/// `MakeMdShadowValues` at elevation 16 (active) and 2 (inactive) as (y, CSS blur, alpha): the
/// key shadow below, then the ambient one around. The blur is twice Skia's
/// `RadiusToSigma(blur / 2)`.
const FRAME_SHADOWS: [[(f32, f32, f32); 2]; 2] = [
    [(16.0, 19.48, 0x3d as f32 / 255.0), (0.0, 10.24, 0x1f as f32 / 255.0)],
    [(2.0, 3.31, 0x3d as f32 / 255.0), (0.0, 2.15, 0x1f as f32 / 255.0)],
];

/// The window's content in a client frame `margin` of a `size` window, as
/// `PaintRestoredFrameBorderLinux` draws it: rounded, over its shadow, ringed by one black
/// device pixel at alpha 0x26, with the margin's band resizing. No margin, no frame.
pub(super) fn client_frame(content: El, t: &T, focused: bool, size: Option<[f32; 2]>, scale: f32) -> (El, Vec<El>) {
    let margin = rune::client_frame_margin();
    let Some([w, h]) = size.filter(|_| margin != [0.0; 4]) else { return (content.w_full().h_full(), Vec::new()) };
    let [l, top, r, b] = margin;
    let (iw, ih) = ((w - l - r).max(0.0), (h - top - b).max(0.0));
    // Keyed by focus so the elevation swaps at once, as Chromium repaints it, rather than
    // springing between the two.
    let key = if focused { "window-shadow-active" } else { "window-shadow-inactive" };
    let shadow = FRAME_SHADOWS[usize::from(!focused)].iter().fold(
        el().key(key).transition(rune::Transition::none()).absolute(l, top).size(iw, ih).radius(FRAME_RADIUS).outline(1.0 / scale, 0.0, Color::BLACK.alpha(0x26 as f32 / 255.0)),
        |e, &(y, blur, a)| e.box_shadow(rune::Shadow { y, blur, color: Color::BLACK.alpha(a), ..Default::default() }),
    );
    let content = content.absolute(l, top).size(iw, ih).fill(t.c.background).clip_rounded(FRAME_RADIUS);
    let mut around = vec![shadow];
    around.extend(frame_band(w, h, margin).into_iter().map(|(edge, [x, y, ew, eh])| el().absolute(x, y).size(ew, eh).cursor(cursor(edge)).window_resize(edge)));
    (content, around)
}

/// What a point in a `w` by `h` window resizes, given the client frame `margin`: Chromium's
/// `FrameView::GetHTComponentForFrame` with `kResizeAreaCornerSize` corners.
fn frame_edge(x: f32, y: f32, w: f32, h: f32, [l, t, r, b]: [f32; 4]) -> Option<ResizeEdge> {
    use ResizeEdge as E;
    let (top, bottom, left, right) = (y < t, y >= h - b, x < l, x >= w - r);
    if !(top || bottom || left || right) { return None }
    let (top, left, right) = (top || y < CORNER, left || x < CORNER, right || x >= w - CORNER);
    Some(match (top, bottom, left, right) {
        (true, _, true, _) => E::NorthWest,
        (true, _, _, true) => E::NorthEast,
        (true, ..) => E::North,
        (_, true, true, _) => E::SouthWest,
        (_, true, _, true) => E::SouthEast,
        (_, true, ..) => E::South,
        (.., true, _) => E::West,
        _ => E::East,
    })
}

/// The part of the margin that takes the pointer, `CLIENT_FRAME.input` around the content, cut
/// into cells that each resize one way.
fn frame_band(w: f32, h: f32, margin: [f32; 4]) -> Vec<(ResizeEdge, [f32; 4])> {
    let [l, t, r, b] = margin;
    let input = CLIENT_FRAME.input;
    let ([x0, x1], [y0, y1]) = ([(l - input).max(0.0), (w - r + input).min(w)], [(t - input).max(0.0), (h - b + input).min(h)]);
    let cuts = |mut v: Vec<f32>, lo: f32, hi: f32| {
        v.iter_mut().for_each(|c| *c = c.clamp(lo, hi));
        v.sort_by(f32::total_cmp);
        v.dedup();
        v
    };
    let xs = cuts(vec![x0, CORNER, l, w - r, w - CORNER, x1], x0, x1);
    let ys = cuts(vec![y0, CORNER, t, h - b, y1], y0, y1);
    let mut cells = Vec::new();
    for x in xs.windows(2) {
        for y in ys.windows(2) {
            let rect = [x[0], y[0], x[1] - x[0], y[1] - y[0]];
            if let Some(edge) = frame_edge((x[0] + x[1]) / 2.0, (y[0] + y[1]) / 2.0, w, h, margin) {
                cells.push((edge, rect));
            }
        }
    }
    cells
}

fn cursor(edge: ResizeEdge) -> Cursor {
    use ResizeEdge as E;
    match edge {
        E::North | E::South => Cursor::ResizeRow,
        E::East | E::West => Cursor::ResizeColumn,
        E::NorthWest | E::SouthEast => Cursor::ResizeNwse,
        E::NorthEast | E::SouthWest => Cursor::ResizeNesw,
    }
}

/// `Windows10IconPainter`: 10 DIP glyphs in 1 DIP strokes.
static WIN_MINIMIZE: Icon = Icon { name: "caption-win-minimize", view: 10.0, body: "<path d=\"M0 5.5h10\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>" };
static WIN_MAXIMIZE: Icon = Icon { name: "caption-win-maximize", view: 10.0, body: "<rect x=\".5\" y=\".5\" width=\"9\" height=\"9\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>" };
static WIN_RESTORE: Icon = Icon {
    name: "caption-win-restore",
    view: 10.0,
    body: "<rect x=\".5\" y=\"2.5\" width=\"7\" height=\"7\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/><path d=\"M2.5 2.5V.5h7v7h-2\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>",
};
static WIN_CLOSE: Icon = Icon { name: "caption-win-close", view: 10.0, body: "<path d=\"M0 0l10 10M10 0 0 10\" stroke=\"currentColor\" stroke-width=\"1.05\" fill=\"none\"/>" };
/// `Windows11IconPainter`: the boxes get `floor(1.5 px)` corners (1 DIP at 100% and 125%), the
/// restore's back box twice that at its top right.
static WIN11_MAXIMIZE: Icon = Icon { name: "caption-win11-maximize", view: 10.0, body: "<rect x=\".5\" y=\".5\" width=\"9\" height=\"9\" rx=\"1\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>" };
static WIN11_RESTORE: Icon = Icon {
    name: "caption-win11-restore",
    view: 10.0,
    body: "<rect x=\".5\" y=\"2.5\" width=\"7\" height=\"7\" rx=\"1\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/><path d=\"M2.5 1.5A1 1 0 0 1 3.5 .5h4a2 2 0 0 1 2 2v4A1 1 0 0 1 9 7.37\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>",
};
/// Adwaita's `window-*-symbolic` icons.
static ADW_MINIMIZE: Icon = Icon { name: "caption-adw-minimize", view: 16.0, body: "<path d=\"m4 10.0078h8v1.98828h-8z\" fill=\"currentColor\"/>" };
static ADW_MAXIMIZE: Icon = Icon { name: "caption-adw-maximize", view: 16.0, body: "<path d=\"M3.988281 3.992188v8.011718H12V3.992188zm2 2H10v4.011718H5.988281z\" fill=\"currentColor\"/>" };
static ADW_RESTORE: Icon = Icon { name: "caption-adw-restore", view: 16.0, body: "<path d=\"M4.988281 4.992188v6.011718H11V4.992188zm2 2H9v2.011718H6.988281z\" fill=\"currentColor\"/>" };
static ADW_CLOSE: Icon = Icon {
    name: "caption-adw-close",
    view: 16.0,
    body: "<path d=\"M4 4h1.03125c.253906.011719.511719.128906.6875.3125L8 6.59375l2.3125-2.28125c.265625-.230469.445312-.304688.6875-.3125h1v1c0 .285156-.035156.550781-.25.75L9.46875 8.03125l2.25 2.25c.1875.1875.28125.453125.28125.71875v1h-1c-.265625 0-.53125-.09375-.71875-.28125L8 9.4375l-2.28125 2.28125C5.53125 11.90625 5.265625 12 5 12H4v-1c0-.265625.09375-.53125.28125-.71875l2.28125-2.25L4.28125 5.75C4.070312 5.554688 3.976562 5.28125 4 5z\" fill=\"currentColor\"/>",
};
/// Breeze's `window-*-symbolic` icons.
static BREEZE_MINIMIZE: Icon = Icon { name: "caption-breeze-minimize", view: 16.0, body: "<path d=\"M8 11.707l-6-6L2.707 5 8 10.293 13.293 5l.707.707-6 6z\" fill=\"currentColor\"/>" };
static BREEZE_MAXIMIZE: Icon = Icon { name: "caption-breeze-maximize", view: 16.0, body: "<path d=\"M8 4.293l-6 6 .707.707L8 5.707 13.293 11l.707-.707-6-6z\" fill=\"currentColor\"/>" };
static BREEZE_RESTORE: Icon = Icon { name: "caption-breeze-restore", view: 16.0, body: "<path d=\"M8 2.293l-.354.353L2.293 8 8 13.707 13.707 8zm0 1.414L12.293 8 8 12.293 3.707 8z\" fill=\"currentColor\"/>" };
static BREEZE_CLOSE: Icon = Icon {
    name: "caption-breeze-close",
    view: 16.0,
    body: "<path d=\"M4 3.152 3.152 4l4 4-4 4 .848.848 4-4 4 4 .848-.848-4-4 4-4L12 3.152l-4 4z\" fill=\"currentColor\"/>",
};

fn glyph(style: Style, button: Button, maximized: bool) -> &'static Icon {
    use Button as B;
    match (style, button, maximized) {
        (Style::Windows10 | Style::Windows11, B::Minimize, _) => &WIN_MINIMIZE,
        (Style::Windows10, B::Maximize, false) => &WIN_MAXIMIZE,
        (Style::Windows10, B::Maximize, true) => &WIN_RESTORE,
        (Style::Windows11, B::Maximize, false) => &WIN11_MAXIMIZE,
        (Style::Windows11, B::Maximize, true) => &WIN11_RESTORE,
        (Style::Windows10 | Style::Windows11, B::Close, _) => &WIN_CLOSE,
        (Style::Adwaita, B::Minimize, _) => &ADW_MINIMIZE,
        (Style::Adwaita, B::Maximize, false) => &ADW_MAXIMIZE,
        (Style::Adwaita, B::Maximize, true) => &ADW_RESTORE,
        (Style::Adwaita, B::Close, _) => &ADW_CLOSE,
        (Style::Breeze, B::Minimize, _) => &BREEZE_MINIMIZE,
        (Style::Breeze, B::Maximize, false) => &BREEZE_MAXIMIZE,
        (Style::Breeze, B::Maximize, true) => &BREEZE_RESTORE,
        (Style::Breeze, B::Close, _) => &BREEZE_CLOSE,
    }
}

/// The overlay alpha that, over a hover overlay at `hover`, leaves the pair at `total`: Rune
/// lays a press over the hover, where Chromium swaps one for the other.
fn press_over(hover: f32, total: f32) -> f32 {
    1.0 - (1.0 - total) / (1.0 - hover)
}

/// Pushes, unless maximized, the resize band of a window `size` big, and the caption buttons over
/// it, which win where they meet as they do in Electron.
pub(super) fn view(s: &App, t: &T, size: Option<[f32; 2]>, overlays: &mut Vec<El>) {
    let Some([w, h]) = size.filter(|_| active()) else { return };
    let look = look();
    let maximized = super::with_window(rune::WindowHandle::is_maximized).unwrap_or(false);
    let windows = matches!(look.style, Style::Windows10 | Style::Windows11);
    // A client frame resizes from its margin instead (`client_frame`).
    if !maximized && rune::client_frame_margin() == [0.0; 4] {
        for (edge, [x, y, ew, eh]) in edges(w, h, windows) {
            overlays.push(el().absolute(x, y).size(ew, eh).cursor(cursor(edge)).window_resize(edge));
        }
    }
    let hex = |h: &str| rune::color::hex(h).unwrap_or(t.c.foreground);
    let symbol = hex(SYMBOL[usize::from(!t.dark)]);
    let m = look.style.metrics();
    // Restored, Windows keeps a 1 DIP strip above the buttons for resizing (`WindowTopY`).
    let top = if windows && !maximized { 1.0 } else { 0.0 };
    for (key, buttons, leading) in [("caption-buttons-leading", &look.leading, true), ("caption-buttons", &look.trailing, false)] {
        if buttons.is_empty() { continue }
        let bar = row().key(key).role("group").label("Window controls").h(HEIGHT - top).gap(m.gap);
        let bar = if leading { bar.pin(Some(0.0), Some(top), None, None).pl(m.end) } else { bar.pin(None, Some(top), Some(0.0), None).pr(m.end) };
        overlays.push(bar.children(buttons.iter().enumerate().map(|(i, &button)| caption_button(s, t, look.style, symbol, button, maximized, i == 0))));
    }
}

/// One button in its margins. A `first` button's cell starts the row; the others take the gap
/// before them, as `WinCaptionButton`'s bounds do.
fn caption_button(s: &App, t: &T, style: Style, symbol: Color, button: Button, maximized: bool, first: bool) -> El {
    let m = style.metrics();
    let label = match button {
        Button::Minimize => "Minimize",
        Button::Maximize if maximized => "Restore",
        Button::Maximize => "Maximize",
        Button::Close => "Close",
    };
    let glyph = glyph(style, button, maximized);
    let face = match style {
        Style::Windows10 | Style::Windows11 => win_button(t, symbol, button, glyph).hit_outset(if first { 0.0 } else { m.gap }, 0.0, 0.0, 0.0),
        Style::Adwaita | Style::Breeze => linux_button(s, t, style, symbol, button, glyph),
    };
    let face = match button {
        Button::Minimize => face.on_press_tx(|_: &mut App, tx: &mut Tx| tx.minimize()),
        Button::Maximize => face.window_maximize().on_press(|_: &mut App| {
            let _ = super::with_window(|w| w.set_maximized(!w.is_maximized()));
        }),
        Button::Close => face.on_press_tx(|_: &mut App, tx: &mut Tx| tx.close_window()),
    };
    el().px(m.margin).h_full().center_y().child(face.role("button").label(label))
}

/// `WinCaptionButton`: hover and press wash the whole button in the frame's contrast colour
/// (0x1A and 0x33, raised by 1.3 since the overlay's colour isn't fully transparent); close goes
/// `#E81123`, its glyph white.
fn win_button(t: &T, symbol: Color, button: Button, glyph: &'static Icon) -> El {
    const HOVER: f32 = 0x22 as f32 / 255.0;
    const PRESS: f32 = 0x42 as f32 / 255.0;
    const CLOSE_PRESS: f32 = 0x98 as f32 / 255.0;
    let b = el().w(45.0).h_full().center().hover_group();
    if button == Button::Close {
        let red = rune::color::hex("#e81123").unwrap_or(Color::WHITE);
        // Over the opaque red hover, the bar's colour at the press alpha's complement leaves
        // the red at the press alpha.
        return b.hover(red).press(t.c.background.alpha(1.0 - CLOSE_PRESS)).child(icon(glyph, 10.0).color(symbol).group_color(Color::WHITE));
    }
    let wash = if t.dark { Color::WHITE } else { Color::BLACK };
    b.hover(wash.alpha(HOVER)).press(wash.alpha(press_over(HOVER, PRESS))).child(icon(glyph, 10.0).color(symbol))
}

/// `FreedesktopButtonImageSource`: a pill behind a 16 px glyph in the full-height button.
/// Adwaita's pill is always there, at 10%, 15% hovered and 30% pressed; Breeze's shows only
/// hovered, opaque (half pressed) with the glyph in the overlay's colour, and red for close.
/// An inactive window's glyphs fade to 38%. The pill hovers and presses anywhere in the
/// button's column, as the full-height button image does.
fn linux_button(s: &App, t: &T, style: Style, symbol: Color, button: Button, glyph: &'static Icon) -> El {
    let ink = if s.ui.notify.background { symbol.alpha(symbol.a * 0.38) } else { symbol };
    let d = style.metrics().width;
    let above = ((HEIGHT - d) / 2.0).max(0.0);
    let pill = el().size(d, d).radius(d / 2.0).center().hover_group().hit_outset(0.0, above, 0.0, above);
    let pill = match style {
        Style::Breeze => {
            // The overlay colour, made opaque: `#01000000` is all but black.
            let inverse = Color::BLACK;
            let (hovered, pressed) = match button {
                Button::Close => (rune::color::hex("#ff98a2").unwrap_or(symbol), rune::color::hex("#6d2229").unwrap_or(symbol)),
                _ => (symbol, t.c.background.alpha(0.5)),
            };
            pill.hover(hovered).press(pressed).child(icon(glyph, 16.0).color(ink).group_color(inverse))
        }
        _ => pill
            .fill(symbol.alpha(0.10))
            .hover(symbol.alpha(press_over(0.10, 0.15)))
            .press(symbol.alpha(press_over(0.15, 0.30)))
            .child(icon(glyph, 16.0).color(ink)),
    };
    pill
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resize_band_rings_the_window_with_electrons_corners() {
        let (w, h) = (800.0, 600.0);
        let all = edges(w, h, false);
        let at = |x: f32, y: f32| all.iter().find(|(_, [ex, ey, ew, eh])| x >= *ex && x < ex + ew && y >= *ey && y < ey + eh).map(|(e, _)| *e);
        use ResizeEdge as E;
        assert_eq!(at(0.0, 0.0), Some(E::NorthWest));
        assert_eq!(at(CORNER - 1.0, 0.0), Some(E::NorthWest), "a corner reaches along the top");
        assert_eq!(at(0.0, CORNER - 1.0), Some(E::NorthWest), "and down the side");
        assert_eq!(at(CORNER - 1.0, CORNER - 1.0), None, "but only within the band");
        assert_eq!(at(w - 1.0, 0.0), Some(E::NorthEast));
        assert_eq!(at(0.0, h - 1.0), Some(E::SouthWest));
        assert_eq!(at(w - 1.0, h - 1.0), Some(E::SouthEast));
        assert_eq!(at(w / 2.0, 0.0), Some(E::North));
        assert_eq!(at(w / 2.0, EDGE - 1.0), Some(E::North));
        assert_eq!(at(w / 2.0, EDGE), None);
        assert_eq!(at(w / 2.0, h - 1.0), Some(E::South));
        assert_eq!(at(0.0, h / 2.0), Some(E::West));
        assert_eq!(at(w - 1.0, h / 2.0), Some(E::East));
        assert_eq!(at(w - RIGHT_INSET.max(EDGE), h / 2.0), Some(E::East), "the east edge covers the page's right inset");
        assert_eq!(at(w / 2.0, h / 2.0), None, "the middle stays the app's");
        let cursors: Vec<_> = all.iter().map(|(e, _)| cursor(*e)).collect();
        assert_eq!(cursors[..8].iter().filter(|c| **c == Cursor::ResizeNwse).count(), 4, "corners turn the pointer diagonal");
        assert_eq!(&cursors[8..], [Cursor::ResizeRow, Cursor::ResizeRow, Cursor::ResizeColumn, Cursor::ResizeColumn]);
        let top = edges(w, h, true);
        let at = |x: f32, y: f32| top.iter().find(|(_, [ex, ey, ew, eh])| x >= *ex && x < ex + ew && y >= *ey && y < ey + eh).map(|(e, _)| *e);
        assert_eq!([at(0.0, 0.0), at(w / 2.0, EDGE - 1.0), at(w - 1.0, 0.0)], [Some(E::NorthWest), Some(E::North), Some(E::NorthEast)], "Windows keeps the top band");
        assert_eq!([at(0.0, CORNER - 1.0), at(w - 1.0, h / 2.0), at(w / 2.0, h - 1.0)], [None, None, None], "and leaves the rest to the borders outside");
    }

    #[test]
    fn the_client_frame_resizes_from_the_band_around_the_content_as_chromium_maps_it() {
        use ResizeEdge as E;
        let (w, h, m) = (1000.0, 800.0, CLIENT_FRAME.insets);
        let edge = |x, y| frame_edge(x, y, w, h, m);
        assert_eq!(edge(500.0, 400.0), None, "the content is the app's");
        assert_eq!([edge(10.0, 400.0), edge(990.0, 400.0), edge(500.0, 5.0), edge(500.0, 790.0)], [Some(E::West), Some(E::East), Some(E::North), Some(E::South)]);
        assert_eq!([edge(10.0, 12.0), edge(990.0, 12.0)], [Some(E::NorthWest), Some(E::NorthEast)], "the side margins' top 16 DIP are corners");
        assert_eq!(edge(20.0, 5.0), Some(E::North), "the top margin's corners end with the side margins");
        assert_eq!([edge(10.0, 770.0), edge(990.0, 770.0)], [Some(E::SouthWest), Some(E::SouthEast)], "so do the bottom margin's");
        let band = frame_band(w, h, m);
        let at = |x: f32, y: f32| band.iter().find(|(_, [ex, ey, ew, eh])| x >= *ex && x < ex + ew && y >= *ey && y < ey + eh).map(|(e, _)| *e);
        for (x, y) in [(10.0, 400.0), (10.0, 12.0), (500.0, 5.0), (500.0, 775.0), (990.0, 770.0)] {
            assert_eq!(at(x, y), edge(x, y), "the band resizes as Chromium maps ({x}, {y})");
        }
        assert_eq!([at(3.0, 400.0), at(500.0, 790.0), at(997.0, 400.0), at(500.0, 400.0)], [None, None, None, None], "the shadow past 10 DIP and the content take no resize");
        assert_eq!(band.len(), 10);
    }

    #[test]
    fn the_overlay_is_as_wide_as_electron_lays_its_buttons_out() {
        assert_eq!(overlay_width(Style::Windows11, 3), 137.0, "45 + 46 + 46");
        assert_eq!(overlay_width(Style::Adwaita, 3), 113.0, "5 + 3 × 34 + 2 × 3");
        assert_eq!(overlay_width(Style::Adwaita, 1), 39.0, "GNOME's default: close alone");
        assert_eq!(overlay_width(Style::Breeze, 3), 72.0, "6 + 3 × 22");
        assert_eq!(overlay_width(Style::Adwaita, 0), 0.0);
    }

    #[test]
    fn a_press_laid_over_the_hover_reaches_the_press_alpha() {
        let (hover, press) = (0x22 as f32 / 255.0, 0x42 as f32 / 255.0);
        let total = 1.0 - (1.0 - hover) * (1.0 - press_over(hover, press));
        assert!((total - press).abs() < 1e-6);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_desktops_button_layout_and_theme_pick_the_buttons() {
        use Button as B;
        assert_eq!(parse_layout("appmenu:close"), (vec![], vec![B::Close]), "GNOME's default");
        assert_eq!(parse_layout("icon:close,maximize,minimize"), (vec![], vec![B::Close, B::Maximize, B::Minimize]), "in the desktop's order");
        assert_eq!(parse_layout("close,minimize,maximize:"), (vec![B::Close, B::Minimize, B::Maximize], vec![]), "on the left");
        assert_eq!(parse_layout("close:appmenu:minimize,maximize"), (vec![B::Close], vec![B::Minimize, B::Maximize]), "both ends; later colons separate like commas");
        assert_eq!(parse_layout("close,maximize"), (vec![B::Close, B::Maximize], vec![]), "without a colon every button leads");
        assert_eq!(parse_layout(DEFAULT_LAYOUT), (vec![], vec![B::Minimize, B::Maximize, B::Close]));
        assert_eq!(gsettings_string("'appmenu:close'\n"), "appmenu:close");
        let ini = "[Settings]\ngtk-theme-name=Breeze-Dark\ngtk-decoration-layout=icon:minimize,maximize,close\n";
        assert_eq!(ini_value(ini, "gtk-theme-name").as_deref(), Some("Breeze-Dark"));
        assert_eq!(style_for_theme("Breeze-Dark"), Style::Breeze);
        assert_eq!(style_for_theme("Yaru"), Style::Adwaita);
        assert_eq!(style_for_theme(""), Style::Adwaita, "no theme falls back to Adwaita");
    }

    #[cfg(not(windows))]
    #[test]
    fn the_desktops_titlebar_settings_pick_the_click_actions() {
        use rune::{FrameAction as A, FrameActions};
        let gnome = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            gnome_actions(move |click| pairs.iter().find(|(k, _)| k == click).map(|(_, v)| v.clone()))
        };
        assert_eq!(gnome(&[]), FrameActions::DEFAULT, "unset keys keep Chromium's defaults");
        assert_eq!(gnome(&[("double", "minimize"), ("middle", "lower"), ("right", "none")]),
            FrameActions { double_click: A::Minimize, middle_click: A::Lower, right_click: A::None });
        assert_eq!(gnome(&[("double", "toggle-shade"), ("right", "toggle-maximize")]),
            FrameActions { right_click: A::ToggleMaximize, ..FrameActions::DEFAULT }, "what Chromium can't do keeps the default");
        let kwinrc = "[Windows]\nTitlebarDoubleClickCommand=Minimize\n\n[MouseBindings]\nCommandActiveTitlebar2=Lower\nCommandActiveTitlebar3=Nothing\nCommandInactiveTitlebar3=Operations menu\n";
        assert_eq!(ini_section_value(kwinrc, "MouseBindings", "CommandActiveTitlebar3").as_deref(), Some("Nothing"));
        assert_eq!(ini_section_value(kwinrc, "Windows", "CommandActiveTitlebar3"), None, "keys belong to their section");
        assert_eq!(kwin_actions(|section, key| ini_section_value(kwinrc, section, key)),
            FrameActions { double_click: A::Minimize, middle_click: A::Lower, right_click: A::None });
        assert_eq!(kwin_actions(|_, _| Some("Shade".to_owned())), FrameActions::DEFAULT);
    }
}
