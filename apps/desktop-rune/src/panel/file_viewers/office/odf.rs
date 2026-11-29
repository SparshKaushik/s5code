use roxmltree::Node;

use super::{Block, DocumentView, Format, MAX_BLOCKS, MAX_PAGES, Page, Sheet, xml};

const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const PRESENTATION: &str = "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0";
const ROWS: usize = 500;
const COLUMNS: usize = 50;
const MAX_TEXT: usize = 8 * 1024 * 1024;
const MAX_CELL: usize = 10_000;
const MAX_PAGE_TABLE_CELLS: usize = 10_000;

fn ignored(node: Node<'_, '_>) -> bool {
    node.has_tag_name((OFFICE, "annotation"))
        || node.has_tag_name((TEXT, "tracked-changes"))
        || node.has_tag_name((DRAW, "object"))
        || node.has_tag_name((DRAW, "object-ole"))
        || node.has_tag_name((PRESENTATION, "notes"))
}

fn walk<'a, 'input: 'a>(
    root: Node<'a, 'input>,
    descend: impl Fn(Node<'a, 'input>) -> bool,
) -> impl Iterator<Item = Node<'a, 'input>> {
    let mut pending = root.children().rev().collect::<Vec<_>>();
    std::iter::from_fn(move || {
        while let Some(node) = pending.pop() {
            if ignored(node) {
                continue;
            }
            if descend(node) {
                pending.extend(node.children().rev());
            }
            return Some(node);
        }
        None
    })
}

fn is_paragraph(node: Node<'_, '_>) -> bool {
    node.has_tag_name((TEXT, "p")) || node.has_tag_name((TEXT, "h"))
}

fn append_contents(node: Node<'_, '_>, text: &mut String, limit: usize) -> Option<()> {
    for child in walk(node, |node| !is_paragraph(node) && !node.has_tag_name((TABLE, "table"))) {
        let remaining = limit.checked_sub(text.len())?;
        let value = if child.is_text() {
            child.text().unwrap_or_default()
        } else if child.has_tag_name((TEXT, "line-break")) {
            "\n"
        } else if child.has_tag_name((TEXT, "tab")) {
            "\t"
        } else if child.has_tag_name((TEXT, "s")) {
            let count = child.attribute((TEXT, "c")).unwrap_or("1").parse::<usize>().ok()?;
            if count > remaining {
                return None;
            }
            text.extend(std::iter::repeat_n(' ', count));
            continue;
        } else {
            continue;
        };
        if value.len() > remaining {
            return None;
        }
        text.push_str(value);
    }
    Some(())
}

fn repeat(node: Node<'_, '_>, key: &str, max: usize) -> Result<usize, String> {
    node.attribute((TABLE, key))
        .unwrap_or("1")
        .parse::<u64>()
        .ok()
        .filter(|&value| value > 0 && value <= (1 << 53) - 1)
        .map(|value| value.min((max + 1) as u64) as usize)
        .ok_or_else(|| "This spreadsheet contains invalid repeated cells.".into())
}

fn cell_value(cell: Node<'_, '_>) -> Result<String, &'static str> {
    const TOO_LARGE: &str = "A spreadsheet cell is too large to preview.";
    let mut value = String::new();
    let mut first = true;
    for paragraph in walk(cell, |node| !is_paragraph(node) && !node.has_tag_name((TABLE, "table")))
        .filter(|node| is_paragraph(*node))
    {
        if !first {
            value.push('\n');
        }
        first = false;
        append_contents(paragraph, &mut value, MAX_CELL).ok_or(TOO_LARGE)?;
        if value.len() > MAX_CELL {
            return Err(TOO_LARGE);
        }
    }
    if value.is_empty() {
        let raw = ["value", "date-value", "boolean-value", "string-value", "time-value"]
            .into_iter()
            .find_map(|name| cell.attribute((OFFICE, name)))
            .unwrap_or_default();
        if raw.len() > MAX_CELL {
            return Err(TOO_LARGE);
        }
        value.push_str(raw);
    }
    Ok(value)
}

fn sheet(
    table: Node<'_, '_>,
    index: usize,
    bytes: &mut usize,
    limited: &mut bool,
) -> Result<Sheet, String> {
    let mut rows = Vec::new();
    let mut empty_rows = 0;
    let mut columns = 1;
    let row_nodes = walk(table, |node| {
        node.has_tag_name((TABLE, "table-header-rows"))
            || node.has_tag_name((TABLE, "table-rows"))
            || node.has_tag_name((TABLE, "table-row-group"))
    });
    for node in row_nodes.filter(|node| node.has_tag_name((TABLE, "table-row"))) {
        let mut cells = Vec::new();
        for cell in node.children().filter(|c| {
            c.has_tag_name((TABLE, "table-cell")) || c.has_tag_name((TABLE, "covered-table-cell"))
        }) {
            let count = repeat(cell, "number-columns-repeated", COLUMNS)?;
            let value = cell_value(cell)?;
            *limited |= !value.is_empty() && cells.len() + count > COLUMNS;
            cells.extend(std::iter::repeat_n(value, count.min(COLUMNS - cells.len())));
        }
        while cells.last().is_some_and(String::is_empty) {
            cells.pop();
        }
        let count = repeat(node, "number-rows-repeated", ROWS)?;
        if cells.is_empty() {
            empty_rows = (empty_rows + count).min(ROWS);
            continue;
        }
        *limited |= rows.len() + empty_rows + count > ROWS;
        rows.resize_with((rows.len() + empty_rows).min(ROWS), Vec::new);
        empty_rows = 0;
        let copies = count.min(ROWS - rows.len());
        if copies == 0 {
            break;
        }
        *bytes += copies * cells.iter().map(|value| value.len() + size_of::<String>()).sum::<usize>();
        if *bytes > MAX_TEXT {
            return Err("This spreadsheet has too much text to preview.".into());
        }
        columns = columns.max(cells.len());
        rows.extend(std::iter::repeat_n(cells, copies));
    }
    let name = table.attribute((TABLE, "name"))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Sheet {}", index + 1));
    Ok(Sheet { name, rows, columns })
}

fn page(root: Node<'_, '_>, bytes: &mut usize, limited: &mut bool) -> Result<Page, String> {
    let mut blocks = Vec::new();
    let mut cells_left = MAX_PAGE_TABLE_CELLS;
    for node in walk(root, |node| !is_paragraph(node) && !node.has_tag_name((TABLE, "table"))) {
        if blocks.len() == MAX_BLOCKS {
            *limited = true;
            break;
        }
        if is_paragraph(node) {
            let mut text = String::new();
            append_contents(node, &mut text, MAX_TEXT - *bytes)
                .ok_or("This document has too much text to preview.")?;
            *bytes += text.len();
            if !text.trim().is_empty() {
                blocks.push(Block::Paragraph { text, heading: node.has_tag_name((TEXT, "h")) });
            }
        } else if node.has_tag_name((TABLE, "table")) {
            let mut table = sheet(node, 0, bytes, limited)?;
            let count = table.rows.iter().take_while(|row| {
                let Some(remaining) = cells_left.checked_sub(row.len().max(1)) else { return false };
                cells_left = remaining;
                true
            }).count();
            *limited |= count < table.rows.len();
            table.rows.truncate(count);
            blocks.push(Block::Table(table.rows));
        }
    }
    Ok(Page { blocks })
}

pub(super) fn open(format: Format, source: &str, limited: &mut bool) -> Result<DocumentView, String> {
    let document = xml(source)?;
    let body = document.root_element().children().find(|node| node.has_tag_name((OFFICE, "body")))
        .ok_or("This OpenDocument file has no readable content.")?;
    let payload = |name: &str| body.children().find(|node| node.has_tag_name((OFFICE, name)))
        .ok_or("This OpenDocument file has no readable content.");
    let mut bytes = 0;
    match format {
        Format::OpenDocumentText => {
            page(payload("text")?, &mut bytes, limited).map(DocumentView::Word)
        }
        Format::OpenDocumentSheet => {
            let mut tables = payload("spreadsheet")?.children().filter(|n| n.has_tag_name((TABLE, "table")));
            let sheets = tables.by_ref().take(MAX_PAGES).enumerate()
                .map(|(i, n)| sheet(n, i, &mut bytes, limited))
                .collect::<Result<Vec<_>, _>>()?;
            if sheets.is_empty() {
                return Err("This workbook has no sheets to preview.".into());
            }
            *limited |= tables.next().is_some();
            Ok(DocumentView::Sheet(sheets))
        }
        Format::OpenDocumentSlides => {
            let mut slides = payload("presentation")?.children().filter(|n| n.has_tag_name((DRAW, "page")));
            let pages = slides.by_ref().take(MAX_PAGES)
                .map(|n| page(n, &mut bytes, limited))
                .collect::<Result<Vec<_>, _>>()?;
            if pages.is_empty() {
                return Err("This presentation has no slides.".into());
            }
            *limited |= slides.next().is_some();
            Ok(DocumentView::Slides(pages))
        }
        _ => unreachable!("OpenDocument format"),
    }
}
