//! The `convert` command, run as a user runs it.

use std::error::Error;
use std::io::{self, Write};
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

fn convert(args: &[&str], input: &[u8]) -> io::Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .arg("convert")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // A command that refuses its arguments exits without reading.
        match stdin.write_all(input) {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error),
            _ => {}
        }
    }
    child.wait_with_output()
}

fn text(bytes: Vec<u8>) -> Result<String, Box<dyn Error>> {
    Ok(String::from_utf8(bytes)?)
}

#[test]
fn html_on_standard_input_is_markdown_on_standard_output() -> TestResult {
    let output = convert(
        &[],
        b"<h1>Title</h1><p>See <a href=\"/docs\">the docs</a>.</p>",
    )?;
    assert!(output.status.success());
    assert_eq!(text(output.stdout)?, "# Title\n\nSee [the docs](/docs).\n");
    assert_eq!(text(output.stderr)?, "webtext: warning: main_not_marked\n");
    Ok(())
}

#[test]
fn content_full_keeps_the_navigation() -> TestResult {
    let page = b"<nav><a href=\"/\">Home</a></nav><main><p>Body.</p></main>";
    let output = convert(&["--content", "full"], page)?;
    assert!(output.status.success());
    assert_eq!(text(output.stdout)?, "[Home](/)\n\nBody.\n");
    assert_eq!(text(output.stderr)?, "");
    Ok(())
}

#[test]
fn the_media_type_names_the_character_set() -> TestResult {
    let output = convert(
        &[
            "--media-type",
            "text/html; charset=windows-1252",
            "--content",
            "full",
        ],
        b"<p>r\xe9sum\xe9</p>",
    )?;
    assert!(output.status.success());
    assert_eq!(text(output.stdout)?, "résumé\n");
    Ok(())
}

#[test]
fn undecodable_input_is_converted_with_a_warning() -> TestResult {
    let output = convert(&["--content", "full"], b"<p>r\xe9sum\xe9</p>")?;
    assert!(output.status.success());
    assert_eq!(text(output.stdout)?, "r\u{fffd}sum\u{fffd}\n");
    assert_eq!(text(output.stderr)?, "webtext: warning: encoding_loss\n");
    Ok(())
}

#[test]
fn an_unsupported_media_type_exits_5() -> TestResult {
    let output = convert(&["--media-type", "image/png"], b"\x89PNG")?;
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(text(output.stdout)?, "");
    assert_eq!(
        text(output.stderr)?,
        "webtext: unsupported media type: \"image/png\"\n"
    );
    Ok(())
}

#[test]
fn relative_links_resolve_against_the_base_url() -> TestResult {
    let output = convert(
        &[
            "--base-url",
            "https://example.com/docs/",
            "--content",
            "full",
        ],
        b"<p><a href=\"install\">Install</a></p>",
    )?;
    assert!(output.status.success());
    assert_eq!(
        text(output.stdout)?,
        "[Install](https://example.com/docs/install)\n"
    );
    Ok(())
}

#[test]
fn a_base_url_that_is_not_absolute_exits_2() -> TestResult {
    let output = convert(&["--base-url", "docs/"], b"<p>Text</p>")?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(output.stdout)?, "");
    Ok(())
}

#[test]
fn a_cut_document_is_partial_with_a_warning() -> TestResult {
    let page = b"<p>First paragraph.</p><p>Second paragraph.</p>";
    let output = convert(&["--content", "full", "--max-bytes", "20"], page)?;
    assert!(output.status.success());
    assert_eq!(text(output.stdout)?, "First paragraph.\n");
    assert_eq!(
        text(output.stderr)?,
        "webtext: warning: output_truncated (19 bytes left out)\n"
    );
    Ok(())
}

#[test]
fn standard_output_stays_within_max_bytes() -> TestResult {
    let output = convert(&["--content", "full", "--max-bytes", "3"], b"<p>abcdef</p>")?;
    assert!(output.status.success());
    assert_eq!(text(output.stdout)?, "ab\n");
    let output = convert(&["--content", "full", "--max-bytes", "0"], b"<p>abcdef</p>")?;
    assert_eq!(text(output.stdout)?, "");
    Ok(())
}

#[test]
fn a_page_nested_too_deep_exits_2() -> TestResult {
    let output = convert(&[], "<b>".repeat(100_000).as_bytes())?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(output.stderr)?,
        "webtext: the page nests deeper than 512 levels\n"
    );
    Ok(())
}
