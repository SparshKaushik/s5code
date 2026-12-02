//! Render math (ChatMarkdown's `remark-math`, micromark-extension-llm-math as patched): where
//! the formulas are, by web's rules. rune_kit's native math (`ratex-math.wasm` in a sandbox off
//! the UI thread) typesets them: [`native`] hands it each formula in a form it reads as one and
//! makes every other `$`, `\(` and `\[` inert, since its own rules are looser. Until a formula
//! renders, or when it can't, it reads as its TeX source (MarkdownMath's fallback).
use std::borrow::Cow;

/// This window's part in rune_kit's math: woken when a formula finishes rendering.
#[derive(Default)]
pub struct Native {
    client: rune_kit::math::Client,
    wired: bool,
    /// Bumped whenever formulas finish, so rows holding math build again.
    pub generation: u64,
}

/// Wires the window's waker once, and takes finished renders.
pub fn poll(app: &mut crate::App) -> bool {
    let waker = app.ui.panel.waker.clone();
    let state = &mut app.ui.chat.timeline.math;
    if !state.wired
        && let Some(waker) = waker
    {
        state.client.set_waker(waker);
        state.wired = true;
    }
    let changed = state.client.changed();
    if changed {
        state.generation += 1;
    }
    changed
}

/// What a row whose Markdown is `source` reads of the math state.
pub fn signature(app: &crate::App, source: &str) -> u64 {
    if rune_kit::math::may_have_math(source) { app.ui.chat.timeline.math.generation } else { 0 }
}

/// A paragraph of prose as math sees it.
#[derive(Debug, PartialEq)]
pub enum Block {
    /// Markdown with no formulas.
    Text(String),
    /// A display formula on lines of its own.
    Display(String),
    /// Markdown holding inline formulas.
    Inline(Vec<Inline>),
}

#[derive(Debug, PartialEq)]
pub enum Inline {
    Text(String),
    Math { tex: String, display: bool },
}

/// Prose Markdown with every formula made literal TeX source; display blocks become paragraphs.
/// Nothing in it reads as math to rune_kit.
pub fn literal(source: &str) -> Cow<'_, str> {
    if !may_contain(source) {
        return Cow::Borrowed(source);
    }
    Cow::Owned(blocks(source).iter().map(Block::literal).collect::<Vec<_>>().join("\n\n"))
}

/// Prose Markdown for rune_kit's native math: each formula web's rules find as `\(tex\)` (inline),
/// `$$tex$$` (inline display) or a ```` ```math ```` fence (a display block), and every other `$`,
/// `\(` and `\[` inert, as rune_kit's own rules are looser. Also says whether it holds a formula.
pub fn native(source: &str) -> (Cow<'_, str>, bool) {
    if !may_contain(source) {
        return (Cow::Borrowed(source), false);
    }
    let mut found = false;
    let out = blocks(source)
        .iter()
        .map(|block| match block {
            Block::Text(text) => prose(text).into_owned(),
            Block::Display(tex) => {
                found = true;
                fence(tex)
            }
            Block::Inline(parts) => {
                found = true;
                parts
                    .iter()
                    .map(|part| match part {
                        Inline::Text(text) => inert(text).into_owned(),
                        Inline::Math { tex, display: false } => format!("\\({}\\)", one_line(tex)),
                        Inline::Math { tex, display: true } => format!("$${}$$", one_line(tex)),
                    })
                    .collect()
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    (Cow::Owned(out), found)
}

/// Prose Markdown with Render math off: nothing in it reads as math to rune_kit, so `$x$` stays
/// text and `\(` an escaped parenthesis, as web shows them.
pub fn plain(source: &str) -> Cow<'_, str> {
    if !may_contain(source) {
        return Cow::Borrowed(source);
    }
    let paragraphs: Vec<Cow<str>> = source.split("\n\n").map(prose).collect();
    if paragraphs.iter().all(|p| matches!(p, Cow::Borrowed(_))) {
        return Cow::Borrowed(source);
    }
    Cow::Owned(paragraphs.join("\n\n"))
}

/// A paragraph without formulas: inert, unless it is indented code, which shows as written.
fn prose(text: &str) -> Cow<'_, str> {
    if indented(text) { Cow::Borrowed(text) } else { inert(text) }
}

fn indented(text: &str) -> bool {
    let text = text.trim_start_matches('\n');
    text.starts_with("    ") || text.starts_with('\t')
}

/// rune_kit reads a formula on one line.
fn one_line(tex: &str) -> String {
    tex.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// A display block as a ```` ```math ```` fence longer than any backtick run in it.
fn fence(tex: &str) -> String {
    let longest = tex.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}math\n{}\n{ticks}", tex.trim())
}

/// Markdown text that holds no math for rune_kit: outside code spans, link destinations and
/// autolinks, each `$` escaped and the escapes `\(` and `\[` as entities, which read the same.
pub fn inert(text: &str) -> Cow<'_, str> {
    let b = text.as_bytes();
    let mut out = String::new();
    let (mut copied, mut i) = (0, 0);
    while i < b.len() {
        let (len, with) = match b[i] {
            b'`' => {
                i = code_span(b, i);
                continue;
            }
            b'\\' if b.get(i + 1) == Some(&b'(') => (2, "&#40;"),
            b'\\' if b.get(i + 1) == Some(&b'[') => (2, "&#91;"),
            b'\\' => {
                i += if b.get(i + 1).is_some_and(u8::is_ascii_punctuation) { 2 } else { 1 };
                continue;
            }
            b'$' => (1, "\\$"),
            b']' if b.get(i + 1) == Some(&b'(') => {
                i = destination(b, i + 1).max(i + 1);
                continue;
            }
            b'<' => {
                i = autolink(b, i);
                continue;
            }
            _ => {
                i += 1;
                continue;
            }
        };
        out.push_str(&text[copied..i]);
        out.push_str(with);
        i += len;
        copied = i;
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// `source`'s paragraphs, display formulas split out as paragraphs of their own.
pub fn blocks(source: &str) -> Vec<Block> {
    source.split("\n\n").flat_map(paragraph).collect()
}

impl Block {
    /// The block as Markdown, its formulas literal TeX source.
    pub fn literal(&self) -> String {
        match self {
            Block::Text(text) => prose(text).into_owned(),
            Block::Display(tex) => display(tex),
            Block::Inline(parts) => parts
                .iter()
                .map(|part| match part {
                    Inline::Text(text) => inert(text).into_owned(),
                    Inline::Math { tex, display: true } => escape(&format!("\\[{tex}\\]")),
                    Inline::Math { tex, display: false } => escape(&format!("\\({tex}\\)")),
                })
                .collect(),
        }
    }
}

/// A display formula as its TeX source, `\[⏎tex⏎\]`.
pub fn display(tex: &str) -> String {
    escape(&format!("\\[\n{}\n\\]", tex.trim()))
}

/// `mayContainMath`: messages without these skip math parsing.
pub fn may_contain(text: &str) -> bool {
    text.contains('$') || text.contains("\\(") || text.contains("\\[")
}

/// Markdown that reads as `text`: ASCII punctuation escaped, newlines hard breaks, and each
/// line's leading spaces kept (`whitespace-pre-wrap`).
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut line_start = true;
    for c in text.chars() {
        match c {
            '\r' => {}
            '\n' => {
                out.push_str("\\\n");
                line_start = true;
                continue;
            }
            ' ' if line_start => out.push('\u{a0}'),
            // As entities, so rune_kit doesn't read `\(` or `\[` after an escaped backslash as math.
            '(' => out.push_str("&#40;"),
            '[' => out.push_str("&#91;"),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
        line_start &= c == ' ';
    }
    out
}

fn paragraph(text: &str) -> Vec<Block> {
    let indented = text.trim_start_matches('\n').starts_with("    ") || text.trim_start_matches('\n').starts_with('\t');
    if !may_contain(text) || indented {
        return vec![Block::Text(text.to_owned())];
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let (mut from, mut i) = (0, 0);
    while i < lines.len() {
        match flow(&lines[i..]) {
            Some((tex, used)) => {
                if from < i {
                    out.push(inline(&lines[from..i].join("\n")));
                }
                out.push(Block::Display(tex.trim().to_owned()));
                i += used;
                from = i;
            }
            None => i += 1,
        }
    }
    if from < lines.len() {
        out.push(inline(&lines[from..].join("\n")));
    }
    out
}

/// A display block opening at `lines[0]` (`$$` or `\[` fences, math-flow / math-tex-flow): its TeX
/// and how many lines it spans, or `None` when it isn't one or never closes.
fn flow(lines: &[&str]) -> Option<(String, usize)> {
    let first = lines[0];
    let body = first.trim_start_matches(' ');
    if first.len() - body.len() > 3 {
        return None;
    }
    let dollars = body.bytes().take_while(|b| *b == b'$').count();
    let (open, rest) = if dollars >= 2 {
        (dollars, &body[dollars..])
    } else if let Some(rest) = body.strip_prefix("\\[") {
        (0, rest)
    } else {
        return None;
    };
    let mut tex = String::new();
    for (n, line) in std::iter::once(rest).chain(lines[1..].iter().copied()).enumerate() {
        if n > 0 {
            tex.push('\n');
        }
        match close(line, open) {
            Close::At(end) => {
                tex.push_str(&line[..end]);
                return Some((tex, n + 1));
            }
            Close::Trailing => return None,
            Close::None => tex.push_str(line),
        }
    }
    None
}

enum Close {
    /// The fence closes at this byte, the rest of the line blank.
    At(usize),
    /// A closing fence with text after it: no block.
    Trailing,
    None,
}

/// The first closing fence in a block's line: `$` × `open` or more (an `open` of 0 means `\]`).
fn close(line: &str, open: usize) -> Close {
    let b = line.as_bytes();
    let (mut i, mut slashes) = (0, 0);
    while i < b.len() {
        let escaped = slashes % 2 == 1;
        let end = match b[i] {
            b'$' if open > 0 && !escaped => {
                let run = b[i..].iter().take_while(|c| **c == b'$').count();
                (run >= open).then_some(i + run)
            }
            b'\\' if open == 0 && b.get(i + 1) == Some(&b']') => Some(i + 2),
            _ => None,
        };
        if let Some(end) = end {
            return if line[end..].trim().is_empty() { Close::At(i) } else { Close::Trailing };
        }
        slashes = if b[i] == b'\\' { slashes + 1 } else { 0 };
        i += 1;
    }
    Close::None
}

/// Inline formulas (math-text, math-tex-text) split out, skipping code spans, escapes, link
/// destinations and autolinks as Markdown does.
fn inline(text: &str) -> Block {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let (mut copied, mut i) = (0, 0);
    while i < b.len() {
        let found = match b[i] {
            b'`' => {
                i = code_span(b, i);
                continue;
            }
            b'\\' if matches!(b.get(i + 1), Some(b'(' | b'[')) => tex_text(b, i),
            b'\\' => {
                i += if b.get(i + 1).is_some_and(u8::is_ascii_punctuation) { 2 } else { 1 };
                continue;
            }
            b'$' => dollar_text(b, i),
            b']' if b.get(i + 1) == Some(&b'(') => {
                i = destination(b, i + 1);
                continue;
            }
            b'<' => {
                i = autolink(b, i);
                continue;
            }
            _ => None,
        };
        match found {
            Some((tex, display, end)) => {
                if copied < i {
                    out.push(Inline::Text(text[copied..i].to_owned()));
                }
                out.push(Inline::Math { tex: text[tex].trim().to_owned(), display });
                copied = end;
                i = end;
            }
            // A failed `$` run can't open again from inside itself.
            None if b[i] == b'$' => i += b[i..].iter().take_while(|c| **c == b'$').count(),
            // Not a formula: `\(` or `\[` is an escape.
            None if b[i] == b'\\' => i += 2,
            None => i += 1,
        }
    }
    if out.is_empty() {
        return Block::Text(text.to_owned());
    }
    if copied < text.len() {
        out.push(Inline::Text(text[copied..].to_owned()));
    }
    Block::Inline(out)
}

type Found = Option<(std::ops::Range<usize>, bool, usize)>;

/// `$…$` or `$$…$$` at `at`: the price, shell-variable and URL rules of the patched math-text.
fn dollar_text(b: &[u8], at: usize) -> Found {
    let open = b[at..].iter().take_while(|c| **c == b'$').count();
    let start = at + open;
    let first = *b.get(start)?;
    if matches!(first, b'\n' | b'\r') {
        return None;
    }
    let open_ws = matches!(first, b' ' | b'\t' | b',');
    if open == 1 && open_ws {
        return None;
    }
    let (mut k, mut slashes, mut prev, mut before) = (start, 0, 0u8, 0u8);
    while k < b.len() {
        let c = b[k];
        if c == b'`' || (open == 1 && matches!(c, b'\n' | b'\r')) {
            return None;
        }
        if c == b'$' && slashes % 2 == 0 {
            let size = b[k..].iter().take_while(|c| **c == b'$').count();
            if size != open {
                k += size;
                slashes = 0;
                continue;
            }
            let before_close = b[k - 1];
            let next = b.get(k + size).copied();
            if matches!(before_close, b'\n' | b'\r') || next.is_some_and(|n| n.is_ascii_digit()) {
                return None;
            }
            if before_close == b',' && !open_ws && next.is_some_and(|n| !n.is_ascii_whitespace() && !b".,;:)]}".contains(&n)) {
                return None;
            }
            let close_ws = matches!(before_close, b' ' | b'\t') || (before_close == b',' && open_ws);
            return (open_ws == close_ws).then_some((start..k, open > 1, k + size));
        }
        if c == b'/' && prev == b'/' && before == b':' {
            return None;
        }
        before = prev;
        prev = c;
        slashes = if c == b'\\' { slashes + 1 } else { 0 };
        k += 1;
    }
    None
}

/// `\(…\)` or `\[…\]` at `at`; a bracket pair needs more than digits, commas and spaces.
fn tex_text(b: &[u8], at: usize) -> Found {
    let close = if b[at + 1] == b'(' { b')' } else { b']' };
    let (mut k, mut substantive) = (at + 2, false);
    while k < b.len() {
        match b[k] {
            b'`' => return None,
            b'\\' if b.get(k + 1) == Some(&close) => {
                return (close == b')' || substantive).then_some((at + 2..k, close == b']', k + 2));
            }
            b'\\' if b.get(k + 1) == Some(&b'\\') => k += 2,
            b'\\' => k += 1,
            c => {
                substantive |= !matches!(c, b' ' | b',' | b'\n' | b'\r') && !c.is_ascii_digit();
                k += 1;
            }
        }
    }
    None
}

/// Past a run of backticks: its whole code span when a run as long closes it.
fn code_span(b: &[u8], at: usize) -> usize {
    let n = b[at..].iter().take_while(|c| **c == b'`').count();
    let mut k = at + n;
    while k < b.len() {
        let run = b[k..].iter().take_while(|c| **c == b'`').count();
        if run == n {
            return k + run;
        }
        k += run.max(1);
    }
    at + n
}

/// Past a link's `(destination)`, parentheses balanced and escapes honoured.
fn destination(b: &[u8], open: usize) -> usize {
    let (mut depth, mut k) = (0, open);
    while k < b.len() {
        match b[k] {
            b'\\' => k += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            b'\n' => break,
            _ => {}
        }
        k += 1;
    }
    open
}

/// Past an autolink `<scheme:…>`.
fn autolink(b: &[u8], at: usize) -> usize {
    let end = b[at + 1..].iter().position(|c| c.is_ascii_whitespace() || matches!(c, b'<' | b'>')).map(|p| at + 1 + p);
    match end {
        Some(end) if b[end] == b'>' && b[at + 1..end].contains(&b':') => end + 1,
        _ => at + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The formulas `literal` found, as the TeX source they now read as.
    fn shown(source: &str) -> String {
        let out = literal(source);
        pulldown_cmark::Parser::new(&out)
            .map(|e| match e {
                pulldown_cmark::Event::Text(t) => t.replace('\u{a0}', " "),
                pulldown_cmark::Event::Code(c) => format!("`{c}`"),
                pulldown_cmark::Event::HardBreak => "\n".to_owned(),
                pulldown_cmark::Event::SoftBreak => " ".to_owned(),
                pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Paragraph) => "\n\n".to_owned(),
                _ => String::new(),
            })
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn the_four_delimiters_read_as_tex_source() {
        assert_eq!(shown("Inline $x^2$ and \\(y_1\\), display $$a+b$$ and \\[c\\]."), "Inline \\(x^2\\) and \\(y_1\\), display \\[a+b\\] and \\[c\\].");
        assert_eq!(shown("$$\n\\frac{a}{b}\n$$"), "\\[\n\\frac{a}{b}\n\\]");
        assert_eq!(shown("Where\n\\[\nx \\\\\n  - y\n\\]\nholds."), "Where\n\n\\[\nx \\\\\n  - y\n\\]\n\nholds.");
        assert_eq!(shown("$$x^2\n+y^2$$"), "\\[\nx^2\n+y^2\n\\]");
        assert_eq!(shown("$$a$$ is first.\nSome prose.\n$$\nb\n$$"), "\\[a\\] is first. Some prose.\n\n\\[\nb\n\\]");
        assert_eq!(shown("Where $x = 1,$ with $$ b,$$."), "Where \\(x = 1,\\) with \\[b,\\].");
    }

    #[test]
    fn blocks_split_display_formulas_out_and_keep_inline_ones_in_place() {
        let math = |tex: &str, display| Inline::Math { tex: tex.to_owned(), display };
        assert_eq!(
            blocks("Where $x$ holds.\n$$\na\n$$\n\nNo math here."),
            [Block::Inline(vec![Inline::Text("Where ".into()), math("x", false), Inline::Text(" holds.".into())]), Block::Display("a".into()), Block::Text("No math here.".into())]
        );
        assert_eq!(blocks("It costs $5."), [Block::Text("It costs $5.".into())]);
    }

    #[test]
    fn prices_shell_variables_code_and_links_stay_prose() {
        for prose in [
            "It costs $5 and $10.",
            "Budget $5-$10 per seat, or $20,000-$30,000 a year.",
            "Plans are $5/$10 monthly.",
            "Pay $5,$10 now.",
            "Run $browser then $deploy on it.",
            "Set $HOME,$PATH before running.",
            "Set $HOME, $PATH before running.",
            "Set $HOME,$(pwd) before running.",
            "Pay $1,000,$2,000 now.",
            "$$E=mc^2",
            "Use `$x$` in code.",
            "Set $TOKEN, then open [users](https://graph.microsoft.com/v1.0/users?$select=id).",
            "Set $TOKEN, then open <https://graph.microsoft.com/v1.0/users?$select=id>.",
            "Escaped \\$x\\$ stays.",
            "As shown in \\[1\\] and \\[2, 3\\].",
            "    $x$ is indented code",
        ] {
            assert!(blocks(prose).iter().all(|b| matches!(b, Block::Text(_))), "{prose}");
            let (out, found) = native(prose);
            assert!(!found, "{prose}");
            assert!(rune_sees(&out).0.is_empty(), "FAILED: rune_kit found math in {prose:?} as {out:?}");
        }
        assert_eq!(shown("Price $5-$10 stays. The formula is $x_i$ and $5$."), "Price $5-$10 stays. The formula is \\(x_i\\) and \\(5\\).");
        assert_eq!(shown("Pay \\$$x$ now."), "Pay $\\(x\\) now.");
        assert!(matches!(literal("No formulas here."), Cow::Borrowed(_)));
        assert!(matches!(native("No formulas here.").0, Cow::Borrowed(_)));
    }

    /// The inline formulas rune_kit's parser finds in `markdown`, as written, and how many code
    /// blocks (display formulas among them) it holds.
    fn rune_sees(markdown: &str) -> (Vec<String>, usize) {
        use rune_kit::markdown::{Block, Style};
        fn walk(blocks: &[Block], inline: &mut Vec<String>, code: &mut usize) {
            for block in blocks {
                match block {
                    Block::Para(i) | Block::Heading(_, i) => inline.extend(i.spans.iter().filter(|s| s.2 == Style::Math).map(|s| i.text[s.0..s.1].to_owned())),
                    Block::Code(_) => *code += 1,
                    Block::List { items, .. } => items.iter().for_each(|item| walk(item, inline, code)),
                    Block::Quote(inner) => walk(inner, inline, code),
                    _ => {}
                }
            }
        }
        let (mut inline, mut code) = (Vec::new(), 0);
        walk(&rune_kit::markdown::parse(markdown), &mut inline, &mut code);
        (inline, code)
    }

    #[test]
    fn rune_kit_reads_exactly_the_formulas_web_finds() {
        let (out, found) = native("Inline $x^2$ and \\(y_1\\), display $$a+b$$ and \\[c\\]; it costs $5 and $10.");
        assert!(found);
        assert_eq!(rune_sees(&out), (vec!["\\(x^2\\)".to_owned(), "\\(y_1\\)".to_owned(), "$$a+b$$".to_owned(), "$$c$$".to_owned()], 0));
        // A display block is a math fence; the prose around it keeps its prices.
        let (out, _) = native("Where $HOME,$PATH hold:\n$$\n\\frac{a}{b}\n$$");
        assert_eq!(rune_sees(&out), (Vec::<String>::new(), 1));
        assert!(out.contains("```math\n\\frac{a}{b}\n```"), "{out}");
        // A multi-line inline formula goes to rune_kit on one line.
        assert_eq!(native("Take \\(a +\nb\\) now.").0, "Take \\(a + b\\) now.");
        // rune_kit's own rules would take `$a://b$`; web's leave a URL alone.
        let (out, found) = native("See $a://b$ and $x$.");
        assert!(found);
        assert_eq!(rune_sees(&out).0, ["\\(x\\)"]);
    }

    #[test]
    fn a_formula_that_cannot_render_reads_as_its_tex_source() {
        // rune_kit shows an inline formula's source until it renders, and for good when it fails:
        // MarkdownMath's fallback, `\(tex\)`.
        assert_eq!(native("Broken $\\notacommand{x}$ here.").0, "Broken \\(\\notacommand{x}\\) here.");
        assert!(rune_kit::math::eval_wire_for_proof("x^2 + y^2").is_some(), "the sandbox typesets TeX");
        assert!(rune_kit::math::eval_wire_for_proof("\\frac{a}{").is_none(), "FAILED: unbalanced TeX should fail");
        // A display formula's fallback.
        assert_eq!(display("x_1 * y_2\n"), "\\\\&#91;\\\nx\\_1 \\* y\\_2\\\n\\\\\\]");
    }

    #[test]
    fn with_render_math_off_or_find_open_nothing_reads_as_math() {
        let source = "Inline $x$ and \\(y\\) and $$z$$.\n\n$$\nw\n$$\n\n    $indented$ code";
        let off = plain(source);
        assert_eq!(rune_sees(&off), (Vec::<String>::new(), 1), "only the indented code block");
        match &rune_kit::markdown::parse(&off)[0] {
            rune_kit::markdown::Block::Para(i) => assert_eq!(i.text, "Inline $x$ and (y) and $$z$$."),
            other => panic!("{other:?}"),
        }
        assert!(off.ends_with("    $indented$ code"), "indented code shows as written");
        assert_eq!(rune_sees(&literal(source)), (Vec::<String>::new(), 1));
        assert!(matches!(plain("No math"), Cow::Borrowed(_)));
        assert_eq!(inert("`$x$` and [a]($b) and <https://x.y/$z>"), "`$x$` and [a]($b) and <https://x.y/$z>");
        assert_eq!(inert("$5 and \\$6"), "\\$5 and \\$6");
    }
}
