//! Fetching from a server the test starts on the loopback address.
#![cfg(feature = "fetch")]

use std::error::Error;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use webtext::{FetchError, Fetched, Input, Limits, Options, Refused, Representation, Url};

type TestResult = Result<(), Box<dyn Error>>;

/// `<h1>Compressed</h1>`, gzipped.
const GZIP_BODY: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x03\xb3\xc9\x30\xb4\x73\xce\xcf\x2d\x28\x4a\x2d\x2e\x4e\x4d\xb1\xd1\x07\x72\x01\xcc\x39\xeb\x11\x13\x00\x00\x00";
/// `<h1>Compressed</h1>`, in brotli.
const BROTLI_BODY: &[u8] =
    b"\x0b\x09\x80\x3c\x68\x31\x3e\x43\x6f\x6d\x70\x72\x65\x73\x73\x65\x64\x3c\x2f\x68\x31\x3e\x03";
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// A server on the loopback address that answers each request with
/// `handler`, given the request's path, and keeps every request's head.
struct Server {
    base: Url,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(
        handler: impl Fn(&str, &mut TcpStream) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base =
            Url::parse(&format!("http://{}", listener.local_addr()?)).map_err(io::Error::other)?;
        let heads = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&heads);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let Ok(head) = read_head(&stream) else {
                    continue;
                };
                let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
                if let Ok(mut heads) = recorded.lock() {
                    heads.push(head);
                }
                let _ = handler(&path, &mut stream);
            }
        });
        Ok(Self { base, heads })
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(path);
        url
    }

    fn heads(&self) -> Vec<String> {
        self.heads
            .lock()
            .map(|heads| heads.clone())
            .unwrap_or_default()
    }
}

fn read_head(stream: &TcpStream) -> io::Result<String> {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            return Ok(head);
        }
        head.push_str(&line);
    }
}

fn respond(stream: &mut TcpStream, status: &str, headers: &[&str], body: &[u8]) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    )?;
    for header in headers {
        write!(stream, "{header}\r\n")?;
    }
    stream.write_all(b"\r\n")?;
    stream.write_all(body)
}

fn private_allowed() -> Limits {
    Limits {
        allow_private: true,
        ..Limits::default()
    }
}

#[test]
fn a_page_is_fetched_with_the_documented_request() -> TestResult {
    let server = Server::start(|_, stream| {
        respond(
            stream,
            "200 OK",
            &["Content-Type: text/html; charset=utf-8"],
            b"<h1>Hi</h1>",
        )
    })?;
    let fetched = webtext::fetch(&server.url("/page"), &private_allowed())?;
    assert_eq!(fetched.bytes, b"<h1>Hi</h1>");
    assert_eq!(
        fetched.content_type.as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.final_url, server.url("/page"));
    assert!(!fetched.body_cut);

    let heads = server.heads();
    let head = heads.first().ok_or("no request")?.to_ascii_lowercase();
    assert!(head.starts_with("get /page http/1.1\r\n"), "{head}");
    assert!(head.contains("\r\naccept: text/html, text/plain;q=0.5\r\n"));
    assert!(head.contains("\r\naccept-encoding: gzip, br\r\n"));
    assert!(head.contains(&format!(
        "\r\nuser-agent: webtext/{}\r\n",
        env!("CARGO_PKG_VERSION")
    )));
    assert!(!head.contains("cookie") && !head.contains("authorization"));
    Ok(())
}

#[test]
fn up_to_five_redirects_are_followed_and_the_final_url_reported() -> TestResult {
    let server = Server::start(|path, stream| {
        if path == "/loop" {
            return respond(stream, "302 Found", &["Location: /loop"], b"");
        }
        let hop: usize = path.trim_start_matches("/hop/").parse().unwrap_or(0);
        if hop < 5 {
            let location = format!("Location: /hop/{}", hop + 1);
            respond(stream, "302 Found", &[&location], b"")
        } else {
            respond(stream, "200 OK", &["Content-Type: text/plain"], b"arrived")
        }
    })?;
    let fetched = webtext::fetch(&server.url("/hop/0"), &private_allowed())?;
    assert_eq!(fetched.bytes, b"arrived");
    assert_eq!(fetched.final_url, server.url("/hop/5"));
    assert_eq!(server.heads().len(), 6);

    let error = webtext::fetch(&server.url("/loop"), &private_allowed()).unwrap_err();
    assert!(
        matches!(error, FetchError::TooManyRedirects { .. }),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_redirect_beyond_ascii_is_followed_percent_encoded() -> TestResult {
    let server = Server::start(|path, stream| {
        if path == "/start" {
            respond(
                stream,
                "301 Moved Permanently",
                &["Location: /r\u{e9}sum\u{e9}"],
                b"",
            )
        } else {
            respond(stream, "200 OK", &["Content-Type: text/plain"], b"arrived")
        }
    })?;
    let fetched = webtext::fetch(&server.url("/start"), &private_allowed())?;
    assert_eq!(fetched.final_url, server.url("/r%C3%A9sum%C3%A9"));
    assert_eq!(fetched.bytes, b"arrived");
    Ok(())
}

#[test]
fn gzip_and_brotli_bodies_are_decompressed() -> TestResult {
    let server = Server::start(|path, stream| {
        let (encoding, body) = if path == "/gzip" {
            ("gzip", GZIP_BODY)
        } else {
            ("br", BROTLI_BODY)
        };
        let encoding = format!("Content-Encoding: {encoding}");
        respond(
            stream,
            "200 OK",
            &["Content-Type: text/html", &encoding],
            body,
        )
    })?;
    for path in ["/gzip", "/br"] {
        let fetched = webtext::fetch(&server.url(path), &private_allowed())?;
        assert_eq!(fetched.bytes, b"<h1>Compressed</h1>", "{path}");
    }
    Ok(())
}

#[test]
fn a_body_over_8_mib_is_cut_there() -> TestResult {
    let server = Server::start(|path, stream| {
        let extra = if path == "/over" { 5 } else { 0 };
        respond(
            stream,
            "200 OK",
            &["Content-Type: text/plain"],
            &vec![b'a'; MAX_BODY_BYTES + extra],
        )
    })?;
    let over = webtext::fetch(&server.url("/over"), &private_allowed())?;
    assert_eq!(over.bytes.len(), MAX_BODY_BYTES);
    assert!(over.body_cut);
    let exact = webtext::fetch(&server.url("/exact"), &private_allowed())?;
    assert_eq!(exact.bytes.len(), MAX_BODY_BYTES);
    assert!(!exact.body_cut);
    Ok(())
}

#[test]
fn a_slow_body_stops_at_the_time_limit() -> TestResult {
    let server = Server::start(|_, stream| {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nstart"
        )?;
        stream.flush()?;
        thread::sleep(Duration::from_secs(5));
        Ok(())
    })?;
    let limits = Limits {
        timeout: Duration::from_secs(1),
        allow_private: true,
    };
    let started = Instant::now();
    let error = webtext::fetch(&server.url("/slow"), &limits).unwrap_err();
    assert!(matches!(error, FetchError::Timeout { .. }), "{error}");
    assert!(started.elapsed() < Duration::from_secs(3));
    Ok(())
}

#[test]
fn a_status_outside_2xx_is_an_error_without_its_body() -> TestResult {
    let server = Server::start(|path, stream| match path {
        "/missing" => respond(stream, "404 Not Found", &[], b"not here"),
        "/broken" => respond(stream, "500 Internal Server Error", &[], b"oops"),
        _ => respond(stream, "301 Moved Permanently", &[], b"nowhere to go"),
    })?;
    for (path, expected) in [("/missing", 404), ("/broken", 500), ("/moved", 301)] {
        let error = webtext::fetch(&server.url(path), &private_allowed()).unwrap_err();
        assert!(
            matches!(&error, FetchError::Http { status, .. } if *status == expected),
            "{path}: {error}"
        );
    }
    Ok(())
}

#[test]
fn the_body_of_an_error_status_is_not_read() -> TestResult {
    let server = Server::start(|_, stream| {
        // Headers that promise a body which never comes.
        write!(
            stream,
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 100\r\n\r\n"
        )?;
        stream.flush()?;
        thread::sleep(Duration::from_secs(5));
        Ok(())
    })?;
    let limits = Limits {
        timeout: Duration::from_secs(3),
        allow_private: true,
    };
    let started = Instant::now();
    let error = webtext::fetch(&server.url("/unavailable"), &limits).unwrap_err();
    assert!(
        matches!(error, FetchError::Http { status: 503, .. }),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    Ok(())
}

#[test]
fn markdown_is_passed_through() -> TestResult {
    let server = Server::start(|_, stream| {
        respond(
            stream,
            "200 OK",
            &["Content-Type: text/markdown; charset=utf-8"],
            b"# Native\n\nAlready Markdown.",
        )
    })?;
    let fetched: Fetched = webtext::fetch(&server.url("/doc.md"), &private_allowed())?;
    let document = webtext::convert(&Input::from(&fetched), &Options::default())?;
    assert_eq!(document.representation, Representation::NativeMarkdown);
    assert_eq!(document.body, "# Native\n\nAlready Markdown.");
    Ok(())
}

#[test]
fn a_content_type_with_bytes_beyond_ascii_is_kept() -> TestResult {
    let server = Server::start(|path, stream| {
        let content_type = if path == "/text" {
            "Content-Type: text/plain; name=\"r\u{e9}sum\u{e9}.txt\""
        } else {
            "Content-Type: image/png; name=\"r\u{e9}sum\u{e9}.png\""
        };
        respond(stream, "200 OK", &[content_type], b"<b>kept</b>")
    })?;
    let text = webtext::fetch(&server.url("/text"), &private_allowed())?;
    let document = webtext::convert(&Input::from(&text), &Options::default())?;
    assert_eq!(document.representation, Representation::PlainText);
    assert_eq!(document.body, "<b>kept</b>");

    let image = webtext::fetch(&server.url("/image"), &private_allowed())?;
    let error = webtext::convert(&Input::from(&image), &Options::default()).unwrap_err();
    assert!(
        matches!(error, webtext::ConvertError::UnsupportedMedia(_)),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_private_address_is_refused_before_any_connection() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
    let error = webtext::fetch(&url, &Limits::default()).unwrap_err();
    let FetchError::Refused(Refused::PrivateAddress { address, .. }) = &error else {
        return Err(error.into());
    };
    assert!(address.is_loopback(), "{error}");
    let no_connection = listener.accept().map_err(|error| error.kind());
    assert_eq!(no_connection.err(), Some(io::ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn other_schemes_and_credentials_are_refused() -> TestResult {
    let ftp = Url::parse("ftp://example.com/file")?;
    let scheme = webtext::fetch(&ftp, &Limits::default()).unwrap_err();
    assert!(
        matches!(scheme, FetchError::Refused(Refused::Scheme { .. })),
        "{scheme}"
    );
    let with_password = Url::parse("http://user:secret@127.0.0.1:9/")?;
    let credentials = webtext::fetch(&with_password, &private_allowed()).unwrap_err();
    assert!(
        matches!(
            credentials,
            FetchError::Refused(Refused::Credentials { .. })
        ),
        "{credentials}"
    );
    assert_eq!(
        credentials.to_string(),
        "http://127.0.0.1:9/ holds a user name or password"
    );
    Ok(())
}
