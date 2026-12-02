//! A page as an installed Chrome, Chromium or Edge renders it, with every
//! request the browser makes sent through a proxy that keeps `fetch`'s
//! address rules.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use std::{env, process};

use url::Url;

use crate::fetch::{first_private, lookup};
use crate::proxy::{Proxy, Reach};
use crate::{Input, Limits};

/// How often a running browser is checked for having exited.
const POLL: Duration = Duration::from_millis(50);
/// How long a killed browser's own processes are given to follow it.
const SETTLE: Duration = Duration::from_secs(5);

/// A page's DOM after its scripts ran, ready to convert.
#[derive(Clone, Debug)]
pub struct Rendered {
    /// The DOM as HTML, in UTF-8.
    pub dom: Vec<u8>,
    /// The URL asked for, which links resolve against.
    pub url: Url,
}

impl<'a> From<&'a Rendered> for Input<'a> {
    fn from(rendered: &'a Rendered) -> Self {
        Input {
            bytes: &rendered.dom,
            media_type: Some("text/html; charset=utf-8"),
            base_url: Some(&rendered.url),
        }
    }
}

/// Why a page was not rendered.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    /// The URL does not parse.
    #[error("{url:?} is not a URL: {source}")]
    InvalidUrl {
        /// The text given as a URL.
        url: String,
        /// Why it does not parse.
        #[source]
        source: url::ParseError,
    },
    /// The URL's scheme is not `http` or `https`.
    #[error("{url} is not an http or https URL")]
    Scheme {
        /// The URL refused.
        url: Url,
    },
    /// The URL holds a user name or password.
    #[error("{url} holds a user name or password")]
    Credentials {
        /// The URL refused.
        url: Url,
    },
    /// The URL's host resolves to a private address and private addresses
    /// are not allowed.
    #[error("{url} resolves to the private address {address}")]
    PrivateAddress {
        /// The URL refused.
        url: Url,
        /// The first private address its host resolved to.
        address: IpAddr,
    },
    /// The URL's host could not be looked up before the browser started.
    #[error("looking up the host of {url} failed: {source}")]
    Lookup {
        /// The URL whose host was looked up.
        url: Url,
        /// Why the lookup failed.
        #[source]
        source: io::Error,
    },
    /// The browser finished without a document, as it does when the page
    /// fails to load.
    #[error("the browser returned no document for {url}")]
    NoDocument {
        /// The URL asked for.
        url: Url,
    },
    /// No browser was found where they are installed.
    #[error("no Chrome, Chromium or Edge was found; looked for {looked_for:?}")]
    NoBrowser {
        /// The browsers looked for, in order.
        looked_for: Vec<PathBuf>,
    },
    /// The browser could not be run, or exited with a failure.
    #[error("running {browser:?} failed: {source}")]
    Browser {
        /// The browser run.
        browser: PathBuf,
        /// What failed.
        #[source]
        source: io::Error,
    },
    /// The time limit passed; the browser was stopped.
    #[error("rendering {url} took longer than the time limit")]
    Timeout {
        /// The URL asked for.
        url: Url,
    },
}

/// Renders one URL in a headless browser and returns its DOM once the page's
/// scripts have run: `browser`, or the first Chrome, Chromium or Edge found.
///
/// The URL is checked as [`fetch`](crate::fetch) checks it before the
/// browser starts, and the browser sends every request through a loopback
/// proxy that refuses private addresses unless `limits.allow_private`. Each
/// render uses a new, empty profile, removed afterwards.
///
/// # Errors
///
/// Returns [`RenderError`] when the URL is refused, no browser runs, the
/// page yields no document or the time limit passes.
pub fn render(url: &str, browser: Option<&Path>, limits: &Limits) -> Result<Rendered, RenderError> {
    let reach = if limits.allow_private {
        Reach::Any
    } else {
        Reach::Public
    };
    render_within(url, browser, limits, reach)
}

fn render_within(
    url: &str,
    browser: Option<&Path>,
    limits: &Limits,
    reach: Reach,
) -> Result<Rendered, RenderError> {
    let deadline = Instant::now() + limits.timeout;
    let url = Url::parse(url).map_err(|source| RenderError::InvalidUrl {
        url: url.to_owned(),
        source,
    })?;
    check(&url, limits.allow_private, deadline)?;
    let candidates = browser.map_or_else(candidates, |browser| vec![browser.to_owned()]);
    for candidate in &candidates {
        let failed = |source| RenderError::Browser {
            browser: candidate.clone(),
            source,
        };
        let profile = Profile::create().map_err(failed)?;
        let proxy = Proxy::start(reach, limits.timeout).map_err(failed)?;
        let child = Command::new(candidate)
            .args(flags(&profile.0, proxy.port()))
            .arg(url.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let child = match child {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound && browser.is_none() => continue,
            Err(source) => return Err(failed(source)),
        };
        return match finish(child, deadline) {
            Ok(Some(dom)) if dom.is_empty() => Err(RenderError::NoDocument { url }),
            Ok(Some(dom)) => Ok(Rendered { dom, url }),
            Ok(None) => Err(RenderError::Timeout { url }),
            Err(source) => Err(failed(source)),
        };
    }
    Err(RenderError::NoBrowser {
        looked_for: candidates,
    })
}

/// The address rules of `fetch`, applied to the page's own URL.
fn check(url: &Url, allow_private: bool, deadline: Instant) -> Result<(), RenderError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(RenderError::Scheme { url: url.clone() });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RenderError::Credentials { url: url.clone() });
    }
    let host_and_port = format!(
        "{}:{}",
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or_default()
    );
    let addresses = lookup(
        host_and_port,
        deadline.saturating_duration_since(Instant::now()),
    )
    .map_err(|source| match source.kind() {
        io::ErrorKind::TimedOut => RenderError::Timeout { url: url.clone() },
        _ => RenderError::Lookup {
            url: url.clone(),
            source,
        },
    })?;
    match first_private(&addresses) {
        Some(address) if !allow_private => Err(RenderError::PrivateAddress {
            url: url.clone(),
            address,
        }),
        _ => Ok(()),
    }
}

/// The browsers tried, in order, when none is named.
fn candidates() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect()
    } else if cfg!(windows) {
        let chrome = r"Google\Chrome\Application\chrome.exe";
        let edge = r"Microsoft\Edge\Application\msedge.exe";
        [
            ("ProgramFiles", chrome),
            ("ProgramFiles(x86)", chrome),
            ("ProgramFiles(x86)", edge),
            ("ProgramFiles", edge),
        ]
        .into_iter()
        .filter_map(|(folder, browser)| Some(PathBuf::from(env::var_os(folder)?).join(browser)))
        .collect()
    } else {
        // Started by name, so the system searches `PATH`.
        [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect()
    }
}

/// The browser's flags: headless, a new profile, nothing in the background,
/// and every request through the proxy. `<-loopback>` sends loopback
/// addresses through it too, which the browser would otherwise reach itself,
/// and WebRTC may use no UDP outside the proxy.
fn flags(profile: &Path, proxy_port: u16) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile);
    let mut flags = vec![user_data_dir];
    flags.extend(
        [
            "--headless",
            "--dump-dom",
            "--virtual-time-budget=5000",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-extensions",
            &format!("--proxy-server=http://127.0.0.1:{proxy_port}"),
            "--proxy-bypass-list=<-loopback>",
            "--webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--disable-quic",
        ]
        .map(OsString::from),
    );
    flags
}

/// The browser's standard output once it exits, or `None` when the deadline
/// passed first and it was killed.
fn finish(mut child: Child, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
    let mut stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    // Read alongside, so a large DOM never fills the pipe and stalls the
    // browser. Every process the browser starts holds this output open, so
    // its end means all of them have exited.
    let (sender, output) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut dom = Vec::new();
        sender.send(stdout.read_to_end(&mut dom).map(|_| dom)).ok();
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
            outcome => {
                // Late, or unable to tell: either way the browser is stopped.
                child.kill().ok();
                child.wait()?;
                output.recv_timeout(SETTLE).ok();
                outcome?;
                return Ok(None);
            }
        }
    };
    let dom = output
        .recv()
        .map_err(|_| io::Error::other("reading the browser's output failed"))??;
    if !status.success() {
        return Err(io::Error::other(format!("it exited with {status}")));
    }
    Ok(Some(dom))
}

/// A new, empty profile directory, removed when dropped.
struct Profile(PathBuf);

impl Profile {
    fn create() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = env::temp_dir().join(format!(
            "webtext-{}-{}",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets a mode"))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // `create` fails on an existing directory, so none made by another
        // user is ever taken over.
        builder.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};

    use super::*;
    use crate::{Content, Options, convert};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const STATIC: &str = "<!doctype html><title>Static</title><h1>Static heading</h1>";
    const SHELL: &str = "<!doctype html><title>Shell</title><div id=app></div><script>\
        setTimeout(() => { document.getElementById('app').innerHTML = \
        '<h1>Rendered heading</h1><ul><li>one</li><li>two</li></ul>'; }, 500);</script>";
    const ENDLESS: &str = "<!doctype html><title>Endless</title><h1>Endless</h1><script>\
        fetch('/hang'); setInterval(() => fetch('/hang?' + Math.random()), 100);</script>";
    /// Reaches for `TCP` by an image and from script, and for `UDP` by a
    /// WebRTC STUN request.
    const REACHING: &str = "<!doctype html><title>Reaching</title><h1>Reaching</h1>\
        <img src='http://127.0.0.1:TCP/img'><script>\
        fetch('http://127.0.0.1:TCP/fetch', { mode: 'no-cors' }).catch(() => {});\
        const pc = new RTCPeerConnection({ iceServers: [{ urls: 'stun:127.0.0.1:UDP' }] });\
        pc.createDataChannel('d'); pc.createOffer().then((offer) => pc.setLocalDescription(offer));\
        </script>";

    /// Serves `page` at `/` and never answers `/hang`.
    fn serve(page: String) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let page = page.clone();
                thread::spawn(move || answer(&stream, &page));
            }
        });
        Ok(address)
    }

    fn answer(mut stream: &TcpStream, page: &str) -> io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        let mut header = String::new();
        while reader.read_line(&mut header)? > 2 {
            header.clear();
        }
        if request_line.contains("/hang") {
            thread::sleep(Duration::from_secs(60));
            return Ok(());
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        )
    }

    /// Renders the page served at `page`, letting the browser reach that
    /// address and nothing else: neither the loopback listeners a test
    /// watches nor the public network.
    fn render_page(page: SocketAddr, timeout: Duration) -> Result<Rendered, RenderError> {
        let limits = Limits {
            timeout,
            allow_private: true,
        };
        render_within(&format!("http://{page}/"), None, &limits, Reach::Only(page))
    }

    /// Whether this machine has no browser, said on standard error.
    fn skipped(result: &Result<Rendered, RenderError>) -> bool {
        let Err(RenderError::NoBrowser { looked_for }) = result else {
            return false;
        };
        writeln!(
            io::stderr().lock(),
            "skipped: no browser; looked for {looked_for:?}"
        )
        .ok();
        true
    }

    /// Asserts no profile directory and no process naming one is left by
    /// this test process.
    fn nothing_left() -> io::Result<()> {
        let marker = format!("webtext-{}-", process::id());
        let profiles = fs::read_dir(env::temp_dir())?
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&marker))
            .count();
        assert_eq!(profiles, 0, "a profile directory was left");
        let listing = if cfg!(windows) {
            Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "Get-CimInstance Win32_Process | ForEach-Object { $_.CommandLine }",
                ])
                .output()?
        } else {
            Command::new("ps").args(["-A", "-o", "args"]).output()?
        };
        let processes = String::from_utf8_lossy(&listing.stdout)
            .lines()
            .filter(|line| line.contains(&marker) && !line.contains("Get-CimInstance"))
            .count();
        assert_eq!(processes, 0, "a browser process was left");
        Ok(())
    }

    #[test]
    fn an_invalid_url_is_quoted_in_the_error() {
        let error = render("\u{1b}[31mred", None, &Limits::default()).unwrap_err();
        assert!(matches!(error, RenderError::InvalidUrl { .. }));
        assert!(!error.to_string().chars().any(char::is_control));
    }

    #[test]
    fn a_static_page_renders() -> TestResult {
        let page = serve(STATIC.to_owned())?;
        let result = render_page(page, Duration::from_secs(30));
        if skipped(&result) {
            return Ok(());
        }
        let rendered = result?;
        assert!(String::from_utf8(rendered.dom)?.contains("<h1>Static heading</h1>"));
        nothing_left()?;
        Ok(())
    }

    #[test]
    fn a_page_built_by_script_renders_what_the_script_built() -> TestResult {
        let page = serve(SHELL.to_owned())?;
        let result = render_page(page, Duration::from_secs(30));
        if skipped(&result) {
            return Ok(());
        }
        let rendered = result?;
        let options = Options {
            content: Content::Full,
            ..Options::default()
        };
        let document = convert(&Input::from(&rendered), &options)?;
        assert_eq!(document.body, "# Rendered heading\n\n*   one\n*   two");
        nothing_left()?;
        Ok(())
    }

    #[test]
    fn a_page_that_never_settles_times_out_and_leaves_nothing_behind() -> TestResult {
        let page = serve(ENDLESS.to_owned())?;
        let result = render_page(page, Duration::from_secs(5));
        if skipped(&result) {
            return Ok(());
        }
        assert!(matches!(result, Err(RenderError::Timeout { .. })));
        nothing_left()?;
        Ok(())
    }

    #[test]
    fn a_page_reaching_for_a_private_address_reaches_nothing() -> TestResult {
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        tcp.set_nonblocking(true)?;
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        udp.set_nonblocking(true)?;
        let reaching = REACHING
            .replace("TCP", &tcp.local_addr()?.port().to_string())
            .replace("UDP", &udp.local_addr()?.port().to_string());
        let page = serve(reaching)?;
        let result = render_page(page, Duration::from_secs(30));
        if skipped(&result) {
            return Ok(());
        }
        assert!(String::from_utf8(result?.dom)?.contains("<h1>Reaching</h1>"));
        let would_block = |error: io::Error| error.kind() == io::ErrorKind::WouldBlock;
        assert!(
            tcp.accept().is_err_and(would_block),
            "a TCP connection arrived"
        );
        assert!(
            udp.recv(&mut [0; 64]).is_err_and(would_block),
            "a datagram arrived"
        );
        nothing_left()?;
        Ok(())
    }
}
