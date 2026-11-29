//! ComposerFilePreviewDialog: a queued file's AttachmentFilePreview over the chat, with "Remove
//! from draft". Rune queues files as local paths, so the preview reads the file from disk.

use std::io::Read as _;
use std::time::{Duration, Instant};

use rune::{El, ScrollSpec, Tx, col, el, icon, row, text};

use crate::panel::file_preview::{self as fp, Kind};
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons, kit};

/// FILE_TEXT_PREVIEW_MAX_BYTES.
const TEXT_LIMIT: u64 = 1024 * 1024;
const COPIED_FOR: Duration = Duration::from_secs(2);

pub struct Open {
    /// The draft the file is queued on.
    draft: String,
    path: String,
    size: u64,
    /// A text kind's first megabyte and whether the file runs past it, or why it can't be read.
    text: Option<Result<(String, bool), String>>,
    rendered: bool,
    wrap: bool,
    copied: Option<Instant>,
}

pub fn open(s: &mut App, draft: String, path: String) {
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    let text = fp::kind(&path).reads_text().then(|| read(&path));
    let wrap = crate::settings::value(s, "wordWrap").as_bool() != Some(false);
    s.ui.chat.composer.file_preview = Some(Open { draft, path, size, text, rendered: true, wrap, copied: None });
}

fn read(path: &str) -> Result<(String, bool), String> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    file.take(TEXT_LIMIT + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let truncated = bytes.len() as u64 > TEXT_LIMIT;
    bytes.truncate(TEXT_LIMIT as usize);
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

fn close(s: &mut App) {
    s.ui.chat.composer.file_preview = None;
}

fn remove(s: &mut App) {
    if let Some(open) = s.ui.chat.composer.file_preview.take()
        && let Some(d) = s.ui.chat.composer.drafts.get_mut(&open.draft)
    {
        d.attachments.retain(|p| *p != open.path);
    }
}

fn update(s: &mut App, f: impl FnOnce(&mut Open)) {
    if let Some(open) = &mut s.ui.chat.composer.file_preview {
        f(open);
    }
}

fn copy(s: &mut App, tx: &mut Tx) {
    let Some(Some(Ok((text, _)))) = s.ui.chat.composer.file_preview.as_ref().map(|o| o.text.as_ref()) else { return };
    tx.copy(text.clone());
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
        .child(subheader(open, &name, t))
        .child(el().w_full().h(1.).fill(t.c.border.alpha_mul(0.6)))
        .children(open.text.as_ref().and_then(|r| r.as_ref().ok()).filter(|(_, cut)| *cut).map(|_| {
            let of = if open.size > 0 { format!(" of a {} byte file", grouped(open.size)) } else { String::new() };
            row()
                .w_full()
                .px(12.)
                .py(6.)
                .role("status")
                .fill(t.c.warning_surface)
                .child(text(format!("Preview limited to the first 1 MB{of}. Save the file to read it in full.")).font(theme::TEXT_2XS).color(t.c.warning_foreground).wrap())
        }))
        .child(rune::memo("composer-file-preview-body", (open.path.clone(), open.rendered, open.wrap, t.dark), || body(s, open, &name, t)));
    layers.push(kit::motion::scrim(t).key("composer-file-preview-backdrop"));
    layers.push(
        kit::motion::layer()
            .key("composer-file-preview-layer")
            .padding(16.)
            .child(col().w_full().h_full().center().child(kit::motion::popup(panel.modal(true, close).modal_click_outside(true)))),
    );
}

/// FILE_SURFACE_SUBHEADER: "Draft › name size", then the file's actions.
fn subheader(open: &Open, name: &str, t: &T) -> El {
    let muted = t.c.muted_foreground;
    let kind = fp::kind(&open.path);
    let text_ok = matches!(open.text, Some(Ok(_)));
    let mode = kind.rendered_mode().filter(|m| *m != "html" && text_ok);
    let rendered = open.rendered && mode.is_some();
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
        let label = fp::toggle_label(mode, rendered);
        header = header.child(button(label, if rendered { &icons::CODE } else { &icons::EYE }).on_press(move |s: &mut App| update(s, |o| o.rendered = !rendered)).build(t).help(label));
    }
    if text_ok && !rendered && kind != Kind::Notebook {
        let (wrap, label) = (open.wrap, if open.wrap { "Disable word wrap" } else { "Enable word wrap" });
        header = header.child(button(label, &icons::TEXT_WRAP).on_press(move |s: &mut App| update(s, |o| o.wrap = !wrap)).build(t).help(label));
    }
    if let Some(Ok((_, cut))) = &open.text {
        let copied = open.copied.is_some_and(|at| at.elapsed() < COPIED_FOR);
        let (label, glyph) = match (copied, cut) {
            (true, _) => ("Copied", &icons::CHECK),
            (false, true) => ("Copy preview", &icons::COPY),
            (false, false) => ("Copy contents", &icons::COPY),
        };
        header = header.child(button(label, glyph).build(t).on_press_tx(copy).help(label));
    }
    header
        .child(button("Save file", &icons::DOWNLOAD).build(t).on_press_tx(save).help("Save file"))
        .child(button("Remove from draft", &icons::TRASH_2).on_press(remove).build(t).help("Remove from draft"))
        .child(button("Close", &icons::X).on_press(close).build(t).help("Close"))
}

fn body(s: &App, open: &Open, name: &str, t: &T) -> El {
    let missing = |reason: Option<&str>| fp::no_preview(name, reason, t, open_externally, save);
    let Some(read) = &open.text else { return missing(None) };
    let src = match read {
        Ok((src, _)) => src.as_str(),
        Err(e) => return missing(Some(format!("Couldn't read the file: {e}.").as_str())),
    };
    match fp::kind(&open.path) {
        Kind::Markdown if open.rendered => fp::markdown(s, &open.path, src, t),
        Kind::Table(delimiter) if open.rendered => fp::table(&fp::parse_delimited(src, delimiter, 2000, 30, 2000), None, t),
        Kind::Mermaid if open.rendered => crate::chat::timeline::markdown::diagram(src, t).map_or_else(|| missing(Some("This diagram type can't be drawn here.")), fp::diagram),
        Kind::Notebook => match fp::notebook(src) {
            Ok(notebook) => fp::notebook_view(s, &open.path, &notebook, notebook.cells.len(), t, |_, _, _| el()),
            Err(e) => missing(Some(e.as_str())),
        },
        _ => source(src, open.wrap, t),
    }
}

/// ReadOnlySourcePreview: the text in the code font, wrapped or scrolling sideways.
fn source(src: &str, wrap: bool, t: &T) -> El {
    let body = text(src.to_owned()).font(theme::MONO_XS).color(t.c.foreground).selectable(true);
    let scroller = el().grow(1.).min_h(0.).min_w(0.).fill(t.c.code_background);
    if wrap {
        scroller.scroll(ScrollSpec { stick_bottom: false }).child(col().w_full().padding(16.).child(body.wrap_anywhere()))
    } else {
        scroller.scroll_xy().child(col().padding(16.).child(body))
    }
}

fn grouped(n: u64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_preview_reads_the_first_megabyte_and_says_when_there_is_more() {
        let dir = std::env::temp_dir().join(format!("s5-composer-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (small, large) = (dir.join("notes.md"), dir.join("big.log"));
        std::fs::write(&small, "# Notes\n").unwrap();
        std::fs::write(&large, vec![b'a'; TEXT_LIMIT as usize + 10]).unwrap();
        assert_eq!(read(small.to_str().unwrap()), Ok(("# Notes\n".to_owned(), false)));
        let (text, cut) = read(large.to_str().unwrap()).unwrap();
        assert!(cut && text.len() == TEXT_LIMIT as usize, "FAILED: a large file previews its first megabyte, marked cut");
        assert!(read(dir.join("gone.txt").to_str().unwrap()).is_err());
        assert_eq!(grouped(1048586), "1,048,586");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
