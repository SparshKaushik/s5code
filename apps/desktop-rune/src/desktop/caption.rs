//! The window caption off macOS: Rune's titlebar (`App::titlebar`) draws the window's buttons
//! over the top bar's ends and keeps the window's resize edges, as Electron 44's
//! `titleBarOverlay` does. The bars keep clear of the buttons (`Cx::chrome_insets`).

use std::cell::Cell;

use crate::App;

/// Electron's `TITLEBAR_HEIGHT`.
pub const HEIGHT: f32 = 40.0;

thread_local! {
    /// What the window's buttons take of the titlebar, in window points, as the last frame saw it.
    static INSETS: Cell<rune::ChromeInsets> = Cell::new(rune::ChromeInsets::default());
}

pub(super) fn note(insets: rune::ChromeInsets) {
    INSETS.set(insets);
}

/// Whether the window's buttons sit over the app: off macOS, where Rune replaced the frame,
/// and not in full screen (Electron hides the overlay there too).
pub fn active() -> bool {
    let insets = INSETS.get();
    !cfg!(target_os = "macos") && (insets.leading > 0.0 || insets.trailing > 0.0)
}

/// A top bar's right padding in app points: its own `pad`, or, when its right end
/// meets the overlay, `--workspace-native-controls-inset` (the overlay plus 0.75rem).
pub fn bar_pr(s: &App, pad: f32, meets_overlay: bool) -> f32 {
    if !meets_overlay || !active() { return pad }
    INSETS.get().trailing / super::content_scale(s) + 12.0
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
    INSETS.get().leading / super::content_scale(s)
}
