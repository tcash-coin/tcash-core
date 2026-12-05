//! Peer servability: whether a crawled peer should be served to a bootstrapping
//! node.
//!
//! A peer is servable only when zebra-network has recently handshaked it, its
//! negotiated version satisfies the current dynamic floor, it advertises the
//! full-node `NODE_NETWORK` service, its address is routable (on TCASH zones:
//! globally reachable) on the network's default port, it was not recorded from an inbound connection, and its peer
//! group is not banned. Rechecking the negotiated version here prevents peers
//! admitted before an observed activation from remaining in DNS responses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use chrono::{DateTime, Utc};
use zebra_chain::parameters::Network;
use zebra_network::{AddressBook, Version, types::MetaAddr};

/// Why a peer is not servable. Each variant maps to a stable `reason` metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum UnservableReason {
    /// Loopback, unspecified, or multicast address. On TCASH zones, also any
    /// other address that isn't globally reachable (see [`is_non_global`]).
    NotRoutable,
    /// Not on the network's default port (DNS answers cannot carry a port).
    WrongPort,
    /// No recent successful handshake (gossiped, failed, or stale).
    NotRecentlyLive,
    /// Last handshake negotiated a protocol version below the current floor.
    OutdatedVersion,
    /// Does not advertise the full-node (`NODE_NETWORK`) service.
    NotFullNode,
    /// Recorded from an inbound peer connection.
    Inbound,
    /// Belongs to a peer group zebra-network has banned for misbehavior. Bans
    /// cover one IPv4 address or one IPv6 `/64`, so this also excludes an
    /// address that never misbehaved itself but shares a banned `/64`.
    Misbehaving,
}

impl UnservableReason {
    /// Every reason, so callers can reset each per-reason gauge on a refresh.
    pub(crate) const ALL: [Self; 7] = [
        Self::NotRoutable,
        Self::WrongPort,
        Self::NotRecentlyLive,
        Self::OutdatedVersion,
        Self::NotFullNode,
        Self::Inbound,
        Self::Misbehaving,
    ];

    /// Stable `snake_case` label used as a metric value.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NotRoutable => "not_routable",
            Self::WrongPort => "wrong_port",
            Self::NotRecentlyLive => "not_recently_live",
            Self::OutdatedVersion => "outdated_version",
            Self::NotFullNode => "not_full_node",
            Self::Inbound => "inbound",
            Self::Misbehaving => "misbehaving",
        }
    }
}

/// Which addresses a zone may serve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddressScope {
    /// Any routable address (upstream's rule, kept for Zcash zones, which may be
    /// private test networks).
    AnyRoutable,
    /// Only globally reachable addresses: TCASH zones are public (audit FA-10).
    GlobalOnly,
}

#[derive(Clone, Copy)]
struct PeerAttributes {
    ip: IpAddr,
    /// Which addresses the zone may serve.
    address_scope: AddressScope,
    port: u16,
    default_port: u16,
    is_recently_live: bool,
    negotiated_version: Option<Version>,
    minimum_version: Version,
    advertises_node_network: bool,
    is_inbound: bool,
    misbehavior_score: u32,
}

/// Decide servability from a peer's attributes.
///
/// Order matters: it fixes which reason is reported when several checks fail.
fn classify(peer: PeerAttributes) -> Result<(), UnservableReason> {
    if peer.ip.is_loopback() || peer.ip.is_unspecified() || peer.ip.is_multicast() {
        return Err(UnservableReason::NotRoutable);
    }
    if peer.address_scope == AddressScope::GlobalOnly && is_non_global(peer.ip) {
        return Err(UnservableReason::NotRoutable);
    }
    if peer.port != peer.default_port {
        return Err(UnservableReason::WrongPort);
    }
    if !peer.is_recently_live {
        return Err(UnservableReason::NotRecentlyLive);
    }
    if peer
        .negotiated_version
        .is_none_or(|version| version < peer.minimum_version)
    {
        return Err(UnservableReason::OutdatedVersion);
    }
    if !peer.advertises_node_network {
        return Err(UnservableReason::NotFullNode);
    }
    if peer.is_inbound {
        return Err(UnservableReason::Inbound);
    }
    if peer.misbehavior_score != 0 {
        return Err(UnservableReason::Misbehaving);
    }
    Ok(())
}

/// Returns `true` if `ip` is in a special-purpose range that isn't globally
/// reachable, so a public seeder must not publish it.
///
/// The ranges: private (RFC 1918),
/// shared/CGNAT (RFC 6598), link-local, "this network", IETF protocol
/// assignments, documentation, benchmarking, reserved and broadcast IPv4
/// ranges; unique local (ULA), link-local, deprecated site-local,
/// documentation, benchmarking and discard-only IPv6 ranges; and any
/// IPv4-mapped or IPv4-compatible IPv6 address whose IPv4 address is one of
/// these. Loopback, unspecified and multicast are rejected for every zone
/// before this is called.
fn is_non_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_non_global_v4(ip),
        IpAddr::V6(ip) => is_non_global_v6(ip),
    }
}

fn is_non_global_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_private()
        || ip.is_link_local()
        || ip.is_documentation()
        || ip.is_broadcast()
        || ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // "This network", 0.0.0.0/8 (RFC 1122).
        || a == 0
        // Shared address space (CGNAT), 100.64.0.0/10 (RFC 6598).
        || (a == 100 && (b & 0b1100_0000) == 64)
        // IETF protocol assignments, 192.0.0.0/24 (RFC 6890).
        || (a == 192 && b == 0 && c == 0)
        // Benchmarking, 198.18.0.0/15 (RFC 2544).
        || (a == 198 && (b & 0xfe) == 18)
        // Reserved, 240.0.0.0/4 (RFC 1112).
        || a >= 240
}

fn is_non_global_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_non_global_v4(v4);
    }
    let segments = ip.segments();
    // IPv4-compatible, ::a.b.c.d (deprecated, RFC 4291), excluding :: and ::1.
    if segments[..6] == [0; 6] && !ip.is_loopback() && !ip.is_unspecified() {
        let [.., a, b, c, d] = ip.octets();
        return is_non_global_v4(Ipv4Addr::new(a, b, c, d));
    }
    ip.is_loopback()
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
        || (segments[0] == 0x0100 && segments[1..4] == [0; 3])
}

/// Which addresses zones for `network` may serve.
///
/// TCASH zones are public (audit FA-10). Zcash zones keep upstream's rule, which
/// allows private addresses for private test networks.
fn address_scope(network: &Network) -> AddressScope {
    match network {
        Network::Mainnet | Network::Testnet(_) => AddressScope::AnyRoutable,
        Network::Tcash(_) => AddressScope::GlobalOnly,
    }
}

/// Extract the values [`classify`] needs from an address-book entry.
///
/// The misbehavior score comes from `book` rather than `meta`: zebra-network
/// tracks bans per peer group, not per entry, and reports either the maximum
/// score for a banned group or zero.
pub(crate) fn classify_peer(
    book: &AddressBook,
    meta: &MetaAddr,
    now: DateTime<Utc>,
    network: &Network,
    minimum_version: Version,
) -> Result<(), UnservableReason> {
    let addr = meta.addr();
    classify(PeerAttributes {
        ip: addr.ip(),
        address_scope: address_scope(network),
        port: addr.port(),
        default_port: network.default_port(),
        is_recently_live: meta.was_recently_live(now),
        negotiated_version: meta.negotiated_version(),
        minimum_version,
        advertises_node_network: meta.last_known_info_is_valid_for_outbound(network),
        is_inbound: meta.is_inbound(),
        misbehavior_score: book.misbehavior_score(addr),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    const DEFAULT_PORT: u16 = 8233;

    fn routable_ip() -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))
    }

    fn servable_peer() -> PeerAttributes {
        PeerAttributes {
            ip: routable_ip(),
            address_scope: AddressScope::AnyRoutable,
            port: DEFAULT_PORT,
            default_port: DEFAULT_PORT,
            is_recently_live: true,
            negotiated_version: Some(Version(170_160)),
            minimum_version: Version(170_160),
            advertises_node_network: true,
            is_inbound: false,
            misbehavior_score: 0,
        }
    }

    #[test]
    fn servable_when_every_condition_is_met() {
        assert_eq!(classify(servable_peer()), Ok(()));
    }

    #[test]
    fn non_routable_addresses_are_rejected() {
        let cases = [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1)),
        ];
        for ip in cases {
            let mut peer = servable_peer();
            peer.ip = ip;

            assert_eq!(
                classify(peer),
                Err(UnservableReason::NotRoutable),
                "{ip} should be NotRoutable"
            );
        }
    }

    /// One address per non-global class, with the class name for the message.
    fn non_global_cases() -> Vec<(&'static str, IpAddr)> {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let v6 = |a, b, c, h| IpAddr::V6(Ipv6Addr::new(a, b, c, 0, 0, 0, 0, h));
        let mapped = |ip: Ipv4Addr| IpAddr::V6(ip.to_ipv6_mapped());
        vec![
            ("RFC 1918 10/8", v4(10, 1, 2, 3)),
            ("RFC 1918 172.16/12 (low)", v4(172, 16, 0, 1)),
            ("RFC 1918 172.16/12 (high)", v4(172, 31, 255, 254)),
            ("RFC 1918 192.168/16", v4(192, 168, 1, 10)),
            ("CGNAT 100.64/10 (low)", v4(100, 64, 0, 1)),
            ("CGNAT 100.64/10 (high)", v4(100, 127, 255, 254)),
            ("IPv4 link-local 169.254/16", v4(169, 254, 1, 1)),
            ("this network 0/8", v4(0, 1, 2, 3)),
            ("IETF protocol assignments 192.0.0/24", v4(192, 0, 0, 8)),
            ("documentation 192.0.2/24", v4(192, 0, 2, 1)),
            ("documentation 198.51.100/24", v4(198, 51, 100, 1)),
            ("documentation 203.0.113/24", v4(203, 0, 113, 1)),
            ("benchmarking 198.18/15", v4(198, 19, 0, 1)),
            ("reserved 240/4", v4(240, 0, 0, 1)),
            ("broadcast", v4(255, 255, 255, 255)),
            ("ULA fc00::/7 (fc)", v6(0xfc00, 0, 0, 1)),
            ("ULA fc00::/7 (fd)", v6(0xfd12, 0x3456, 0x789a, 1)),
            ("IPv6 link-local fe80::/10", v6(0xfe80, 0, 0, 1)),
            ("IPv6 site-local fec0::/10", v6(0xfec0, 0, 0, 1)),
            ("IPv6 documentation 2001:db8::/32", v6(0x2001, 0x0db8, 0, 1)),
            ("IPv6 benchmarking 2001:2::/48", v6(0x2001, 0x0002, 0, 1)),
            ("IPv6 discard-only 100::/64", v6(0x0100, 0, 0, 1)),
            (
                "IPv4-mapped RFC 1918",
                mapped(Ipv4Addr::new(192, 168, 1, 10)),
            ),
            ("IPv4-mapped CGNAT", mapped(Ipv4Addr::new(100, 64, 0, 1))),
            (
                "IPv4-compatible RFC 1918",
                IpAddr::V6(Ipv4Addr::new(10, 0, 0, 1).to_ipv6_compatible()),
            ),
        ]
    }

    #[test]
    fn only_tcash_zones_require_global_addresses() {
        use zebra_chain::parameters::testnet::RegtestParameters;

        let global = AddressScope::GlobalOnly;
        let any = AddressScope::AnyRoutable;
        assert_eq!(address_scope(&Network::new_tcash_mainnet()), global);
        assert_eq!(address_scope(&Network::new_tcash_testnet()), global);
        assert_eq!(address_scope(&Network::Mainnet), any);
        assert_eq!(address_scope(&Network::new_default_testnet()), any);
        let regtest = Network::new_regtest(RegtestParameters::default());
        assert_eq!(address_scope(&regtest), any);
    }

    #[test]
    fn tcash_zones_reject_every_non_global_address_class() {
        for (class, ip) in non_global_cases() {
            let mut peer = servable_peer();
            peer.ip = ip;
            peer.address_scope = AddressScope::GlobalOnly;
            assert_eq!(
                classify(peer),
                Err(UnservableReason::NotRoutable),
                "{class}: {ip} must not be served on a TCASH zone"
            );
        }
    }

    #[test]
    fn zcash_zones_keep_serving_non_global_addresses() {
        for (class, ip) in non_global_cases() {
            let mut peer = servable_peer();
            peer.ip = ip;
            assert_eq!(classify(peer), Ok(()), "{class}: {ip} on a Zcash zone");
        }
    }

    #[test]
    fn tcash_zones_serve_global_addresses_next_to_the_special_ranges() {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let v6 = |a, b, c, h| IpAddr::V6(Ipv6Addr::new(a, b, c, 0, 0, 0, 0, h));
        let mapped = |ip: Ipv4Addr| IpAddr::V6(ip.to_ipv6_mapped());
        for ip in [
            routable_ip(),
            v4(1, 1, 1, 1),
            v4(11, 0, 0, 1),
            v4(172, 15, 255, 254),
            v4(172, 32, 0, 1),
            v4(192, 167, 255, 254),
            v4(192, 169, 0, 1),
            v4(100, 63, 255, 254),
            v4(100, 128, 0, 1),
            v4(169, 253, 255, 254),
            v4(198, 17, 255, 254),
            v4(198, 20, 0, 1),
            v4(192, 0, 1, 1),
            v6(0x2001, 0x4860, 0x4860, 0x8888),
            v6(0x2606, 0x4700, 0x4700, 0x1111),
            v6(0xfbff, 0, 0, 1),
            v6(0xfe00, 0, 0, 1),
            v6(0x2001, 0x0db9, 0, 1),
            v6(0x2001, 0x0003, 0, 1),
            mapped(Ipv4Addr::new(8, 8, 8, 8)),
        ] {
            let mut peer = servable_peer();
            peer.ip = ip;
            peer.address_scope = AddressScope::GlobalOnly;
            assert_eq!(classify(peer), Ok(()), "{ip} is global");
        }
    }

    #[test]
    fn non_default_port_is_rejected() {
        let mut peer = servable_peer();
        peer.port = 1234;

        assert_eq!(classify(peer), Err(UnservableReason::WrongPort));
    }

    #[test]
    fn peer_without_recent_handshake_is_rejected() {
        let mut peer = servable_peer();
        peer.is_recently_live = false;

        assert_eq!(classify(peer), Err(UnservableReason::NotRecentlyLive));
    }

    #[test]
    fn recently_live_non_full_node_is_rejected() {
        let mut peer = servable_peer();
        peer.advertises_node_network = false;

        assert_eq!(classify(peer), Err(UnservableReason::NotFullNode));
    }

    #[test]
    fn peer_below_the_dynamic_protocol_floor_is_rejected() {
        let mut peer = servable_peer();
        peer.negotiated_version = Some(Version(170_150));
        peer.minimum_version = Version(170_160);

        assert_eq!(classify(peer), Err(UnservableReason::OutdatedVersion));
    }

    #[test]
    fn inbound_peer_is_rejected() {
        let mut peer = servable_peer();
        peer.is_inbound = true;

        assert_eq!(classify(peer), Err(UnservableReason::Inbound));
    }

    #[test]
    fn misbehaving_peer_is_rejected() {
        let mut peer = servable_peer();
        peer.misbehavior_score = 1;

        assert_eq!(classify(peer), Err(UnservableReason::Misbehaving));
    }

    #[test]
    fn structural_reasons_take_precedence_over_liveness() {
        let mut peer = servable_peer();
        peer.ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        peer.port = 1234;
        peer.is_recently_live = false;
        peer.advertises_node_network = false;
        peer.is_inbound = true;
        peer.misbehavior_score = 1;

        assert_eq!(classify(peer), Err(UnservableReason::NotRoutable));
    }

    #[test]
    fn every_reason_has_a_unique_label() {
        let labels: Vec<&str> = UnservableReason::ALL.iter().map(|r| r.label()).collect();
        let unique: HashSet<&str> = labels.iter().copied().collect();
        assert_eq!(labels.len(), unique.len(), "reason labels must be unique");
        assert_eq!(unique.len(), 7, "all reasons must have a label");
    }
}
