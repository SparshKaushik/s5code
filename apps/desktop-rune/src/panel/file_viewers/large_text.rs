use std::borrow::Cow;

use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};

use super::{bar, note};
use crate::panel::file_preview::{parse_delimited, table_number};
use crate::theme::{self, T};
use crate::{App, icons, kit};

pub(super) const BYTE_LIMIT: usize = 256 * 1024 * 1024;
const ROW_LIMIT: usize = 5_000_000;
const RECORD_LIMIT: usize = 1024 * 1024;
const COLUMNS: usize = 1024;
const LINE_HEIGHT: f32 = 20.0;
const SCROLL: &str = "full-file-scroll";
const TABLE_SCROLL: &str = "full-table-scroll";
const TABLE_ROW_HEIGHT: f32 = 29.0;

fn row_id(index: usize) -> String {
    format!("full-file-row-{index}")
}

fn row_key(_: &App, index: usize) -> Cow<'_, str> {
    Cow::Owned(row_id(index))
}

pub(super) struct LargeText {
    source: String,
    lines: Index,
    table: Option<(u8, Index)>,
}

struct Index {
    offsets: Vec<u32>,
    columns: usize,
}

impl Index {
    fn new(source: &str, delimiter: Option<u8>) -> Result<Self, String> {
        let bytes = source.as_bytes();
        let mut offsets = vec![0];
        let (mut at, mut columns, mut max_columns) = (0, 1, 1);
        let (mut quoted, mut field_start) = (false, true);
        if bytes.starts_with(b"\xef\xbb\xbf") {
            at = 3;
        }
        while at < bytes.len() {
            if at - *offsets.last().unwrap() as usize > RECORD_LIMIT {
                return Err("A line or record exceeds the 1 MB preview limit.".into());
            }
            let b = bytes[at];
            at += 1;
            if delimiter.is_some() && b == b'"' {
                if quoted && bytes.get(at) == Some(&b'"') {
                    at += 1;
                    continue;
                }
                if quoted || field_start {
                    quoted = !quoted;
                    field_start = false;
                    continue;
                }
            }
            if quoted {
                continue;
            }
            field_start = Some(b) == delimiter;
            if field_start {
                columns += 1;
            } else if b == b'\r' || b == b'\n' {
                if b == b'\r' && bytes.get(at) == Some(&b'\n') {
                    at += 1;
                }
                offsets.push(at as u32);
                max_columns = max_columns.max(columns);
                columns = 1;
                field_start = true;
                if offsets.len() > ROW_LIMIT + 1 {
                    return Err("Text previews support up to 5 million rows.".into());
                }
            }
        }
        if offsets.last().copied() != Some(bytes.len() as u32) {
            offsets.push(bytes.len() as u32);
        }
        if offsets.len() > ROW_LIMIT + 1 {
            return Err("Text previews support up to 5 million rows.".into());
        }
        Ok(Self { offsets, columns: max_columns.max(columns).min(COLUMNS) })
    }

    fn count(&self) -> usize {
        self.offsets.len() - 1
    }

    fn record<'a>(&self, source: &'a str, index: usize) -> &'a str {
        let Some(bounds) = self.offsets.get(index..=index + 1) else { return "" };
        source[bounds[0] as usize..bounds[1] as usize].trim_end_matches(['\r', '\n'])
    }
}

impl LargeText {
    pub(super) fn new(bytes: Vec<u8>, delimiter: Option<char>) -> Result<Self, String> {
        if bytes.contains(&0) {
            return Err("This file contains binary data.".into());
        }
        let source = String::from_utf8(bytes).map_err(|_| "This file is not valid UTF-8.")?;
        let lines = Index::new(&source, None)?;
        let table = delimiter.map(|separator| Index::new(&source, Some(separator as u8)).map(|index| (separator as u8, index))).transpose()?;
        Ok(Self { source, lines, table })
    }

    pub(super) fn contents(&self) -> &str {
        self.source.trim_start_matches('\u{feff}')
    }

    fn display_table(&self, rendered: bool) -> Option<(char, &Index)> {
        rendered.then(|| self.table.as_ref().map(|(separator, index)| (*separator as char, index))).flatten()
    }

    fn reveal(&self, line: Option<usize>, rendered: bool, tx: &mut Tx) {
        let Some(line) = line else { return };
        if let Some((_, index)) = self.display_table(rendered) {
            let row = line.saturating_sub(1).min(index.count().saturating_sub(1));
            tx.scroll_to_y(TABLE_SCROLL, row.saturating_sub(3) as f32 * TABLE_ROW_HEIGHT);
        } else if self.lines.count() != 0 {
            let row = line.saturating_sub(1).min(self.lines.count() - 1);
            tx.scroll_center_in_instant(SCROLL, row_id(row));
        }
    }

    pub(super) fn view(&self, app: &App, rendered: bool, wrap: bool, t: &T) -> El {
        let table = self.display_table(rendered);
        let index = table.map_or(&self.lines, |(_, index)| index);
        let count = index.count();
        let bytes = super::byte_size(self.source.len() as u64);
        let summary = if table.is_some() {
            format!("{} rows · {} columns · {bytes}", super::grouped(count.saturating_sub(1) as u64), index.columns)
        } else {
            format!("{} lines · {bytes}", super::grouped(count as u64))
        };
        let theme = *t;
        let rows = if table.is_some() { count.saturating_sub(1) } else { count };
        let row_height = if table.is_some() { TABLE_ROW_HEIGHT } else { LINE_HEIGHT };
        let list = col().w_full().growth(GrowthSpec::default()).selection_group(true)
            .virtual_rows(rows, row_height, row_key, move |app: &App, i| {
                let Some(super::Content::Large(file)) = super::active(app) else { return el().h(row_height) };
                match file.display_table(rendered) {
                    Some((separator, index)) => {
                        let selected = super::shown_line(app).is_some_and(|line| line.clamp(1, index.count().max(1)) == i + 2);
                        file.table_row(separator, index, i + 1, selected, &theme)
                    }
                    None => file.source_row(app, wrap, i, &theme),
                }
            }).virtual_rows_version(rendered);
        let scrolling = ScrollSpec { stick_bottom: false };
        let content = if let Some((separator, index)) = table {
            // One horizontal viewport keeps the header and scrolling body aligned. The body
            // stays the vertical viewport's direct child, as Rune's virtualization requires.
            let body = col().key(TABLE_SCROLL).w_full().grow(1.0).min_h(0.0).scroll(scrolling).child(list);
            let selected = super::shown_line(app) == Some(1);
            let header = (count > 0).then(|| self.table_row(separator, index, 0, selected, t).key("full-table-header"));
            el().key("full-table-horizontal").w_full().grow(1.0).min_h(0.0).min_w(0.0).scroll_x()
                .child(col().h_full().min_w(56.0 + index.columns as f32 * 160.0).children(header).child(body))
        } else {
            let viewport = col().key(SCROLL).grow(1.0).min_h(0.0).min_w(0.0);
            let viewport = if wrap { viewport.scroll(scrolling) } else { viewport.scroll_xy() };
            viewport.child(list)
        };
        // The composer's file preview dialog has its own copy and save.
        let full = (!super::local(app)).then(|| bar(t).child(note("Full file", t).grow(1.0))
            .child(kit::icon_button(&icons::COPY, "Copy contents").variant("ghost").size("icon-xs").build(t)
                .on_press_tx(super::super::files::copy_contents).help("Copy contents"))
            .child(kit::icon_button(&icons::DOWNLOAD, "Save file").variant("ghost").size("icon-xs").build(t)
                .on_press_tx(super::super::files::save_as).help("Save file")));
        let view = col().grow(1.0).min_h(0.0).min_w(0.0)
            .children(full.map(|full| col().w_full().child(full).child(super::divider(t))))
            .child(bar(t).child(note(summary, t)).role("status")).child(super::divider(t))
            .child(content);
        if !app.ui.panel.files.reveal || super::on_attachment(app) || super::local(app) {
            return view;
        }
        // An initial jump can precede Rune's virtual track measurement.
        view.on_layout_tx(move |app: &mut App, [_, _, w, h], tx| {
            if w > 0. && h > 0. && app.ui.panel.files.reveal && super::super::files_showing(app)
                && let Some(super::Content::Large(file)) = super::active(app)
            {
                file.reveal(app.ui.panel.files.line, rendered, tx);
                app.ui.panel.files.reveal = false;
            } else {
                tx.live_only();
            }
        })
    }

    fn table_row(&self, separator: char, index: &Index, i: usize, selected: bool, t: &T) -> El {
        let record = index.record(&self.source, i);
        let parsed = parse_delimited(record, separator, 1, COLUMNS, 8192);
        let cells = parsed.rows.into_iter().next().unwrap_or_default();
        let font = if i == 0 { theme::XS_MEDIUM } else { theme::TEXT_XS };
        let background = if selected { t.c.accent } else if i == 0 { t.c.background } else { rune::Color::TRANSPARENT };
        row().w_full().min_h(TABLE_ROW_HEIGHT).fill(background)
            .child(table_number((i != 0).then_some(i), t))
            .children(cells.into_iter().map(|cell| row().w(160.0).px(12.0).py(6.0)
                .child(text(cell.clone()).font(font).color(t.c.foreground).truncate().help_when_truncated(cell).selectable(i != 0))))
    }

    fn source_row(&self, app: &App, wrap: bool, i: usize, t: &T) -> El {
        let actual = self.lines.record(&self.source, i).trim_start_matches('\u{feff}');
        let end = actual.floor_char_boundary(actual.len().min(16_384));
        let source = if end < actual.len() { format!("{}…", &actual[..end]) } else { actual.to_owned() };
        let focused = super::shown_line(app).is_some_and(|line| line.clamp(1, self.lines.count().max(1)) == i + 1);
        let font = theme::mono(rune::TextStyle::new(t.code, 400.0).lh(LINE_HEIGHT));
        let content = text(source).font(font).color(t.c.foreground).selectable(true);
        let content = if wrap { content.grow(1.0).min_w(0.0).wrap_anywhere() } else { content.single_line() };
        row().w_full().min_h(LINE_HEIGHT)
            .fill(if focused { t.c.accent } else { rune::Color::TRANSPARENT })
            .child(row().w(62.0).pl(12.0).fill(t.c.background).sticky_left(0.0)
                .child(text((i + 1).to_string()).font(font).color(t.c.muted_foreground)))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_table_indexes_keep_distinct_offsets_for_quoted_newlines() {
        let file = LargeText::new(b"kind,text\r\nold,\"a\r\nb\"\rnew,c\n".to_vec(), Some(',')).unwrap();
        assert_eq!(file.lines.count(), 4);
        assert_eq!(file.lines.record(&file.source, 2), "b\"");
        let (_, index) = file.display_table(true).unwrap();
        assert_eq!((index.count(), index.columns), (3, 2));
        assert_eq!(index.record(&file.source, 1), "old,\"a\r\nb\"");
        assert_eq!(index.record(&file.source, 2), "new,c");
        assert!(LargeText::new(b"invalid\0text".to_vec(), None).is_err());
    }

    #[test]
    fn jumping_to_a_csv_line_keeps_the_header_aligned_with_the_revealed_row() {
        let render = |name| {
            let mut app = App::new();
            let scene = super::super::SCENES.iter().find(|(scene, _)| *scene == name).unwrap().1;
            scene(&mut app);
            let size = (1440., 900.);
            let spec = rune::AppSpec {
                poll: Some(|app, _, tx| crate::panel::poll(app, tx)),
                ..rune::AppSpec::new("CSV preview", size, App::new, crate::view)
            };
            let mut runtime = rune::App::new(spec).init(move || app)
                .headless_runtime(size, rune::Env::new(true, 1.));
            runtime.frame(0.);
            runtime
        };
        let header = |runtime: &rune::Runtime<App>| runtime.elements().into_iter()
            .find(|element| element.key.as_deref() == Some("full-table-header")).unwrap();
        let before = header(&render("panel-file-large-table"));
        let mut runtime = render("panel-file-large-table-scrolled");
        assert!(runtime.state.ui.panel.files.reveal, "a time-zero capture is before the layout callback");
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.ui.panel.files.reveal);
        let target = |runtime: &rune::Runtime<App>| runtime.elements().into_iter()
            .find(|element| element.key.as_deref() == Some("full-file-row-500"))
            .expect("the row numbered 501 is mounted");
        let row = target(&runtime);
        assert!(row.scrolled[1] > 0. && row.rect[1] >= before.rect[1] + before.rect[3] - 0.5 && row.rect[1] < 900.);
        runtime.update(|_, tx| {
            tx.scroll_to_x("full-table-horizontal", 220.);
        });
        runtime.frame(0.016);
        let after = header(&runtime);
        assert!((after.rect[1] - before.rect[1]).abs() < 0.5);
        assert!(after.scrolled[0] > 0.);
        assert_eq!(target(&runtime).scrolled[0], after.scrolled[0]);
        runtime.update(|app, _| crate::panel::open_file_at(app, "data/builds.csv".into(), Some(1502)));
        runtime.frame(0.016);
        runtime.frame(0.016);
        assert!(runtime.elements().into_iter().any(|element| {
            element.key.as_deref() == Some("full-file-row-1500") && element.rect[1] < 900.
        }), "a second jump on a mounted table also lands");
    }
}
