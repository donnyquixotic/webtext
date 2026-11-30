//! Links and images, written absolute against the page's base URL.

use htmd::element_handler::{
    Context, ContextKind, Element, ElementHandler, HandlerResult, Handlers,
};
use htmd::node::Node;
use url::{ParseError, Url};

use crate::html::is;

/// Schemes a reader of the document can follow.
const FOLLOWABLE: [&str; 3] = ["http", "https", "mailto"];

/// The URL a page's links resolve against: its own `<base href>`, resolved
/// against the one supplied, else the one supplied.
pub(crate) fn base(root: &Node<'_>, supplied: Option<&Url>) -> Option<Url> {
    let element = root.find(|node| is(node, "base") && node.attr("href").is_some());
    let declared = element.and_then(|element| {
        let href = element.attr("href")?;
        Url::options().base_url(supplied).parse(&href).ok()
    });
    declared.or_else(|| supplied.cloned())
}

/// Writes `<a>` and `<img>` with targets a reader can follow.
pub(crate) struct Links {
    pub(crate) base: Option<Url>,
}

impl ElementHandler for Links {
    fn handle(&self, handlers: &dyn Handlers, element: &Element) -> Option<HandlerResult> {
        if element.tag == "img" {
            return self.image(element.node);
        }
        // Without an `href` an `<a>` is no link, and may hold blocks.
        let Some(href) = element.node.attr("href") else {
            return Some(handlers.walk_children(element.node, element.context));
        };
        let inline = Context {
            kind: ContextKind::Inline,
            ..element.context
        };
        let text = handlers.walk_children_content(element.node, inline);
        Some(match self.target(&href) {
            Some(target) => format!("[{}]({})", one_line(text), destination(&target)).into(),
            None => text.into(),
        })
    }
}

/// A link's text on one line: the blocks of a linked card, such as a
/// heading and a paragraph, joined with single spaces, since a blank line
/// would end the link. Text already on one line keeps its spaces, which
/// separate it from the words around the link.
fn one_line(text: String) -> String {
    if !text.contains('\n') {
        return text;
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Links {
    /// An image with alternative text; one without is decoration, and dropped.
    fn image(&self, image: &Node<'_>) -> Option<HandlerResult> {
        let alt = image.attr("alt")?;
        let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
        if alt.is_empty() {
            return None;
        }
        let alt = alt
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]");
        let target = image.attr("src").and_then(|src| self.target(&src));
        Some(match target {
            Some(target) => format!("![{alt}]({})", destination(&target)).into(),
            None => alt.into(),
        })
    }

    /// Where `href` points, as the document writes it: resolved when there
    /// is a base, a fragment or relative link as written when there is none,
    /// and `None` when a reader cannot follow it.
    fn target(&self, href: &str) -> Option<String> {
        if href.starts_with('#') {
            return Some(href.to_owned());
        }
        match Url::options().base_url(self.base.as_ref()).parse(href) {
            Ok(url) => FOLLOWABLE.contains(&url.scheme()).then(|| url.into()),
            Err(ParseError::RelativeUrlWithoutBase) => Some(href.to_owned()),
            Err(_) => None,
        }
    }
}

/// A link destination that Markdown reads back as the same target.
fn destination(target: &str) -> String {
    let mut written = String::with_capacity(target.len());
    for character in target.chars() {
        match character {
            '(' | ')' | '<' | '>' | '\\' => {
                written.push('\\');
                written.push(character);
            }
            ' ' => written.push_str("%20"),
            _ => written.push(character),
        }
    }
    written
}
