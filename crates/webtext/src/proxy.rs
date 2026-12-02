//! The loopback proxy a rendering browser sends every request through, so
//! that each address it reaches passes the check `fetch` applies.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use url::{Position, Url};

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
    /// Starts listening. `limit` is the render's time limit: how long a name
    /// may take to look up, and how long a server may stay silent before
    /// the proxy stops waiting for its answer.
    pub(crate) fn start(reach: Reach, limit: Duration) -> io::Result<Self> {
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
                    thread::spawn(move || serve(client, reach, limit).ok());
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
fn serve(mut client: TcpStream, reach: Reach, limit: Duration) -> io::Result<()> {
    let mut reader = BufReader::new(client.try_clone()?);
    let mut request_line = Vec::new();
    reader.read_until(b'\n', &mut request_line)?;
    // Header values may hold any bytes; only their names are read.
    let mut headers = Vec::new();
    loop {
        let mut header = Vec::new();
        if reader.read_until(b'\n', &mut header)? == 0 || header.trim_ascii().is_empty() {
            break;
        }
        let name = header
            .split(|&byte| byte == b':')
            .next()
            .unwrap_or_default();
        if !HOP_BY_HOP
            .iter()
            .any(|hop| name.trim_ascii().eq_ignore_ascii_case(hop.as_bytes()))
        {
            headers.extend(header);
        }
    }
    let request_line = String::from_utf8_lossy(&request_line);
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let Some(url) = parts.next().and_then(|named| target(method, named)) else {
        return client.write_all(REFUSED);
    };
    let Some(mut upstream) = connect(&url, reach, limit) else {
        return client.write_all(REFUSED);
    };
    if method == "CONNECT" {
        client.write_all(TUNNEL_OPEN)?;
    } else {
        // One request per upstream connection, so a reused connection
        // cannot carry a second request to a host that was not checked.
        write!(
            upstream,
            "{method} {} HTTP/1.1\r\n",
            &url[Position::BeforePath..]
        )?;
        upstream.write_all(&headers)?;
        upstream.write_all(b"Connection: close\r\n\r\n")?;
    }
    let mut to_upstream = upstream.try_clone()?;
    thread::spawn(move || {
        io::copy(&mut reader, &mut to_upstream).ok();
        to_upstream.shutdown(Shutdown::Write).ok();
    });
    let copied = io::copy(&mut upstream, &mut client);
    // Shutting the socket down ends the copy the other way too; left open
    // after a failed copy, it would keep the browser waiting for an answer.
    client.shutdown(Shutdown::Both)?;
    copied.map(drop)
}

/// The URL a request names: an `http://` URL, or a `CONNECT` authority read
/// as `https`, so a missing port is 443 and an explicit one stays.
fn target(method: &str, named: &str) -> Option<Url> {
    if method == "CONNECT" {
        Url::parse(&format!("https://{named}")).ok()
    } else {
        Url::parse(named).ok().filter(|url| url.scheme() == "http")
    }
}

/// A connection to one of the addresses the URL's host resolves to, when the
/// reach allows every one of them, whose reads wait at most `limit`.
fn connect(url: &Url, reach: Reach, limit: Duration) -> Option<TcpStream> {
    let host_and_port = format!("{}:{}", url.host_str()?, url.port_or_known_default()?);
    let addresses = lookup(host_and_port, limit).ok()?;
    if addresses.is_empty() || !reach.allows(&addresses) {
        return None;
    }
    let upstream = TcpStream::connect(addresses.as_slice()).ok()?;
    upstream.set_read_timeout(Some(limit)).ok()?;
    Some(upstream)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::TcpListener;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);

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
        let proxy = Proxy::start(Reach::Public, LIMIT)?;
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
        let proxy = Proxy::start(Reach::Public, LIMIT)?;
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
        let port = |method, named| target(method, named)?.port_or_known_default();
        assert_eq!(port("CONNECT", "example.com:80"), Some(80));
        assert_eq!(port("CONNECT", "example.com"), Some(443));
        assert_eq!(port("GET", "http://example.com/"), Some(80));
        assert_eq!(port("GET", "http://[::1]:8080/"), Some(8080));
        assert_eq!(target("GET", "https://example.com/"), None);
    }

    #[test]
    fn a_request_arrives_with_its_header_bytes_and_without_hop_by_hop_headers() -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let proxy = Proxy::start(Reach::Only(address), LIMIT)?;
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port()))?;
        write!(
            client,
            "GET http://{address}/a?b HTTP/1.1\r\nHost: {address}\r\n"
        )?;
        client.write_all(b"X-Name: r\xe9sum\xe9\r\nProxy-Connection: keep-alive\r\n\r\n")?;
        let (upstream, _) = listener.accept()?;
        let mut reader = BufReader::new(&upstream);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") && reader.read_until(b'\n', &mut head)? > 0 {}
        let expected = [
            format!("GET /a?b HTTP/1.1\r\nHost: {address}\r\n").as_bytes(),
            b"X-Name: r\xe9sum\xe9\r\nConnection: close\r\n\r\n",
        ]
        .concat();
        assert_eq!(head, expected);
        Ok(())
    }

    #[test]
    fn a_server_that_never_answers_is_left_once_the_limit_passes() -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let proxy = Proxy::start(Reach::Only(address), Duration::from_millis(500))?;
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port()))?;
        write!(
            client,
            "GET http://{address}/ HTTP/1.1\r\nHost: {address}\r\n\r\n"
        )?;
        // The server takes the connection and never answers.
        let (_upstream, _) = listener.accept()?;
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
        let proxy = Proxy::start(Reach::Only(address), LIMIT)?;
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
