//! The `render` command, run as a user runs it, with a stand-in for the
//! browser: a script that prints a fixed DOM, nothing, or never finishes.
//! Rendering in a real browser is tested in the library.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const URL: &str = "http://127.0.0.1:9/";

/// A browser that prints this page, as `--dump-dom` would.
const PAGE: (&str, &str) = (
    "printf '%s' '<main><h1>Rendered</h1><p>First paragraph.</p><p>Second paragraph.</p></main>'",
    "echo ^<main^>^<h1^>Rendered^</h1^>^<p^>First paragraph.^</p^>^<p^>Second paragraph.^</p^>^</main^>",
);
/// A browser that finishes without a document, as one does when the page
/// fails to load.
const NOTHING: (&str, &str) = ("exit 0", "exit /b 0");
/// A browser that never finishes.
const NEVER: (&str, &str) = ("exec sleep 30", ":again\r\ngoto again");

/// Writes a script that behaves as given, ignoring the flags it is passed.
fn browser(name: &str, (unix, windows): (&str, &str)) -> io::Result<PathBuf> {
    let stem = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("browser-{name}"));
    if cfg!(windows) {
        let path = stem.with_extension("cmd");
        fs::write(&path, format!("@echo off\r\n{windows}\r\n"))?;
        return Ok(path);
    }
    let path = stem.with_extension("sh");
    fs::write(&path, format!("#!/bin/sh\n{unix}\n"))?;
    #[cfg(unix)]
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(path)
}

/// Runs `webtext render` with the browser and these arguments, against a
/// loopback URL the stand-in never reaches.
fn render(browser: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_webtext"))
        .arg("render")
        .arg("--browser")
        .arg(browser)
        .arg("--allow-private")
        .args(args)
        .arg(URL)
        .output()
}

fn object(output: &Output) -> Result<Value, Box<dyn Error>> {
    assert_eq!(std::str::from_utf8(&output.stderr)?, "");
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn a_rendered_page_is_markdown_on_standard_output() -> TestResult {
    let output = render(&browser("page-text", PAGE)?, &[])?;
    assert!(output.status.success());
    assert_eq!(
        std::str::from_utf8(&output.stdout)?,
        "# Rendered\n\nFirst paragraph.\n\nSecond paragraph.\n"
    );
    assert_eq!(std::str::from_utf8(&output.stderr)?, "");
    Ok(())
}

#[test]
fn a_rendered_page_is_a_dynamic_object_from_a_rendered_dom() -> TestResult {
    let output = render(&browser("page-json", PAGE)?, &["--json"])?;
    assert!(output.status.success());
    let object = object(&output)?;
    assert_eq!(object["status"], "ok");
    assert_eq!(object["acquisition"], "dynamic");
    assert_eq!(
        object["source"],
        json!({"requested_url": URL, "representation": "rendered_dom"})
    );
    assert_eq!(object["document"]["content"], "main");
    Ok(())
}

#[test]
fn a_rendered_page_cut_short_is_partial() -> TestResult {
    let output = render(
        &browser("page-cut", PAGE)?,
        &["--json", "--max-bytes", "30"],
    )?;
    assert!(output.status.success());
    let object = object(&output)?;
    assert_eq!(object["status"], "partial");
    assert_eq!(object["warnings"], json!(["output_truncated"]));
    assert!(object["omitted_bytes"].as_u64() > Some(0));
    // The newline that ends the document counts toward the 30.
    assert!(object["document"]["body"].as_str().map(str::len) < Some(30));
    Ok(())
}

#[test]
fn a_browser_without_a_document_is_a_network_error_and_exits_4() -> TestResult {
    let output = render(&browser("nothing", NOTHING)?, &["--json"])?;
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(object(&output)?["error"]["code"], "network_error");
    Ok(())
}

#[test]
fn a_browser_past_the_time_limit_is_a_timeout_and_exits_6() -> TestResult {
    let output = render(&browser("never", NEVER)?, &["--json", "--timeout", "1"])?;
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(object(&output)?["error"]["code"], "timeout");
    Ok(())
}

#[test]
fn an_invalid_url_is_invalid_input_and_exits_2() -> TestResult {
    let output = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .args(["render", "--json", "not a url"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(object(&output)?["error"]["code"], "invalid_input");
    Ok(())
}

#[test]
fn an_invalid_url_reaches_the_terminal_escaped() -> TestResult {
    let output = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .args(["render", "\u{1b}[31mnot a url\r"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    let reaches_the_terminal = |character: char| character.is_control() && character != '\n';
    assert!(!stderr.contains(reaches_the_terminal), "{stderr:?}");
    Ok(())
}
