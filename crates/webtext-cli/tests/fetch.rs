//! The `fetch` command, run as a user runs it, against a server the test
//! starts on the loopback address.

use std::error::Error;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error>>;

/// Starts a server that answers every request with `handler` and returns
/// its base URL.
fn serve(
    handler: impl Fn(&mut TcpStream) -> io::Result<()> + Send + 'static,
) -> io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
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

fn fetch(args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_webtext"))
        .arg("fetch")
        .args(args)
        .output()
}

fn text(bytes: Vec<u8>) -> Result<String, Box<dyn Error>> {
    Ok(String::from_utf8(bytes)?)
}

#[test]
fn a_page_is_markdown_with_links_resolved_against_its_url() -> TestResult {
    let base = serve(|stream| {
        respond(
            stream,
            "200 OK",
            "text/html",
            b"<main><h1>Docs</h1><p><a href=\"next\">Next</a></p></main>",
        )
    })?;
    let url = format!("{base}/guide/");
    let output = fetch(&["--allow-private", &url])?;
    assert!(output.status.success());
    assert_eq!(
        text(output.stdout)?,
        format!("# Docs\n\n[Next]({base}/guide/next)\n")
    );
    assert_eq!(text(output.stderr)?, "");
    Ok(())
}

#[test]
fn a_private_address_exits_3() -> TestResult {
    let base = serve(|stream| respond(stream, "200 OK", "text/html", b"<p>Local</p>"))?;
    let output = fetch(&[&base])?;
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(text(output.stdout)?, "");
    assert!(text(output.stderr)?.ends_with("; --allow-private allows it\n"));
    Ok(())
}

#[test]
fn a_status_outside_2xx_exits_4() -> TestResult {
    let base = serve(|stream| respond(stream, "404 Not Found", "text/html", b"<p>Not here</p>"))?;
    let output = fetch(&["--allow-private", &base])?;
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(text(output.stdout)?, "");
    assert!(text(output.stderr)?.contains("status 404"));
    Ok(())
}

#[test]
fn an_unsupported_media_type_exits_5() -> TestResult {
    let base = serve(|stream| respond(stream, "200 OK", "image/png", b"\x89PNG"))?;
    let output = fetch(&["--allow-private", &base])?;
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(text(output.stdout)?, "");
    Ok(())
}

#[test]
fn a_media_type_with_control_characters_reaches_the_terminal_escaped() -> TestResult {
    let base = serve(|stream| {
        // A C1 CSI: header parsing refuses the C0 ESC, but not this.
        respond(
            stream,
            "200 OK",
            "application/octet-stream; name=\"\u{9b}2J\"",
            b"data",
        )
    })?;
    let output = fetch(&["--allow-private", &base])?;
    assert_eq!(output.status.code(), Some(5));
    let stderr = text(output.stderr)?;
    let message = stderr.strip_suffix('\n').ok_or("no newline")?;
    assert!(!message.chars().any(char::is_control), "{stderr:?}");
    assert!(message.contains("\\u{9b}2J"), "{stderr:?}");
    Ok(())
}

#[test]
fn the_time_limit_exits_6() -> TestResult {
    let base = serve(|stream| {
        thread::sleep(Duration::from_secs(5));
        respond(stream, "200 OK", "text/html", b"<p>Late</p>")
    })?;
    let output = fetch(&["--allow-private", "--timeout", "1", &base])?;
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(text(output.stdout)?, "");
    Ok(())
}

#[test]
fn a_bad_url_exits_2() -> TestResult {
    let output = fetch(&["not a url\r\u{7}\u{1b}]0;title\u{7}"])?;
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(output.stderr)?;
    assert!(stderr.starts_with("error: invalid value"), "{stderr}");
    let reaches_the_terminal = |character: char| character.is_control() && character != '\n';
    assert!(!stderr.contains(reaches_the_terminal), "{stderr:?}");
    Ok(())
}

#[test]
fn a_body_cut_at_8_mib_is_partial_with_a_warning() -> TestResult {
    let base = serve(|stream| {
        let body = [b"<p>".as_slice(), &vec![b'a'; 8 * 1024 * 1024]].concat();
        respond(stream, "200 OK", "text/html", &body)
    })?;
    let output = fetch(&["--allow-private", "--max-bytes", "100", &base])?;
    assert!(output.status.success());
    let stderr = text(output.stderr)?;
    assert!(
        stderr.starts_with("webtext: warning: input_truncated\n"),
        "{stderr}"
    );
    assert!(stderr.contains("webtext: warning: output_truncated ("));
    Ok(())
}
