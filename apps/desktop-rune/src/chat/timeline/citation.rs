//! Assistant quotes in sent prompts (AssistantCitationChip, shared/assistantCitations.ts): a
//! `[Assistant quote](t3-citation://v1/…)` link reads as a quote chip, and pressing it shows the
//! quoted text, its comment and Go to source.
use crate::data::s;
use crate::theme::{self, T, radius};
use crate::{App, Route, icons};
use rune::{Align, Color, Cx, El, ScrollSpec, Side, Tx, col, el, row, text};

const HREF_PREFIX: &str = "t3-citation://v1/";
const MAX_TEXT: usize = 8_000;
pub const MAX_COMMENT: usize = 8_000;
const MAX_CONTEXT: usize = 32;
const MAX_ID: usize = 512;
const MAX_HREF: usize = 9 * (MAX_TEXT + MAX_COMMENT) + 16_000;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// `AssistantCitation`; lengths and positions count UTF-16 units, as on the web.
#[derive(Clone, Debug, PartialEq)]
pub struct Citation {
    pub environment_id: String,
    pub thread_id: String,
    pub message_id: String,
    pub text: String,
    pub comment: Option<String>,
    pub start: u64,
    pub end: u64,
    pub prefix: String,
    pub suffix: String,
}

fn units(v: &str) -> usize {
    v.encode_utf16().count()
}

/// `decodeURIComponent`, with `+` read as a space in a query (`URLSearchParams`).
fn decode(v: &str, query: bool) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = v.get(i + 1..i + 3).filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
                continue;
            }
            b'+' if query => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn encode(v: &str, query: bool) -> String {
    let mut out = String::with_capacity(v.len());
    for b in v.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(b as char),
            b'~' if !query => out.push('~'),
            b'*' if query => out.push('*'),
            b' ' if query => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `formatAssistantCitationHref`.
pub fn href(c: &Citation) -> String {
    let path = [&c.environment_id, &c.thread_id, &c.message_id].map(|p| encode(p, false)).join("/");
    let start = c.start.to_string();
    let end = c.end.to_string();
    let mut pairs = vec![("text", c.text.as_str()), ("start", start.as_str()), ("end", end.as_str()), ("prefix", c.prefix.as_str()), ("suffix", c.suffix.as_str())];
    if let Some(comment) = &c.comment {
        pairs.push(("comment", comment.as_str()));
    }
    let query = pairs.iter().map(|(k, v)| format!("{k}={}", encode(v, true))).collect::<Vec<_>>().join("&");
    format!("{HREF_PREFIX}{path}?{query}")
}

/// `withAssistantCitationComment`: the comment trimmed, and dropped when that leaves nothing.
pub fn with_comment(c: &Citation, comment: &str) -> Citation {
    let comment = Some(comment.trim()).filter(|v| !v.is_empty()).map(str::to_owned);
    Citation { comment, ..c.clone() }
}

/// `parseAssistantCitationHref`: the citation a link names, if it is a valid one.
pub fn parse_href(href: &str) -> Option<Citation> {
    let rest = href.strip_prefix(HREF_PREFIX).filter(|_| href.len() <= MAX_HREF && !href.contains('#'))?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let parts: Vec<String> = path.split('/').map(|p| decode(p, false)).collect::<Option<_>>()?;
    let [environment_id, thread_id, message_id] = <[String; 3]>::try_from(parts).ok()?;
    if [&environment_id, &thread_id, &message_id].iter().any(|id| id.is_empty() || id.trim() != id.as_str() || units(id) > MAX_ID) {
        return None;
    }
    let mut params: Vec<(String, String)> = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        params.push((decode(k, true)?, decode(v, true)?));
    }
    let one = |key: &str| {
        let mut found = params.iter().filter(|(k, _)| k == key);
        let first = found.next().map(|(_, v)| v.clone());
        if found.next().is_some() { None } else { first }
    };
    let comment = one("comment");
    let multiple_comments = params.iter().filter(|(k, _)| k == "comment").count() > 1;
    if multiple_comments || params.len() != 5 + usize::from(comment.is_some()) {
        return None;
    }
    let position = |key: &str| {
        let v = one(key)?;
        (!v.is_empty() && v.len() <= 16 && v.bytes().all(|b| b.is_ascii_digit())).then(|| v.parse::<u64>().ok()).flatten().filter(|n| *n <= MAX_SAFE_INTEGER)
    };
    let citation = Citation {
        environment_id,
        thread_id,
        message_id,
        text: one("text")?,
        comment,
        start: position("start")?,
        end: position("end")?,
        prefix: one("prefix")?,
        suffix: one("suffix")?,
    };
    let valid = citation.end > citation.start
        && !citation.text.trim().is_empty()
        && units(&citation.text) <= MAX_TEXT
        && citation.comment.as_deref().is_none_or(|c| units(c) <= MAX_COMMENT)
        && units(&citation.prefix) <= MAX_CONTEXT
        && units(&citation.suffix) <= MAX_CONTEXT;
    valid.then_some(citation)
}

/// `assistantCitationLabel`: the comment (else the quote) on one line, cut at 64 units.
pub fn label(c: &Citation) -> String {
    let source = c.comment.as_deref().map(str::trim).filter(|v| !v.is_empty()).unwrap_or(&c.text);
    let mut preview = String::with_capacity(source.len());
    let mut space = false;
    for ch in source.chars() {
        if ch.is_whitespace() {
            if !space {
                preview.push(' ');
            }
            space = true;
        } else {
            preview.push(ch);
            space = false;
        }
    }
    if units(&preview) <= 64 {
        return preview;
    }
    let mut cut = String::new();
    let mut n = 0;
    for ch in preview.chars() {
        n += ch.len_utf16();
        if n > 64 {
            break;
        }
        cut.push(ch);
    }
    cut.push('…');
    cut
}

fn normalized(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut space = false;
    for ch in v.chars() {
        if ch.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(ch);
            space = false;
        }
    }
    out
}

/// createAssistantTextSelector over `source`, the reply's Markdown standing in for its rendered
/// text: the quote's span in whitespace-collapsed UTF-16 units and up to 32 units either side.
/// A quote not found as written (it crosses Markdown syntax) keeps no context: the web finds
/// its source by the quote alone then.
fn selector(source: &str, quote: &str) -> Option<(u64, u64, String, String)> {
    if quote.trim().is_empty() {
        return None;
    }
    let (source, quote) = (normalized(source), normalized(quote));
    let len = units(&quote) as u64;
    let Some(at) = source.find(&quote) else { return Some((0, len, String::new(), String::new())) };
    let (before, after) = (&source[..at], &source[at + quote.len()..]);
    let mut n = 0;
    let prefix: String = before.chars().rev().take_while(|c| { n += c.len_utf16(); n <= MAX_CONTEXT }).collect::<Vec<_>>().into_iter().rev().collect();
    n = 0;
    let suffix: String = after.chars().take_while(|c| { n += c.len_utf16(); n <= MAX_CONTEXT }).collect();
    let start = units(before) as u64;
    Some((start, start + len, prefix, suffix))
}

/// A settled selection in a reply (AssistantSelectionToolbar's state): the reply's item and
/// thread, and whether the quote is too long to cite.
pub struct Quote {
    item: String,
    thread: String,
    too_long: bool,
}

fn items(p: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    super::rows::array(p, "visibleTurnItems").iter().map(|v| &v["item"]).chain(super::rows::array(p, "turnItems"))
}

/// A reply's text as a quote source (`data-assistant-citation-source`): its texts select as one,
/// and a selection that settles inside shows the Cite toolbar.
pub fn source(item: &str, body: El) -> El {
    let item = item.to_owned();
    col().w_full().selection_group(true).child(body).on_selection_change(move |app: &mut App, change: &rune::SelectionChange, tx: &mut Tx| {
        let ours = app.ui.chat.timeline.quote.as_ref().is_some_and(|q| q.item == item);
        match change.selection().filter(|sel| !change.dragging() && !sel.text().trim().is_empty()) {
            Some(sel) => {
                let too_long = units(sel.text()) > MAX_TEXT;
                let thread = app.state().thread_views.iter().find(|(_, v)| items(&v.projection).any(|i| s(i, "id") == item)).map(|(id, _)| id.clone());
                app.ui.chat.timeline.quote = thread.map(|thread| Quote { item: item.clone(), thread, too_long });
            }
            None if ours => app.ui.chat.timeline.quote = None,
            None => tx.live_only(),
        }
    })
}

/// resolveSelectionActionPosition without a pointer: under the selection's last line box, at its
/// end, kept inside the timeline (`bounds`) less the toolbar's width `w`. None once that box
/// scrolled out of the timeline.
fn toolbar_point(bounds: [f32; 4], last: [f32; 4], w: f32) -> Option<[f32; 2]> {
    let [bx, by, bw, bh] = bounds;
    let visible = last[0].max(bx) < (last[0] + last[2]).min(bx + bw) && last[1].max(by) < (last[1] + last[3]).min(by + bh);
    if !visible {
        return None;
    }
    let x = (last[0] + last[2]).min(bx + bw - w).max(bx);
    let y = (last[1] + last[3] + 4.0).min(by + bh).max(by);
    Some([x, y])
}

/// AssistantSelectionToolbar: Cite under the end of a settled selection in a reply, drawn in
/// the chat body. Pressing it leaves the selection for [`cite`] to read.
pub fn toolbar(app: &App, cx: &mut Cx<App>, t: &T) -> Option<El> {
    let quote = app.ui.chat.timeline.quote.as_ref()?;
    let bounds = cx.layout(&format!("timeline-{}", quote.thread))?;
    let body = cx.layout("chat-body")?;
    let w = cx.layout("assistant-quote-toolbar").map_or(64.0, |r| r[2]);
    let last = *cx.selection_rects().last()?;
    let [x, y] = toolbar_point(bounds, last, w)?;
    let (label, help) = if quote.too_long { ("Shorten selection", "Selection is too long to cite") } else { ("Cite", "Cite selection in composer") };
    let mut button = crate::kit::Button::new(label).variant("glass").size("xs").icon(&icons::QUOTE).disabled(quote.too_long).build(t).label(help);
    if !quote.too_long {
        button = button.on_press_tx(|app: &mut App, tx: &mut Tx| cite(app, tx));
    }
    Some(button.key("assistant-quote-toolbar").keeps_text_selection().absolute(x - body[0], y - body[1]))
}

/// The toolbar's press: the selected text into the composer of the reply's thread as a quote
/// chip (citeAssistantText), and the selection cleared.
fn cite(app: &mut App, tx: &mut Tx) {
    let Some(quote) = app.ui.chat.timeline.quote.take() else { return };
    let Some(text) = tx.text_selection().map(|sel| sel.text().to_owned()) else { return };
    let Some(citation) = citation_for(app, &quote, &text) else { return };
    let side = (!matches!(app.frame_route(), Route::Thread(id) if *id == quote.thread)).then(|| quote.thread.clone());
    if !crate::chat::composer::acting(app, side, |app| crate::chat::composer::chips::cite(app, &citation)) {
        let description = "Try citing the selection after the connection or pending input is resolved.";
        crate::shell::palette::toast_warning(app, "The composer is not ready", Some(description), Vec::new(), false);
        return;
    }
    tx.clear_text_selection();
}

fn citation_for(app: &App, quote: &Quote, text: &str) -> Option<Citation> {
    let view = app.state().thread_views.get(&quote.thread)?;
    let item = items(&view.projection).find(|i| s(i, "id") == quote.item)?;
    let message_id = [s(item, "messageId"), s(item, "id")].into_iter().find(|v| !v.is_empty())?.to_owned();
    let (start, end, prefix, suffix) = selector(s(item, "text"), text)?;
    let owner = crate::env::owner(app, &quote.thread);
    let environment_id = if owner == crate::env::LOCAL { crate::env::local_id(app).unwrap_or(owner) } else { owner };
    Some(Citation { environment_id, thread_id: quote.thread.clone(), message_id, text: text.to_owned(), comment: None, start, end, prefix, suffix })
}

fn close(app: &mut App) {
    app.ui.chat.timeline.md_links.citation = None;
}

/// "Go to source": the quoted message's thread, paged back until the message is loaded
/// (loadCitedHistory), then scrolled to it. Failures warn the way the web's do.
pub fn go_to_source(app: &mut App, c: &Citation, tx: &mut Tx) {
    close(app);
    let state = app.state();
    if !state.threads.iter().chain(&state.archived).any(|t| s(t, "id") == c.thread_id) {
        crate::shell::palette::toast_error(app, "Thread not found", Some("It may belong to another environment."));
        return;
    }
    if !matches!(app.frame_route(), Route::Thread(id) if *id == c.thread_id) {
        app.navigate(Route::Thread(c.thread_id.clone()));
    }
    app.ui.chat.timeline.md_links.citing = Some((c.clone(), 0));
    advance(app, tx);
}

const MAX_PAGES: u32 = 20;
const COULD_NOT_LOAD: (&str, &str) =
    ("Could not load the cited response", "Load earlier turns, then click the citation to try again. Your saved quote is unchanged.");
const UNAVAILABLE: (&str, &str) = ("The cited response is unavailable", "It may have been removed. The selected text is still saved in your citation.");
const NOT_ASSISTANT: (&str, &str) = ("The citation does not refer to an assistant response", "The selected text is still saved in your citation.");
const NOT_OPENED: (&str, &str) = ("Could not open the cited response", "Click the citation to try again.");
const CHANGED: (&str, &str) = ("The quoted text has changed", "Showing the source response. The saved quote is unchanged.");

/// The cited message as the loaded thread holds it.
#[derive(Debug, PartialEq)]
struct Cited {
    assistant: bool,
    /// Its row's key, when the timeline shows one for it.
    row: Option<String>,
    /// Whether the quote is still in its text.
    quoted: bool,
}

#[derive(Debug, PartialEq)]
enum Step {
    Wait,
    Page,
    Open { row: String, changed: bool },
    Fail((&'static str, &'static str)),
}

/// One turn of loadCitedHistory: what the citation does with the thread as it stands.
fn step(message: Option<Cited>, more: bool, loading: bool, failed: bool, pages: u32) -> Step {
    if loading {
        return Step::Wait;
    }
    if failed {
        return Step::Fail(COULD_NOT_LOAD);
    }
    match message {
        Some(Cited { assistant: false, .. }) => Step::Fail(NOT_ASSISTANT),
        Some(Cited { row: None, .. }) => Step::Fail(NOT_OPENED),
        Some(Cited { row: Some(row), quoted, .. }) => Step::Open { row, changed: !quoted },
        None if !more => Step::Fail(UNAVAILABLE),
        None if pages >= MAX_PAGES => Step::Fail(COULD_NOT_LOAD),
        None => Step::Page,
    }
}

/// Whether `quote` is still in `source`, a reply's Markdown, ignoring whitespace and the
/// emphasis and code marks a rendered selection leaves out.
fn still_quoted(source: &str, quote: &str) -> bool {
    let plain = |v: &str| normalized(&v.replace(['*', '_', '`', '~'], ""));
    normalized(source).contains(&normalized(quote)) || plain(source).contains(&plain(quote))
}

/// Moves the pending citation on; true when it settled.
fn advance(app: &mut App, tx: &mut Tx) -> bool {
    let Some((c, pages)) = app.ui.chat.timeline.md_links.citing.clone() else { return false };
    if !matches!(app.frame_route(), Route::Thread(id) if *id == c.thread_id) {
        app.ui.chat.timeline.md_links.citing = None;
        return true;
    }
    let loading = super::history::loading(app, &c.thread_id);
    let failed = pages > 0 && app.ui.chat.timeline.history.errors.contains_key(&c.thread_id);
    let Some(view) = app.state().thread_views.get(&c.thread_id) else { return false };
    let message = items(&view.projection).find(|i| s(i, "messageId") == c.message_id).map(|i| {
        let key = format!("timeline-row-{}", s(i, "id"));
        let rows = super::row_keys(&super::rows::derive(&view.projection, super::rows::Visibility::of(app)));
        Cited { assistant: s(i, "type") == "assistant_message", row: rows.contains(&key).then_some(key), quoted: still_quoted(s(i, "text"), &c.text) }
    });
    let next = step(message, view.has_more_history, loading, failed, pages);
    let warn = |app: &mut App, (title, description): (&str, &str)| crate::shell::palette::toast_warning(app, title, Some(description), Vec::new(), false);
    match next {
        Step::Wait => return false,
        Step::Page => {
            if super::history::load(app, &c.thread_id) {
                app.ui.chat.timeline.md_links.citing = Some((c, pages + 1));
                return false;
            }
            warn(app, UNAVAILABLE);
        }
        Step::Open { row, changed } => {
            tx.scroll_center(row);
            if changed {
                warn(app, CHANGED);
            }
        }
        Step::Fail(toast) => warn(app, toast),
    }
    app.ui.chat.timeline.md_links.citing = None;
    true
}

pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    app.ui.chat.timeline.md_links.citing.is_some() && advance(app, tx)
}

/// Scenes: the warning for a cited response the thread no longer has.
pub fn scene_unavailable(app: &mut App) {
    crate::shell::palette::toast_warning(app, UNAVAILABLE.0, Some(UNAVAILABLE.1), Vec::new(), false);
}

/// The open chip's popover (ContextChipPopover with AssistantCitationQuote), over its block.
pub fn popover(app: &App, t: &T) -> Option<El> {
    let (anchor, href) = app.ui.chat.timeline.md_links.citation.as_ref()?;
    let citation = parse_href(href)?;
    Some(card(t, &citation, None).anchored(anchor.clone(), Side::Top, Align::Start, 4.0).modal(true, close))
}

/// The quote card; `edit` is the composer chip's comment button, beside Go to source.
pub fn card(t: &T, c: &Citation, edit: Option<El>) -> El {
    let quote = row()
        .w_full()
        .child(el().w(2.0).self_stretch().fill(t.c.border))
        .child(col().grow(1.0).min_w(0.0).pl(12.0).child(text(c.text.trim_end().to_owned()).font(theme::TEXT_SM).color(t.c.muted_foreground).selectable(true).wrap().w_full()));
    let mut body = col().w_full().gap(12.0).child(quote);
    if let Some(comment) = c.comment.as_deref().filter(|v| !v.is_empty()) {
        body = body.child(text(comment.to_owned()).font(theme::TEXT_SM).color(t.c.foreground).selectable(true).wrap().w_full());
    }
    let target = c.clone();
    let go = crate::kit::Button::new("Go to source")
        .variant("outline")
        .size("sm")
        .icon(&icons::ARROW_UP_RIGHT)
        .build(t)
        .on_press_tx(move |app: &mut App, tx| go_to_source(app, &target, tx));
    col()
        .key("assistant-citation-popover")
        .w(384.0)
        .px(12.0)
        .py(8.0)
        .radius(radius::LG)
        .fill(t.c.popover)
        .border(1.0, t.c.border)
        .shadow(8.0, 24.0, Color::BLACK.alpha(if t.dark { 0.32 } else { 0.08 }))
        .role("dialog")
        .label(format!("Quoted assistant text: {}", label(c)))
        .child(
            col()
                .w_full()
                .gap(12.0)
                .padding(4.0)
                .child(col().w_full().max_h(256.0).scroll(ScrollSpec { stick_bottom: false }).child(body))
                .child(row().gap(8.0).center_y().child(go).children(edit)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_citation_pages_toward_its_response_and_warns_how_it_failed() {
        let cited = |assistant, row: Option<&str>, quoted| Some(Cited { assistant, row: row.map(str::to_owned), quoted });
        assert_eq!(step(None, true, true, false, 3), Step::Wait);
        assert_eq!(step(None, true, false, false, 0), Step::Page);
        assert_eq!(step(None, true, false, false, MAX_PAGES), Step::Fail(COULD_NOT_LOAD));
        assert_eq!(step(None, true, false, true, 2), Step::Fail(COULD_NOT_LOAD));
        assert_eq!(step(None, false, false, false, 2), Step::Fail(UNAVAILABLE));
        assert_eq!(step(cited(false, Some("r"), true), false, false, false, 0), Step::Fail(NOT_ASSISTANT));
        assert_eq!(step(cited(true, None, true), false, false, false, 0), Step::Fail(NOT_OPENED));
        assert_eq!(step(cited(true, Some("r"), true), true, false, false, 1), Step::Open { row: "r".into(), changed: false });
        assert_eq!(step(cited(true, Some("r"), false), true, false, false, 1), Step::Open { row: "r".into(), changed: true });
        assert!(still_quoted("Use **the  cache**\nfirst.", "the cache first."));
        assert!(!still_quoted("Use the cache first.", "the index first."));
    }

    fn sample() -> Citation {
        Citation {
            environment_id: "env 1".into(),
            thread_id: "thread:a/b".into(),
            message_id: "msg-1".into(),
            text: "Use a *mutex* & retry\nwhen it fails".into(),
            comment: None,
            start: 4,
            end: 37,
            prefix: "First, ".into(),
            suffix: ".".into(),
        }
    }

    #[test]
    fn hrefs_round_trip_like_web() {
        let c = sample();
        let h = href(&c);
        assert!(h.starts_with("t3-citation://v1/env%201/thread%3Aa%2Fb/msg-1?text=Use+a+*mutex*+%26+retry%0Awhen+it+fails&start=4&end=37"), "{h}");
        assert_eq!(parse_href(&h), Some(c.clone()));
        let commented = Citation { comment: Some("Why?".into()), ..c };
        assert_eq!(parse_href(&href(&commented)), Some(commented));
    }

    #[test]
    fn comments_trim_and_round_trip_through_the_href() {
        let c = sample();
        let commented = with_comment(&c, "  Why a mutex?\n");
        assert_eq!(commented.comment.as_deref(), Some("Why a mutex?"));
        let h = href(&commented);
        assert!(h.ends_with("&comment=Why+a+mutex%3F"), "{h}");
        assert_eq!(parse_href(&h), Some(commented.clone()));
        assert_eq!(with_comment(&commented, "   "), c);
        assert_eq!(href(&with_comment(&commented, "")), href(&c));
    }

    #[test]
    fn invalid_citations_are_plain_links() {
        let h = href(&sample());
        for bad in [
            h.replace("t3-citation://v1/", "t3-citation://v2/"),
            h.replace("start=4", "start=40"),
            h.replace("start=4", "start=x"),
            format!("{h}&start=5"),
            format!("{h}&extra=1"),
            format!("{h}#frag"),
            h.replace("msg-1", "msg-1/more"),
            h.replace("text=Use", "text=%E0%A4"),
            h.replace("prefix=First%2C+", &format!("prefix={}", "a".repeat(33))),
        ] {
            assert_eq!(parse_href(&bad), None, "{bad}");
        }
    }

    #[test]
    fn labels_collapse_whitespace_and_prefer_the_comment() {
        let c = sample();
        assert_eq!(label(&c), "Use a *mutex* & retry when it fails");
        assert_eq!(label(&Citation { comment: Some("  Tighten this ".into()), ..c.clone() }), "Tighten this");
        assert_eq!(label(&Citation { comment: Some("   ".into()), ..c.clone() }), "Use a *mutex* & retry when it fails");
        let long = Citation { text: "x".repeat(70), ..c };
        assert_eq!(label(&long), format!("{}…", "x".repeat(64)));
    }

    #[test]
    fn selections_quote_with_whitespace_collapsed_offsets_and_context() {
        // Values from the web's createAssistantTextSelector over the same text.
        let source = "First,   use a mutex\nand retry when it fails. Then 🙂 log the error and move on to the next step.";
        let (start, end, prefix, suffix) = selector(source, "use a mutex\nand retry").unwrap();
        assert_eq!((start, end, prefix.as_str()), (7, 28, "First, "));
        assert_eq!(suffix, " when it fails. Then 🙂 log the ");
        assert_eq!(units(&suffix), 32);
        // The context never splits a surrogate pair: 🙂 is two units and only one is left.
        let (_, _, _, suffix) = selector("ab retry 01234567890123456789012345678 🙂 tail", "retry").unwrap();
        assert_eq!(suffix, " 01234567890123456789012345678 ");
        // Across Markdown syntax the quote isn't found as written: no context.
        assert_eq!(selector("Use **bold** here", "Use bold here"), Some((0, 13, String::new(), String::new())));
        assert_eq!(selector("anything", " \n "), None);
    }

    #[test]
    fn the_toolbar_sits_under_the_selection_end_inside_the_timeline() {
        let bounds = [100.0, 50.0, 600.0, 400.0];
        assert_eq!(toolbar_point(bounds, [200.0, 100.0, 80.0, 20.0], 60.0), Some([280.0, 124.0]));
        assert_eq!(toolbar_point(bounds, [600.0, 430.0, 120.0, 20.0], 60.0), Some([640.0, 450.0]), "FAILED: clamped to the timeline's right and bottom");
        assert_eq!(toolbar_point(bounds, [200.0, 10.0, 80.0, 20.0], 60.0), None, "FAILED: a selection scrolled above the timeline hides it");
    }
}
