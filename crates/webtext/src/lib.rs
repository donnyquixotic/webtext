//! Web documents as Markdown.
//!
//! Conversion is pure: it reads the document it is given and nothing else,
//! so it never touches the network or the disk.

mod code;
mod decode;
mod html;
mod links;
mod table;

use std::fmt;

pub use url::Url;

/// One document to convert, as bytes with what is known about them.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    /// The document as it arrived, in whatever character set it uses.
    pub bytes: &'a [u8],
    /// A `Content-Type` value such as `text/html; charset=utf-8`; without
    /// one the document is HTML.
    pub media_type: Option<&'a str>,
    /// The URL the document came from, which its relative links resolve
    /// against unless it declares a `<base href>`; without one they stay as
    /// written.
    pub base_url: Option<&'a Url>,
}

/// How a document is converted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Which part of an HTML page becomes the document.
    pub content: Content,
}

/// Which part of an HTML page becomes the document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Content {
    /// The page's own main content: its `<main>` or `role="main"` element,
    /// else its only `<article>`, else the body without its navigation.
    #[default]
    Main,
    /// Everything in the body that is text for a reader.
    Full,
}

/// A converted document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// The trimmed text of the page's `<title>`.
    pub title: Option<String>,
    /// The document as Markdown.
    pub body: String,
    /// The part of the page that was converted; `None` when the input was
    /// Markdown or plain text, where nothing is selected.
    pub content: Option<Content>,
    /// What the body was made from.
    pub representation: Representation,
    /// What the reader should know was lost or guessed, in the order found.
    pub warnings: Vec<Warning>,
}

/// What a document's body was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Representation {
    /// HTML converted to Markdown.
    ConvertedHtml,
    /// Markdown passed through.
    NativeMarkdown,
    /// Plain text passed through.
    PlainText,
}

/// Something lost or guessed while converting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warning {
    /// Some bytes did not decode in the document's character set and were
    /// replaced with U+FFFD.
    EncodingLoss,
    /// The page marks no main content, so the body without its navigation
    /// was taken instead.
    MainNotMarked,
    /// A table had a cell spanning rows or columns, written once with the
    /// positions it spans left empty, or a table inside a cell, written as
    /// its text.
    ComplexTable,
    /// The page runs scripts and has little text: it may be built by
    /// JavaScript, which conversion does not run.
    PossibleJsShell,
}

impl Warning {
    /// The stable code that names this warning in diagnostics and results.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::EncodingLoss => "encoding_loss",
            Self::MainNotMarked => "main_not_marked",
            Self::ComplexTable => "complex_table",
            Self::PossibleJsShell => "possible_js_shell",
        }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Why a document could not be converted.
#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    /// The media type is not HTML, Markdown or plain text.
    #[error("unsupported media type: {0}")]
    UnsupportedMedia(String),
    /// The converter failed, which is a fault in the tool.
    #[error("the converter failed: {0}")]
    Converter(#[from] std::io::Error),
}

/// Converts a document to Markdown.
///
/// ```
/// let base = webtext::Url::parse("https://example.com/guide/")?;
/// let input = webtext::Input {
///     bytes: b"<h1>Title</h1><p>Read <a href=\"install\">this</a>.</p>",
///     media_type: None,
///     base_url: Some(&base),
/// };
/// let document = webtext::convert(&input, &webtext::Options::default())?;
/// assert_eq!(document.body, "# Title\n\nRead [this](https://example.com/guide/install).");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns [`ConvertError::UnsupportedMedia`] when the media type is not
/// HTML, Markdown or plain text, and [`ConvertError::Converter`] when the
/// converter fails.
pub fn convert(input: &Input<'_>, options: &Options) -> Result<Document, ConvertError> {
    let decoded = decode::decode(input)?;
    let mut warnings = Vec::new();
    if decoded.lossy {
        warnings.push(Warning::EncodingLoss);
    }
    if decoded.representation != Representation::ConvertedHtml {
        return Ok(Document {
            title: None,
            body: decoded.text.into_owned(),
            content: None,
            representation: decoded.representation,
            warnings,
        });
    }
    let page = html::convert(&decoded.text, options.content, input.base_url)?;
    warnings.extend(page.warnings);
    Ok(Document {
        title: page.title,
        body: page.body,
        content: Some(options.content),
        representation: Representation::ConvertedHtml,
        warnings,
    })
}
