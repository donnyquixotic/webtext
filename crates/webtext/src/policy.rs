//! What a fetch or render may reach: the URLs refused outright, and the
//! addresses refused unless private ones are allowed.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::Url;

/// Why a URL is refused, before any connection is made for it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
pub enum Refused {
    /// The URL's scheme is not `http` or `https`.
    #[error("{url} is not an http or https URL")]
    Scheme {
        /// The URL refused.
        url: Url,
    },
    /// The URL holds a user name or password.
    #[error("{url} holds a user name or password")]
    Credentials {
        /// The URL refused, without its user name and password.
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
}

/// Refuses a URL that is not `http` or `https`, or that holds credentials.
pub(crate) fn check(url: &Url) -> Result<(), Refused> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Refused::Scheme { url: url.clone() });
    }
    if !url.username().is_empty() || url.password().is_some() {
        // The error is shown and logged, so it must not repeat a secret.
        let mut url = url.clone();
        url.set_username("").ok();
        url.set_password(None).ok();
        return Err(Refused::Credentials { url });
    }
    Ok(())
}

/// The well-known NAT64 prefix, `64:ff9b::/96`, which embeds an IPv4
/// address in its last 32 bits.
const NAT64_PREFIX: [u16; 6] = [0x64, 0xff9b, 0, 0, 0, 0];

/// Whether an address is one of the host's own, its local network's or a
/// group's, rather than a public host's: loopback, private, shared,
/// link-local, unique-local, unspecified, benchmarking, reserved, broadcast
/// and multicast, written as IPv4, IPv6, IPv4-mapped IPv6 or NAT64.
pub(crate) fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_private_v4(address),
        IpAddr::V6(address) => match embedded_v4(address) {
            Some(embedded) => is_private_v4(embedded),
            None => {
                address.is_loopback()
                    || address.is_unspecified()
                    || address.is_multicast()
                    || address.is_unique_local()
                    || address.is_unicast_link_local()
            }
        },
    }
}

fn is_private_v4(address: Ipv4Addr) -> bool {
    let [first, second, ..] = address.octets();
    let shared = first == 100 && (64..128).contains(&second);
    let benchmarking = first == 198 && (18..20).contains(&second);
    // 0.0.0.0/8 is this host's own network, and 240.0.0.0/4, which ends in
    // the broadcast address, is unassigned and so only ever routed locally.
    let this_network_or_reserved = first == 0 || first >= 240;
    shared
        || benchmarking
        || this_network_or_reserved
        || address.is_loopback()
        || address.is_private()
        || address.is_link_local()
        || address.is_multicast()
}

/// The IPv4 address an IPv4-mapped or NAT64 address stands for.
fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return Some(mapped);
    }
    let segments = address.segments();
    (segments[..6] == NAT64_PREFIX).then(|| {
        let [.., high, low] = segments;
        Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))
    })
}

#[cfg(test)]
mod tests {
    use super::is_private;

    #[test]
    fn every_refused_range_is_private() {
        for address in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.169.254",
            "0.0.0.0",
            "0.1.2.3",
            "198.18.0.1",
            "198.19.255.255",
            "240.0.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b::c0a8:101",
        ] {
            assert!(is_private(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn public_addresses_are_not_private() {
        for address in [
            "93.184.215.14",
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "192.169.0.1",
            "198.17.255.255",
            "198.20.0.1",
            "223.255.255.255",
            "2606:4700::6810:84e5",
            "::ffff:93.184.215.14",
            "64:ff9b::808:808",
        ] {
            assert!(!is_private(address.parse().unwrap()), "{address}");
        }
    }
}
