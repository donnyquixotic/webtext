//! Web documents as Markdown.
//!
//! [`convert`] turns an HTML page into Markdown that keeps its code blocks,
//! tables and links, drops its navigation, scripts and styles, and stays
//! within a size limit. Conversion is pure: it reads the document it is
//! given and nothing else, so it never touches the network or the disk.
//!
//! # Features
//!
//! Both are off by default, and conversion builds without them.
//!
//! - `fetch`: [`fetch`] gets one `http` or `https` URL. It refuses private
//!   addresses, checks every redirect, and bounds the time and the bytes.
//! - `render`: [`render`] loads one URL in an installed Chrome, Chromium or
//!   Edge and returns the page its scripts built. Every request the browser
//!   makes passes the address rules of `fetch`.
//!
//! ```no_run
//! # #[cfg(feature = "fetch")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use webtext::{Input, Limits, Options, Url};
//!
//! let url = Url::parse("https://example.com/")?;
//! let fetched = webtext::fetch(&url, &Limits::default())?;
//! let document = webtext::convert(&Input::from(&fetched), &Options::default())?;
//! println!("{}", document.body);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "fetch"))]
//! # fn main() {}
//! ```

mod code;
mod decode;
#[cfg(feature = "fetch")]
mod fetch;
mod html;
mod links;
mod output;
#[cfg(feature = "fetch")]
mod policy;
#[cfg(feature = "render")]
mod proxy;
#[cfg(feature = "render")]
mod render;
mod table;

use std::fmt;

use html::MAX_DEPTH;

#[cfg(feature = "fetch")]
pub use fetch::{FetchError, Fetched, Limits, fetch};
#[cfg(feature = "fetch")]
pub use policy::Refused;
#[cfg(feature = "render")]
pub use render::{RenderError, Rendered, render};
pub use url::Url;

/// One document to convert, as bytes with what is known about them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    /// Which part of an HTML page becomes the document.
    pub content: Content,
    /// The most bytes of Markdown the document's body may hold; a longer
    /// one is cut at a paragraph and reported partial.
    pub max_output_bytes: usize,
}

impl Default for Options {
    /// The main content, in at most 256 KiB.
    fn default() -> Self {
        Self {
            content: Content::Main,
            max_output_bytes: 256 * 1024,
        }
    }
}

/// Which part of an HTML page becomes the document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Content {
    /// The page's own main content: its `<main>` or `role="main"` element,
    /// else its only `<article>`, else the body without its navigation.
    #[default]
    Main,
    /// Everything in the body that is text for a reader.
    Full,
}

/// A converted document.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    /// How many bytes of the body were cut to stay within
    /// [`Options::max_output_bytes`].
    pub omitted_bytes: usize,
}

/// What a document's body was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Representation {
    /// HTML converted to Markdown.
    ConvertedHtml,
    /// Markdown passed through.
    NativeMarkdown,
    /// Plain text passed through.
    PlainText,
}

/// Something lost or guessed while converting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Warning {
    /// Some bytes did not decode in the document's character set and were
    /// replaced with U+FFFD.
    EncodingLoss,
    /// The page marks no main content, so the body without its navigation
    /// was taken instead.
    MainNotMarked,
    /// A table was not written as it is laid out: a cell spanning rows or
    /// columns is written once, with the positions it spans left empty; a
    /// table inside a cell is written as its text; and so is a table once
    /// the page's tables claim more than two million positions between them.
    ComplexTable,
    /// The body was cut to stay within [`Options::max_output_bytes`].
    OutputTruncated,
    /// The fetched body was longer than 8 MiB and was cut there before
    /// converting.
    InputTruncated,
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
            Self::OutputTruncated => "output_truncated",
            Self::InputTruncated => "input_truncated",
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
    // Quoted and escaped: the type comes from a server, and its parameters
    // may hold control characters.
    #[error("unsupported media type: {0:?}")]
    UnsupportedMedia(String),
    /// The page nests deeper than 512 levels, the depth at which browsers
    /// stop nesting.
    #[error("the page nests deeper than {MAX_DEPTH} levels")]
    TooDeep,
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
/// HTML, Markdown or plain text, [`ConvertError::TooDeep`] when the page
/// nests too deep, and [`ConvertError::Converter`] when the converter fails.
pub fn convert(input: &Input<'_>, options: &Options) -> Result<Document, ConvertError> {
    let decoded = decode::decode(input)?;
    let mut warnings = Vec::new();
    if decoded.lossy {
        warnings.push(Warning::EncodingLoss);
    }
    let (title, body, content) = if decoded.representation == Representation::ConvertedHtml {
        let page = html::convert(&decoded.text, options.content, input.base_url)?;
        warnings.extend(page.warnings);
        (page.title, page.body, Some(options.content))
    } else {
        (None, decoded.text.into_owned(), None)
    };
    let body = output::collapse_blank_lines(&output::strip_controls(&body));
    let (body, omitted_bytes) = output::bound(body, options.max_output_bytes);
    if omitted_bytes > 0 {
        warnings.push(Warning::OutputTruncated);
    }
    Ok(Document {
        title: title.map(|title| output::strip_controls(&title).into_owned()),
        body,
        content,
        representation: decoded.representation,
        warnings,
        omitted_bytes,
    })
}
