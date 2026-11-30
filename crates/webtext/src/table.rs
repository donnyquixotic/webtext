//! Tables with a header row, as GFM pipe tables that keep every cell in its
//! column.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use htmd::element_handler::{Context, Element, ElementHandler, HandlerResult, Handlers};
use htmd::node::Node;

use crate::html::{children, is};

/// The widest `colspan` a browser honours.
const MAX_COLSPAN: usize = 1000;

/// Writes a table that has a `th` or `thead` as a pipe table; any other
/// table is the converter's, written as its content.
pub(crate) struct Tables {
    /// Set when a written table had a spanning cell or a table in a cell.
    pub(crate) complex: Arc<AtomicBool>,
}

impl ElementHandler for Tables {
    fn handle(&self, handlers: &dyn Handlers, element: &Element) -> Option<HandlerResult> {
        let table = element.node;
        let nested = ancestors(table).any(|node| is(&node, "td") || is(&node, "th"));
        let groups = row_groups(table);
        let has_header = children(table).any(|child| is(&child, "thead"))
            || groups
                .iter()
                .flatten()
                .any(|row| children(row).any(|cell| is(&cell, "th")));
        if nested || !has_header {
            return handlers.fallback(element);
        }
        let mut grid = Vec::new();
        for rows in &groups {
            let (group, complex) = group_grid(handlers, rows);
            grid.extend(group);
            if complex {
                self.complex.store(true, Ordering::Relaxed);
            }
        }
        let width = grid.iter().map(Vec::len).max().unwrap_or_default();
        let (header, body) = grid.split_first()?;
        let mut markdown = String::from("\n\n");
        for caption in children(table).filter(|child| is(child, "caption")) {
            let text = handlers.walk_children_content(&caption, Context::BLOCK);
            markdown.push_str(text.trim());
            markdown.push_str("\n\n");
        }
        markdown.push_str(&line(header, width));
        markdown.push_str(&"| --- ".repeat(width));
        markdown.push_str("|\n");
        for row in body {
            markdown.push_str(&line(row, width));
        }
        markdown.push('\n');
        Some(markdown.into())
    }
}

/// The rows of each of the table's `thead`, `tbody` and `tfoot`, in order;
/// the parser puts a row written directly in a table into a `tbody`.
fn row_groups<'a>(table: &Node<'a>) -> Vec<Vec<Node<'a>>> {
    children(table)
        .filter(|child| {
            ["thead", "tbody", "tfoot"]
                .iter()
                .any(|section| is(child, section))
        })
        .map(|section| children(&section).filter(|row| is(row, "tr")).collect())
        .collect()
}

/// Each row's cells in their columns: a spanning cell is written in its
/// first position and leaves the others empty. Also says whether any cell
/// spans or holds a table.
fn group_grid(handlers: &dyn Handlers, rows: &[Node<'_>]) -> (Vec<Vec<String>>, bool) {
    let mut grid: Vec<Vec<Option<String>>> = vec![Vec::new(); rows.len()];
    let mut complex = false;
    for (index, row) in rows.iter().enumerate() {
        let mut column = 0;
        for cell in children(row).filter(|cell| is(cell, "td") || is(cell, "th")) {
            while grid[index].get(column).is_some_and(Option::is_some) {
                column += 1;
            }
            // As in a browser, a row span stops at its group's last row, and
            // a span of zero reaches it.
            let remaining = rows.len() - index;
            let rowspan = match span(&cell, "rowspan") {
                Some(0) => remaining,
                Some(rowspan) => rowspan.min(remaining),
                None => 1,
            };
            let colspan = span(&cell, "colspan")
                .filter(|&colspan| colspan > 0)
                .map_or(1, |colspan| colspan.min(MAX_COLSPAN));
            complex |= rowspan > 1 || colspan > 1 || cell.find(|node| is(node, "table")).is_some();
            for (offset, spanned) in grid[index..index + rowspan].iter_mut().enumerate() {
                if spanned.len() < column + colspan {
                    spanned.resize(column + colspan, None);
                }
                spanned[column..column + colspan].fill(Some(String::new()));
                if offset == 0 {
                    spanned[column] = Some(cell_text(handlers, &cell));
                }
            }
            column += colspan;
        }
    }
    let grid = grid
        .into_iter()
        .map(|row| row.into_iter().map(Option::unwrap_or_default).collect())
        .collect();
    (grid, complex)
}

fn span(cell: &Node<'_>, attribute: &str) -> Option<usize> {
    cell.attr(attribute)?.trim().parse().ok()
}

/// A cell's content on one line, with its pipes escaped.
fn cell_text(handlers: &dyn Handlers, cell: &Node<'_>) -> String {
    let content = handlers
        .handle(cell, Context::BLOCK)
        .map(|result| result.content)
        .unwrap_or_default();
    content.trim().replace('\n', " ").replace('|', "\\|")
}

fn line(cells: &[String], width: usize) -> String {
    let mut line = String::from("|");
    for column in 0..width {
        line.push(' ');
        line.push_str(cells.get(column).map_or("", String::as_str));
        line.push_str(" |");
    }
    line.push('\n');
    line
}

fn ancestors<'a>(node: &Node<'a>) -> impl Iterator<Item = Node<'a>> {
    std::iter::successors(node.parent(), Node::parent)
}
