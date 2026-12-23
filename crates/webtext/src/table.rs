//! Tables as GFM pipe tables that keep every cell in its column.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use htmd::element_handler::{Context, Element, ElementHandler, HandlerResult, Handlers};
use htmd::node::Node;

use crate::html::{children, is};

/// The widest `colspan` a browser honours.
const MAX_COLSPAN: usize = 1000;
/// The most grid positions a table may take to lay out. Spans multiply: a
/// few thousand cells can claim billions of positions.
const MAX_POSITIONS: usize = 1 << 20;

/// Writes a table as a pipe table, except a table in a cell, a laid-out
/// table or one too large to lay out, which are the converter's, written as
/// their content.
pub(crate) struct Tables {
    /// Set when a table had a spanning cell or a table in a cell, or was too
    /// large to lay out.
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
        // A table without a header that holds code or another table lays a
        // page out rather than tabulating it.
        let laid_out = !has_header
            && groups.iter().flatten().any(|row| {
                row.find(|node| is(node, "pre") || is(node, "table"))
                    .is_some()
            });
        if nested || laid_out {
            return handlers.fallback(element);
        }
        let mut grid = Vec::new();
        let mut positions = MAX_POSITIONS;
        for rows in &groups {
            let Some((group, complex)) = group_grid(handlers, rows, &mut positions) else {
                self.complex.store(true, Ordering::Relaxed);
                return handlers.fallback(element);
            };
            grid.extend(group);
            if complex {
                self.complex.store(true, Ordering::Relaxed);
            }
        }
        let width = grid.iter().map(Vec::len).max().unwrap_or_default();
        if width == 0 {
            return None;
        }
        // Without a header every row is a body row, under an empty header row.
        let (header, body) = if has_header {
            grid.split_first()?
        } else {
            (&Vec::new(), grid.as_slice())
        };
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
/// spans or holds a table. `None` once the cells claim more than the
/// `positions` left.
fn group_grid(
    handlers: &dyn Handlers,
    rows: &[Node<'_>],
    positions: &mut usize,
) -> Option<(Vec<Vec<String>>, bool)> {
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
                let end = column + colspan;
                // What the cell covers in this row, and what the row grows by
                // to reach it.
                let claimed = colspan + end.saturating_sub(spanned.len());
                *positions = positions.checked_sub(claimed)?;
                if spanned.len() < end {
                    spanned.resize(end, None);
                }
                spanned[column..end].fill(Some(String::new()));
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
    Some((grid, complex))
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
