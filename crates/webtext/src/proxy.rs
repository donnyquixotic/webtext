//! The loopback proxy a rendering browser sends every request through, so
//! that each address it reaches passes the check `fetch` applies.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use url::Url;

use crate::fetch::{first_private, lookup};

const REFUSED: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const TUNNEL_OPEN: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";
/// Headers that describe the connection to the proxy, not the request.
const HOP_BY_HOP: [&str; 3] = ["connection", "proxy-connection", "keep-alive"];

/// Which addresses the proxy connects to.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Reach {
    /// Only public ones, as `fetch` reaches without `allow_private`.
    Public,
    /// Any, with `allow_private`.
    Any,
    /// Only this one: tests serve the page and what it must not reach from
    /// the same loopback address.
    #[cfg(test)]
    Only(SocketAddr),
}

impl Reach {
    fn allows(self, addresses: &[SocketAddr]) -> bool {
        match self {
            Reach::Public => first_private(addresses).is_none(),
            Reach::Any => true,
            #[cfg(test)]
            Reach::Only(allowed) => addresses.iter().all(|&address| address == allowed),
        }
    }
}

/// A proxy listening on a loopback port until it is dropped.
pub(crate) struct Proxy {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
}

impl Proxy {
    /// Starts listening; each name a request carries is looked up within
    /// `lookup_timeout`.
    pub(crate) fn start(reach: Reach, lookup_timeout: Duration) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
        thread::spawn(move || {
            for client in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(client) = client {
                    // A failed exchange only fails that request in the browser.
                    thread::spawn(move || serve(client, reach, lookup_timeout).ok());
                }
            }
        });
        Ok(Self { address, stopped })
    }

    pub(crate) fn port(&self) -> u16 {
        self.address.port()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        // Wakes the listener so it sees the flag; it may already be gone.
        TcpStream::connect(self.address).ok();
    }
}

/// Answers one connection: a `CONNECT` becomes a byte tunnel, an `http://`
/// request is forwarded as the only one on its upstream connection, and
/// anything else, or any address the reach refuses, gets an empty 403.
fn serve(mut client: TcpStream, reach: Reach, lookup_timeout: Duration) -> io::Result<()> {
    let mut reader = BufReader::new(client.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut headers = String::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        let name = header.split(':').next().unwrap_or_default().trim();
        if !HOP_BY_HOP.iter().any(|hop| name.eq_ignore_ascii_case(hop)) {
            headers.push_str(&header);
        }
    }
    let mut parts = request_line.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    let (authority, path) = if method == "CONNECT" {
        (target, None)
    } else if let Some(rest) = target.strip_prefix("http://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        (authority, Some(if path.is_empty() { "/" } else { path }))
    } else {
        return client.write_all(REFUSED);
    };
    let scheme = if path.is_some() { "http" } else { "https" };
    let Some(mut upstream) = connect(authority, scheme, reach, lookup_timeout) else {
        return client.write_all(REFUSED);
    };
    match path {
        None => client.write_all(TUNNEL_OPEN)?,
        // One request per upstream connection, so a reused connection
        // cannot carry a second request to a host that was not checked.
        Some(path) => write!(
            upstream,
            "{method} {path} HTTP/1.1\r\n{headers}Connection: close\r\n\r\n"
        )?,
    }
    let mut to_upstream = upstream.try_clone()?;
    thread::spawn(move || {
        io::copy(&mut reader, &mut to_upstream).ok();
        // The browser is done with this exchange, or gone: the upstream side
        // is closed too, so a server that never answers holds nothing open.
        to_upstream.shutdown(Shutdown::Both).ok();
    });
    let copied = io::copy(&mut upstream, &mut client);
    // Shutting the socket down ends the copy the other way too; left open
    // after a failed copy, it would keep the browser waiting for an answer.
    client.shutdown(Shutdown::Both)?;
    copied.map(drop)
}

/// A connection to one of the addresses `authority` resolves to, when the
/// reach allows every one of them.
fn connect(
    authority: &str,
    scheme: &str,
    reach: Reach,
    lookup_timeout: Duration,
) -> Option<TcpStream> {
    let addresses = lookup(host_and_port(authority, scheme)?, lookup_timeout).ok()?;
    if addresses.is_empty() || !reach.allows(&addresses) {
        return None;
    }
    TcpStream::connect(addresses.as_slice()).ok()
}

/// `authority` with its port, or the scheme's: `http` for a plain request,
/// `https` for a `CONNECT`. The `url` crate splits the host from the port,
/// brackets and all.
fn host_and_port(authority: &str, scheme: &str) -> Option<String> {
    let parsed = Url::parse(&format!("{scheme}://{authority}")).ok()?;
    Some(format!(
        "{}:{}",
        parsed.host_str()?,
        parsed.port_or_known_default()?
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::TcpListener;

    use super::*;

    const LOOKUP: Duration = Duration::from_secs(5);

    fn exchange(proxy: &Proxy, request: &str) -> io::Result<String> {
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port()))?;
        client.write_all(request.as_bytes())?;
        let mut answer = String::new();
        client.read_to_string(&mut answer)?;
        Ok(answer)
    }

    fn quiet_listener() -> io::Result<TcpListener> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    }

    fn nothing_arrived(listener: &TcpListener) -> bool {
        matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    }

    #[test]
    fn a_request_for_a_private_address_gets_403_and_never_arrives() -> io::Result<()> {
        let listener = quiet_listener()?;
        let port = listener.local_addr()?.port();
        let proxy = Proxy::start(Reach::Public, LOOKUP)?;
        let answer = exchange(
            &proxy,
            &format!("GET http://127.0.0.1:{port}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )?;
        assert_eq!(answer.as_bytes(), REFUSED);
        assert!(nothing_arrived(&listener));
        Ok(())
    }

    #[test]
    fn a_connect_to_a_private_address_gets_403_and_never_arrives() -> io::Result<()> {
        let listener = quiet_listener()?;
        let port = listener.local_addr()?.port();
        let proxy = Proxy::start(Reach::Public, LOOKUP)?;
        let answer = exchange(
            &proxy,
            &format!("CONNECT localhost:{port} HTTP/1.1\r\n\r\n"),
        )?;
        assert_eq!(answer.as_bytes(), REFUSED);
        assert!(nothing_arrived(&listener));
        Ok(())
    }

    #[test]
    fn a_target_keeps_its_own_port_and_otherwise_takes_its_schemes() {
        assert_eq!(
            host_and_port("example.com:80", "https").as_deref(),
            Some("example.com:80")
        );
        assert_eq!(
            host_and_port("example.com:443", "https").as_deref(),
            Some("example.com:443")
        );
        assert_eq!(
            host_and_port("example.com", "http").as_deref(),
            Some("example.com:80")
        );
        assert_eq!(
            host_and_port("[::1]:8080", "http").as_deref(),
            Some("[::1]:8080")
        );
    }

    #[test]
    fn a_browser_done_with_an_unanswered_request_ends_the_exchange() -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let proxy = Proxy::start(Reach::Only(address), LOOKUP)?;
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port()))?;
        write!(
            client,
            "GET http://{address}/ HTTP/1.1\r\nHost: {address}\r\n\r\n"
        )?;
        // The server takes the connection and never answers.
        let (_upstream, _) = listener.accept()?;
        client.shutdown(Shutdown::Write)?;
        client.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut rest = [0; 1];
        assert_eq!(client.read(&mut rest)?, 0, "the exchange stayed open");
        Ok(())
    }

    #[test]
    fn an_allowed_connect_carries_bytes_both_ways() -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let echo = thread::spawn(move || -> io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            let mut ping = [0; 4];
            stream.read_exact(&mut ping)?;
            stream.write_all(&ping)
        });
        let proxy = Proxy::start(Reach::Only(address), LOOKUP)?;
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port()))?;
        write!(client, "CONNECT {address} HTTP/1.1\r\n\r\n")?;
        let mut opened = vec![0; TUNNEL_OPEN.len()];
        client.read_exact(&mut opened)?;
        assert_eq!(opened, TUNNEL_OPEN);
        client.write_all(b"ping")?;
        let mut pong = [0; 4];
        client.read_exact(&mut pong)?;
        assert_eq!(&pong, b"ping");
        echo.join().expect("the echo server ran")
    }
}
