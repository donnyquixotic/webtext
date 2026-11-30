//! Code blocks: every `<pre>` fenced, its text written exactly.

use htmd::node::Node;

use crate::html::{children, is, is_never_text};

/// Class prefixes that name a code block's language.
const LANGUAGE_PREFIXES: [&str; 3] = ["language-", "lang-", "highlight-"];
/// The shortest fence Markdown reads as one.
const MIN_FENCE: usize = 3;

/// Writes a `<pre>` as a fenced code block of its text, so markup inside it,
/// such as links in highlighted source, never becomes Markdown in the code.
pub(crate) fn code_block(pre: &Node<'_>) -> String {
    let mut code = String::new();
    push_text(pre, &mut code);
    let code = code.strip_suffix('\n').unwrap_or(&code);
    let fence = "`".repeat((longest_backtick_run(code) + 1).max(MIN_FENCE));
    let language = language(pre).unwrap_or_default();
    format!("\n\n{fence}{language}\n{code}\n{fence}\n\n")
}

fn push_text(node: &Node<'_>, code: &mut String) {
    for child in children(node).filter(|child| !is_never_text(child)) {
        match child.text() {
            Some(text) => code.push_str(&text),
            None => push_text(&child, code),
        }
    }
}

fn longest_backtick_run(code: &str) -> usize {
    code.split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or_default()
}

/// The language a class names on the `<pre>`, its `<code>`, or the element
/// around it. A backtick would end the fence's info string, so a class
/// holding one names nothing.
fn language(pre: &Node<'_>) -> Option<String> {
    let code = children(pre).find(|child| is(child, "code"));
    [Some(pre.clone()), code, pre.parent()]
        .into_iter()
        .flatten()
        .find_map(|node| {
            let class = node.attr("class")?;
            class
                .split_ascii_whitespace()
                .find_map(|name| {
                    LANGUAGE_PREFIXES
                        .iter()
                        .find_map(|prefix| name.strip_prefix(prefix))
                })
                .filter(|language| !language.is_empty() && !language.contains('`'))
                .map(str::to_owned)
        })
}
