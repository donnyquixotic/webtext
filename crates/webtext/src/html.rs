//! An HTML page to Markdown: which part of it is the document, and how the
//! converter is configured to write it.

use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use htmd::HtmlToMarkdown;
use htmd::element_handler::{Element, Handlers};
use htmd::node::Node;
use url::Url;

use crate::code::code_block;
use crate::links::{self, Links};
use crate::table::{MAX_POSITIONS, Tables};
use crate::{Content, ConvertError, Warning};

/// Elements whose content is code, styling or embedded documents for the
/// browser, never text for the reader. The title is read from `head`
/// separately.
const NEVER_TEXT: [&str; 8] = [
    "script", "style", "template", "svg", "iframe", "object", "embed", "head",
];
/// What a page's own main content still holds that is not part of it.
const OUTSIDE_MARKED_MAIN: [&str; 2] = ["nav", "aside"];
/// What surrounds the content of a page that marks none.
const OUTSIDE_UNMARKED_MAIN: [&str; 4] = ["nav", "header", "footer", "aside"];
/// A page that runs scripts and converts to less text than this may be one
/// that JavaScript builds.
const JS_SHELL_CHARS: usize = 200;
/// The deepest nesting converted, which is where browsers stop nesting. The
/// converter recurses once per level, so a page without a limit could
/// overflow the stack.
pub(crate) const MAX_DEPTH: usize = 512;
/// The converter's stack: several times what `MAX_DEPTH` levels take in an
/// unoptimized build.
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// A converted HTML page.
pub(crate) struct Page {
    pub(crate) title: Option<String>,
    pub(crate) body: String,
    pub(crate) warnings: Vec<Warning>,
}

/// Converts the part of an HTML page that `content` selects, with links
/// resolved against `base_url`.
///
/// The work runs on a thread of its own, so the depth limit holds whatever
/// stack the caller has.
pub(crate) fn convert(
    html: &str,
    content: Content,
    base_url: Option<&Url>,
) -> Result<Page, ConvertError> {
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, || convert_within_depth(html, content, base_url))?
            .join()
            .unwrap_or_else(|panic| resume_unwind(panic))
    })
}

/// Converts a page on the current thread, refusing one nested deeper than
/// `MAX_DEPTH`.
fn convert_within_depth(
    html: &str,
    content: Content,
    base_url: Option<&Url>,
) -> Result<Page, ConvertError> {
    let tree = HtmlToMarkdown::new().html_to_tree(html)?;
    let root = tree.root();
    if is_deeper_than(&root, MAX_DEPTH) {
        return Err(ConvertError::TooDeep);
    }
    // html5ever always builds a `body`; the root only satisfies the type.
    let body = root
        .find(|node| is(node, "body"))
        .unwrap_or_else(|| root.clone());
    let (selected, outside, mut warnings) = match content {
        Content::Full => (body, &[][..], Vec::new()),
        Content::Main => select_main(&body),
    };
    let complex_table = Arc::new(AtomicBool::new(false));
    let converter = HtmlToMarkdown::builder()
        .skip_tags([&NEVER_TEXT[..], outside].concat())
        .add_handler(
            vec!["a", "img"],
            Links {
                base: links::base(&root, base_url),
            },
        )
        .add_handler(vec!["pre"], |_: &dyn Handlers, pre: &Element| {
            Some(code_block(pre.node).into())
        })
        .add_handler(
            vec!["table"],
            Tables {
                complex: Arc::clone(&complex_table),
                positions: AtomicUsize::new(MAX_POSITIONS),
            },
        )
        .build();
    let markdown = converter.convert(&selected)?;
    if complex_table.load(Ordering::Relaxed) {
        warnings.push(Warning::ComplexTable);
    }
    if root.find(|node| is(node, "script")).is_some() && markdown.chars().count() < JS_SHELL_CHARS {
        warnings.push(Warning::PossibleJsShell);
    }
    Ok(Page {
        title: title(&root),
        body: markdown,
        warnings,
    })
}

/// The page's main content and the elements inside it that are not part of
/// it: its first `<main>` or `role="main"` element, else its only
/// `<article>`, else the body without what surrounds the content.
fn select_main<'a>(body: &Node<'a>) -> (Node<'a>, &'static [&'static str], Vec<Warning>) {
    let marked = body.find(|node| {
        (is(node, "main") || node.attr("role").is_some_and(|role| &*role == "main"))
            && is_text(node)
    });
    if let Some(main) = marked {
        return (main, &OUTSIDE_MARKED_MAIN, Vec::new());
    }
    let mut articles = 0;
    let is_article = |node: &Node<'_>| is(node, "article") && is_text(node);
    let second_article = body.find(|node| {
        articles += usize::from(is_article(node));
        articles == 2
    });
    if second_article.is_none()
        && let Some(article) = body.find(is_article)
    {
        return (article, &OUTSIDE_MARKED_MAIN, Vec::new());
    }
    (
        body.clone(),
        &OUTSIDE_UNMARKED_MAIN,
        vec![Warning::MainNotMarked],
    )
}

/// Whether any node lies more than `limit` levels below `root`, found
/// without recursing.
fn is_deeper_than(root: &Node<'_>, limit: usize) -> bool {
    let mut node = root.clone();
    let mut depth = 0_usize;
    loop {
        if let Some(child) = node.first_child() {
            depth += 1;
            if depth > limit {
                return true;
            }
            node = child;
            continue;
        }
        // Up to the nearest ancestor with a sibling still to visit.
        loop {
            if depth == 0 {
                return false;
            }
            if let Some(sibling) = node.next_sibling() {
                node = sibling;
                break;
            }
            let Some(parent) = node.parent() else {
                return false;
            };
            node = parent;
            depth -= 1;
        }
    }
}

/// The trimmed text of the `<title>` in the page's `head`, unless empty.
fn title(root: &Node<'_>) -> Option<String> {
    let head = root.find(|node| is(node, "head"))?;
    let title = head.find(|node| is(node, "title"))?;
    let mut text = String::new();
    for child in &title.children() {
        if let Some(part) = child.text() {
            text.push_str(&part);
        }
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Whether a node is an element whose content is never text for the reader.
pub(crate) fn is_never_text(node: &Node<'_>) -> bool {
    NEVER_TEXT.iter().any(|tag| is(node, tag))
}

/// Whether a node can be text for the reader: neither it nor an ancestor is
/// never text, as an `<object>`'s fallback content is not.
fn is_text(node: &Node<'_>) -> bool {
    !std::iter::successors(Some(node.clone()), Node::parent).any(|node| is_never_text(&node))
}

pub(crate) fn is(node: &Node<'_>, tag: &str) -> bool {
    node.tag_name() == Some(tag)
}

/// A node's children, borrowed from the tree rather than from the node.
pub(crate) fn children<'a>(node: &Node<'a>) -> impl Iterator<Item = Node<'a>> {
    std::iter::successors(node.first_child(), Node::next_sibling)
}
