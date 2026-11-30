//! From bytes and a media type to text: which representation the document
//! is, and which character set it is in.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8};
use htmd::HtmlToMarkdown;
use htmd::node::Node;

use crate::html::is;
use crate::{ConvertError, Input, Representation};

/// How far into an HTML document a `<meta>` may declare its character set.
const META_PRESCAN_BYTES: usize = 1024;

/// A document's text and what it was decoded as.
pub(crate) struct Decoded<'a> {
    pub(crate) text: Cow<'a, str>,
    pub(crate) representation: Representation,
    /// Whether some bytes did not decode and became U+FFFD.
    pub(crate) lossy: bool,
}

/// Decodes the input in the character set it declares: by a byte-order mark,
/// then the media type's `charset`, then, for HTML, a `<meta>` near the
/// start, then UTF-8.
pub(crate) fn decode<'a>(input: &Input<'a>) -> Result<Decoded<'a>, ConvertError> {
    let (representation, charset) = match input.media_type {
        None => (Representation::ConvertedHtml, None),
        Some(media_type) => parse(media_type)?,
    };
    let declared = charset
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .or_else(|| {
            (representation == Representation::ConvertedHtml)
                .then(|| meta_charset(input.bytes))
                .flatten()
        })
        .unwrap_or(UTF_8);
    // `decode` lets a byte-order mark override the declared encoding.
    let (text, _, lossy) = declared.decode(input.bytes);
    Ok(Decoded {
        text,
        representation,
        lossy,
    })
}

/// What a `Content-Type` value says the document is, and its `charset`.
fn parse(media_type: &str) -> Result<(Representation, Option<&str>), ConvertError> {
    let mut parts = media_type.split(';');
    let essence = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let representation = match essence.as_str() {
        "text/html" | "application/xhtml+xml" => Representation::ConvertedHtml,
        "text/markdown" => Representation::NativeMarkdown,
        "text/plain" => Representation::PlainText,
        _ => return Err(ConvertError::UnsupportedMedia(media_type.to_owned())),
    };
    Ok((representation, charset(parts)))
}

/// The value of the `charset` among a media type's parameters.
fn charset<'a>(mut parameters: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    parameters.find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"'))
    })
}

/// The encoding the first `<meta charset>` or `<meta http-equiv="Content-Type">`
/// with a known label declares near the start of an HTML document.
fn meta_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    // Labels are ASCII, which every encoding a page can declare keeps as is.
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(META_PRESCAN_BYTES)]);
    let tree = HtmlToMarkdown::new().html_to_tree(&start).ok()?;
    let mut declared = None;
    tree.root().find(|node| {
        declared = is(node, "meta").then(|| declared_encoding(node)).flatten();
        declared.is_some()
    });
    // A page cannot truthfully declare UTF-16 in a byte-oriented `<meta>`.
    declared.map(Encoding::output_encoding)
}

fn declared_encoding(meta: &Node<'_>) -> Option<&'static Encoding> {
    if let Some(label) = meta.attr("charset") {
        return Encoding::for_label(label.trim().as_bytes());
    }
    let http_equiv = meta.attr("http-equiv")?;
    if !http_equiv.trim().eq_ignore_ascii_case("content-type") {
        return None;
    }
    let content = meta.attr("content")?;
    Encoding::for_label(charset(content.split(';'))?.as_bytes())
}
