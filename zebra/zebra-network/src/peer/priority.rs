//! Prioritizing outbound peer connections based on peer attributes.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use zebra_chain::parameters::{tcash::TcashKind, Network};

use crate::PeerSocketAddr;

/// The default RPC ports of TCASH Mainnet, TCASH Testnet and TCASH Regtest.
///
/// Like Zcash's RPC ports, these are never valid peer ports on TCASH networks.
pub const TCASH_RPC_PORTS: [u16; 3] = [8532, 18532, 18543];

use AttributePreference::*;

/// A level of preference for a peer attribute.
///
/// Invalid peer attributes are represented as errors.
///
/// Outbound peer connections are initiated in the sorted [order](std::cmp::Ord)
/// of this type.
///
/// The derived order depends on the order of the variants in the enum.
/// The variants are sorted in the order they are listed.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum AttributePreference {
    /// This peer is more likely to be a valid Zcash network peer.
    ///
    /// # Correctness
    ///
    /// This variant must be declared as the first enum variant,
    /// so that `Preferred` peers sort before `Acceptable` peers.
    Preferred,

    /// This peer is possibly a valid Zcash network peer.
    Acceptable,
}

/// A level of preference for a peer.
///
/// Outbound peer connections are initiated in the sorted [order](std::cmp::Ord)
/// of this type.
///
/// The derived order depends on the order of the fields in the struct.
/// The first field determines the overall order, then later fields sort equal first field values.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct PeerPreference {
    /// Is the peer using the canonical Zcash port for the configured [`Network`]?
    canonical_port: AttributePreference,
}

impl AttributePreference {
    /// Returns `Preferred` if `is_preferred` is true.
    pub fn preferred_from(is_preferred: bool) -> Self {
        if is_preferred {
            Preferred
        } else {
            Acceptable
        }
    }

    /// Returns `true` for `Preferred` attributes.
    #[allow(dead_code)]
    pub fn is_preferred(&self) -> bool {
        match self {
            Preferred => true,
            Acceptable => false,
        }
    }
}

impl PeerPreference {
    /// Return a preference for the peer at `peer_addr` on `network`.
    ///
    /// Use the [`PeerPreference`] [`Ord`] implementation to sort preferred peers first.
    pub fn new(
        peer_addr: impl Into<PeerSocketAddr>,
        network: impl Into<Option<Network>>,
    ) -> Result<PeerPreference, &'static str> {
        let peer_addr = peer_addr.into();
        let network = network.into();
        let is_tcash = network.as_ref().is_some_and(Network::is_tcash);

        address_is_valid_for_outbound_connections(peer_addr, network)?;

        // This check only prefers the configured network, because
        // address_is_valid_for_outbound_connections() rejects the port used by the other network.
        //
        // TCASH networks use the same check with TCASH's ports.
        let canonical_port = AttributePreference::preferred_from(if is_tcash {
            TCASH_RPC_PORTS.contains(&peer_addr.port())
        } else {
            [8232, 18232].contains(&peer_addr.port())
        });

        Ok(PeerPreference { canonical_port })
    }
}

/// Is the [`PeerSocketAddr`] we have for this peer valid for outbound
/// connections?
///
/// Since the addresses in the address book are unique, this check can be
/// used to permanently reject entire [`MetaAddr`]s.
///
/// [`MetaAddr`]: crate::meta_addr::MetaAddr
pub fn address_is_valid_for_outbound_connections(
    peer_addr: PeerSocketAddr,
    network: impl Into<Option<Network>>,
) -> Result<(), &'static str> {
    // TODO: make private IP addresses an error unless a debug config is set (#3117)

    if peer_addr.ip().is_unspecified() {
        return Err("invalid peer IP address: unspecified addresses can not be used for outbound connections");
    }

    // 0 is an invalid outbound port.
    if peer_addr.port() == 0 {
        return Err(
            "invalid peer port: unspecified ports can not be used for outbound connections",
        );
    }

    address_is_valid_for_inbound_listeners(*peer_addr, network)
}

/// Is the supplied [`SocketAddr`] valid for inbound listeners on `network`?
///
/// This is used to check Zebra's configured Zcash listener port.
pub fn address_is_valid_for_inbound_listeners(
    listener_addr: SocketAddr,
    network: impl Into<Option<Network>>,
) -> Result<(), &'static str> {
    // TODO: make private IP addresses an error unless a debug config is set (#3117)

    // Ignore ports used by potentially compatible nodes: misconfigured Zcash ports.
    if let Some(network) = network.into() {
        if listener_addr.port() == network.default_port() {
            return Ok(());
        }

        if network.is_tcash() && TCASH_RPC_PORTS.contains(&listener_addr.port()) {
            return Err("invalid peer port: port is a TCASH RPC port");
        }

        if listener_addr.port() == 8232 {
            return Err(
                "invalid peer port: port is for Mainnet, but this node is configured for Testnet",
            );
        } else if listener_addr.port() == 18232 {
            return Err(
                "invalid peer port: port is for Testnet, but this node is configured for Mainnet",
            );
        }
    }

    // Ignore ports used by potentially compatible nodes: other coins and unsupported Zcash regtest.
    if listener_addr.port() == 18344 {
        return Err(
            "invalid peer port: port is for Regtest, but Zebra does not support that network",
        );
    } else if [8033, 18033, 16125, 26125].contains(&listener_addr.port()) {
        // These coins use the same network magic numbers as Zcash, so we have to reject them by port:
        // - ZClassic: 8033/18033
        //   https://github.com/ZclassicCommunity/zclassic/blob/504362bbf72400f51acdba519e12707da44138c2/src/chainparams.cpp#L130
        // - Flux/ZelCash: 16125/26125
        return Err("invalid peer port: port is for a non-Zcash coin");
    }

    Ok(())
}

/// Does `network` only advertise globally reachable addresses to its peers?
///
/// TCASH Mainnet and Testnet are public networks, so Zebra never gossips a private, CGNAT,
/// link-local, ULA or other non-global address on them (audit FA-11): such an address is useless
/// to remote peers and reveals the operator's internal network. TCASH Regtest is a local network,
/// and Zcash networks keep upstream's behaviour, which advertises any valid address.
pub(crate) fn advertises_only_global_addresses(network: &Network) -> bool {
    match network {
        Network::Mainnet | Network::Testnet(_) => false,
        Network::Tcash(params) => match params.kind() {
            TcashKind::Mainnet | TcashKind::Testnet => true,
            TcashKind::Regtest => false,
        },
    }
}

/// Can `addr` be advertised to peers on `network`, in `addr` messages or as our own address?
///
/// See [`advertises_only_global_addresses`]. Other checks, such as the port, are done elsewhere.
pub(crate) fn address_is_advertisable(addr: SocketAddr, network: &Network) -> bool {
    !advertises_only_global_addresses(network) || ip_is_globally_reachable(addr.ip())
}

/// Is `ip` outside every special-purpose range that isn't globally reachable?
///
/// Rejected: loopback, unspecified, multicast and broadcast; IPv4 private (RFC 1918), shared/CGNAT
/// (100.64/10), link-local, 0/8, 192.0.0/24, documentation, benchmarking (198.18/15) and reserved
/// (240/4); IPv6 unique local (fc00::/7), link-local, site-local (fec0::/10), documentation
/// (2001:db8::/32), benchmarking (2001:2::/48) and discard-only (100::/64); and IPv4-mapped or
/// IPv4-compatible IPv6 forms of the rejected IPv4 ranges.
pub(crate) fn ip_is_globally_reachable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ipv4_is_globally_reachable(ip),
        IpAddr::V6(ip) => ipv6_is_globally_reachable(ip),
    }
}

fn ipv4_is_globally_reachable(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        // "This network", 0.0.0.0/8 (RFC 1122).
        || a == 0
        // Shared address space (CGNAT), 100.64.0.0/10 (RFC 6598).
        || (a == 100 && (b & 0b1100_0000) == 64)
        // IETF protocol assignments, 192.0.0.0/24 (RFC 6890).
        || (a == 192 && b == 0 && c == 0)
        // Benchmarking, 198.18.0.0/15 (RFC 2544).
        || (a == 198 && (b & 0xfe) == 18)
        // Reserved, 240.0.0.0/4 (RFC 1112).
        || a >= 240)
}

fn ipv6_is_globally_reachable(ip: Ipv6Addr) -> bool {
    if let Some(ipv4) = ip.to_ipv4_mapped() {
        return ipv4_is_globally_reachable(ipv4);
    }
    let segments = ip.segments();
    // IPv4-compatible, ::a.b.c.d (deprecated, RFC 4291), excluding :: and ::1.
    if segments[..6] == [0; 6] && !ip.is_loopback() && !ip.is_unspecified() {
        let [.., a, b, c, d] = ip.octets();
        return ipv4_is_globally_reachable(Ipv4Addr::new(a, b, c, d));
    }
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local addresses, fc00::/7 (RFC 4193).
        || (segments[0] & 0xfe00) == 0xfc00
        // Link-local unicast, fe80::/10 (RFC 4291).
        || (segments[0] & 0xffc0) == 0xfe80
        // Site-local unicast, fec0::/10 (deprecated, RFC 3879).
        || (segments[0] & 0xffc0) == 0xfec0
        // Documentation, 2001:db8::/32 (RFC 3849).
        || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        // Benchmarking, 2001:2::/48 (RFC 5180).
        || (segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0)
        // Discard-only, 100::/64 (RFC 6666).
        || (segments[0] == 0x0100 && segments[1..4] == [0; 3]))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use super::*;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), port)
    }

    /// TCASH networks accept their own default port and reject TCASH RPC ports.
    #[test]
    fn tcash_listener_ports() {
        let _init_guard = zebra_test::init();

        for network in Network::iter_tcash() {
            assert!(
                address_is_valid_for_inbound_listeners(
                    addr(network.default_port()),
                    network.clone()
                )
                .is_ok(),
                "{network}"
            );

            for rpc_port in TCASH_RPC_PORTS {
                assert!(
                    address_is_valid_for_inbound_listeners(addr(rpc_port), network.clone())
                        .is_err(),
                    "{network} {rpc_port}"
                );
            }

            // Zcash RPC and Regtest ports are still rejected.
            for zcash_port in [8232, 18232, 18344] {
                assert!(
                    address_is_valid_for_inbound_listeners(addr(zcash_port), network.clone())
                        .is_err(),
                    "{network} {zcash_port}"
                );
            }

            // TCASH ports are never preferred, because they are rejected, like Zcash's.
            for port in TCASH_RPC_PORTS {
                assert!(PeerPreference::new(addr(port), network.clone()).is_err());
            }
            assert_eq!(
                PeerPreference::new(addr(network.default_port()), network.clone()),
                Ok(PeerPreference {
                    canonical_port: Acceptable
                })
            );
        }
    }

    /// Zcash networks don't reject TCASH ports, so their behaviour is unchanged.
    #[test]
    fn zcash_listener_ports_are_unchanged() {
        let _init_guard = zebra_test::init();

        for network in Network::iter() {
            for port in TCASH_RPC_PORTS.into_iter().chain([8533, 18533, 18544]) {
                assert!(
                    address_is_valid_for_inbound_listeners(addr(port), network.clone()).is_ok(),
                    "{network} {port}"
                );
            }
        }

        assert_eq!(
            PeerPreference::new(addr(8232), None),
            Ok(PeerPreference {
                canonical_port: Preferred
            })
        );
    }

    /// One address per non-global class.
    fn non_global_ips() -> Vec<(&'static str, IpAddr)> {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let v6 = |a, b, c, h| IpAddr::V6(Ipv6Addr::new(a, b, c, 0, 0, 0, 0, h));
        vec![
            ("RFC 1918 10/8", v4(10, 1, 2, 3)),
            ("RFC 1918 172.16/12", v4(172, 31, 255, 254)),
            ("RFC 1918 192.168/16", v4(192, 168, 1, 10)),
            ("CGNAT 100.64/10", v4(100, 64, 0, 1)),
            ("CGNAT 100.64/10 (top)", v4(100, 127, 255, 254)),
            ("IPv4 link-local", v4(169, 254, 1, 1)),
            ("IPv4 loopback", v4(127, 0, 0, 1)),
            ("IPv4 unspecified", v4(0, 0, 0, 0)),
            ("this network 0/8", v4(0, 1, 2, 3)),
            ("IETF protocol assignments", v4(192, 0, 0, 8)),
            ("documentation", v4(192, 0, 2, 1)),
            ("benchmarking", v4(198, 18, 0, 1)),
            ("multicast", v4(224, 0, 0, 1)),
            ("reserved 240/4", v4(240, 0, 0, 1)),
            ("broadcast", v4(255, 255, 255, 255)),
            ("ULA fc00::/7", v6(0xfd12, 0x3456, 0x789a, 1)),
            ("IPv6 link-local", v6(0xfe80, 0, 0, 1)),
            ("IPv6 site-local", v6(0xfec0, 0, 0, 1)),
            ("IPv6 documentation", v6(0x2001, 0x0db8, 0, 1)),
            ("IPv6 benchmarking", v6(0x2001, 0x0002, 0, 1)),
            ("IPv6 discard-only", v6(0x0100, 0, 0, 1)),
            ("IPv6 loopback", IpAddr::V6(Ipv6Addr::LOCALHOST)),
            ("IPv6 unspecified", IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
            ("IPv6 multicast", v6(0xff02, 0, 0, 1)),
            (
                "IPv4-mapped RFC 1918",
                IpAddr::V6(Ipv4Addr::new(10, 0, 0, 1).to_ipv6_mapped()),
            ),
            (
                "IPv4-compatible CGNAT",
                IpAddr::V6(Ipv4Addr::new(100, 64, 0, 1).to_ipv6_compatible()),
            ),
        ]
    }

    /// Global addresses, including the neighbours just outside the special ranges.
    fn global_ips() -> Vec<IpAddr> {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let v6 = |a, b, c, h| IpAddr::V6(Ipv6Addr::new(a, b, c, 0, 0, 0, 0, h));
        vec![
            v4(8, 8, 8, 8),
            v4(11, 0, 0, 1),
            v4(172, 15, 255, 254),
            v4(172, 32, 0, 1),
            v4(100, 63, 255, 254),
            v4(100, 128, 0, 1),
            v4(169, 253, 255, 254),
            v4(198, 20, 0, 1),
            v4(223, 255, 255, 254),
            v6(0x2001, 0x4860, 0x4860, 0x8888),
            v6(0xfbff, 0, 0, 1),
            v6(0x2001, 0x0db9, 0, 1),
            IpAddr::V6(Ipv4Addr::new(8, 8, 8, 8).to_ipv6_mapped()),
        ]
    }

    #[test]
    fn ip_global_reachability_classes() {
        for (class, ip) in non_global_ips() {
            assert!(!ip_is_globally_reachable(ip), "{class}: {ip}");
        }
        for ip in global_ips() {
            assert!(ip_is_globally_reachable(ip), "{ip}");
        }
    }

    /// Only TCASH Mainnet and Testnet restrict advertised addresses (audit FA-11); Zcash networks
    /// and TCASH Regtest advertise any address, as upstream does.
    #[test]
    fn only_public_tcash_networks_restrict_advertised_addresses() {
        let _init_guard = zebra_test::init();

        let restricted = [Network::new_tcash_mainnet(), Network::new_tcash_testnet()];
        let unrestricted = [
            Network::Mainnet,
            Network::new_default_testnet(),
            Network::new_regtest(Default::default()),
            Network::new_tcash_regtest(),
        ];

        for network in &restricted {
            assert!(advertises_only_global_addresses(network), "{network}");
            for (class, ip) in non_global_ips() {
                let addr = SocketAddr::new(ip, network.default_port());
                assert!(!address_is_advertisable(addr, network), "{network} {class}");
            }
            for ip in global_ips() {
                let addr = SocketAddr::new(ip, network.default_port());
                assert!(address_is_advertisable(addr, network), "{network} {ip}");
            }
        }
        for network in &unrestricted {
            assert!(!advertises_only_global_addresses(network), "{network}");
            for (class, ip) in non_global_ips() {
                let addr = SocketAddr::new(ip, network.default_port());
                assert!(address_is_advertisable(addr, network), "{network} {class}");
            }
        }
    }
}
