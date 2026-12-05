//! Who a client is (audit FC-30): the peer address of its connection, or, when that peer is a
//! trusted reverse proxy, the address the proxy reports in `X-Forwarded-For`.

use std::net::{IpAddr, SocketAddr};

use axum::{extract::connect_info::Connected, http::HeaderMap, serve::IncomingStream};

use crate::app::ConnectionLimit;

/// The peer address of a connection, made available to handlers by serving the router with
/// `into_make_service_with_connect_info::<PeerAddr>()`.
#[derive(Clone, Copy, Debug)]
pub struct PeerAddr(pub SocketAddr);

impl Connected<IncomingStream<'_, ConnectionLimit>> for PeerAddr {
    fn connect_info(stream: IncomingStream<'_, ConnectionLimit>) -> Self {
        Self(*stream.remote_addr())
    }
}

impl Connected<IncomingStream<'_, tokio::net::TcpListener>> for PeerAddr {
    fn connect_info(stream: IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// A list of proxy addresses and networks (`127.0.0.1`, `10.0.0.0/8`, `::1`, `fd00::/8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedProxies(Vec<(IpAddr, u8)>);

impl TrustedProxies {
    /// Loopback only: the explorer's documented place, behind a reverse proxy on the same host.
    pub fn loopback() -> Self {
        Self::parse(["127.0.0.0/8", "::1"]).expect("valid")
    }

    pub fn parse<'a>(entries: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let (ip, len) = match entry.split_once('/') {
                Some((ip, len)) => (ip, Some(len)),
                None => (entry, None),
            };
            let ip: IpAddr = ip
                .parse()
                .map_err(|_| format!("{entry:?} is not an IP address or network"))?;
            let max = if ip.is_ipv4() { 32 } else { 128 };
            let len = match len {
                None => max,
                Some(len) => len
                    .parse::<u8>()
                    .ok()
                    .filter(|l| *l <= max)
                    .ok_or_else(|| format!("{entry:?} has an invalid prefix length"))?,
            };
            out.push((canonical(ip), len));
        }
        Ok(Self(out))
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        self.0.iter().any(|(net, len)| match (net, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                prefix(u32::from(*net).into(), u32::from(ip).into(), 32, *len)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                prefix(u128::from(*net), u128::from(ip), 128, *len)
            }
            _ => false,
        })
    }

    /// The client's address: the peer, or when the peer is a trusted proxy the right-most
    /// `X-Forwarded-For` entry (over all header lines) that isn't a trusted proxy. Entries left of
    /// it are the client's own claims and are ignored.
    pub fn client_ip(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = canonical(peer);
        if !self.contains(peer) {
            return peer;
        }
        let forwarded: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .collect();
        let mut client = peer;
        for entry in forwarded.iter().rev() {
            match entry.trim().parse::<IpAddr>() {
                Ok(ip) => {
                    client = canonical(ip);
                    if !self.contains(client) {
                        break;
                    }
                }
                // Malformed: stop at what the trusted chain vouched for.
                Err(_) => break,
            }
        }
        client
    }
}

fn prefix(net: u128, ip: u128, bits: u32, len: u8) -> bool {
    let len = u32::from(len);
    len == 0 || (net >> (bits - len)) == (ip >> (bits - len))
}

/// IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) as IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    }
}

/// The key a per-client limit counts by: the IPv4 address, or the IPv6 /64.
pub fn limit_key(ip: IpAddr) -> IpAddr {
    match canonical(ip) {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !((1u128 << 64) - 1)).into()),
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(lines: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for line in lines {
            h.append("x-forwarded-for", line.parse().unwrap());
        }
        h
    }

    #[test]
    fn client_ip_from_trusted_proxies_only() {
        let trusted = TrustedProxies::parse(["127.0.0.1", "10.0.0.0/8", "::1"]).unwrap();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        // A direct client's claims are ignored.
        assert_eq!(
            trusted.client_ip(ip("198.51.100.1"), &headers(&["203.0.113.9"])),
            ip("198.51.100.1")
        );
        // Through the proxy: the right-most untrusted entry, over all lines.
        assert_eq!(
            trusted.client_ip(ip("127.0.0.1"), &headers(&["1.2.3.4", "203.0.113.9"])),
            ip("203.0.113.9")
        );
        assert_eq!(
            trusted.client_ip(
                ip("::ffff:127.0.0.1"),
                &headers(&["1.2.3.4, 203.0.113.9, 10.1.2.3"])
            ),
            ip("203.0.113.9")
        );
        // No header: the proxy itself.
        assert_eq!(trusted.client_ip(ip("::1"), &HeaderMap::new()), ip("::1"));
        assert!(TrustedProxies::parse(["10.0.0.0/33"]).is_err());
        assert!(TrustedProxies::parse(["example.com"]).is_err());
        assert!(TrustedProxies::loopback().contains(ip("127.0.0.53")));
        assert!(!TrustedProxies::loopback().contains(ip("128.0.0.1")));
        assert_eq!(
            limit_key(ip("2001:db8:1:2:3:4:5:6")),
            limit_key(ip("2001:db8:1:2::9"))
        );
    }
}
