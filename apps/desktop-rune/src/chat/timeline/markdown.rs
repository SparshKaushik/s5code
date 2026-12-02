use super::find::Marks;
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use super::{copy_control, language_icons, md_links, media};
use crate::theme::{self, AlphaMul, T};
use crate::kit::{Menu, MenuItem, Placement};
use crate::{App, icons};
use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::markdown::{Markdown, MarkdownStyle};

/// Reply text: foreground at 90%.
fn ink(t: &T) -> rune::Color {
    t.c.foreground.alpha_mul(0.9)
}

fn style(t: &T, ink: rune::Color) -> MarkdownStyle {
    MarkdownStyle::neutral(t.dark)
        .text(ink)
        .muted(t.c.muted_foreground)
        .link(t.c.info_foreground)
        .body_font(theme::TEXT_SM.lh(22.75))
        .heading_font(1, theme::weight(theme::TEXT_XL.lh(26.0), 600.0))
        .heading_font(2, theme::weight(theme::TEXT_LG.lh(23.4), 600.0))
        .heading_font(3, theme::weight(theme::TEXT_BASE.lh(20.8), 600.0))
        .inline_code_bg(t.c.foreground.alpha_mul(0.1))
        .inline_code_font(0.85, 400.0)
        .inline_code_pad(4.0)
        .strong_weight(600.0)
        .list(20.0, 4.0)
        .code_block(code_background(t), rune::Color::TRANSPARENT)
        // Tuned at 12/19.25 for the default 13px code size; both follow the setting.
        .code_block_font(theme::mono(rune::TextStyle::new(12.0 * t.code / 13.0, 400.0).lh(19.25 * t.code / 13.0)))
        .code_block_padding(14.4, 12.8)
        .table_outline(None)
        .table_rules(t.c.border.alpha_mul(0.6))
        .table_header_fill(rune::Color::TRANSPARENT)
        .table_header_text(t.c.foreground)
        .table_header_weight(600.0)
        .table_full_width(true)
        .table_cell_padding(12.0, 7.2)
        .table_header_pad(12.0, 8.8)
        .table_flush_left(true)
        .table_font(theme::TEXT_SM.lh(22.75))
        .table_tabular_figures(false)
        .rule(t.c.border)
        .quote_rule(t.c.foreground.alpha_mul(0.35))
        .heading_font(4, theme::weight(theme::TEXT_SM.lh(18.2), 600.0))
        // Blocks 10.4 apart (web's `space-y`), a heading 20 below what comes before it.
        .paragraph_margin(0.0, 10.4)
        .heading_margin(1, 20.0, 10.4)
        .heading_margin(2, 20.0, 10.4)
        .heading_margin(3, 20.0, 10.4)
        .list_margin(10.4, 10.4)
        .quote_margin(10.4, 10.4)
        .rule_margin(10.4, 10.4)
        .code_margin(10.4, 10.4)
        .table_margin(10.4, 10.4)
        .image_margin(10.4, 10.4)
}

/// A run's style: its code blocks draw inside [`framed`]'s card.
fn run_style(t: &T, ink: rune::Color) -> MarkdownStyle {
    style(t, ink).code_block(rune::Color::TRANSPARENT, rune::Color::TRANSPARENT).code_block_padding(15.4, 11.8)
}

fn code_background(t: &T) -> rune::Color {
    if t.dark {
        t.c.input.alpha_mul(0.32)
    } else {
        t.c.secondary
    }
}

fn marks_for(marks: Option<&Marks>, src: &str) -> Vec<(Vec<std::ops::Range<usize>>, rune_kit::markdown::Highlight)> {
    marks.map_or_else(Vec::new, |m| m.markdown(src))
}

/// A prose part's blocks, in `run` while they read as rune_kit Markdown; a table, a paragraph of
/// pictures or of file and thread chips draws on its own between runs. `key` names this part
/// within its message, for the blocks' own keys.
fn prose(cx: &Cx, run: &mut Run, mut out: El, source: &str, key: &str) -> El {
    let (app, t, ink) = (cx.app, cx.t, cx.ink);
    let font = theme::TEXT_SM.lh(22.75);
    let parents = md_links::parent_suffixes(source);
    for (index, block) in source.trim().split("\n\n").filter(|s| !s.trim().is_empty()).enumerate() {
        let (shown, formulas) = math_source(cx, block);
        let is_table = block.lines().nth(1).is_some_and(|line| line.contains("---") && line.contains('|'));
        // Find counts matches in rendered Markdown, so a marked block keeps rune_kit's rendering;
        // so does a block holding formulas, which rune_kit typesets.
        let own = !is_table && cx.marks.is_none() && !formulas;
        let pictures = if own { media::block(app, block, t).or_else(|| media::inline(app, block, font, ink, t)) } else { None };
        let chips = if own && pictures.is_none() { md_links::inline_block(app, block, format!("md-block-{key}-{index}"), t, ink, font, &parents) } else { None };
        let alone = pictures.or(chips).or_else(|| is_table.then(|| table(app, &shown, block, t, cx.marks, ink, table_anchor(key, index))));
        match alone {
            Some(el) => out = run.flush(cx, out, false).child(el),
            None => run.prose(&shown),
        }
    }
    out
}

/// A block as rune_kit reads it: formulas in its native math's forms by web's rules
/// ([`super::math::native`]), as literal TeX while find marks it (find counts matches in the
/// source), or none at all with Render math off. Also says whether it holds a formula.
fn math_source<'a>(cx: &Cx, block: &'a str) -> (Cow<'a, str>, bool) {
    if !cx.t.math {
        (super::math::plain(block), false)
    } else if cx.marks.is_some() {
        (super::math::literal(block), false)
    } else {
        super::math::native(block)
    }
}

/// A fenced block in a run: what its card and toolbar need.
struct Fenced {
    key: String,
    /// As written; the fence in the run may say another (`text` for a diagram shown as code).
    language: String,
    code: String,
    closed: bool,
    /// A finished diagram toggled to its code.
    as_code: bool,
    /// Runs in the terminal (MarkdownCodeBlock `canRun`).
    runs: bool,
    /// Wraps its lines: the wordWrap setting, unless toggled.
    wrap: bool,
}

/// Blocks gathered to draw as one rune_kit Markdown: while a reply streams, its settled blocks
/// are reused and only the tail lays out again.
#[derive(Default)]
struct Run {
    source: String,
    fences: Vec<Fenced>,
}

impl Run {
    fn gap(&mut self) {
        if !self.source.is_empty() {
            self.source.push_str("\n\n");
        }
    }

    fn prose(&mut self, text: &str) {
        self.gap();
        self.source.push_str(text);
    }

    /// A fence, written back with a marker longer than any backtick run in its code.
    fn fence(&mut self, cx: &Cx, language: &str, code: &str, closed: bool, key: String) {
        let ui = &cx.app.ui.chat.timeline;
        let finished_diagram = language == "mermaid" && closed && !code.trim().is_empty();
        let as_code = finished_diagram && ui.expanded.contains(&format!("{key}:code"));
        // A diagram draws once finished (MarkdownMermaidCodeBlock); `math` and `latex` fences
        // here are code (rune_kit would typeset them). One rune_kit can't draw goes through the
        // code frame, which shows it failed: rune_kit's own fallback skips the frame.
        let drawn = finished_diagram && !as_code && rune_kit::mermaid::supported(code);
        let written = if language == "mermaid" && !drawn {
            "text"
        } else if rune_kit::math::is_math_fence(Some(language)) {
            "tex"
        } else {
            language
        };
        self.write_fence(written, code, closed);
        let wrap = (crate::settings::value(cx.app, "wordWrap").as_bool() != Some(false)) != ui.wrapped.contains(&key);
        self.fences.push(Fenced { key, language: language.to_owned(), code: code.to_owned(), closed, as_code, runs: cx.run && runnable(language, code, closed), wrap });
    }

    /// A closed ```` ```math ```` fence: rune_kit typesets it, and while it can't, `code_card`
    /// shows its TeX source.
    fn math(&mut self, tex: &str) {
        self.write_fence("math", tex.trim(), true);
    }

    fn write_fence(&mut self, language: &str, code: &str, closed: bool) {
        let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let ticks = "`".repeat(longest.max(2) + 1);
        self.gap();
        self.source.push_str(&ticks);
        self.source.push_str(language);
        self.source.push('\n');
        if !code.is_empty() {
            self.source.push_str(code);
            self.source.push('\n');
        }
        if closed {
            self.source.push_str(&ticks);
        }
    }

    /// `out` with the gathered blocks after it; `last` when nothing follows them in the message,
    /// so a streaming reply's tail draws as it arrives.
    fn flush(&mut self, cx: &Cx, out: El, last: bool) -> El {
        let source = std::mem::take(&mut self.source);
        let fences = std::mem::take(&mut self.fences);
        if source.trim().is_empty() {
            return out;
        }
        out.child(markdown_run(cx, source, fences, last && cx.live))
    }
}

fn markdown_run(cx: &Cx, source: String, fences: Vec<Fenced>, streaming: bool) -> El {
    let (app, t, ink) = (cx.app, *cx.t, cx.ink);
    let copied = app.ui.chat.timeline.copied.as_ref().filter(|(c, _)| super::copied(app, c)).map(|(c, _)| c.clone());
    let default_wrap = crate::settings::value(app, "wordWrap").as_bool() != Some(false);
    let wraps: std::collections::HashMap<String, bool> = fences.iter().rev().map(|f| (f.code.clone(), f.wrap)).collect();
    let fences = Rc::new(fences);
    let cursor = Rc::new(Cell::new(0));
    let (code_fences, code_cursor, code_copied) = (fences.clone(), cursor.clone(), copied.clone());
    Markdown::new(source.clone())
        .selectable(true)
        .streaming(streaming)
        .highlights(marks_for(cx.marks, &source))
        .on_link_tx(md_links::open)
        .on_link_secondary(md_links::file_menu)
        .link_style(md_links::look(&t))
        .link_help(md_links::help)
        .scroll_wide(true)
        .code_wrap(move |_, code| wraps.get(code.trim_end_matches('\n')).copied().unwrap_or(default_wrap))
        .code_frame(move |card, c| code_card(card, c, &code_fences, &code_cursor, &t, ink, code_copied.as_deref()))
        .diagram_frame(move |card, d| match claim(&fences, &cursor, d.source, d.open) {
            Some(f) => diagram_card(card, f, &t, copied.as_deref()),
            None => card,
        })
        .render(&run_style(&t, ink))
}

/// The fence a card in a run belongs to: the next with its code, or while it streams the next
/// one still open. Cards come in the run's order; indented code has none.
fn claim<'f>(fences: &'f [Fenced], cursor: &Cell<usize>, code: &str, open: bool) -> Option<&'f Fenced> {
    let from = cursor.get();
    let code = code.trim_end_matches('\n');
    let at = (from..fences.len())
        .find(|&i| fences[i].code.trim_end_matches('\n') == code)
        .or_else(|| (open && fences.get(from).is_some_and(|f| !f.closed)).then_some(from))?;
    cursor.set(at + 1);
    Some(&fences[at])
}

/// A code block in a run: MarkdownCodeBlock's card with its language and toolbar. A display
/// formula still typesetting, or one that can't, reads as its TeX source.
fn code_card(card: El, c: &rune_kit::CodeFrame<'_>, fences: &[Fenced], cursor: &Cell<usize>, t: &T, ink: rune::Color, copied: Option<&str>) -> El {
    if c.language == Some("math") {
        return Markdown::new(super::math::display(c.source)).selectable(true).render(&style(t, ink));
    }
    let Some(f) = claim(fences, cursor, c.source, c.open) else {
        return col().w_full().radius(8.0).clip_rounded(8.0).fill(code_background(t)).child(card);
    };
    if f.language == "mermaid" && f.closed && !f.as_code {
        return diagram_failed(f, t, ink, copied);
    }
    let code_key = f.as_code.then(|| format!("{}:code", f.key));
    framed(f.key.clone(), fence_head(&f.language, &f.code, &f.key, c.wrapped, f.runs, code_key, t, copied), card, t)
}

/// A code block's card: its head over its code.
fn framed(key: String, head: El, code: El, t: &T) -> El {
    col()
        .key(key)
        .w_full()
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(code_background(t))
        .border(1.0, if t.dark { rune::Color::TRANSPARENT } else { t.c.border.alpha_mul(0.7) })
        .child(head)
        .child(code)
}

/// MarkdownCodeBlock's head: the language, then Wrap, Run in terminal, the diagram/code switch
/// (`diagram` is its key, for a diagram shown as code) and Copy.
#[allow(clippy::too_many_arguments)]
fn fence_head(language: &str, code: &str, key: &str, wrap: bool, runs: bool, diagram: Option<String>, t: &T, copied: Option<&str>) -> El {
    let wrap_key = key.to_owned();
    let wrap_label = if wrap { "Disable line wrap" } else { "Wrap lines" };
    let tools = row()
        .gap(2.0)
        .center_y()
        .role("toolbar")
        .label("Code block actions")
        .child(
            row()
                .size(24.0, 24.0)
                .center()
                .child(icon(&icons::TEXT_WRAP, 12.0).color(t.c.muted_foreground))
                .radius(6.0)
                .fill(if wrap { t.c.secondary } else { rune::Color::TRANSPARENT })
                .hover(t.c.muted)
                .color(t.c.muted_foreground)
                .focusable(true)
                .role("button")
                .label(wrap_label)
                .help(wrap_label)
                .on_press(move |app: &mut App| {
                    if !app.ui.chat.timeline.wrapped.remove(&wrap_key) {
                        app.ui.chat.timeline.wrapped.insert(wrap_key.clone());
                    }
                }),
        )
        .children(runs.then(|| {
            let command = code.trim().to_owned();
            row()
                .size(24.0, 24.0)
                .center()
                .child(icon(&icons::PLAY, 12.0).color(t.c.muted_foreground))
                .radius(6.0)
                .hover(t.c.muted)
                .focusable(true)
                .role("button")
                .label("Run in terminal")
                .help("Run in terminal")
                .on_press(move |app: &mut App| crate::chat::details::scripts::run_command(app, &command))
        }))
        .children(diagram.map(|key| view_toggle(t, key, true)))
        .child(copy_control(copied == Some(code), code, t, "Copy code"));
    row()
        .w_full()
        .gap(8.0)
        .pl(12.0)
        .pr(6.0)
        .pt(7.0)
        .child(row().grow(1.0).child(language_icons::language(language, t)))
        .child(tools)
}

/// A finished diagram in a run (MarkdownCodeBlock `diagram`): unframed, the view toggle and copy
/// button over it, a click expanding it.
fn diagram_card(card: El, f: &Fenced, t: &T, copied: Option<&str>) -> El {
    let source = f.code.clone();
    col()
        .key(f.key.clone())
        .w_full()
        .child(diagram_tools(f, t, copied))
        .child(
            row()
                .w_full()
                .justify_center()
                .radius(6.0)
                .cursor(rune::Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("Expand diagram")
                .on_press(move |app: &mut App| app.ui.chat.timeline.diagram = Some(source.clone()))
                .child(card),
        )
}

/// A diagram Rune can't draw: MermaidDiagram's error over its source.
fn diagram_failed(f: &Fenced, t: &T, ink: rune::Color, copied: Option<&str>) -> El {
    let body = col()
        .w_full()
        .gap(8.0)
        .child(text(format!("Unable to render diagram: {DIAGRAM_ERROR}")).font(theme::TEXT_XS).color(t.c.destructive).wrap().w_full())
        // `.chat-markdown pre`: the source sits in its own muted, bordered box.
        .child(
            col()
                .w_full()
                .px(14.4)
                .py(12.8)
                .radius(8.0)
                .fill(t.c.muted)
                .border(1.0, t.c.border)
                .child(text(f.code.trim().to_owned()).font(theme::MONO_XS).color(ink).wrap().w_full()),
        );
    col().key(f.key.clone()).w_full().child(diagram_tools(f, t, copied)).child(body)
}

fn diagram_tools(f: &Fenced, t: &T, copied: Option<&str>) -> El {
    row()
        .w_full()
        .justify_end()
        .gap(2.0)
        .pt(6.0)
        .pr(6.0)
        .child(view_toggle(t, format!("{}:code", f.key), false))
        .child(copy_control(copied == Some(f.code.as_str()), &f.code, t, "Copy code"))
}

/// The key a prose block's `index`th block anchors its table's copy menu to.
pub(super) fn table_anchor(prose: &str, index: usize) -> String {
    format!("md-table-{prose}-t{index}")
}

/// A table with its copy control under it, at the end (MarkdownTable).
fn with_copy(app: &App, table: El, source: &str, anchor: String, t: &T) -> El {
    col().w_full().child(table).child(row().w_full().justify_end().pt(2.0).child(table_copy(app, source, anchor, t)))
}

/// MarkdownTable's copy button: it opens Copy as Markdown and Copy as CSV, and reads Copied once
/// either copies.
fn table_copy(app: &App, source: &str, anchor: String, t: &T) -> El {
    let done = super::copied(app, source);
    let label = if done { "Copied" } else { "Copy table" };
    let source = source.to_owned();
    row()
        .key(anchor.clone())
        .size(24.0, 24.0)
        .center()
        .child(if done { icon(&icons::CHECK, 12.0).color(t.c.primary) } else { icon(&icons::COPY, 12.0).color(t.c.muted_foreground) })
        .radius(4.0)
        .hover(t.c.muted)
        .focusable(true)
        .role("button")
        .label(label)
        .help(label)
        .on_press(move |app: &mut App| app.ui.chat.timeline.table_menu = Some((anchor.clone(), source.clone())))
}

fn copy_table(app: &mut App, tx: &mut Tx, source: &str, text: String) {
    let ui = &mut app.ui.chat.timeline;
    ui.table_menu = None;
    tx.copy(text);
    // The table's source marks it copied, whichever format went to the clipboard.
    ui.copied = Some((source.to_owned(), crate::data::now_ms()));
    tx.wake_after(std::time::Duration::from_millis(super::COPIED_MS as u64));
}

/// serializeTableElementToCsv over a Markdown table: each cell's text, whitespace collapsed,
/// quoted when it holds a quote or a comma.
pub(crate) fn table_csv(source: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let cell = |text: &str| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.contains(['"', ',', '\n']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text }
    };
    let (mut lines, mut row, mut current): (Vec<String>, Vec<String>, Option<String>) = (Vec::new(), Vec::new(), None);
    for event in Parser::new_ext(source, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::TableCell) => current = Some(String::new()),
            Event::End(TagEnd::TableCell) => row.extend(current.take().map(|c| cell(&c))),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) if !row.is_empty() => lines.push(std::mem::take(&mut row).join(",")),
            Event::Text(s) | Event::Code(s) => current.iter_mut().for_each(|c| c.push_str(&s)),
            Event::SoftBreak | Event::HardBreak => current.iter_mut().for_each(|c| c.push(' ')),
            _ => {}
        }
    }
    lines.join("\n")
}

/// The open table copy menu and the expanded diagram, over the chat.
pub fn overlays(app: &App, t: &T) -> Vec<El> {
    let mut layers = Vec::new();
    if let Some((anchor, source)) = app.ui.chat.timeline.table_menu.clone() {
        let csv = source.clone();
        Menu::new("md-table-copy-menu")
            .anchor(anchor)
            .placement(Placement::BottomEnd)
            .open(true)
            .on_close(|app: &mut App| app.ui.chat.timeline.table_menu = None)
            .item(MenuItem::new("Copy as Markdown").on_select_tx(move |app: &mut App, tx: &mut Tx| copy_table(app, tx, &source, source.clone())))
            .item(MenuItem::new("Copy as CSV").on_select_tx(move |app: &mut App, tx: &mut Tx| copy_table(app, tx, &csv, table_csv(&csv))))
            .overlay(&crate::kit::theme(t), &mut layers);
    }
    layers.extend(expanded_diagram(app, t));
    layers
}

const DIAGRAM_STAGE: &str = "diagram-lightbox-stage";

fn close_diagram(app: &mut App) {
    app.ui.chat.timeline.diagram = None;
}

/// How much an expanded diagram's labels grow (rune_kit's 13pt is 1) so the drawing fills the
/// stage as ExpandedImageDialog's `object-contain` does, up to 2.5×. Rune draws a diagram only
/// at its font's size, so this measures it once at the inline size and scales from there.
fn diagram_fit(source: &str, t: &T, w: f32, h: f32) -> f32 {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<((String, u32, u32, bool), f32)>> = const { std::cell::RefCell::new(None) };
    }
    crate::data::memo(&CACHE, (source.to_owned(), w.to_bits(), h.to_bits(), t.dark), || {
        let Some(drawn) = rune_kit::mermaid::drawing(source, &style(t, t.c.foreground), w) else { return 1.0 };
        let [dw, dh] = drawn.size;
        if dw < 1.0 || dh < 1.0 {
            return 1.0;
        }
        ((w / dw).min(h / dh) * 0.98).clamp(1.0, 2.5)
    })
}

/// An expanded diagram (MermaidDiagram's onExpand into ExpandedImageDialog): drawn to fit the
/// stage over the dark backdrop, enlarged when it is small, scrolling when it is taller.
fn expanded_diagram(app: &App, t: &T) -> Option<El> {
    let source = app.ui.chat.timeline.diagram.as_ref()?;
    let [w, h] = rune::memo::layout_size(DIAGRAM_STAGE).filter(|s| s[0] >= 1.0 && s[1] >= 1.0).unwrap_or([960.0, 640.0]);
    let fit = diagram_fit(source, t, w, h);
    let font = rune::TextStyle { size: 13.0 * fit, line_height: 18.0 * fit, ..theme::TEXT_SM };
    let card = rune_kit::mermaid::render(source, &style(t, t.c.foreground).diagram_font(font).diagram_max_width(w).diagram_min_scale(0.0))?;
    let close = el()
        .key("diagram-lightbox-close")
        .size(32.0, 32.0)
        .center()
        .radius(theme::radius::FULL)
        .fill(rune::Color::BLACK.alpha(0.5))
        .hover(rune::Color::BLACK.alpha(0.7))
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label("Close")
        .help("Close")
        .child(icon(&icons::X, 16.0).color(rune::Color::WHITE))
        .on_press(close_diagram);
    let stage = el()
        .key(DIAGRAM_STAGE)
        .w_full()
        .h_full()
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(col().w_full().min_h(h).center().child(card));
    let dialog = el()
        .w_full()
        .h_full()
        .role("dialog")
        .label("Diagram preview")
        .modal(true, close_diagram)
        .child(stage)
        .child(row().pin(None, Some(0.0), Some(0.0), None).child(close));
    Some(el().key("diagram-lightbox").absolute(0.0, 0.0).w_full().h_full().padding(48.0).fill(rune::Color::BLACK.alpha(0.8)).child(dialog))
}

/// Rune's GFM table (web's `.chat-markdown table`): columns sized to their content that shrink,
/// wrapping, no narrower than their longest word. `shown` is how it draws (its formulas in
/// [`math_source`]'s forms), `written` what its copy control copies.
fn table(app: &App, shown: &str, written: &str, t: &T, marks: Option<&Marks>, ink: rune::Color, anchor: String) -> El {
    let table = Markdown::new(shown)
        .selectable(true)
        .highlights(marks_for(marks, shown))
        .on_link_tx(md_links::open)
        .on_link_secondary(md_links::file_menu)
        .link_style(md_links::look(t))
        .link_help(md_links::help)
        .render(&style(t, ink));
    with_copy(app, table, written, anchor, t)
}

/// A Mermaid source drawn as chat draws a ```` ```mermaid ```` fence, or `None` outside the
/// diagrams Rune supports.
pub(crate) fn diagram(source: &str, t: &T) -> Option<El> {
    rune_kit::mermaid::render(source, &style(t, t.c.foreground))
}

pub fn view(app: &App, source: &str, id: &str, t: &T) -> El {
    memoized(app, source, id, t, ink(t), false, false)
}

/// Parsing and highlighting a message is the costliest part of a timeline build, and the view
/// rebuilds at least once a second (relative times), so each message builds once per version.
/// Formulas still typesetting when it built move its version as they finish
/// (`rune_kit::math::collect`).
fn memoized(app: &App, source: &str, id: &str, t: &T, ink: rune::Color, run: bool, live: bool) -> El {
    let key = format!("md-{id}");
    let math = t.math && rune_kit::math::may_have_math(source);
    let version = (source, look(app, t, ink), run, live, media::signature(app, source), math.then(|| rune_kit::math::version(&key)));
    rune::memo(key.clone(), version, || {
        if math {
            rune_kit::math::collect(&key, || build(app, source, id, t, None, ink, run, live))
        } else {
            build(app, source, id, t, None, ink, run, live)
        }
    })
}

thread_local! {
    /// The fold and wrap toggles' stamp, once per commit: (commit, set sizes, stamp).
    static TOGGLES: Cell<(u64, (usize, usize), u64)> = const { Cell::new((0, (0, 0), 0)) };
}

/// What every message's Markdown reads of the app beside its own text: the theme, its ink, the
/// toggled folds, wraps and diagrams, the wordWrap setting and a code block's Copied tick.
fn look(app: &App, t: &T, ink: rune::Color) -> u64 {
    use std::hash::{Hash, Hasher};
    let ui = &app.ui.chat.timeline;
    let commit = rune::commit_generation();
    let sizes = (ui.expanded.len(), ui.wrapped.len());
    let toggles = TOGGLES.with(|cell| {
        let (at, sized, stamp) = cell.get();
        if commit != 0 && at == commit && sized == sizes {
            return stamp;
        }
        let stamp = set_stamp(&ui.expanded) ^ set_stamp(&ui.wrapped).rotate_left(17);
        cell.set((commit, sizes, stamp));
        stamp
    });
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let c = &t.c;
    for color in [c.foreground, c.background, c.muted_foreground, c.info_foreground, c.border, c.primary, c.secondary, c.input, c.muted, c.destructive, c.message_foreground, ink] {
        [color.r, color.g, color.b, color.a].map(f32::to_bits).hash(&mut h);
    }
    (toggles, t.dark, t.code.to_bits(), t.math, crate::settings::value(app, "wordWrap").as_bool()).hash(&mut h);
    ui.copied.as_ref().filter(|(copied, _)| super::copied(app, copied)).map(|(copied, _)| copied).hash(&mut h);
    h.finish()
}

/// A set of strings' hash, whatever order it iterates in.
fn set_stamp(set: &std::collections::HashSet<String>) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault};
    let hasher = BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default();
    set.iter().map(|k| hasher.hash_one(k)).fold(set.len() as u64, |acc, x| acc ^ x.rotate_left(1).wrapping_add(x))
}

/// What a message's Markdown reads beyond its source and the theme (pictures, typeset math),
/// for its timeline row's memo version.
pub(super) fn signals(app: &App, source: &str) -> (String, u64) {
    (media::signature(app, source), super::math::signature(app, source))
}

/// A reply, with find-in-thread matches painted (rows with marks build fresh while the bar is
/// open), its text a quote source for the Cite toolbar; once finished, its shell code blocks can
/// run in the thread's terminal. Until then it streams: its settled blocks are reused.
pub fn reply(app: &App, source: &str, id: &str, t: &T, marks: Option<&Marks>, run: bool) -> El {
    let body = match marks {
        None => memoized(app, source, id, t, ink(t), run, !run),
        Some(_) => build(app, source, id, t, marks, ink(t), run, !run),
    };
    super::citation::source(id, body)
}

/// MarkdownCodeBlock `canRun`: a closed shell fence holding one visible command line. Control
/// and format characters (bidi overrides, zero-width) could make the shown command differ from
/// what the terminal receives.
fn runnable(language: &str, code: &str, closed: bool) -> bool {
    let format = |c: char| matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}');
    let command = code.trim();
    closed
        && matches!(language, "sh" | "bash" | "zsh" | "fish" | "shell" | "powershell" | "pwsh")
        && !command.is_empty()
        && !command.ends_with('\\')
        && !code.chars().any(|c| c.is_control() || format(c))
}

/// A user message in its bubble's ink, each newline a line break (ChatMarkdown `lineBreaks`).
pub fn user(app: &App, text: &str, id: &str, t: &T, marks: Option<&Marks>) -> El {
    let source = user_source(text);
    match marks {
        None => memoized(app, &source, id, t, t.c.message_foreground, false, false),
        Some(_) => build(app, &source, id, t, marks, t.c.message_foreground, false, false),
    }
}

/// `text` with every newline outside a code fence made a hard break; find counts matches in this.
pub fn user_source(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let opens = ["```", "~~~"].into_iter().find(|m| line.trim_start().starts_with(*m));
        match (fence, opens) {
            (None, Some(marker)) => fence = Some(marker),
            (Some(open), Some(marker)) if open == marker => fence = None,
            (None, None) => {
                if let Some(body) = line.strip_suffix('\n').filter(|b| !b.trim().is_empty()) {
                    out.push_str(body.trim_end_matches('\r'));
                    out.push_str("  \n");
                    continue;
                }
            }
            _ => {}
        }
        out.push_str(line);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build(app: &App, source: &str, id: &str, t: &T, marks: Option<&Marks>, ink: rune::Color, run: bool, live: bool) -> El {
    let out = render(&Cx { app, id, t, marks, ink, run, live }, source, "");
    if source.is_empty() {
        return out.child(icon(&icons::ELLIPSIS, 16.0).color(t.c.muted_foreground));
    }
    out
}

/// What every block of one message draws with.
struct Cx<'a> {
    app: &'a App,
    id: &'a str,
    t: &'a T,
    marks: Option<&'a Marks<'a>>,
    ink: rune::Color,
    /// A finished reply: its shell fences can run in the terminal.
    run: bool,
    /// A reply still streaming.
    live: bool,
}

/// `source` as its blocks: runs of prose and code as rune_kit Markdown, between them the blocks
/// that draw on their own. `scope` tells a nested run's keys apart; the top level's is empty, so
/// its fences stay `{id}-fence-{n}`.
fn render(cx: &Cx, source: &str, scope: &str) -> El {
    let (app, id, t) = (cx.app, cx.id, cx.t);
    let mut out = col().w_full().gap(10.4);
    let mut run = Run::default();
    let (mut fences, mut details, mut nested) = (0, 0, 0);
    for part in parts(source) {
        let alone = match part {
            Part::Prose { start, text } => {
                out = prose(cx, &mut run, out, &text, &format!("{id}-{scope}{start}"));
                continue;
            }
            Part::Fence { language, code, closed } => {
                fences += 1;
                let key = format!("{id}-fence-{scope}{}", fences - 1);
                if t.math && closed && language == "math" {
                    // Find counts matches in the TeX source, so a marked message keeps it.
                    match cx.marks {
                        None => run.math(&code),
                        Some(_) => run.prose(&super::math::display(&code)),
                    }
                    continue;
                }
                // rune_kit's diff card can't wrap on its own toggle, so a diff draws alone.
                if !(language.eq_ignore_ascii_case("diff") || language.eq_ignore_ascii_case("patch")) {
                    run.fence(cx, &language, &code, closed, key);
                    continue;
                }
                diff(cx, &language, &code, closed, key)
            }
            Part::Alert { kind, body } => {
                nested += 1;
                alert(kind, render(cx, &body, &format!("{scope}a{nested}.")), t)
            }
            Part::Details { summary, open, body } => {
                details += 1;
                let key = format!("{id}-details-{scope}{}", details - 1);
                // `expanded` holds the blocks toggled away from how they were written.
                let open = open != app.ui.chat.timeline.expanded.contains(&key);
                nested += 1;
                let body = open.then(|| render(cx, &body, &format!("{scope}d{nested}.")));
                disclosure(&summary, key, open, body, t)
            }
            Part::Template(template) => template_card(&template, !matches!(app.frame_route(), crate::Route::LinkedThread(_)), t),
        };
        out = run.flush(cx, out, false).child(alone);
    }
    run.flush(cx, out, scope.is_empty())
}

/// A diff fence: MarkdownCodeBlock's card around rune_kit's diff, wrapping on its own toggle.
fn diff(cx: &Cx, language: &str, code: &str, closed: bool, key: String) -> El {
    let (app, t) = (cx.app, cx.t);
    // `wrapped` holds the blocks toggled away from the wordWrap setting.
    let wrap = (crate::settings::value(app, "wordWrap").as_bool() != Some(false)) != app.ui.chat.timeline.wrapped.contains(&key);
    let copied = app.ui.chat.timeline.copied.as_ref().filter(|(c, _)| super::copied(app, c)).map(|(c, _)| c.as_str());
    let head = fence_head(language, code, &key, wrap, cx.run && runnable(language, code, closed), None, t, copied);
    let fenced = format!("```{language}\n{code}\n```");
    let code_view = Markdown::new(fenced.clone()).selectable(true).highlights(marks_for(cx.marks, &fenced)).scroll_wide(!wrap).render(&run_style(t, cx.ink));
    framed(key, head, code_view, t)
}

/// The diagram/code switch of a Mermaid fence; `key` in `expanded` shows its code.
fn view_toggle(t: &T, key: String, showing_code: bool) -> El {
    let label = if showing_code { "Show diagram" } else { "Show code" };
    row()
        .size(24.0, 24.0)
        .center()
        .child(icon(if showing_code { &icons::WORKFLOW } else { &icons::CODE }, 12.0).color(t.c.muted_foreground))
        .radius(6.0)
        .hover(t.c.muted)
        .focusable(true)
        .role("button")
        .label(label)
        .help(label)
        .on_press(move |app: &mut App| {
            let expanded = &mut app.ui.chat.timeline.expanded;
            if !expanded.remove(&key) {
                expanded.insert(key.clone());
            }
        })
}

/// MermaidDiagram's message when a render fails without one of its own.
const DIAGRAM_ERROR: &str = "The diagram could not be rendered.";

/// A GitHub alert (`> [!NOTE]`), GITHUB_ALERT_PRESENTATIONS.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl Alert {
    fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "note" => Self::Note,
            "tip" => Self::Tip,
            "important" => Self::Important,
            "warning" => Self::Warning,
            "caution" => Self::Caution,
            _ => return None,
        })
    }

    /// The label, its icon, the rule's color and the title's.
    fn look(self, dark: bool) -> (&'static str, &'static rune::Icon, rune::Color, rune::Color) {
        use crate::theme::tw;
        let pick = |light, dark_ink| if dark { dark_ink } else { light };
        match self {
            Self::Note => ("Note", &icons::INFO, tw::BLUE_500, pick(tw::BLUE_600, tw::BLUE_400)),
            Self::Tip => ("Tip", &icons::LIGHTBULB, tw::EMERALD_500, pick(tw::EMERALD_600, tw::EMERALD_400)),
            Self::Important => ("Important", &icons::MESSAGE_SQUARE_WARNING, tw::PURPLE_500, pick(tw::PURPLE_600, tw::PURPLE_400)),
            Self::Warning => ("Warning", &icons::TRIANGLE_ALERT, tw::AMBER_500, pick(tw::AMBER_600, tw::AMBER_500)),
            Self::Caution => ("Caution", &icons::OCTAGON_ALERT, tw::RED_500, pick(tw::RED_600, tw::RED_400)),
        }
    }
}

/// ChatMarkdown's `blockquote` for an alert: a colored rule, its icon and label over the body.
fn alert(kind: Alert, body: El, t: &T) -> El {
    let (label, glyph, rule, ink) = kind.look(t.dark);
    row()
        .w_full()
        .py(4.0)
        .role("note")
        .child(el().w(2.0).self_stretch().fill(rule.alpha_mul(0.7)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .pl(12.0)
                .gap(4.0)
                .child(row().gap(6.0).center_y().child(icon(glyph, 14.0).color(ink)).child(text(label).font(theme::weight(theme::TEXT_SM.lh(22.75), theme::MEDIUM)).color(ink)))
                .child(body),
        )
}

/// MarkdownDetails: the summary between rules, pressed to show or hide what it holds.
fn disclosure(summary: &str, key: String, open: bool, body: Option<El>, t: &T) -> El {
    let rule = || el().w_full().h(1.0).fill(t.c.border.alpha_mul(0.6));
    let toggle = key.clone();
    let head = row()
        .w_full()
        .gap(8.0)
        .py(8.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(summary.to_owned())
        .on_press(move |app: &mut App| super::toggle(app, &toggle))
        .child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 16.0).color(t.c.muted_foreground))
        .child(text(summary.to_owned()).font(theme::SM_MEDIUM).color(t.c.foreground).shrink().min_w(0.0));
    col()
        .key(key)
        .w_full()
        .child(rule())
        .child(head)
        .children(body.map(|b| col().w_full().pl(24.0).pb(12.0).child(b)))
        .child(rule())
}

/// CodexArtifactTemplateCard: the template's kind icon, name and kind, and "Use template".
fn template_card(template: &Template, usable: bool, t: &T) -> El {
    let badge = el()
        .pin(None, None, Some(-4.0), Some(-4.0))
        .size(16.0, 16.0)
        .center()
        .radius(theme::radius::FULL)
        .border(1.0, t.c.background)
        .fill(t.c.primary)
        .child(icon(&icons::SPARKLES, 10.0).color(t.c.primary_foreground));
    let tile = el()
        .size(36.0, 36.0)
        .center()
        .radius(8.0)
        .border(1.0, t.c.border.alpha_mul(0.7))
        .fill(t.c.background)
        .child(icon(template.icon(), 20.0).color(t.c.muted_foreground))
        .child(badge);
    let chosen = template.clone();
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .px(12.0)
        .py(10.0)
        .radius(12.0)
        .border(1.0, t.c.border.alpha_mul(0.7))
        .fill(t.c.card.alpha_mul(0.6))
        .role("group")
        .label(format!("{} template", template.display_name))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .child(tile)
                .child(
                    col()
                        .shrink()
                        .min_w(0.0)
                        .child(text(template.display_name.clone()).font(theme::SM_MEDIUM).color(t.c.foreground).truncate())
                        .child(text(template.kind_label()).font(theme::TEXT_XS).color(t.c.muted_foreground)),
                ),
        )
        .children(usable.then(|| crate::kit::Button::new("Use template").variant("outline").size("sm").build(t).on_press(move |app: &mut App| use_template(app, &chosen))))
}

/// `insertArtifactTemplate`: the template's prompt at the end of the draft, unless it already
/// ends with it.
fn use_template(app: &mut App, template: &Template) {
    let prompt = template.use_prompt();
    let route = crate::chat::composer::route(app);
    let key = crate::chat::composer::draft_key(app, &route);
    let draft = app.ui.chat.composer.drafts.get(&key).map(|d| d.edit.text.clone()).unwrap_or_default();
    let trimmed = draft.trim_end();
    let ends_with_prompt = trimmed.strip_suffix(prompt.as_str()).is_some_and(|before| before.is_empty() || before.ends_with(char::is_whitespace));
    // An open question's answer takes the prompt instead, unless it is being sent.
    if crate::chat::timeline::question::active(app).is_some() {
        if !crate::chat::composer::insert_answer_text(app, &prompt, "Unable to add to chat") {
            return;
        }
    } else if !ends_with_prompt {
        let gap = if draft.is_empty() || draft.ends_with(char::is_whitespace) { "" } else { " " };
        crate::chat::composer::append_with_chips(app, &prompt, &[], gap);
    }
    crate::chat::composer::focus(app, &route);
}

/// A run of a message's Markdown that draws on its own.
#[derive(Debug, PartialEq)]
enum Part {
    /// Plain Markdown from line `start`, its Codex inline directives already rendered.
    Prose { start: usize, text: String },
    Fence { language: String, code: String, closed: bool },
    Alert { kind: Alert, body: String },
    Details { summary: String, open: bool, body: String },
    Template(Template),
}

fn fence_marker(line: &str) -> Option<&'static str> {
    let line = line.trim_start();
    ["```", "~~~"].into_iter().find(|m| line.starts_with(m))
}

/// A blockquote line's content past its `>` and one space.
fn quoted(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let rest = rest.strip_prefix('>')?;
    Some(rest.strip_prefix([' ', '\t']).unwrap_or(rest))
}

/// remarkGithubAlerts: a quote that opens with a line of just `[!NOTE]` (any case).
fn alert_marker(line: &str) -> Option<Alert> {
    let name = quoted(line)?.trim_end().strip_prefix("[!")?.strip_suffix(']')?;
    Alert::parse(name)
}

fn opens_details(line: &str) -> bool {
    let line = line.trim_start_matches(' ');
    line.get(..8).is_some_and(|tag| tag.eq_ignore_ascii_case("<details")) && line.as_bytes().get(8).is_some_and(|b| *b == b'>' || b.is_ascii_whitespace())
}

/// How many `<details>` a line opens less those it closes.
fn details_depth(line: &str) -> isize {
    let lower = line.to_ascii_lowercase();
    let opens = lower.match_indices("<details").filter(|(i, _)| lower.as_bytes().get(i + 8).is_some_and(|b| *b == b'>' || b.is_ascii_whitespace())).count();
    opens as isize - lower.matches("</details>").count() as isize
}

/// A `<details>` block's summary ("Details" without one), whether it is written open, and the
/// Markdown inside it.
fn details_block(block: &str) -> (String, bool, String) {
    let block = block.trim_start_matches(' ');
    let tag_end = block.find('>').unwrap_or(block.len());
    let open = block[8.min(tag_end)..tag_end].split_whitespace().any(|a| a.get(..4).is_some_and(|n| n.eq_ignore_ascii_case("open")) && matches!(a.as_bytes().get(4), None | Some(b'=')));
    let mut inner = block.get(tag_end + 1..).unwrap_or("");
    if let Some(close) = inner.to_ascii_lowercase().rfind("</details>") {
        inner = &inner[..close];
    }
    let lower = inner.to_ascii_lowercase();
    let (summary, body) = match (lower.find("<summary"), lower.find("</summary>")) {
        (Some(from), Some(to)) if from < to => {
            let text_from = inner[from..to].find('>').map_or(to, |k| from + k + 1);
            (plain_html(&inner[text_from..to]), format!("{}{}", &inner[..from], &inner[to + "</summary>".len()..]))
        }
        _ => (String::new(), inner.to_owned()),
    };
    let summary = if summary.trim().is_empty() { "Details".to_owned() } else { summary.trim().to_owned() };
    (summary, open, body.trim_start_matches(['\r', '\n']).to_owned())
}

/// HTML's text: tags dropped, the common entities read.
fn plain_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ").replace("&amp;", "&")
}

/// A message's blocks: fences, GitHub alerts, `<details>` and artifact templates split out, the
/// rest prose with its inline directives rendered. Runs inside the memoized build, so once per
/// message version.
fn parts(source: &str) -> Vec<Part> {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut out = Vec::new();
    let flush = |out: &mut Vec<Part>, from: usize, to: usize| {
        let text = lines[from..to].concat();
        if !text.trim().is_empty() {
            out.push(Part::Prose { start: from, text: directives(&text).into_owned() });
        }
    };
    let (mut start, mut i) = (0, 0);
    while i < lines.len() {
        let line = lines[i];
        if let Some(marker) = fence_marker(line) {
            flush(&mut out, start, i);
            let language = line.trim_start().trim_start_matches(marker).split_whitespace().next().unwrap_or("").to_owned();
            let code_start = i + 1;
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with(marker) {
                i += 1;
            }
            let closed = i < lines.len();
            let code = lines[code_start..i].concat().trim_end_matches('\n').to_owned();
            out.push(Part::Fence { language, code, closed });
            i = (i + 1).min(lines.len());
        } else if let Some(kind) = alert_marker(line) {
            flush(&mut out, start, i);
            let mut body = String::new();
            i += 1;
            while let Some(rest) = lines.get(i).and_then(|l| quoted(l)) {
                body.push_str(rest);
                i += 1;
            }
            out.push(Part::Alert { kind, body });
        } else if opens_details(line) {
            flush(&mut out, start, i);
            let from = i;
            let mut depth = 0;
            while i < lines.len() {
                depth += details_depth(lines[i]);
                i += 1;
                if depth <= 0 {
                    break;
                }
            }
            let (summary, open, body) = details_block(&lines[from..i].concat());
            out.push(Part::Details { summary, open, body });
        } else if let Some(template) = template_line(line) {
            flush(&mut out, start, i);
            out.push(Part::Template(template));
            i += 1;
        } else {
            i += 1;
            continue;
        }
        start = i;
    }
    flush(&mut out, start, lines.len());
    out
}

const CITATION: &str = "codex-file-citation";
const FOLLOW_UP: &str = "codex-followup";
const TEMPLATE: &str = "artifact-template";

/// An artifact template a Codex reply offers (CodexArtifactTemplate).
#[derive(Clone, Debug, PartialEq)]
struct Template {
    kind: &'static str,
    display_name: String,
    skill_name: String,
}

/// Each artifact kind, its presentation label, its icon, and its use prompt around the skill.
static TEMPLATE_KINDS: [(&str, &str, &rune::Icon, &str, &str); 10] = [
    ("document", "Document template", &icons::FILE_TEXT, "Create a document using this ", " about…"),
    ("presentation", "Presentation template", &icons::PRESENTATION, "Create a presentation using the ", " template about…"),
    ("spreadsheet", "Spreadsheet template", &icons::FILE_SPREADSHEET, "Create a spreadsheet using this ", " about…"),
    ("site", "Site template", &icons::GLOBE, "Create a Site using this ", " about…"),
    ("google-docs", "Google Doc template", &icons::FILE_TEXT, "Create a Google Doc using this ", " about…"),
    ("google-slides", "Google Slides template", &icons::PRESENTATION, "Create a Google Slides presentation using this ", " about…"),
    ("google-sheets", "Google Sheet template", &icons::FILE_SPREADSHEET, "Create a Google Sheet using this ", " about…"),
    ("image", "Image template", &icons::IMAGE, "Create an image using this ", " of…"),
    ("email", "Email template", &icons::MAIL, "Draft an email using this ", " about…"),
    ("slack", "Slack template", &icons::MESSAGE_SQUARE, "Draft a Slack message using this ", " about…"),
];

impl Template {
    fn entry(&self) -> &'static (&'static str, &'static str, &'static rune::Icon, &'static str, &'static str) {
        TEMPLATE_KINDS.iter().find(|k| k.0 == self.kind).unwrap_or(&TEMPLATE_KINDS[0])
    }

    /// codexArtifactTemplatePresentationLabel.
    fn kind_label(&self) -> &'static str {
        self.entry().1
    }

    fn icon(&self) -> &'static rune::Icon {
        self.entry().2
    }

    /// codexArtifactTemplateUsePrompt.
    fn use_prompt(&self) -> String {
        let (_, _, _, before, after) = self.entry();
        format!("{before}${}{after}", self.skill_name)
    }

    /// resolveCodexArtifactTemplate.
    fn resolve(attrs: &[(String, String)]) -> Option<Self> {
        let kind = TEMPLATE_KINDS.iter().find(|k| Some(k.0) == attr(attrs, "artifact_kind"))?.0;
        let display_name = attr(attrs, "display_name")?.trim();
        let directory = attr(attrs, "skill_directory")?;
        let skill_name = attr(attrs, "skill_name")?;
        let gallery_ok = attr(attrs, "gallery_kind").is_none_or(|g| matches!(g, "imagegen" | "product-design"));
        (!display_name.is_empty() && absolute_directory(directory) && skill_name.starts_with("artifact-template-") && gallery_ok)
            .then(|| Template { kind, display_name: display_name.to_owned(), skill_name: skill_name.to_owned() })
    }
}

fn absolute_directory(path: &str) -> bool {
    let b = path.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let unc = |sep: char| {
        let prefix = if sep == '\\' { "\\\\" } else { "//" };
        path.strip_prefix(prefix).is_some_and(|rest| {
            let mut parts = rest.splitn(3, sep);
            parts.next().is_some_and(|p| !p.is_empty()) && parts.next().is_some_and(|p| !p.is_empty())
        })
    };
    (path.starts_with('/') && !path.starts_with("//")) || drive || unc('\\') || unc('/')
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// A line holding only an `::artifact-template{…}` that resolves.
fn template_line(line: &str) -> Option<Template> {
    let line = line.trim_end_matches(['\n', '\r']);
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let tail = rest.strip_prefix("::")?.strip_prefix(TEMPLATE)?;
    let (_, attrs, used) = directive_tail(tail)?;
    if !tail[used..].trim().is_empty() {
        return None;
    }
    Template::resolve(&attrs?)
}

/// The byte past the `]` closing the `[` at `open`, escapes skipped and nesting counted; none
/// past a blank line.
fn closing_bracket(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            b'\n' if b.get(i + 1) == Some(&b'\n') => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

/// A directive's tail after its name: the `[label]` and `{attributes}` it has, and how many
/// bytes they take. `None` when the name runs on (`:codex-followup-extra`).
fn directive_tail(s: &str) -> Option<(Option<&str>, Option<Vec<(String, String)>>, usize)> {
    if s.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let mut used = 0;
    let mut label = None;
    if s.starts_with('[') {
        match closing_bracket(s.as_bytes(), 0) {
            Some(close) => {
                label = Some(&s[1..close]);
                used = close + 1;
            }
            None => return Some((None, None, 0)),
        }
    }
    let attrs = match s[used..].starts_with('{').then(|| attributes(&s[used..])).flatten() {
        Some((attrs, n)) => {
            used += n;
            Some(attrs)
        }
        None => None,
    };
    Some((label, attrs, used))
}

/// A directive's `{key="value" key=value key #id .class}` and the bytes it takes, values raw.
fn attributes(s: &str) -> Option<(Vec<(String, String)>, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    let key_byte = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b':' | b'.' | b'-');
    let bare_byte = |c: u8| !c.is_ascii_whitespace() && !matches!(c, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`' | b'}');
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        match *b.get(i)? {
            b'}' => return Some((out, i + 1)),
            b'#' | b'.' => {
                let name = if b[i] == b'#' { "id" } else { "class" };
                let from = i + 1;
                i = from;
                while i < b.len() && bare_byte(b[i]) {
                    i += 1;
                }
                if i == from {
                    return None;
                }
                out.push((name.to_owned(), s[from..i].to_owned()));
            }
            _ => {
                let from = i;
                while i < b.len() && key_byte(b[i]) {
                    i += 1;
                }
                if i == from {
                    return None;
                }
                let key = s[from..i].to_owned();
                let mut j = i;
                while j < b.len() && matches!(b[j], b' ' | b'\t') {
                    j += 1;
                }
                if b.get(j) != Some(&b'=') {
                    out.push((key, String::new()));
                    continue;
                }
                i = j + 1;
                while i < b.len() && matches!(b[i], b' ' | b'\t') {
                    i += 1;
                }
                let value = match *b.get(i)? {
                    q @ (b'"' | b'\'') => {
                        let close = i + 1 + s[i + 1..].find(q as char)?;
                        let value = &s[i + 1..close];
                        i = close + 1;
                        value
                    }
                    _ => {
                        let from = i;
                        while i < b.len() && bare_byte(b[i]) {
                            i += 1;
                        }
                        if i == from {
                            return None;
                        }
                        &s[from..i]
                    }
                };
                out.push((key, value.to_owned()));
            }
        }
    }
}

/// `positiveInteger`: a whole number above zero.
fn positive(value: &str) -> Option<u64> {
    let n: f64 = value.trim().parse().ok()?;
    (n > 0.0 && n.fract() == 0.0 && n <= 9_007_199_254_740_991.0).then_some(n as u64)
}

/// `codexFileCitationMarkdown`: `[basename](<path#Lline>)`, the label escaped and the path
/// encoded so Markdown reads it back unchanged.
fn citation_markdown(path: &str, line: Option<&str>) -> String {
    let normalized = path.replace('\\', "/");
    let normalized = normalized.trim_end_matches('/');
    let base = normalized.rsplit('/').next().unwrap_or("");
    let label = [base, normalized, "File"].into_iter().find(|v| !v.is_empty()).unwrap_or("File");
    let mut href = path.replace('%', "%25").replace('#', "%23").replace('?', "%3F");
    if let Some(n) = line.and_then(positive) {
        href.push_str(&format!("#L{n}"));
    }
    let mut escaped = String::with_capacity(label.len());
    for c in label.chars() {
        if matches!(c, '\\' | '[' | ']' | '*' | '_' | '`' | '<' | '&') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let dest = href.replace('\\', "%5C").replace('<', "%3C").replace('>', "%3E").replace('\r', "%0D").replace('\n', "%0A");
    format!("[{escaped}](<{dest}>)")
}

/// The Markdown a text directive at `at` (its `:`) shows as, and the byte past it: a file
/// citation's file link (not inside a link's text) or a follow-up's label. Malformed ones stay.
fn directive_at(text: &str, at: usize, in_link: bool) -> Option<(usize, String)> {
    let rest = &text[at + 1..];
    let name = [CITATION, FOLLOW_UP].into_iter().find(|n| rest.starts_with(n))?;
    let tail = at + 1 + name.len();
    let (label, attrs, used) = directive_tail(&text[tail..])?;
    let attrs = attrs?;
    let end = tail + used;
    if name == CITATION {
        let path = attr(&attrs, "path")?.trim();
        return (!in_link && !path.is_empty()).then(|| (end, citation_markdown(path, attr(&attrs, "line_range_start"))));
    }
    let label = label?;
    let has_text = label.chars().any(|c| !c.is_whitespace() && !matches!(c, '*' | '_' | '`' | '~'));
    (has_text && attr(&attrs, "prompt").is_some_and(|p| !p.trim().is_empty())).then(|| (end, label.to_owned()))
}

/// `renderCodexInlineDirectivesAsMarkdown` on fence-free Markdown: file citations as file links,
/// follow-ups as their labels. Those in code spans, escaped, or (citations) in a link's text
/// stay as written.
fn directives(text: &str) -> Cow<'_, str> {
    if !text.contains(":codex-") {
        return Cow::Borrowed(text);
    }
    let b = text.as_bytes();
    let mut out = String::new();
    let (mut i, mut copied, mut link_end) = (0, 0, 0);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'`' => {
                let run = b[i..].iter().take_while(|c| **c == b'`').count();
                let fence = &text[i..i + run];
                let mut close = None;
                let mut j = i + run;
                while let Some(k) = text[j..].find(fence).map(|k| j + k) {
                    let after = k + run;
                    if b.get(after) != Some(&b'`') {
                        close = Some(after);
                        break;
                    }
                    j = after + b[after..].iter().take_while(|c| **c == b'`').count();
                }
                i = close.unwrap_or(i + run);
            }
            b'[' if i >= link_end => {
                if let Some(close) = closing_bracket(b, i)
                    && matches!(b.get(close + 1), Some(b'(' | b'['))
                {
                    link_end = close;
                }
                i += 1;
            }
            b':' if i == 0 || b[i - 1] != b':' => match directive_at(text, i, i < link_end) {
                Some((end, shown)) => {
                    out.push_str(&text[copied..i]);
                    out.push_str(&shown);
                    copied = end;
                    i = end;
                }
                None => i += 1,
            },
            _ => i += 1,
        }
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// `renderCodexDirectivesForCopy`: a message as Copy writes it, its Codex directives as they
/// show (file links, follow-up labels, "Name (Kind template)"); fences stay as written.
pub fn for_copy(text: &str) -> Cow<'_, str> {
    if !text.contains(":codex-") && !text.contains("::artifact-template") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        if let Some(open) = fence {
            out.push_str(line);
            if line.trim_start().starts_with(open) {
                fence = None;
            }
            continue;
        }
        let template = template_line(line);
        let marker = fence_marker(line);
        if template.is_none() && marker.is_none() {
            run.push_str(line);
            continue;
        }
        out.push_str(&directives(&run));
        run.clear();
        match template {
            Some(template) => {
                out.push_str(&format!("{} ({})", template.display_name, template.kind_label()));
                if line.ends_with('\n') {
                    out.push('\n');
                }
            }
            None => {
                fence = marker;
                out.push_str(line);
            }
        }
    }
    out.push_str(&directives(&run));
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::{Alert, Part, Template, citation_markdown, directives, for_copy, parts, runnable, table_csv, user_source};
    use crate::chat::timeline::md_links::{Target, classify};

    #[test]
    fn a_table_copies_as_csv_from_its_cells_text() {
        let table = "| Name | Note |\n| --- | --- |\n| **a** | `x, y` |\n| [b](https://e.com) | say \"hi\" |\n| c \\| d |  spaced   out |";
        assert_eq!(table_csv(table), "Name,Note\na,\"x, y\"\nb,\"say \"\"hi\"\"\"\nc | d,spaced out");
    }

    #[test]
    fn only_a_closed_one_line_shell_fence_runs() {
        assert!(runnable("bash", "npm test", true));
        assert!(runnable("pwsh", "  Get-ChildItem  ", true));
        assert!(!runnable("bash", "npm test", false), "FAILED: a fence still streaming");
        assert!(!runnable("python", "print(1)", true));
        assert!(!runnable("sh", "   ", true));
        assert!(!runnable("sh", "make \\", true), "FAILED: a continuation waits for more input");
        assert!(!runnable("sh", "cd a\nmake", true), "FAILED: a newline is a control character");
        assert!(!runnable("sh", "rm -rf \u{202e}fdsa", true), "FAILED: a bidi override hides the real command");
        assert!(!runnable("sh", "ls\u{200b}", true));
    }

    const FILE_CITATION: &str = ":codex-file-citation{path=\"outputs/report.xlsx\" purpose=\"output\"}";
    const FOLLOW_UP: &str = ":codex-followup[Prepare print version]{prompt=\"Prepare the document for printing.\"}";
    const ARTIFACT: &str = "::artifact-template{skill_name=\"artifact-template-hello-world\" skill_directory=\"/Users/test/.codex/skills/artifact-template-hello-world\" display_name=\"Hello World\" artifact_kind=\"document\"}";

    #[test]
    fn user_text_keeps_its_line_breaks_outside_code() {
        assert_eq!(user_source("a\nb"), "a  \nb");
        assert_eq!(user_source("a\n\nb\n"), "a  \n\nb  \n");
        assert_eq!(user_source("x\n```\nfn a()\nfn b()\n```\ny"), "x  \n```\nfn a()\nfn b()\n```\ny");
        assert_eq!(user_source("~~~\n```\n~~~\nz"), "~~~\n```\n~~~\nz");
    }

    #[test]
    fn alerts_and_details_split_out_of_prose() {
        let source = "Intro\n> [!warning]\n> Back up first.\n>\n> Then run it.\n\n<details open>\n<summary>Logs <b>(3)</b></summary>\n\n```sh\nls\n```\n</details>\nAfter\n";
        assert_eq!(parts(source), vec![
            Part::Prose { start: 0, text: "Intro\n".into() },
            Part::Alert { kind: Alert::Warning, body: "Back up first.\n\nThen run it.\n".into() },
            Part::Details { summary: "Logs (3)".into(), open: true, body: "```sh\nls\n```\n".into() },
            Part::Prose { start: 13, text: "After\n".into() },
        ]);
        // Only a marker alone on its line makes an alert; other quotes stay Markdown.
        for quote in ["> [!NOTE] inline", "> plain quote", "> [!TODO]"] {
            assert_eq!(parts(quote), vec![Part::Prose { start: 0, text: quote.into() }]);
        }
        assert_eq!(parts(">[!Tip]"), vec![Part::Alert { kind: Alert::Tip, body: String::new() }]);
        // A summary defaults to "Details"; an unclosed block runs to the end, as it streams.
        assert_eq!(parts("<details>\nhidden\n</details>"), vec![Part::Details { summary: "Details".into(), open: false, body: "hidden\n".into() }]);
        assert_eq!(parts("<details>\n<summary>S</summary>\nbody"), vec![Part::Details { summary: "S".into(), open: false, body: "body".into() }]);
        let nested = "<details><summary>Outer</summary>\n\n<details><summary>Inner</summary>\nx\n</details>\n</details>\ntail";
        let Part::Details { summary, body, .. } = &parts(nested)[0] else { panic!("not details") };
        assert_eq!((summary.as_str(), body.as_str()), ("Outer", "<details><summary>Inner</summary>\nx\n</details>\n"));
        assert_eq!(parts(nested)[1], Part::Prose { start: 6, text: "tail".into() });
    }

    #[test]
    fn fences_split_out_closed_or_still_streaming() {
        assert_eq!(parts("```bash\nnpm test\n```")[0], Part::Fence { language: "bash".into(), code: "npm test".into(), closed: true });
        assert_eq!(parts("```sh\nls")[0], Part::Fence { language: "sh".into(), code: "ls".into(), closed: false });
    }

    #[test]
    fn codex_directives_render_as_their_markdown() {
        assert_eq!(directives(&format!("Created {FILE_CITATION}.")), "Created [report.xlsx](<outputs/report.xlsx>).");
        assert_eq!(
            directives(&format!("- {FOLLOW_UP}\n- :codex-followup[Review **document**]{{prompt=\"Review it.\"}}")),
            "- Prepare print version\n- Review **document**"
        );
        for kept in [
            "Meeting at 10:30".to_owned(),
            ":::note\ncontent\n:::".to_owned(),
            ":codex-file-citation-extra{path=\"outputs/report.xlsx\"}".to_owned(),
            ":codex-followup-extra[Label]{prompt=\"Prompt\"}".to_owned(),
            ":codex-file-citation{purpose=\"output\"}".to_owned(),
            ":codex-followup[Prepare print version]".to_owned(),
            ":codex-followup[ ]{prompt=\"Prepare the document for printing.\"}".to_owned(),
            format!("\\{FILE_CITATION}"),
            format!("`{FILE_CITATION}`"),
            format!("[See {FILE_CITATION}](https://example.com)"),
        ] {
            assert_eq!(directives(&kept), kept);
        }
        // regression: #12243 copied Codex citations keep their backslashes
        for path in ["C:\\Users\\test\\[draft]\\report.md", "/tmp/report%5C.md"] {
            let markdown = citation_markdown(path, Some("7"));
            let dest = markdown.split_once("](<").and_then(|(_, d)| d.strip_suffix(">)")).unwrap();
            assert_eq!(classify(dest), Target::File { path: path.to_owned(), line: Some(7) });
        }
        assert_eq!(citation_markdown("a/b_c*.md", Some("0")), "[b\\_c\\*.md](<a/b_c*.md>)");
    }

    #[test]
    fn artifact_templates_become_cards_and_copy_as_their_names() {
        let template = Template { kind: "document", display_name: "Hello World".into(), skill_name: "artifact-template-hello-world".into() };
        assert_eq!(parts(&format!("Before\n\n{ARTIFACT}\n\nAfter")), vec![
            Part::Prose { start: 0, text: "Before\n\n".into() },
            Part::Template(template.clone()),
            Part::Prose { start: 3, text: "\nAfter".into() },
        ]);
        assert_eq!(template.use_prompt(), "Create a document using this $artifact-template-hello-world about…");
        let malformed = "::artifact-template{display_name=\"Hello World\"}";
        assert_eq!(parts(malformed), vec![Part::Prose { start: 0, text: malformed.into() }]);
        assert_eq!(
            for_copy(&format!("Created {FILE_CITATION}.\n\n{ARTIFACT}\n\n- {FOLLOW_UP}")),
            "Created [report.xlsx](<outputs/report.xlsx>).\n\nHello World (Document template)\n\n- Prepare print version"
        );
        let fenced = format!("```\n{FILE_CITATION}\n```\n");
        assert_eq!(for_copy(&fenced), fenced);
        assert_eq!(for_copy("plain"), "plain");
    }

    #[test]
    fn a_run_writes_its_fences_back_for_rune_kit() {
        let mut app = crate::App::new();
        let t = crate::theme::theme(true);
        app.ui.chat.timeline.expanded.insert("m-fence-1:code".into());
        let cx = super::Cx { app: &app, id: "m", t: &t, marks: None, ink: t.c.foreground, run: true, live: false };
        let mut run = super::Run::default();
        run.prose("Intro");
        run.fence(&cx, "sh", "echo ```", true, "m-fence-0".into());
        // A diagram toggled to its code, then one that draws.
        run.fence(&cx, "mermaid", "graph TD; A-->B", true, "m-fence-1".into());
        run.fence(&cx, "mermaid", "flowchart TD\n  C --> D", true, "m-fence-2".into());
        // A `latex` fence is code (web typesets only `math`), and a closed `math` fence typesets.
        run.fence(&cx, "latex", "x^2", true, "m-fence-3".into());
        run.math("e^{i\\pi}\n");
        // A diagram rune_kit can't draw is code, so its card says so.
        run.fence(&cx, "mermaid", "architecture-beta\n  service api(server)[API]", true, "m-fence-5".into());
        // A fence still streaming stays open.
        run.fence(&cx, "rust", "fn main", false, "m-fence-6".into());
        assert_eq!(
            run.source,
            "Intro\n\n````sh\necho ```\n````\n\n```text\ngraph TD; A-->B\n```\n\n```mermaid\nflowchart TD\n  C --> D\n```\n\n```tex\nx^2\n```\n\n```math\ne^{i\\pi}\n```\n\n```text\narchitecture-beta\n  service api(server)[API]\n```\n\n```rust\nfn main\n"
        );
        assert!(run.fences[0].runs && run.fences[1].as_code && !run.fences[2].as_code && !run.fences[5].closed);
        assert_eq!(run.fences.len(), 6, "the math fence has no toolbar");
        use rune_kit::markdown::Block;
        let blocks = rune_kit::markdown::parse(&run.source);
        assert!(matches!(&blocks[1], Block::Code(code) if code.trim_end() == "echo ```"), "{blocks:?}");
        assert!(matches!(&blocks[2], Block::Code(_)) && matches!(&blocks[3], Block::Mermaid(_)), "{blocks:?}");
    }

    #[test]
    fn cards_claim_their_fences_in_order() {
        let fences: Vec<super::Fenced> = [("a", true), ("b", true), ("a", true), ("c", false)]
            .iter()
            .enumerate()
            .map(|(i, (code, closed))| super::Fenced { key: format!("k{i}"), language: "sh".into(), code: (*code).into(), closed: *closed, as_code: false, runs: false, wrap: true })
            .collect();
        let cursor = std::cell::Cell::new(0);
        let claimed = |code: &str, open: bool| super::claim(&fences, &cursor, code, open).map(|f| f.key.clone());
        assert_eq!(claimed("indented", false), None, "indented code has no fence");
        assert_eq!(claimed("a\n", false).as_deref(), Some("k0"));
        assert_eq!(claimed("b", false).as_deref(), Some("k1"));
        assert_eq!(claimed("a", false).as_deref(), Some("k2"), "the same code twice claims in order");
        assert_eq!(claimed("c-so-far", true).as_deref(), Some("k3"), "a fence still streaming may show less");
        assert_eq!(claimed("x", false), None);
    }
}
