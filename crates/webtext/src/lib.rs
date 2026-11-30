//! Web documents as Markdown.
//!
//! Conversion is pure: it reads the document it is given and nothing else,
//! so it never touches the network or the disk.

use htmd::HtmlToMarkdown;

/// Elements whose content is code or styling for the browser, never text for
/// the reader.
const SKIPPED_TAGS: [&str; 2] = ["script", "style"];

/// Why a document could not be converted.
#[derive(Debug, thiserror::Error)]
#[error("the document could not be converted: {0}")]
pub struct ConvertError(#[from] std::io::Error);

/// Converts an HTML document to Markdown.
///
/// ```
/// let markdown = webtext::html_to_markdown("<h1>Title</h1><p>Some <em>text</em>.</p>")?;
/// assert_eq!(markdown, "# Title\n\nSome *text*.");
/// # Ok::<(), webtext::ConvertError>(())
/// ```
///
/// # Errors
///
/// Returns [`ConvertError`] when the converter cannot write its output.
pub fn html_to_markdown(html: &str) -> Result<String, ConvertError> {
    let converter = HtmlToMarkdown::builder()
        .skip_tags(SKIPPED_TAGS.to_vec())
        .build();
    Ok(converter.convert(html)?)
}

#[cfg(test)]
mod tests {
    use super::html_to_markdown;

    #[test]
    fn scripts_and_styles_leave_no_text() {
        let html = "<style>p { margin: 0 }</style><p>Kept.</p><script>window.x = 1</script>";
        assert_eq!(html_to_markdown(html).unwrap(), "Kept.");
    }

    #[test]
    fn a_code_block_keeps_its_language_and_lines() {
        let html = "<pre><code class=\"language-rust\">fn main() {\n    run();\n}</code></pre>";
        assert_eq!(
            html_to_markdown(html).unwrap(),
            "```rust\nfn main() {\n    run();\n}\n```"
        );
    }
}
