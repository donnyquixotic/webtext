//! `--json`: one object for every outcome, and the exit statuses beside it.

use std::error::Error;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const TOOL: &str = env!("CARGO_PKG_VERSION");

fn run(args: &[&str], input: &[u8]) -> io::Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .args(args)
        .arg("--json")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // A fetch does not read its input.
        match stdin.write_all(input) {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error),
            _ => {}
        }
    }
    child.wait_with_output()
}

/// The object on standard output, after checking it is one line and that
/// standard error is silent.
fn object(output: &Output) -> Result<Value, Box<dyn Error>> {
    let stdout = std::str::from_utf8(&output.stdout)?;
    assert_eq!(stdout.matches('\n').count(), 1, "{stdout}");
    assert!(stdout.ends_with('\n'));
    assert_eq!(std::str::from_utf8(&output.stderr)?, "");
    Ok(serde_json::from_str(stdout)?)
}

/// Starts a server that answers every request with `handler`.
fn serve(
    handler: impl Fn(&mut TcpStream) -> io::Result<()> + Send + 'static,
) -> io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/", listener.local_addr()?);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                line.clear();
            }
            let _ = handler(&mut stream);
        }
    });
    Ok(base)
}

fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn error(acquisition: &str, code: &str, message: &str) -> Value {
    json!({
        "schema": "webtext/0",
        "status": "error",
        "acquisition": acquisition,
        "error": {"code": code, "message": message},
        "tool": {"name": "webtext", "version": TOOL},
    })
}

#[test]
fn a_converted_page_is_ok() -> TestResult {
    let page = b"<title>Install</title><main><h1>Install</h1><p>Run it.</p></main>";
    let output = run(
        &["convert", "--media-type", "text/HTML; charset=utf-8"],
        page,
    )?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        object(&output)?,
        json!({
            "schema": "webtext/0",
            "status": "ok",
            "acquisition": "provided",
            "document": {"content": "main", "title": "Install", "body": "# Install\n\nRun it."},
            "source": {"media_type": "text/html", "representation": "converted_html"},
            "warnings": [],
            "tool": {"name": "webtext", "version": TOOL},
        })
    );
    Ok(())
}

#[test]
fn a_cut_document_is_partial() -> TestResult {
    let output = run(
        &["convert", "--content", "full", "--max-bytes", "20"],
        b"<p>First paragraph.</p><p>Second paragraph.</p>",
    )?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        object(&output)?,
        json!({
            "schema": "webtext/0",
            "status": "partial",
            "acquisition": "provided",
            "document": {"content": "full", "body": "First paragraph."},
            "source": {"representation": "converted_html"},
            "warnings": ["output_truncated"],
            "omitted_bytes": 19,
            "tool": {"name": "webtext", "version": TOOL},
        })
    );
    Ok(())
}

#[test]
fn a_fetched_document_says_where_it_came_from() -> TestResult {
    let base = serve(|stream| {
        respond(
            stream,
            "200 OK",
            "text/markdown; charset=utf-8",
            b"# Native",
        )
    })?;
    let output = run(&["fetch", "--allow-private", &base], b"")?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        object(&output)?,
        json!({
            "schema": "webtext/0",
            "status": "ok",
            "acquisition": "static",
            "document": {"body": "# Native"},
            "source": {
                "requested_url": base,
                "final_url": base,
                "http_status": 200,
                "media_type": "text/markdown",
                "representation": "native_markdown",
            },
            "warnings": [],
            "tool": {"name": "webtext", "version": TOOL},
        })
    );
    Ok(())
}

#[test]
fn each_fetch_error_is_an_object_with_its_code_and_status() -> TestResult {
    let missing = serve(|stream| {
        respond(
            stream,
            "404 Not Found",
            "text/html",
            b"<p>secret page body</p>",
        )
    })?;
    let slow = serve(|stream| {
        thread::sleep(Duration::from_secs(5));
        respond(stream, "200 OK", "text/html", b"")
    })?;
    let image = serve(|stream| respond(stream, "200 OK", "image/png", b"\x89PNG"))?;
    // A port that was free a moment ago refuses the connection.
    let closed = format!(
        "http://{}/",
        TcpListener::bind("127.0.0.1:0")?.local_addr()?
    );
    let cases = [
        (
            vec!["fetch", "not a url"],
            2,
            "invalid_input",
            "invalid value 'not a url' for '<URL>': relative URL without a base".to_owned(),
        ),
        (
            vec!["fetch", "ftp://example.com/"],
            3,
            "policy_denied",
            "ftp://example.com/ is not an http or https URL".to_owned(),
        ),
        (
            vec!["fetch", "--allow-private", &missing],
            4,
            "http_error",
            format!("{missing} answered with status 404"),
        ),
        (
            vec!["fetch", "--allow-private", &image],
            5,
            "unsupported_media",
            "unsupported media type: \"image/png\"".to_owned(),
        ),
        (
            vec!["fetch", "--allow-private", "--timeout", "1", &slow],
            6,
            "timeout",
            format!("fetching {slow} took longer than the time limit"),
        ),
    ];
    for (args, status, code, message) in cases {
        let output = run(&args, b"")?;
        assert_eq!(output.status.code(), Some(status), "{code}");
        assert_eq!(object(&output)?, error("static", code, &message), "{code}");
    }

    let output = run(&["fetch", "--allow-private", &closed], b"")?;
    assert_eq!(output.status.code(), Some(4));
    let refused = object(&output)?;
    assert_eq!(refused["error"]["code"], "network_error");
    assert!(refused.get("document").is_none());
    Ok(())
}

#[test]
fn a_convert_error_is_an_object() -> TestResult {
    let output = run(&["convert", "--media-type", "application/pdf"], b"%PDF-1.7")?;
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(
        object(&output)?,
        error(
            "provided",
            "unsupported_media",
            "unsupported media type: \"application/pdf\""
        )
    );
    Ok(())
}

#[test]
fn wrong_arguments_are_an_object_too() -> TestResult {
    let output = run(&["convert", "--base-url", "docs/"], b"<p>x</p>")?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        object(&output)?,
        error(
            "provided",
            "invalid_input",
            "invalid value 'docs/' for '--base-url <URL>': relative URL without a base"
        )
    );
    let output = run(&["fetch", "--timeout", "soon", "https://example.com/"], b"")?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(object(&output)?["error"]["code"], "invalid_input");
    Ok(())
}

#[test]
fn a_title_keeps_no_control_characters() -> TestResult {
    let output = run(
        &["convert"],
        "<title>A\u{9b}2J\u{7f}B</title><p>Text.</p>".as_bytes(),
    )?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(object(&output)?["document"]["title"], "AB");
    Ok(())
}

#[test]
fn a_cut_input_is_partial_without_omitted_bytes() -> TestResult {
    let base = serve(|stream| {
        respond(
            stream,
            "200 OK",
            "text/plain",
            &vec![b'a'; 8 * 1024 * 1024 + 10],
        )
    })?;
    let output = run(
        &["fetch", "--allow-private", "--max-bytes", "20000000", &base],
        b"",
    )?;
    assert_eq!(output.status.code(), Some(0));
    let partial = object(&output)?;
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["warnings"], json!(["input_truncated"]));
    assert!(partial.get("omitted_bytes").is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_not_utf8_is_invalid_input() -> TestResult {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let argument = OsStr::from_bytes(b"\xff");
    let with_json = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .args([OsStr::new("fetch"), argument, OsStr::new("--json")])
        .output()?;
    assert_eq!(with_json.status.code(), Some(2));
    assert_eq!(object(&with_json)?["error"]["code"], "invalid_input");

    let without = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .args([OsStr::new("fetch"), argument])
        .output()?;
    assert_eq!(without.status.code(), Some(2));
    assert_eq!(without.stdout, b"");
    Ok(())
}

#[test]
fn a_render_of_a_private_address_is_refused_before_a_browser_starts() -> TestResult {
    let output = run(
        &[
            "render",
            "--browser",
            "no-such-browser",
            "http://127.0.0.1:9/",
        ],
        b"",
    )?;
    assert_eq!(output.status.code(), Some(3));
    let object = object(&output)?;
    assert_eq!(object["acquisition"], "dynamic");
    assert_eq!(object["error"]["code"], "policy_denied");
    Ok(())
}

#[test]
fn a_browser_that_cannot_start_is_provider_unavailable_and_exits_4() -> TestResult {
    let output = run(
        &[
            "render",
            "--browser",
            "no-such-browser",
            "--allow-private",
            "http://127.0.0.1:9/",
        ],
        b"",
    )?;
    assert_eq!(output.status.code(), Some(4));
    let object = object(&output)?;
    assert_eq!(object["error"]["code"], "provider_unavailable");
    let message = object["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("no-such-browser"), "{message}");
    Ok(())
}
