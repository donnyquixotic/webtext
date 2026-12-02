//! A report as one JSON object: the document, where it came from and what
//! was lost, or the error. A field that does not apply is left out.

use std::io::{self, Write};

use serde::Serialize;
use webtext::{Content, Document, Representation, Url, Warning};

use crate::{Acquisition, Report};

/// Names the shape of the object, so a reader can tell when it changes.
const SCHEMA: &str = "webtext/0";

#[derive(Serialize)]
struct Object<'a> {
    schema: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    acquisition: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    document: Option<DocumentObject<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<SourceObject<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorObject>,
    tool: Tool,
}

#[derive(Serialize)]
struct DocumentObject<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    body: &'a str,
}

#[derive(Serialize)]
struct SourceObject<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    requested_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    final_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    media_type: Option<&'a str>,
    representation: &'static str,
}

#[derive(Serialize)]
struct ErrorObject {
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct Tool {
    name: &'static str,
    version: &'static str,
}

/// Writes the report as one JSON object and a newline on standard output.
pub(crate) fn write(report: &Report) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &object(report))?;
    writeln!(stdout)
}

fn object(report: &Report) -> Object<'_> {
    let mut object = Object {
        schema: SCHEMA,
        status: "error",
        acquisition: report.acquisition.map(|acquisition| match acquisition {
            Acquisition::Provided => "provided",
            Acquisition::Static => "static",
            Acquisition::Dynamic => "dynamic",
        }),
        document: None,
        source: None,
        warnings: None,
        omitted_bytes: None,
        error: None,
        tool: Tool {
            name: "webtext",
            version: env!("CARGO_PKG_VERSION"),
        },
    };
    match &report.result {
        Ok(document) => {
            object.status = status(document);
            object.document = Some(DocumentObject {
                content: document.content.map(|content| match content {
                    Content::Main => "main",
                    Content::Full => "full",
                }),
                title: document.title.as_deref(),
                body: &document.body,
            });
            object.source = Some(SourceObject {
                requested_url: report.source.requested_url.as_ref().map(Url::as_str),
                final_url: report.source.final_url.as_ref().map(Url::as_str),
                http_status: report.source.http_status,
                media_type: report.source.media_type.as_deref(),
                // Only the command knows a browser built the HTML it converted.
                representation: match report.acquisition {
                    Some(Acquisition::Dynamic) => "rendered_dom",
                    _ => representation(document.representation),
                },
            });
            object.warnings = Some(
                document
                    .warnings
                    .iter()
                    .map(|warning| warning.code())
                    .collect(),
            );
            object.omitted_bytes = (document.omitted_bytes > 0).then_some(document.omitted_bytes);
        }
        Err(failure) => {
            object.error = Some(ErrorObject {
                code: failure.code().name(),
                message: failure.message(),
            });
        }
    }
    object
}

/// `partial` when the input or the output was cut, else `ok`.
fn status(document: &Document) -> &'static str {
    let cut = document
        .warnings
        .iter()
        .any(|warning| matches!(warning, Warning::InputTruncated | Warning::OutputTruncated));
    if cut { "partial" } else { "ok" }
}

const fn representation(representation: Representation) -> &'static str {
    match representation {
        Representation::ConvertedHtml => "converted_html",
        Representation::NativeMarkdown => "native_markdown",
        Representation::PlainText => "plain_text",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use webtext::{Input, Options, convert};

    use super::*;
    use crate::Source;

    #[test]
    fn a_rendered_page_is_dynamic_with_a_rendered_dom_and_its_url()
    -> Result<(), Box<dyn std::error::Error>> {
        let url = Url::parse("https://example.com/")?;
        let input = Input {
            bytes: b"<main><h1>Hi</h1></main>",
            media_type: Some("text/html; charset=utf-8"),
            base_url: Some(&url),
        };
        let report = Report {
            acquisition: Some(Acquisition::Dynamic),
            source: Source {
                requested_url: Some(url.clone()),
                ..Source::default()
            },
            result: Ok(convert(&input, &Options::default())?),
        };
        let object = serde_json::to_value(object(&report))?;
        assert_eq!(object["acquisition"], "dynamic");
        assert_eq!(
            object["source"],
            json!({"requested_url": "https://example.com/", "representation": "rendered_dom"})
        );
        Ok(())
    }
}
