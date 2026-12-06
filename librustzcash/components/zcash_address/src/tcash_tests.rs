//! Tests that TCASH address encodings are distinct from Zcash's and round-trip.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use zcash_protocol::consensus::NetworkType;

use crate::{
    AddressKind, ConversionError, ToAddress, TryFromAddress, ZcashAddress, constants,
    kind::unified::{self, Encoding, address::Receiver},
    tcash_pq,
};

/// Every network type, Zcash first.
const ALL_NETWORKS: [NetworkType; 6] = [
    NetworkType::Main,
    NetworkType::Test,
    NetworkType::Regtest,
    NetworkType::TcashMain,
    NetworkType::TcashTest,
    NetworkType::TcashRegtest,
];

/// The TCASH network types.
const TCASH_NETWORKS: [NetworkType; 3] = [
    NetworkType::TcashMain,
    NetworkType::TcashTest,
    NetworkType::TcashRegtest,
];

/// The Zcash network types.
const ZCASH_NETWORKS: [NetworkType; 3] =
    [NetworkType::Main, NetworkType::Test, NetworkType::Regtest];

/// ZIP 316 limits a Unified HRP to the 16 bytes of F4Jumble padding.
const MAX_UNIFIED_HRP_BYTES: usize = 16;

/// Placeholder receiver and key-hash bytes; encodings do not validate them.
const RECEIVER_BYTE: u8 = 0x42;

fn is_tcash(net: NetworkType) -> bool {
    TCASH_NETWORKS.contains(&net)
}

/// All Bech32/Bech32m HRPs used for `net`.
fn hrps(net: NetworkType) -> Vec<&'static str> {
    let mut hrps = vec![
        constants::hrp_sapling_payment_address(net),
        constants::hrp_tex_address(net),
        constants::hrp_unified_address(net),
        constants::hrp_unified_fvk(net),
        constants::hrp_unified_ivk(net),
        constants::hrp_unified_address_r2(net),
        constants::hrp_unified_address_r2_ti(net),
        constants::hrp_unified_fvk_r2(net),
        constants::hrp_unified_ivk_r2(net),
    ];
    hrps.extend(constants::hrp_pq_transparent_address(net));
    hrps
}

/// All Base58Check prefixes used for `net`.
fn b58_prefixes(net: NetworkType) -> Vec<[u8; 2]> {
    vec![
        constants::b58_sprout_address_prefix(net),
        constants::b58_pubkey_address_prefix(net),
        constants::b58_script_address_prefix(net),
    ]
}

#[test]
fn tcash_prefixes_never_collide_with_zcash() {
    for tcash in TCASH_NETWORKS {
        for zcash in ZCASH_NETWORKS {
            for hrp in hrps(tcash) {
                assert!(!hrps(zcash).contains(&hrp), "{hrp} used by {zcash:?}");
            }
            for prefix in b58_prefixes(tcash) {
                assert!(
                    !b58_prefixes(zcash).contains(&prefix),
                    "{prefix:?} used by {zcash:?}"
                );
            }
        }
    }
}

#[test]
fn tcash_hrps_are_distinct_per_network() {
    let all: Vec<&str> = TCASH_NETWORKS.iter().flat_map(|net| hrps(*net)).collect();
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn unified_hrps_fit_f4jumble_padding() {
    for net in ALL_NETWORKS {
        for hrp in &hrps(net)[2..] {
            assert!(hrp.len() <= MAX_UNIFIED_HRP_BYTES, "{hrp}");
        }
    }
}

fn encoded(net: NetworkType, kind: AddressKind) -> String {
    ZcashAddress { net, kind }.encode()
}

/// Base58Check prefixes were chosen so every address of a kind starts with the same two
/// characters, distinct from Zcash's `t1`, `t3`, `tm`, `t2`, `zc` and `zt`.
#[test]
fn tcash_base58_leading_characters() {
    for byte in [0x00, RECEIVER_BYTE, 0xff] {
        for (net, p2pkh, p2sh, sprout) in [
            (NetworkType::TcashMain, "T1", "T3", "TZ"),
            (NetworkType::TcashTest, "Tm", "T2", "Tt"),
            (NetworkType::TcashRegtest, "Tm", "T2", "Tt"),
        ] {
            assert!(encoded(net, AddressKind::P2pkh([byte; 20])).starts_with(p2pkh));
            assert!(encoded(net, AddressKind::P2sh([byte; 20])).starts_with(p2sh));
            assert!(encoded(net, AddressKind::Sprout([byte; 64])).starts_with(sprout));
        }
    }
}

fn tcash_addresses(net: NetworkType) -> Vec<(AddressKind, &'static str)> {
    let orchard = Receiver::Orchard([RECEIVER_BYTE; 43]);
    let p2pkh = Receiver::P2pkh([RECEIVER_BYTE; 20]);
    vec![
        (
            AddressKind::P2pkh([RECEIVER_BYTE; 20]),
            if net == NetworkType::TcashMain {
                "T1"
            } else {
                "Tm"
            },
        ),
        (
            AddressKind::P2sh([RECEIVER_BYTE; 20]),
            if net == NetworkType::TcashMain {
                "T3"
            } else {
                "T2"
            },
        ),
        (
            AddressKind::Tex([RECEIVER_BYTE; 20]),
            constants::hrp_tex_address(net),
        ),
        (
            AddressKind::Sapling([RECEIVER_BYTE; 43]),
            constants::hrp_sapling_payment_address(net),
        ),
        (
            AddressKind::Unified(unified::Address {
                revision: unified::Revision::R0,
                items: vec![unified::Uitem::Data(orchard.clone())],
            }),
            constants::hrp_unified_address(net),
        ),
        (
            AddressKind::Unified(unified::Address {
                revision: unified::Revision::R2,
                items: vec![unified::Uitem::Data(orchard.clone())],
            }),
            constants::hrp_unified_address_r2(net),
        ),
        (
            AddressKind::Unified(unified::Address {
                revision: unified::Revision::R2,
                // ZIP 316 orders receivers by typecode: P2PKH (0) before Orchard (3).
                items: vec![unified::Uitem::Data(p2pkh), unified::Uitem::Data(orchard)],
            }),
            constants::hrp_unified_address_r2_ti(net),
        ),
    ]
}

/// Base58Check kinds decode as TCASH testnet on TCASH regtest, as Zcash regtest does.
fn decoded_network(net: NetworkType, kind: &AddressKind) -> NetworkType {
    match (net, kind) {
        (NetworkType::TcashRegtest, AddressKind::P2pkh(_) | AddressKind::P2sh(_)) => {
            NetworkType::TcashTest
        }
        _ => net,
    }
}

#[test]
fn tcash_addresses_round_trip() {
    for net in TCASH_NETWORKS {
        for (kind, prefix) in tcash_addresses(net) {
            let encoded = encoded(net, kind.clone());
            assert!(
                encoded.starts_with(prefix),
                "{encoded} should start with {prefix}"
            );
            let parsed = ZcashAddress::try_from_encoded(&encoded).unwrap();
            assert_eq!(parsed.net, decoded_network(net, &kind), "{encoded}");
            assert_eq!(parsed.kind, kind, "{encoded}");
            assert_eq!(parsed.to_string(), encoded);
        }
    }
}

/// Accepts every address kind, so only the network check can reject a conversion.
struct AnyAddress;

impl TryFromAddress for AnyAddress {
    type Error = ();

    fn try_from_sprout(_: NetworkType, _: [u8; 64]) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_sapling(_: NetworkType, _: [u8; 43]) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_unified(_: NetworkType, _: unified::Address) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_transparent_p2pkh(
        _: NetworkType,
        _: [u8; 20],
    ) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_transparent_p2sh(_: NetworkType, _: [u8; 20]) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_tex(_: NetworkType, _: [u8; 20]) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_pq_transparent(
        _: NetworkType,
        _: [u8; tcash_pq::DATA_LEN],
    ) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
}

/// An address for one chain is never accepted on the other chain's networks.
#[test]
fn addresses_never_convert_across_chains() {
    for from in ALL_NETWORKS {
        for (kind, _) in tcash_addresses(NetworkType::TcashMain) {
            let address = ZcashAddress::try_from_encoded(&encoded(from, kind)).unwrap();
            for to in ALL_NETWORKS {
                let result = address.clone().convert_if_network::<AnyAddress>(to);
                if is_tcash(from) != is_tcash(to) {
                    assert!(
                        matches!(result, Err(ConversionError::IncorrectNetwork { .. })),
                        "{from:?} address accepted on {to:?}"
                    );
                }
            }
        }
    }
}

/// Unified containers are bound to their HRP, so a TCASH UA can't be re-labelled.
#[test]
fn unified_address_is_bound_to_its_hrp() {
    let ua = unified::Address {
        revision: unified::Revision::R0,
        items: vec![unified::Uitem::Data(Receiver::Orchard([RECEIVER_BYTE; 43]))],
    };
    let tcash = ua.encode(&NetworkType::TcashMain);
    let (net, _, _) = unified::Address::decode(&tcash).unwrap();
    assert_eq!(net, NetworkType::TcashMain);
    let relabelled = tcash.replacen(
        constants::tcash_mainnet::HRP_UNIFIED_ADDRESS,
        constants::mainnet::HRP_UNIFIED_ADDRESS,
        1,
    );
    assert!(unified::Address::decode(&relabelled).is_err());
}

/// Well-formed PQ3 data: SLH-DSA-SHA2-128s and a placeholder key hash.
fn pq_data() -> [u8; tcash_pq::DATA_LEN] {
    let mut data = [RECEIVER_BYTE; tcash_pq::DATA_LEN];
    data[0] = tcash_pq::ALG_SLH_DSA_SHA2_128S;
    data
}

/// The Bech32m encoding of arbitrary bytes under `hrp`.
fn bech32m(hrp: &str, data: &[u8]) -> String {
    bech32::encode::<bech32::Bech32m>(bech32::Hrp::parse_unchecked(hrp), data).unwrap()
}

/// TCASH PQ3 addresses (PLAN-PQ3-SPEC §8): Bech32m with `tcpq`, `tcpqtest` or `tcpqregtest`
/// over `alg ‖ key_hash`, 64, 68 and 71 characters long, round-trip on their own network only.
#[test]
fn pq_transparent_addresses_round_trip() {
    /// Encoded lengths: HRP, separator, 53 data characters, 6 checksum characters.
    const EXPECTED: [(NetworkType, &str, usize); 3] = [
        (NetworkType::TcashMain, "tcpq1", 64),
        (NetworkType::TcashTest, "tcpqtest1", 68),
        (NetworkType::TcashRegtest, "tcpqregtest1", 71),
    ];
    for (net, prefix, len) in EXPECTED {
        let address = ZcashAddress::from_pq_transparent(net, pq_data()).unwrap();
        let encoded = address.encode();
        assert!(encoded.starts_with(prefix), "{encoded}");
        assert_eq!(encoded.len(), len, "{encoded}");
        let decoded = ZcashAddress::try_from_encoded(&encoded).unwrap();
        assert_eq!(decoded, address);
        assert_eq!(decoded.kind, AddressKind::PqTransparent(pq_data()));
        assert!(decoded.can_receive_as(zcash_protocol::PoolType::TRANSPARENT));
        assert!(decoded.is_transparent_only());
        assert!(!decoded.can_receive_memo());
        assert!(decoded.matches_receiver(&Receiver::Unknown {
            typecode: tcash_pq::RECEIVER_TYPECODE,
            data: pq_data().to_vec(),
        }));

        for to in ALL_NETWORKS {
            let result = decoded.clone().convert_if_network::<AnyAddress>(to);
            if to == net {
                assert!(result.is_ok(), "{net:?}");
            } else {
                assert!(
                    matches!(result, Err(ConversionError::IncorrectNetwork { .. })),
                    "{net:?} PQ3 address accepted on {to:?}"
                );
            }
        }
    }
}

/// Zcash networks have no PQ3 addresses, and malformed PQ3 data is refused both ways.
#[test]
fn pq_transparent_addresses_are_tcash_only_and_well_formed() {
    for net in ZCASH_NETWORKS {
        assert_eq!(constants::hrp_pq_transparent_address(net), None);
        assert_eq!(ZcashAddress::from_pq_transparent(net, pq_data()), None);
    }
    for alg in [0x00, 0x02, 0xff] {
        let mut data = pq_data();
        data[0] = alg;
        assert_eq!(
            ZcashAddress::from_pq_transparent(NetworkType::TcashMain, data),
            None
        );
        assert_eq!(
            ZcashAddress::try_from_encoded(&bech32m("tcpq", &data)),
            Err(crate::ParseError::InvalidEncoding),
            "alg {alg:#04x}"
        );
    }
    // Wrong lengths.
    for len in [0, tcash_pq::DATA_LEN - 1, tcash_pq::DATA_LEN + 1] {
        let mut data = vec![RECEIVER_BYTE; len];
        if let Some(first) = data.first_mut() {
            *first = tcash_pq::ALG_SLH_DSA_SHA2_128S;
        }
        assert_eq!(
            ZcashAddress::try_from_encoded(&bech32m("tcpqtest", &data)),
            Err(crate::ParseError::InvalidEncoding),
            "length {len}"
        );
    }
    // Bech32 (not Bech32m) under the PQ3 HRP is not a Zcash address.
    let bech32 =
        bech32::encode::<bech32::Bech32>(bech32::Hrp::parse_unchecked("tcpq"), &pq_data()).unwrap();
    assert_eq!(
        ZcashAddress::try_from_encoded(&bech32),
        Err(crate::ParseError::NotZcash)
    );
    // A converter that does not handle PQ3 addresses reports them as unsupported.
    struct NoPq;
    impl TryFromAddress for NoPq {
        type Error = ();
    }
    let address = ZcashAddress::from_pq_transparent(NetworkType::TcashMain, pq_data()).unwrap();
    assert!(matches!(
        address.convert::<NoPq>(),
        Err(ConversionError::Unsupported(_))
    ));
}

/// The Bech32m string for `hrp` over 5-bit `groups`, which need not be a canonical byte
/// encoding.
fn bech32m_groups(hrp: &str, groups: &[bech32::Fe32]) -> String {
    bech32::primitives::encode::Encoder::<_, bech32::Bech32m>::new(
        groups.iter().copied(),
        &bech32::Hrp::parse_unchecked(hrp),
    )
    .chars()
    .collect()
}

/// TCASH audit CR-03: a PQ3 address is accepted only in its canonical form, the exact Bech32m
/// encoding of its data (PLAN-PQ3-SPEC §8), so each receiver has one string. Refused as
/// malformed (`InvalidEncoding`): non-zero padding bits, a surplus 5-bit group (both still
/// checksum-valid and decoding to the same bytes), and the uppercase form. Mixed case is not
/// Bech32m at all.
#[test]
fn pq_transparent_addresses_are_canonical() {
    for (hrp, net) in [
        ("tcpq", NetworkType::TcashMain),
        ("tcpqtest", NetworkType::TcashTest),
        ("tcpqregtest", NetworkType::TcashRegtest),
    ] {
        let canonical = bech32m(hrp, &pq_data());
        assert_eq!(
            ZcashAddress::try_from_encoded(&canonical),
            Ok(ZcashAddress::from_pq_transparent(net, pq_data()).unwrap())
        );
        let groups =
            bech32::primitives::decode::CheckedHrpstring::new::<bech32::Bech32m>(&canonical)
                .unwrap()
                .fe32_iter::<core::iter::Empty<u8>>()
                .collect::<Vec<_>>();
        // 33 bytes are 264 bits: 53 groups, the last with 1 padding bit.
        assert_eq!(groups.len(), 53);
        let mut padded = groups.clone();
        let last = padded.len() - 1;
        padded[last] = bech32::Fe32::try_from(padded[last].to_u8() | 1).unwrap();
        let mut surplus = groups.clone();
        surplus.push(bech32::Fe32::Q);
        let mut surplus_nonzero = groups.clone();
        surplus_nonzero.push(bech32::Fe32::P);
        for other in [
            bech32m_groups(hrp, &padded),
            bech32m_groups(hrp, &surplus),
            bech32m_groups(hrp, &surplus_nonzero),
            canonical.to_uppercase(),
        ] {
            assert_ne!(other, canonical);
            // Checksum-valid and the same bytes to a lenient decoder: the gap being closed.
            let lenient =
                bech32::primitives::decode::CheckedHrpstring::new::<bech32::Bech32m>(&other)
                    .unwrap();
            assert_eq!(lenient.byte_iter().collect::<Vec<_>>(), pq_data());
            assert_eq!(
                ZcashAddress::try_from_encoded(&other),
                Err(crate::ParseError::InvalidEncoding),
                "{other}"
            );
        }
        // Mixed case is not Bech32m (BIP 173/350).
        let mut mixed = canonical.clone();
        mixed.replace_range(0..1, "T");
        assert!(ZcashAddress::try_from_encoded(&mixed).is_err(), "{mixed}");
    }
    // Fixed vector (Mainnet, alg 0x01, key hash 0x42 * 32): canonical, then its two
    // non-canonical twins (the padding bit set; a surplus group `p`).
    assert_eq!(
        ZcashAddress::try_from_encoded(
            "tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyy8d4t0l"
        )
        .map(|a| a.kind),
        Ok(AddressKind::PqTransparent(pq_data()))
    );
    for other in [
        "tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpy96mp7jd",
        "tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyyplt2gz0",
    ] {
        assert_eq!(
            ZcashAddress::try_from_encoded(other),
            Err(crate::ParseError::InvalidEncoding),
            "{other}"
        );
    }
}

fn pq_receiver(data: [u8; tcash_pq::DATA_LEN]) -> unified::Uitem<Receiver> {
    unified::Uitem::Data(Receiver::Unknown {
        typecode: tcash_pq::RECEIVER_TYPECODE,
        data: data.to_vec(),
    })
}

fn orchard_receiver() -> unified::Uitem<Receiver> {
    unified::Uitem::Data(Receiver::Orchard([RECEIVER_BYTE; 43]))
}

/// A TCASH unified address carries a PQ3 receiver under typecode `0x5450`; it round-trips,
/// and counts as transparent (R2 `tctu` HRP; a PQ3-only R0 address is refused).
#[test]
fn tcash_unified_addresses_carry_pq_receivers() {
    for net in TCASH_NETWORKS {
        let ua = unified::Address::try_from_items(
            unified::Revision::R0,
            vec![orchard_receiver(), pq_receiver(pq_data())],
        )
        .unwrap();
        let encoded = ua.encode(&net);
        let (decoded_net, _, decoded) = unified::Address::decode(&encoded).unwrap();
        assert_eq!(decoded_net, net);
        assert_eq!(decoded, ua);
        assert_eq!(decoded.tcash_pq_transparent_receiver(), Some(pq_data()));
        let address = ZcashAddress::try_from_encoded(&encoded).unwrap();
        assert!(address.matches_receiver(&Receiver::Unknown {
            typecode: tcash_pq::RECEIVER_TYPECODE,
            data: pq_data().to_vec(),
        }));

        // Revision 2: the PQ3 receiver selects the transparent-including HRP.
        let r2 = unified::Address::try_from_items(
            unified::Revision::R2,
            vec![orchard_receiver(), pq_receiver(pq_data())],
        )
        .unwrap();
        let encoded = r2.encode(&net);
        assert!(
            encoded.starts_with(constants::hrp_unified_address_r2_ti(net)),
            "{encoded}"
        );
        assert_eq!(unified::Address::decode(&encoded).unwrap().2, r2);

        // A PQ3 receiver alone is a transparent-only R0 address.
        let pq_only = unified::Address {
            revision: unified::Revision::R0,
            items: vec![pq_receiver(pq_data())],
        };
        assert_eq!(
            unified::Address::decode(&pq_only.encode(&net)),
            Err(unified::ParseError::OnlyTransparent)
        );

        // A malformed PQ3 receiver is refused.
        let mut bad = pq_data();
        bad[0] = 0x02;
        let bad_ua = unified::Address {
            revision: unified::Revision::R0,
            items: vec![orchard_receiver(), pq_receiver(bad)],
        };
        assert!(matches!(
            unified::Address::decode(&bad_ua.encode(&net)),
            Err(unified::ParseError::InvalidEncoding(_))
        ));
    }
}

/// On Zcash networks typecode `0x5450` is an ordinary unknown receiver, exactly as upstream:
/// the same containers that TCASH refuses still decode.
#[test]
fn zcash_unified_addresses_treat_typecode_0x5450_as_unknown() {
    let mut bad = pq_data();
    bad[0] = 0x02;
    for net in ZCASH_NETWORKS {
        for items in [
            vec![orchard_receiver(), pq_receiver(pq_data())],
            vec![orchard_receiver(), pq_receiver(bad)],
            vec![pq_receiver(pq_data())],
        ] {
            let ua = unified::Address {
                revision: unified::Revision::R0,
                items,
            };
            let (decoded_net, _, decoded) = unified::Address::decode(&ua.encode(&net)).unwrap();
            assert_eq!(decoded_net, net);
            assert_eq!(decoded, ua);
        }
    }
}
