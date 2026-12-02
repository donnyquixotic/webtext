//! One URL over HTTP or HTTPS, within limits on what may be reached, how
//! long it may take and how much may be read.

use std::fmt;
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::header::{CONTENT_TYPE, LOCATION};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, http::Uri};
use url::Url;

use crate::Input;
use crate::policy::is_private;

/// What the request accepts. Markdown is left out: a site with a Markdown
/// version sends it whenever Markdown is acceptable at all, whatever its
/// weight, and that version can leave out sections, rows and links the HTML
/// page holds. A Markdown response still passes through.
const ACCEPT: &str = "text/html, text/plain;q=0.5";
const USER_AGENT: &str = concat!("webtext/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: usize = 5;
/// How many addresses ureq's resolver result holds.
const MAX_CONNECT_ADDRESSES: usize = 16;
/// The most bytes of body kept, after decompression.
const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;

/// The limits of one fetch or render.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The time the whole fetch may take, redirects and body included, or
    /// the whole render, the browser included.
    pub timeout: Duration,
    /// Whether loopback, private and other local addresses may be reached,
    /// as a developer's own server is.
    pub allow_private: bool,
}

impl Default for Limits {
    /// 30 seconds, public addresses only.
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            allow_private: false,
        }
    }
}

/// A response with a success status, ready to convert.
#[derive(Clone, Debug)]
pub struct Fetched {
    /// The body, decompressed, and cut at 8 MiB.
    pub bytes: Vec<u8>,
    /// The response's `Content-Type`.
    pub content_type: Option<String>,
    /// The URL asked for.
    pub requested_url: Url,
    /// The URL the body came from, after redirects.
    pub final_url: Url,
    /// The response's status.
    pub status: u16,
    /// Whether the body was longer than 8 MiB and cut there.
    pub body_cut: bool,
}

impl<'a> From<&'a Fetched> for Input<'a> {
    /// The body as a document whose links resolve against the final URL.
    fn from(fetched: &'a Fetched) -> Self {
        Input {
            bytes: &fetched.bytes,
            media_type: fetched.content_type.as_deref(),
            base_url: Some(&fetched.final_url),
        }
    }
}

/// Why a URL was not fetched. Each carries the URL it is about: the one
/// asked for, or the redirect that failed.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The URL does not parse.
    #[error("{url} is not a URL: {source}")]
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
    /// An `https` URL redirected to an `http` one.
    #[error("a redirect from https to {url} is refused")]
    Downgrade {
        /// The `http` URL redirected to.
        url: Url,
    },
    /// More than five redirects.
    #[error("{url} redirects more than {MAX_REDIRECTS} times")]
    TooManyRedirects {
        /// The URL asked for.
        url: Url,
    },
    /// The response's status is not a success; its body is not read.
    #[error("{url} answered with status {status}")]
    Http {
        /// The URL that answered.
        url: Url,
        /// The response's status.
        status: u16,
    },
    /// The time limit passed.
    #[error("fetching {url} took longer than the time limit")]
    Timeout {
        /// The URL being fetched when it passed.
        url: Url,
    },
    /// The connection, TLS or HTTP exchange failed.
    #[error("fetching {url} failed: {source}")]
    Network {
        /// The URL being fetched.
        url: Url,
        /// What failed.
        #[source]
        source: Box<ureq::Error>,
    },
}

/// Fetches one URL: a `GET` that follows up to five redirects by hand,
/// checking each URL and every address its host resolves to.
///
/// # Errors
///
/// Returns [`FetchError`] when the URL or a redirect is refused, the
/// response is not a success, the time limit passes or the exchange fails.
pub fn fetch(url: &str, limits: &Limits) -> Result<Fetched, FetchError> {
    let requested_url = Url::parse(url).map_err(|source| FetchError::InvalidUrl {
        url: url.to_owned(),
        source,
    })?;
    let agent = agent(limits.allow_private);
    let deadline = Instant::now() + limits.timeout;
    let mut current = requested_url.clone();
    for _ in 0..=MAX_REDIRECTS {
        check(&current)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let mut response = agent
            .get(current.as_str())
            .config()
            .timeout_global(Some(remaining))
            .build()
            .call()
            .map_err(|error| failure(&current, error))?;
        let status = response.status();
        // A redirect without a usable `Location` is answered as a failure below.
        let next = status
            .is_redirection()
            .then(|| response.headers().get(LOCATION))
            .flatten()
            // Bytes beyond ASCII are decoded and then percent-encoded by the
            // join, as a browser or curl follows them.
            .map(|location| String::from_utf8_lossy(location.as_bytes()).into_owned())
            .and_then(|location| current.join(&location).ok());
        if let Some(next) = next {
            refuse_downgrade(&current, &next)?;
            current = next;
            continue;
        }
        if !status.is_success() {
            return Err(FetchError::Http {
                url: current,
                status: status.as_u16(),
            });
        }
        // A parameter may hold bytes beyond ASCII; the type is kept regardless.
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        let (bytes, body_cut) =
            read_body(response.body_mut()).map_err(|error| failure(&current, error.into()))?;
        return Ok(Fetched {
            bytes,
            content_type,
            requested_url,
            final_url: current,
            status: status.as_u16(),
            body_cut,
        });
    }
    Err(FetchError::TooManyRedirects { url: requested_url })
}

/// The decompressed body up to 8 MiB, and whether there was more.
fn read_body(body: &mut ureq::Body) -> io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    // One byte past the limit tells a body cut there from one that ends there.
    let mut reader = body.as_reader().take(MAX_BODY_BYTES + 1);
    reader.read_to_end(&mut bytes)?;
    let cut = reader.limit() == 0;
    if cut {
        bytes.pop();
    }
    Ok((bytes, cut))
}

/// Refuses a redirect from `https` to `http`.
fn refuse_downgrade(from: &Url, to: &Url) -> Result<(), FetchError> {
    if from.scheme() == "https" && to.scheme() == "http" {
        return Err(FetchError::Downgrade { url: to.clone() });
    }
    Ok(())
}

/// Refuses a URL that is not `http` or `https`, or that holds credentials.
fn check(url: &Url) -> Result<(), FetchError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(FetchError::Scheme { url: url.clone() });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::Credentials { url: url.clone() });
    }
    Ok(())
}

/// An agent that sends only the contract's headers, through no proxy,
/// follows no redirect itself and connects only to checked addresses.
fn agent(allow_private: bool) -> Agent {
    let config = Config::builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .accept(ACCEPT)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .build();
    Agent::with_parts(
        config,
        DefaultConnector::new(),
        CheckedResolver { allow_private },
    )
}

fn failure(url: &Url, error: ureq::Error) -> FetchError {
    let url = url.clone();
    match error {
        ureq::Error::Timeout(_) => FetchError::Timeout { url },
        ureq::Error::Other(other) => match other.downcast::<RefusedAddress>() {
            Ok(refused) => FetchError::PrivateAddress {
                url,
                address: refused.0,
            },
            Err(other) => FetchError::Network {
                url,
                source: Box::new(ureq::Error::Other(other)),
            },
        },
        source => FetchError::Network {
            url,
            source: Box::new(source),
        },
    }
}

/// Resolves a host once and refuses it when any of its addresses is
/// private, so the connection is made only to an address that was checked.
#[derive(Debug)]
struct CheckedResolver {
    allow_private: bool,
}

impl Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &Uri,
        _: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host_and_port = uri
            .scheme()
            .zip(uri.authority())
            .and_then(|(scheme, authority)| DefaultResolver::host_and_port(scheme, authority))
            .ok_or_else(|| ureq::Error::BadUri(uri.to_string()))?;
        // The whole answer is checked, though ureq holds at most
        // `MAX_CONNECT_ADDRESSES` of its addresses to connect to.
        let addresses = lookup(host_and_port, *timeout.after).map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                ureq::Error::Timeout(timeout.reason)
            } else {
                error.into()
            }
        })?;
        if !self.allow_private
            && let Some(refused) = first_private(&addresses)
        {
            return Err(ureq::Error::Other(Box::new(RefusedAddress(refused))));
        }
        let mut resolved = self.empty();
        for address in addresses.into_iter().take(MAX_CONNECT_ADDRESSES) {
            resolved.push(address);
        }
        if resolved.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(resolved)
    }
}

/// Every address a `host:port` resolves to, or `TimedOut` once `timeout`
/// passes: the system's resolver has no time limit of its own, so it runs on
/// a thread that is left behind when it is late.
pub(crate) fn lookup(host_and_port: String, timeout: Duration) -> io::Result<Vec<SocketAddr>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || sender.send(host_and_port.to_socket_addrs().map(Vec::from_iter)));
    match receiver.recv_timeout(timeout) {
        Ok(lookup) => lookup,
        Err(RecvTimeoutError::Timeout) => Err(io::ErrorKind::TimedOut.into()),
        Err(RecvTimeoutError::Disconnected) => Err(io::ErrorKind::NotFound.into()),
    }
}

pub(crate) fn first_private(addresses: &[SocketAddr]) -> Option<IpAddr> {
    addresses
        .iter()
        .map(SocketAddr::ip)
        .find(|&address| is_private(address))
}

/// The private address a host resolved to, carried out of the resolver.
#[derive(Debug)]
struct RefusedAddress(IpAddr);

impl fmt::Display for RefusedAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is a private address", self.0)
    }
}

impl std::error::Error for RefusedAddress {}

#[cfg(test)]
mod tests {
    use url::Url;

    use std::net::SocketAddr;

    use super::{FetchError, first_private, refuse_downgrade};

    #[test]
    fn every_address_of_an_answer_is_checked() {
        let mut addresses: Vec<SocketAddr> = (1..=20)
            .map(|host| SocketAddr::from(([93, 184, 215, host], 443)))
            .collect();
        assert_eq!(first_private(&addresses), None);
        addresses.push(SocketAddr::from(([127, 0, 0, 1], 443)));
        assert_eq!(first_private(&addresses), Some([127, 0, 0, 1].into()));
    }

    #[test]
    fn a_redirect_from_https_to_http_is_refused() {
        let from = Url::parse("https://example.com/a").unwrap();
        let to = Url::parse("http://example.com/b").unwrap();
        let error = refuse_downgrade(&from, &to).unwrap_err();
        assert!(matches!(error, FetchError::Downgrade { url } if url == to));
        let secure = Url::parse("https://example.com/b").unwrap();
        assert!(refuse_downgrade(&from, &secure).is_ok());
        let plain = Url::parse("http://example.com/a").unwrap();
        assert!(refuse_downgrade(&plain, &to).is_ok());
    }
}
