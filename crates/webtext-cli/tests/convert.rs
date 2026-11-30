//! The `convert` command, run as a user runs it.

use std::io::{self, Write};
use std::process::{Command, Output, Stdio};

fn convert(input: &[u8]) -> io::Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .arg("convert")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    child.wait_with_output()
}

#[test]
fn html_on_standard_input_is_markdown_on_standard_output() {
    let output = convert(b"<h1>Title</h1><p>See <a href=\"/docs\">the docs</a>.</p>").unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "# Title\n\nSee [the docs](/docs).\n"
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
fn input_that_is_not_utf8_is_refused_as_invalid_input() {
    let output = convert(b"<p>\xe9t\xe9</p>").unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("webtext: ")
    );
}
