//! ComposerFilePreviewDialog: a queued file's AttachmentFilePreview over the chat, with "Remove
//! from draft". Rune queues files as local paths, so the Files panel's viewers read it from disk.

use std::time::{Duration, Instant};

use rune::{El, Tx, col, el, icon, row, text};

use crate::panel::file_preview::{self as fp, Kind};
use crate::panel::file_viewers as viewers;
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons, kit};

/// Markdown and Mermaid render up to this size, as attachment previews do.
const RENDER_LIMIT: usize = 1024 * 1024;
const COPIED_FOR: Duration = Duration::from_secs(2);

pub struct Open {
    /// The draft the file is queued on.
    draft: String,
    path: String,
    size: u64,
    /// Whether a viewer draws the file's format.
    viewable: bool,
    rendered: bool,
    wrap: bool,
    copied: Option<Instant>,
}

pub fn open(s: &mut App, draft: String, path: String) {
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    let wrap = crate::settings::value(s, "wordWrap").as_bool() != Some(false);
    let viewable = viewers::open_local(s, &path, true);
    s.ui.chat.composer.file_preview = Some(Open { draft, path, size, viewable, rendered: true, wrap, copied: None });
}

/// Scenes: the dialog over `path`, its viewer ready.
pub fn scene(s: &mut App, draft: String, path: String) {
    open(s, draft, path.clone());
    viewers::local_scene(s, &path);
}

fn close(s: &mut App) {
    s.ui.chat.composer.file_preview = None;
    viewers::close_local(s);
}

fn remove(s: &mut App) {
    if let Some(open) = s.ui.chat.composer.file_preview.take()
        && let Some(d) = s.ui.chat.composer.drafts.get_mut(&open.draft)
    {
        d.attachments.retain(|p| *p != open.path);
    }
    viewers::close_local(s);
}

fn update(s: &mut App, f: impl FnOnce(&mut Open)) {
    if let Some(open) = &mut s.ui.chat.composer.file_preview {
        f(open);
    }
}

/// A page's source is text rather than a page, so the toggle reopens it in the other viewer.
fn toggle_rendered(s: &mut App) {
    let Some(open) = &mut s.ui.chat.composer.file_preview else { return };
    open.rendered = !open.rendered;
    let (path, rendered) = (open.path.clone(), open.rendered);
    if fp::kind(&path) == Kind::Html {
        viewers::open_local(s, &path, rendered);
    }
}

fn copy(s: &mut App, tx: &mut Tx) {
    let Some(text) = viewers::local_text(s) else { return };
    tx.copy(text.to_owned());
    update(s, |o| o.copied = Some(Instant::now()));
    tx.wake_after(COPIED_FOR);
}

fn save(s: &mut App, tx: &mut Tx) {
    let Some(path) = s.ui.chat.composer.file_preview.as_ref().map(|o| o.path.clone()) else { return };
    let options = rune::FileDialogOptions { title: "Save file".into(), file_name: Some(fp::file_name(&path).to_owned()), ..Default::default() };
    tx.save_file(options, move |app: &mut App, picked: rune::FileDialogResult, _| {
        if let Ok(Some(to)) = picked
            && let Err(e) = std::fs::copy(&path, &to)
        {
            crate::shell::palette::toast(app, "Could not save file", Some(&e.to_string()));
        }
    });
}

fn open_externally(s: &mut App, tx: &mut Tx) {
    if let Some(open) = &s.ui.chat.composer.file_preview
        && tx.open_url(&crate::chat::timeline::media::file_url(&open.path)).is_err()
    {
        crate::shell::palette::toast(s, "Could not open file", None);
    }
}

/// What the dialog shows: rendered Markdown or Mermaid of a small file, else the format's viewer.
#[derive(Debug, PartialEq)]
enum Shown {
    Markdown,
    Diagram,
    Viewer,
}

/// The rendered/source toggle's mode, and what the body shows, given the text once it has read.
fn shown(kind: Kind, text: Option<&str>, rendered: bool) -> (Option<&'static str>, Shown) {
    let small = text.is_some_and(|t| t.len() <= RENDER_LIMIT);
    match kind {
        Kind::Markdown | Kind::Mermaid if small => {
            let body = match (rendered, kind) {
                (false, _) => Shown::Viewer,
                (true, Kind::Markdown) => Shown::Markdown,
                _ => Shown::Diagram,
            };
            (kind.rendered_mode(), body)
        }
        Kind::Table(_) if text.is_some() => (Some("table"), Shown::Viewer),
        Kind::Html => (Some("html"), Shown::Viewer),
        _ => (None, Shown::Viewer),
    }
}

/// The dialog (`h-[min(85vh,52rem)] max-w-4xl`), its subheader and the file's preview.
pub fn overlay(s: &App, t: &T, layers: &mut Vec<El>) {
    let Some(open) = &s.ui.chat.composer.file_preview else { return };
    let name = fp::file_name(&open.path).to_owned();
    let panel = col()
        .key("composer-file-preview")
        .role("dialog")
        .label(name.clone())
        .w_full()
        .max_w(896.)
        .h(832.)
        .shrink()
        .min_h(0.)
        .radius(16.)
        .clip_rounded(16.)
        .fill(t.c.background)
        .border(1., t.c.contrast_foreground.alpha_mul(0.1))
        .child(subheader(s, open, &name, t))
        .child(el().w_full().h(1.).fill(t.c.border.alpha_mul(0.6)))
        .child(body(s, open, &name, t));
    layers.push(kit::motion::scrim(t).key("composer-file-preview-backdrop"));
    layers.push(
        kit::motion::layer()
            .key("composer-file-preview-layer")
            .padding(16.)
            .child(col().w_full().h_full().center().child(kit::motion::popup(panel.modal(true, close).modal_click_outside(true)))),
    );
}

/// FILE_SURFACE_SUBHEADER: "Draft › name size", then the file's actions.
fn subheader(s: &App, open: &Open, name: &str, t: &T) -> El {
    let muted = t.c.muted_foreground;
    let kind = fp::kind(&open.path);
    let text_read = viewers::local_text(s);
    let (mode, body) = shown(kind, text_read, open.rendered);
    let button = |label: &str, glyph: &'static rune::Icon| kit::Button::new(label).icon(glyph).variant("ghost-muted").size("icon-xs");
    let mut header = row()
        .w_full()
        .h(40.)
        .min_h(40.)
        .px(12.)
        .gap(8.)
        .center_y()
        .child(
            row()
                .grow(1.)
                .min_w(0.)
                .center_y()
                .child(text("Draft").font(theme::TEXT_XS).color(muted).px(2.))
                .child(icon(&icons::CHEVRON_RIGHT, 14.).color(muted.alpha_mul(0.6)).mx(4.))
                .child(text(name.to_owned()).font(theme::XS_MEDIUM).color(t.c.foreground).truncate().shrink().min_w(0.).px(2.))
                .children((open.size > 0).then(|| text(super::attachments::format_size(open.size)).font(theme::TEXT_XS).color(muted).ml(8.))),
        );
    if let Some(mode) = mode {
        let label = fp::toggle_label(mode, open.rendered);
        let glyph = if open.rendered { &icons::CODE } else if mode == "table" { &icons::COLUMNS_2 } else { &icons::EYE };
        header = header.child(button(label, glyph).on_press(toggle_rendered).build(t).help(label));
    }
    let source = text_read.is_some() && body == Shown::Viewer && !(mode == Some("table") && open.rendered);
    if source {
        let (wrap, label) = (open.wrap, if open.wrap { "Disable word wrap" } else { "Enable word wrap" });
        header = header.child(button(label, &icons::TEXT_WRAP).on_press(move |s: &mut App| update(s, |o| o.wrap = !wrap)).build(t).help(label));
    }
    if text_read.is_some() {
        let copied = open.copied.is_some_and(|at| at.elapsed() < COPIED_FOR);
        let (label, glyph) = if copied { ("Copied", &icons::CHECK) } else { ("Copy contents", &icons::COPY) };
        header = header.child(button(label, glyph).build(t).on_press_tx(copy).help(label));
    }
    header
        .child(button("Save file", &icons::DOWNLOAD).build(t).on_press_tx(save).help("Save file"))
        .child(button("Remove from draft", &icons::TRASH_2).on_press(remove).build(t).help("Remove from draft"))
        .child(button("Close", &icons::X).on_press(close).build(t).help("Close"))
}

fn body(s: &App, open: &Open, name: &str, t: &T) -> El {
    let missing = |reason: Option<&str>| fp::no_preview(name, reason, t, open_externally, save);
    if !open.viewable {
        return missing(None);
    }
    let text_read = viewers::local_text(s);
    match (shown(fp::kind(&open.path), text_read, open.rendered).1, text_read) {
        (Shown::Markdown, Some(src)) => fp::markdown(s, &open.path, src, t),
        (Shown::Diagram, Some(src)) => crate::chat::timeline::markdown::diagram(src, t).map_or_else(|| missing(Some("This diagram type can't be drawn here.")), fp::diagram),
        _ => viewers::local_view(s, open.rendered, open.wrap, t).unwrap_or_else(|| missing(None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_renders_small_text_and_hands_the_rest_to_the_viewers() {
        let small = Some("# Notes\n");
        let large = "x".repeat(RENDER_LIMIT + 1);
        assert_eq!(shown(Kind::Markdown, small, true), (Some("markdown"), Shown::Markdown));
        assert_eq!(shown(Kind::Markdown, small, false), (Some("markdown"), Shown::Viewer));
        assert_eq!(shown(Kind::Mermaid, small, true), (Some("mermaid"), Shown::Diagram));
        assert_eq!(shown(Kind::Markdown, Some(&large), true), (None, Shown::Viewer), "FAILED: a large Markdown file shows as text, whole");
        assert_eq!(shown(Kind::Markdown, None, true), (None, Shown::Viewer), "FAILED: the viewer's spinner shows while it reads");
        assert_eq!(shown(Kind::Table(','), small, true), (Some("table"), Shown::Viewer));
        assert_eq!(shown(Kind::Html, None, true), (Some("html"), Shown::Viewer));
        assert_eq!(shown(Kind::Pdf, None, true), (None, Shown::Viewer));
    }
}
