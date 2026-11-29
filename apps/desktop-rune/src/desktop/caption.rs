//! The window caption off macOS when Rune drops the system frame (`rune::custom_caption`):
//! Electron's `titleBarOverlay` buttons over the top bar's right end, and the resize edges the
//! frameless window no longer has.

use rune::{Color, Cursor, El, Icon, ResizeEdge, Tx, el, icon, row};

use crate::App;
use crate::theme::T;

/// Electron's `TITLEBAR_HEIGHT`.
pub const HEIGHT: f32 = 40.0;
/// Electron's `WinCaptionButton`: Windows 10's 45 DIP caption button plus its 1 DIP gap.
const BUTTON_W: f32 = 46.0;
/// The overlay's width: minimize, maximize or restore, and close.
pub const WIDTH: f32 = 3.0 * BUTTON_W;
/// The resize border inside the frameless window, and how far it reaches along an edge from
/// each corner.
const EDGE: f32 = 4.0;
const CORNER: f32 = 8.0;
/// `.electron-windows`' `--desktop-window-right-resize-inset`: the page stops short of the right
/// edge on Windows so the resize border there doesn't cover scroll bars.
pub const RIGHT_INSET: f32 = if cfg!(windows) { 6.0 } else { 0.0 };
/// `TITLEBAR_DARK_SYMBOL_COLOR` and `TITLEBAR_LIGHT_SYMBOL_COLOR`.
const SYMBOL: [&str; 2] = ["#f8fafc", "#1f2937"];
/// `WinCaptionButton`'s close red, and the alphas of its other buttons' hover and press.
const CLOSE_RED: &str = "#e81123";
const HOVER_ALPHA: f32 = 0x1a as f32 / 255.0;
const PRESS_ALPHA: f32 = 0x33 as f32 / 255.0;
const CLOSE_PRESS_ALPHA: f32 = 0x98 as f32 / 255.0;

static MINIMIZE: Icon = Icon { name: "caption-minimize", view: 10.0, body: "<path d=\"M0 5.5h10\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>" };
static MAXIMIZE: Icon = Icon { name: "caption-maximize", view: 10.0, body: "<rect x=\".5\" y=\".5\" width=\"9\" height=\"9\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>" };
static RESTORE: Icon = Icon {
    name: "caption-restore",
    view: 10.0,
    body: "<rect x=\".5\" y=\"2.5\" width=\"7\" height=\"7\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/><path d=\"M2.5 2.5V.5h7v7h-2\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>",
};
static CLOSE: Icon = Icon { name: "caption-close", view: 10.0, body: "<path d=\"M0 0l10 10M10 0 0 10\" stroke=\"currentColor\" stroke-width=\"1\" fill=\"none\"/>" };

/// Whether the app draws the caption now: Rune dropped the system frame and the window isn't
/// full screen (Electron hides the overlay there too).
pub fn active() -> bool {
    rune::custom_caption() && !super::is_fullscreen()
}

/// A top bar's right padding in app points: its own `pad`, or, when its right end
/// meets the overlay, `--workspace-native-controls-inset` (the overlay plus 0.75rem).
pub fn bar_pr(s: &App, pad: f32, meets_overlay: bool) -> f32 {
    if meets_overlay && active() { WIDTH / super::content_scale(s) + 12.0 } else { pad }
}

/// The resize border of a `w` by `h` window as `[x, y, width, height]`: corners first, so they
/// win where they meet an edge.
fn edges(w: f32, h: f32) -> [(ResizeEdge, [f32; 4]); 8] {
    use ResizeEdge as E;
    let right = EDGE.max(RIGHT_INSET);
    let (long_x, long_y) = ((w - 2.0 * CORNER).max(0.0), (h - 2.0 * CORNER).max(0.0));
    [
        (E::NorthWest, [0.0, 0.0, CORNER, CORNER]),
        (E::NorthEast, [w - CORNER, 0.0, CORNER, CORNER]),
        (E::SouthWest, [0.0, h - CORNER, CORNER, CORNER]),
        (E::SouthEast, [w - CORNER, h - CORNER, CORNER, CORNER]),
        (E::North, [CORNER, 0.0, long_x, EDGE]),
        (E::South, [CORNER, h - EDGE, long_x, EDGE]),
        (E::West, [0.0, CORNER, EDGE, long_y]),
        (E::East, [w - right, CORNER, right, long_y]),
    ]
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

/// Pushes the caption buttons and, unless maximized, the resize edges of a window `size` big.
pub(super) fn view(s: &App, t: &T, size: Option<[f32; 2]>, overlays: &mut Vec<El>) {
    let Some([w, h]) = size.filter(|_| active()) else { return };
    let maximized = super::with_window(rune::WindowHandle::is_maximized).unwrap_or(false);
    let hex = |h: &str| rune::color::hex(h).unwrap_or(t.c.foreground);
    let symbol = hex(SYMBOL[usize::from(!t.dark)]);
    let button = |glyph: &'static Icon, label: &str, ink: Color| el().w(BUTTON_W).h(HEIGHT).center().role("button").label(label).child(icon(glyph, 10.0).color(ink));
    // The press overlay lands on the hover's, so together they reach the press alpha.
    let plain = |b: El| b.hover(symbol.alpha(HOVER_ALPHA)).press(symbol.alpha(1.0 - (1.0 - PRESS_ALPHA) / (1.0 - HOVER_ALPHA)));
    let (glyph, label) = if maximized { (&RESTORE, "Restore") } else { (&MAXIMIZE, "Maximize") };
    let close_ink = if s.ui.desktop.caption_close_hot { Color::WHITE } else { symbol };
    let bar = row()
        .key("caption-buttons")
        .role("group")
        .label("Window controls")
        .pin(None, Some(0.0), Some(0.0), None)
        .h(HEIGHT)
        .child(plain(button(&MINIMIZE, "Minimize", symbol)).on_press_tx(|_: &mut App, tx| tx.minimize()))
        .child(plain(button(glyph, label, symbol)).on_press(|_: &mut App| {
            let _ = super::with_window(|w| w.set_maximized(!w.is_maximized()));
        }))
        .child(
            // Over the opaque red hover, the bar's colour at the press alpha's complement leaves
            // the red at the press alpha, as `WinCaptionButton` paints it.
            button(&CLOSE, "Close", close_ink)
                .hover(hex(CLOSE_RED))
                .press(t.c.background.alpha(1.0 - CLOSE_PRESS_ALPHA))
                .on_hover_change(|s: &mut App, on, _: &mut Tx| s.ui.desktop.caption_close_hot = on)
                .on_press_tx(|_: &mut App, tx| tx.close_window()),
        );
    overlays.push(bar);
    if maximized {
        return;
    }
    for (edge, [x, y, ew, eh]) in edges(w, h) {
        overlays.push(el().absolute(x, y).size(ew, eh).cursor(cursor(edge)).window_resize(edge));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resize_border_rings_the_window_without_gaps() {
        let (w, h) = (800.0, 600.0);
        let all = edges(w, h);
        let at = |x: f32, y: f32| all.iter().find(|(_, [ex, ey, ew, eh])| x >= *ex && x < ex + ew && y >= *ey && y < ey + eh).map(|(e, _)| *e);
        use ResizeEdge as E;
        assert_eq!(at(0.0, 0.0), Some(E::NorthWest));
        assert_eq!(at(w - 1.0, 0.0), Some(E::NorthEast), "the corner wins over the top edge");
        assert_eq!(at(0.0, h - 1.0), Some(E::SouthWest));
        assert_eq!(at(w - 1.0, h - 1.0), Some(E::SouthEast));
        assert_eq!(at(w / 2.0, 0.0), Some(E::North));
        assert_eq!(at(w / 2.0, h - 1.0), Some(E::South));
        assert_eq!(at(0.0, h / 2.0), Some(E::West));
        assert_eq!(at(w - 1.0, h / 2.0), Some(E::East));
        assert_eq!(at(w - RIGHT_INSET.max(EDGE), h / 2.0), Some(E::East), "the east edge covers the page's right inset");
        assert_eq!(at(w / 2.0, h / 2.0), None, "the middle stays the app's");
        assert_eq!(at(EDGE, h / 2.0), None);
        // Each edge turns the pointer into the cursor for its direction.
        assert_eq!(all.map(|(e, _)| cursor(e)), [
            Cursor::ResizeNwse,
            Cursor::ResizeNesw,
            Cursor::ResizeNesw,
            Cursor::ResizeNwse,
            Cursor::ResizeRow,
            Cursor::ResizeRow,
            Cursor::ResizeColumn,
            Cursor::ResizeColumn,
        ]);
    }
}
