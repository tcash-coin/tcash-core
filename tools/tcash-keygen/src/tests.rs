use std::os::unix::fs::PermissionsExt;

use zcash_address::{
    ConversionError, TryFromAddress, ZcashAddress,
    unified::{self, Container, Encoding},
};
use zcash_keys::{address::Address, keys::UnifiedSpendingKey};
use zcash_protocol::consensus::{MAIN_NETWORK, NetworkType, TEST_NETWORK};
use zip32::AccountId;

use super::*;

/// The BIP 39 "all zero entropy" 24-word phrase. Public test data: never use it for funds.
const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon art";

const NETWORKS: [Network; 3] = [Network::Mainnet, Network::Testnet, Network::Regtest];

const ALL_NETWORK_TYPES: [NetworkType; 6] = [
    NetworkType::Main,
    NetworkType::Test,
    NetworkType::Regtest,
    NetworkType::TcashMain,
    NetworkType::TcashTest,
    NetworkType::TcashRegtest,
];

fn seed() -> Zeroizing<[u8; 64]> {
    seed_from_mnemonic(&parse_mnemonic(MNEMONIC).unwrap())
}

fn derived(network: Network) -> Derived {
    derive(seed().as_ref(), network, 0, 0).unwrap()
}

/// Expected PQ3 (`tcpq`) addresses for `MNEMONIC`, account 0, index 0. Pinned from this tool;
/// `pq_addresses_match_librustzcash_and_the_pinned_seed_vectors` ties the derivation to PQ-L2's
/// vectors.
fn pq_vector(network: Network) -> &'static str {
    match network {
        Network::Mainnet => "tcpq1qx3cvjheamqkdr4nhu55sv5u49nka86n5yc2udaa6a8mxp747nhkq69tnv3",
        Network::Testnet => "tcpqtest1qyq2djnn5h3p37f3zsetlvw6e0fhejr48l8c03p4rh45hccph4jjuwmyat8",
        Network::Regtest => {
            "tcpqregtest1qyq2djnn5h3p37f3zsetlvw6e0fhejr48l8c03p4rh45hccph4jjup0hrg6"
        }
    }
}

/// Expected default unified addresses (Orchard + PQ3 receivers) for `MNEMONIC`, account 0,
/// index 0. Pinned from this tool; `unified_address_carries_orchard_and_pq3_receivers` checks
/// their receivers.
fn pq_ua_vector(network: Network) -> &'static str {
    match network {
        Network::Mainnet => {
            "tcu14vl25v3rxalmx5f670fwhfcczaafsjxvsf3yy343ve4vlh3cxaa8ahu9zghnzdqg7qvx76dh6dartl927pxvqhq5ca5ey9rzt6hmwndxsmevz8h7h26p9datz9g29l0ljf0yvadzn8curxpfehgl5tn3qxppuqldez9"
        }
        Network::Testnet => {
            "tcutest1my8xzw9ajc7t4qezt70qrg06yyet6taz46zupna5lvras9h9rald3m67m5gahzrzramt0vhrmmk693d63jxz8nqef46rxff53vzlkg4l4xhk2jgmenf4dynxtauvvme9xgmwec6mvujew5qkgu8v3zaqe73qvhl8as0"
        }
        Network::Regtest => {
            "tcuregtest1mx2ajs0x0v85834pvkp29r7g528z2as545peh3qx4dxkltqarerekygqqwfp0a5l7npm64kjx07449cw4e3w9d2wmh2u55pu25dnvkhanh6yvxjvgl2d0lyueu03a7x7h5ymrldydhqzgm4z97a92rn06x4j5ex7g0h"
        }
    }
}

/// Expected (legacy unified address, transparent address, UFVK) for `MNEMONIC`, account 0,
/// index 0.
/// Pinned from this tool; the transparent parts are cross-checked independently below.
fn vector(network: Network) -> (&'static str, &'static str, &'static str) {
    match network {
        Network::Mainnet => (
            "tcu1vzev48frqgdgza0xxu9jm8hz007pzv0k6dwskzxaufdatqug3fhvrmfxwp0naj4xuvdf0nherq05p8m3e3xzfcey62qzncqytcukzcsvemxm70epqme6ju3sux9ry423uqw8u62zayw",
            "T1F7R25BrAKVQGHdqpn19a182XdGfgKdhgT",
            "tcuview1chc5sn24n0kgnct9e3nk5y7c53xj4yh57q9xwaqlhy07hkymjhl3kx6ckc6rp78fj7gyw796nupvkqn4qddtgkvtzfdhzaez8ynwry430xt3nnr2qkv5a4fkw0s6rhxj0tvlkr2v7n50ktauxegl4h3kdpvmz0qem2jq3lnmjc7frny43g0p9lkflecszq9j404uqxzetmu20w8wq2nd82u0yv2hms4rt74xuv5rljpu5xd4pjtzvt005xeyv7ftqrl9jkve6yhf7s6zy43cpdawr0n903scmvupf79z",
        ),
        Network::Testnet => (
            "tcutest195kth6hwqqek49nqr9kqwg9efcdmu38x0a3c07qwhlyn8y439jfmkc0mgzqzd2dp8ew20j3htrmwenmpdzksatruc0t9k7zwt3auhmgxals5serjm3tzsu2m950kpnfmhdxhjk5l6vh",
            "TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W",
            "tcuviewtest15mphxgmx2ndkgafth8w6x4yn7j09yyhj5cxa8w9gk6sjvxm6p45939u556xrhntmu69uh2ezaufwl9cpvhv0apadretvxcangdwa687pnn67wpfldf6fdm3f54u80w0qjkl268hruc3x6mcyyqt4yfr66map247nhesm26jdsg0qctyw8tyguqs89tc8482ew7jaavvrdnje24akjn5tsn5h9ykyhcdpt0ndzw4aez46v4jnp06l4lnzc08pm87lm0mscvsalxddu5hmhf58addnfrzqrgkm85f9uckd",
        ),
        Network::Regtest => (
            "tcuregtest1zns5zj7wurlja7603dgkc3ak5gpfndpmea0ashx4c34en6n7xpv9z9qxsxtfzrxva6xju6nd54mgqntnkrk5fykpma67tm6yqyd9l75rrp863yu7d5adrm8klnwukm5u8h9v7kh9dpm",
            "TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W",
            "tcuviewregtest1kfga2lfsjhqq5ljtmfmue4nf6rpd5h345qm8432uesft8jeu8644tw6f7jqcajvmmhxhvplhmtdre766ngd6j0cyspperspgj8sdsk3k0n7f4rrjwmk3r48p8z2s6pskjrvkdl06nc09prwce8ac3wjp0puhjaq26vs3a743w62dc6pryz3ppk5gfv5ntl64lyp9aehrg3dj88xa0c6kp0ght6s9hdj7mx0q6c95yx4tjpk793qlvx0vf2lt4ew22cy3w38yxq8xeqat7plucvmrlmx76r8v2gthgn69",
        ),
    }
}

#[test]
fn test_vectors() {
    for network in NETWORKS {
        let d = derived(network);
        let (ua, taddr, ufvk) = vector(network);
        assert_eq!(d.legacy_unified_address, ua, "{network}");
        assert_eq!(d.unified_address, pq_ua_vector(network), "{network}");
        assert_eq!(d.transparent_address, taddr, "{network}");
        assert_eq!(d.ufvk, ufvk, "{network}");
        assert_eq!(d.pq_address, pq_vector(network), "{network}");
        assert_eq!(d.account, 0);
        assert_eq!(d.address_index, 0);
    }
}

#[test]
fn prefixes_and_coin_types() {
    let cases = [
        (Network::Mainnet, "tcu1", "T1", "tcuview1", 1034),
        (Network::Testnet, "tcutest1", "Tm", "tcuviewtest1", 1),
        (Network::Regtest, "tcuregtest1", "Tm", "tcuviewregtest1", 1),
    ];
    for (network, ua, taddr, ufvk, coin_type) in cases {
        let d = derived(network);
        assert!(d.unified_address.starts_with(ua), "{}", d.unified_address);
        assert!(d.legacy_unified_address.starts_with(ua));
        assert!(
            d.transparent_address.starts_with(taddr),
            "{}",
            d.transparent_address
        );
        assert!(d.ufvk.starts_with(ufvk), "{}", d.ufvk);
        assert_eq!(d.coin_type, coin_type);
        assert_eq!(
            d.transparent_path,
            format!("m/44'/{coin_type}'/0'/0/0"),
            "{network}"
        );
    }
}

/// Derives m/44'/coin'/account'/0/index with the `bip32` crate directly and encodes the P2PKH
/// address with TCASH's Base58 prefix (PLAN §1.3), independently of librustzcash.
fn independent_p2pkh(network: Network, account: u32, index: u32) -> String {
    use bip32::{DerivationPath, ExtendedPrivateKey, PublicKey as _};
    use ripemd::Ripemd160;
    use sha2::{Digest, Sha256};

    let coin_type = match network {
        Network::Mainnet => 1034,
        Network::Testnet | Network::Regtest => 1,
    };
    let prefix: [u8; 2] = match network {
        Network::Mainnet => [0x0e, 0xa4],
        Network::Testnet | Network::Regtest => [0x0f, 0x12],
    };
    let path: DerivationPath = format!("m/44'/{coin_type}'/{account}'/0/{index}")
        .parse()
        .unwrap();
    let xprv =
        ExtendedPrivateKey::<secp256k1::SecretKey>::derive_from_path(&*seed(), &path).unwrap();
    let pubkey = xprv.public_key().public_key().to_bytes();
    let hash = Ripemd160::digest(Sha256::digest(pubkey));
    let mut payload = prefix.to_vec();
    payload.extend_from_slice(&hash);
    bs58::encode(payload).with_check().into_string()
}

#[test]
fn transparent_address_matches_independent_bip44_derivation() {
    for network in NETWORKS {
        for (account, index) in [(0, 0), (0, 7), (3, 2)] {
            let d = derive(seed().as_ref(), network, account, index).unwrap();
            assert_eq!(
                d.transparent_address,
                independent_p2pkh(network, account, index),
                "{network} account {account} index {index}"
            );
        }
    }
}

/// The legacy UA's transparent receiver is the legacy transparent address, at every index.
#[test]
fn ua_transparent_receiver_is_the_transparent_address() {
    for network in NETWORKS {
        for index in [0, 1, 1000] {
            let d = derive(seed().as_ref(), network, 0, index).unwrap();
            let ua = decode_unified_address(network, &d.legacy_unified_address).unwrap();
            assert_eq!(
                encode_transparent_address_p(&network.params(), ua.transparent().unwrap()),
                d.transparent_address
            );
        }
    }
}

#[test]
fn no_sapling_receiver_or_viewing_key() {
    for network in NETWORKS {
        let d = derived(network);

        let (net, revision, ua) = unified::Address::decode(&d.legacy_unified_address).unwrap();
        assert_eq!(net, network.network_type());
        assert_eq!(revision, unified::Revision::R0);
        let items = ua.items();
        assert_eq!(items.len(), 2, "{items:?}");
        assert!(
            items
                .iter()
                .any(|r| matches!(r, unified::Receiver::Orchard(_)))
        );
        assert!(
            items
                .iter()
                .any(|r| matches!(r, unified::Receiver::P2pkh(_)))
        );
        assert!(
            !items
                .iter()
                .any(|r| matches!(r, unified::Receiver::Sapling(_)))
        );

        let (net, _, ufvk) = unified::Ufvk::decode(&d.ufvk).unwrap();
        assert_eq!(net, network.network_type());
        let items = ufvk.items();
        assert_eq!(items.len(), 2, "{items:?}");
        assert!(items.iter().any(|f| matches!(f, unified::Fvk::Orchard(_))));
        assert!(items.iter().any(|f| matches!(f, unified::Fvk::P2pkh(_))));
        assert!(!items.iter().any(|f| matches!(f, unified::Fvk::Sapling(_))));
    }
}

/// Accepts every address kind, to observe which networks `convert_if_network` allows.
struct AnyAddress;

impl TryFromAddress for AnyAddress {
    type Error = ();
    fn try_from_unified(_: NetworkType, _: unified::Address) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
    fn try_from_transparent_p2pkh(
        _: NetworkType,
        _: [u8; 20],
    ) -> Result<Self, ConversionError<()>> {
        Ok(AnyAddress)
    }
}

fn accepted_on(addr: &str) -> Vec<NetworkType> {
    ALL_NETWORK_TYPES
        .into_iter()
        .filter(|net| {
            ZcashAddress::try_from_encoded(addr)
                .unwrap()
                .convert_if_network::<AnyAddress>(*net)
                .is_ok()
        })
        .collect()
}

#[test]
fn addresses_decode_only_on_their_tcash_network() {
    for network in NETWORKS {
        let d = derived(network);
        for ua in [&d.unified_address, &d.legacy_unified_address] {
            assert_eq!(
                accepted_on(ua),
                vec![network.network_type()],
                "{network} UA"
            );
            assert!(Address::decode(&MAIN_NETWORK, ua).is_none());
            assert!(Address::decode(&TEST_NETWORK, ua).is_none());
            assert!(Address::decode(&network.params(), ua).is_some());
        }
        // Transparent encodings are shared by Testnet and Regtest (as in Zcash).
        let expected_t = match network {
            Network::Mainnet => vec![NetworkType::TcashMain],
            Network::Testnet | Network::Regtest => {
                vec![NetworkType::TcashTest, NetworkType::TcashRegtest]
            }
        };
        assert_eq!(
            accepted_on(&d.transparent_address),
            expected_t,
            "{network} P2PKH"
        );

        // zcash_keys refuses them with Zcash parameters.
        assert!(Address::decode(&MAIN_NETWORK, &d.unified_address).is_none());
        assert!(Address::decode(&TEST_NETWORK, &d.unified_address).is_none());
        assert!(Address::decode(&MAIN_NETWORK, &d.transparent_address).is_none());
        assert!(Address::decode(&TEST_NETWORK, &d.transparent_address).is_none());
        assert!(Address::decode(&network.params(), &d.unified_address).is_some());
        assert!(Address::decode(&network.params(), &d.transparent_address).is_some());
    }
}

/// Mirrors Zebra's miner-address check (`MinerParams::new` in
/// `zebra-rpc/src/methods/types/get_block_template.rs`, Z8/Z13): the address is parsed with
/// `zcash_keys::address::Address::try_from_zcash_address` for the node's network, and on TCASH
/// must be transparent, a bare PQ3 (`tcpq`) address (TCASH only, PQ-F2), or a unified address
/// with an Orchard or transparent receiver.
fn zebra_accepts_miner_address<P: Parameters>(params: &P, addr: &str) -> bool {
    let Ok(zaddr) = addr.parse::<ZcashAddress>() else {
        return false;
    };
    match Address::try_from_zcash_address(params, zaddr) {
        Ok(Address::Unified(ua)) => {
            ua.orchard().is_some()
                || ua.transparent().is_some()
                || ua
                    .unknown()
                    .iter()
                    .any(|(typecode, _)| *typecode == tcash_pq::RECEIVER_TYPECODE)
        }
        Ok(Address::Transparent(_)) => true,
        Ok(Address::PqTransparent { .. }) => match params.network_type() {
            NetworkType::TcashMain | NetworkType::TcashTest | NetworkType::TcashRegtest => true,
            NetworkType::Main | NetworkType::Test | NetworkType::Regtest => false,
        },
        _ => false,
    }
}

#[test]
fn printed_addresses_pass_zebras_miner_address_rule() {
    for network in NETWORKS {
        let d = derived(network);
        for addr in [
            &d.pq_address,
            &d.unified_address,
            &d.legacy_unified_address,
            &d.transparent_address,
        ] {
            assert!(
                zebra_accepts_miner_address(&network.params(), addr),
                "{network}: {addr}"
            );
            assert!(!zebra_accepts_miner_address(&MAIN_NETWORK, addr), "{addr}");
            assert!(!zebra_accepts_miner_address(&TEST_NETWORK, addr), "{addr}");
        }
        // A UA or a `tcpq` address is refused on the other TCASH networks.
        for other in NETWORKS.into_iter().filter(|n| *n != network) {
            assert!(!zebra_accepts_miner_address(
                &other.params(),
                &d.unified_address
            ));
            assert!(!zebra_accepts_miner_address(&other.params(), &d.pq_address));
            assert!(!zebra_accepts_miner_address(
                &other.params(),
                &d.legacy_unified_address
            ));
        }
    }
}

/// TCASH Testnet uses coin type 1 like Zcash Testnet, so the keys coincide (PLAN §1.3 note) while
/// the encodings differ; TCASH Mainnet's coin type 1034 gives keys unrelated to Zcash Mainnet's.
#[test]
fn coin_type_separation() {
    let seed = seed();
    let orchard_receiver = |d: &Derived| {
        decode_unified_address(d.network, &d.unified_address)
            .unwrap()
            .orchard()
            .unwrap()
            .to_raw_address_bytes()
    };
    fn zcash_orchard_at<P: Parameters>(params: &P, seed: &[u8]) -> [u8; 43] {
        UnifiedSpendingKey::from_seed(params, seed, AccountId::ZERO)
            .unwrap()
            .to_unified_full_viewing_key()
            .address(DiversifierIndex::new(), orchard_and_transparent())
            .unwrap()
            .orchard()
            .unwrap()
            .to_raw_address_bytes()
    }
    let main = derived(Network::Mainnet);
    let test = derived(Network::Testnet);
    assert_ne!(
        orchard_receiver(&main),
        zcash_orchard_at(&MAIN_NETWORK, seed.as_ref())
    );
    assert_eq!(
        orchard_receiver(&test),
        zcash_orchard_at(&TEST_NETWORK, seed.as_ref())
    );
    assert_ne!(orchard_receiver(&main), orchard_receiver(&test));
}

#[test]
fn indices_and_accounts_give_distinct_addresses() {
    let seed = seed();
    let a = derive(seed.as_ref(), Network::Testnet, 0, 0).unwrap();
    let b = derive(seed.as_ref(), Network::Testnet, 0, 1).unwrap();
    let c = derive(seed.as_ref(), Network::Testnet, 1, 0).unwrap();
    assert_ne!(a.unified_address, b.unified_address);
    assert_ne!(a.unified_address, c.unified_address);
    assert_ne!(a.legacy_unified_address, b.legacy_unified_address);
    assert_ne!(a.transparent_address, b.transparent_address);
    assert_eq!(a.ufvk, b.ufvk);
    assert_ne!(a.ufvk, c.ufvk);
    assert_ne!(a.transparent_address, c.transparent_address);
    assert_ne!(a.pq_address, b.pq_address);
    assert_ne!(a.pq_address, c.pq_address);
    assert_ne!(b.pq_address, c.pq_address);
}

#[test]
fn out_of_range_account_and_index_are_refused() {
    let seed = seed();
    assert!(matches!(
        derive(seed.as_ref(), Network::Testnet, 1 << 31, 0),
        Err(Error::InvalidAccount(_))
    ));
    assert!(matches!(
        derive(seed.as_ref(), Network::Testnet, 0, 1 << 31),
        Err(Error::InvalidIndex(_))
    ));
    assert!(
        derive(
            seed.as_ref(),
            Network::Testnet,
            (1 << 31) - 1,
            (1 << 31) - 1
        )
        .is_ok()
    );
}

#[test]
fn generated_mnemonic_round_trips() {
    let m = generate_mnemonic().unwrap();
    assert_eq!(m.phrase().split(' ').count(), 24);
    let restored = parse_mnemonic(m.phrase()).unwrap();
    assert_eq!(*seed_from_mnemonic(&m), *seed_from_mnemonic(&restored));
    for network in NETWORKS {
        assert_eq!(
            derive(seed_from_mnemonic(&m).as_ref(), network, 0, 0).unwrap(),
            derive(seed_from_mnemonic(&restored).as_ref(), network, 0, 0).unwrap()
        );
    }
    // Two draws from the OS RNG differ.
    assert_ne!(m.phrase(), generate_mnemonic().unwrap().phrase());
}

#[test]
fn mnemonic_input_is_normalized_and_checked() {
    let messy = format!("  \n{}\n\n", MNEMONIC.to_uppercase().replace(' ', "\t  "));
    assert_eq!(
        *seed_from_mnemonic(&parse_mnemonic(&messy).unwrap()),
        *seed()
    );
    // Bad checksum (last word changed), unknown word, empty input.
    assert!(parse_mnemonic(&MNEMONIC.replace("art", "able")).is_err());
    assert!(parse_mnemonic(&MNEMONIC.replace("art", "tcash")).is_err());
    assert!(parse_mnemonic(" \n").is_err());
}

/// A mistyped word is usually one letter off a secret word, so the error never echoes it
/// (audit FA-16). Count and checksum errors keep their specific text.
#[test]
fn invalid_mnemonic_errors_never_echo_a_word() {
    let unknown = "abandonx";
    let err = parse_mnemonic(&MNEMONIC.replacen("abandon", unknown, 1))
        .unwrap_err()
        .to_string();
    assert!(!err.contains(unknown), "{err}");
    assert!(!err.contains("abandon"), "{err}");
    assert!(err.contains("not in the English BIP 39 word list"), "{err}");

    // Unicode input lowercases into the preallocated buffer.
    let err = parse_mnemonic("İSTANBUL ΣΊΣΥΦΟΣ").unwrap_err().to_string();
    assert!(!err.to_lowercase().contains("istanbul"), "{err}");
    assert!(!err.contains("σ"), "{err}");

    let err = parse_mnemonic(&MNEMONIC.replace("art", "able"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("checksum"), "{err}");
    assert!(!err.contains("able"), "{err}");

    let err = parse_mnemonic("abandon abandon abandon")
        .unwrap_err()
        .to_string();
    assert!(err.contains('3'), "{err}");
    assert!(!err.contains("abandon"), "{err}");
}

/// TCASH Regtest uses librustzcash's own TCASH Regtest parameters (CHANGES L7).
#[test]
fn regtest_params_match_librustzcash_tcash_regtest() {
    use zcash_protocol::consensus::TCASH_REGTEST_NETWORK;
    let params = Network::Regtest.params();
    assert_eq!(params.network_type(), TCASH_REGTEST_NETWORK.network_type());
    for nu in zcash_protocol::consensus::UPGRADES_IN_ORDER.iter().copied() {
        assert_eq!(
            params.activation_height(nu),
            TCASH_REGTEST_NETWORK.activation_height(nu),
            "{nu:?}"
        );
    }
}

#[test]
fn seed_file_is_0600_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seed.txt");
    write_seed_file(&path, MNEMONIC).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{MNEMONIC}\n"));

    let err = write_seed_file(&path, "other words").unwrap_err();
    assert!(err.to_string().contains("refusing to overwrite"), "{err}");
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{MNEMONIC}\n"));

    // A symlink at the path is not followed.
    let target = dir.path().join("target.txt");
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(write_seed_file(&link, MNEMONIC).is_err());
    assert!(!target.exists());
}

/// The PQ-L2 seed `00 01 … 1f` (librustzcash `pq::key_derivation_tests`).
fn pq_l2_seed() -> [u8; 32] {
    core::array::from_fn(|i| i as u8)
}

/// PQ-L2's pinned vectors (`zcash_transparent` `pq::key_derivation_tests::VECTORS`): network,
/// account, index, public key, key hash, for the seed `00 01 … 1f`.
const PQ_L2_VECTORS: [(Network, u32, u32, &str, &str); 4] = [
    (
        Network::Mainnet,
        0,
        0,
        "3ee5f224821f57a8c7eb71715fa94551399ee8a00b29ed4860d20c4e140cfa98",
        "48ec0634192c907599b8a73d62258db0b77a6886859aa05b0e894025e23861c5",
    ),
    (
        Network::Mainnet,
        0,
        1,
        "b914bc8aa61ee1d505a94a39b76d02478013aca79e255e9e9c1eb1e1dd343371",
        "669604d338ae392ec052e5cdf33ba048d849db41e7b3c36b9ed25c8fa000cb4c",
    ),
    (
        Network::Mainnet,
        1,
        0,
        "a65b38da25aaff244100856f9cb7b124f14d8a7c75249b11ccab45ef61d6e8aa",
        "2b499770447a3f711fc9e54aaab275704f4d93ea3f4c885ca09ba03160ee50d3",
    ),
    (
        Network::Testnet,
        0,
        0,
        "c77ac70ac6868b463cfa8d748290a06387f0caaffd32565e9ac901e455fe2087",
        "84e075b47791133c904480b7a438d7cda1b3469f159d02bc9c6235f59a1dd31c",
    ),
];

/// PQ-L2's pinned vectors reproduce exactly: the key hashes, the addresses pinned in Zebra's
/// `tcash_pq3_key_vectors_encode_to_pinned_addresses`, and (through `--print-pq-secret-key`'s
/// re-derivation) the public keys.
#[test]
fn pq_l2_pinned_vectors_reproduce() {
    let seed = pq_l2_seed();
    for (network, account, index, pk, key_hash) in PQ_L2_VECTORS {
        let d = derive(&seed, network, account, index).unwrap();
        assert_eq!(d.pq_key_hash, key_hash, "{network} {account}/{index}");
        let secret = pq_secret_key_hex(&seed, network, account, index).unwrap();
        // FIPS 205 secret key: SK.seed ‖ SK.prf ‖ PK.seed ‖ PK.root; the public key is the
        // last 32 bytes.
        assert_eq!(secret.len(), 128);
        assert_eq!(&secret[64..], pk, "{network} {account}/{index}");
    }
    // Zebra's pinned addresses (account 0, index 0; Regtest shares Testnet's coin type).
    let pinned = [
        (
            Network::Mainnet,
            "tcpq1q9ywcp35rykfqavehznn6c393kctw7ngs6ze4gzmp6y5qf0z8psu2yz7vm7",
        ),
        (
            Network::Testnet,
            "tcpqtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3c5xd7lt",
        ),
        (
            Network::Regtest,
            "tcpqregtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3cmj7quk",
        ),
    ];
    for (network, address) in pinned {
        assert_eq!(derive(&seed, network, 0, 0).unwrap().pq_address, address);
    }
}

/// The address is librustzcash's `SigningKey::from_seed(seed, coin_type, account, index)` key
/// hash, so any wallet using that derivation (e.g. a miner's `tcpq` address) gets the same
/// address from the same seed, account and index.
#[test]
fn pq_addresses_match_librustzcash_derivation() {
    let seed = seed();
    for network in NETWORKS {
        for (account, index) in [(0, 0), (0, 5), (2, 1)] {
            let d = derive(seed.as_ref(), network, account, index).unwrap();
            let key =
                transparent::pq::SigningKey::from_seed(seed.as_ref(), d.coin_type, account, index)
                    .unwrap();
            assert_eq!(d.pq_key_hash, to_hex(key.key_hash().as_bytes()));
            match Address::decode(&network.params(), &d.pq_address) {
                Some(Address::PqTransparent { alg, key_hash }) => {
                    assert_eq!(alg, key.alg());
                    assert_eq!(key_hash, key.key_hash());
                }
                other => panic!("{network}: {other:?}"),
            }
            assert_eq!(
                d.pq_path,
                format!(
                    "ZIP 32 registered \"TCASH PQ3 SLH-DSA\": 21584'/{}'/{account}'/{index}'",
                    d.coin_type
                )
            );
            let secret = pq_secret_key_hex(seed.as_ref(), network, account, index).unwrap();
            assert_eq!(&secret[64..], to_hex(&key.public_key()));
        }
    }
}

/// Network separation: each network has its own `tcpq` HRP, and decodes only there. Mainnet
/// (coin type 1034) and Testnet (coin type 1) derive different PQ3 keys, so one seed never mines
/// both networks to the same key (audit FB-03); Testnet and Regtest share coin type 1, so their
/// key hashes are equal and only the HRP differs.
#[test]
fn pq_addresses_are_network_separated() {
    let cases = [
        (Network::Mainnet, "tcpq1", 64),
        (Network::Testnet, "tcpqtest1", 68),
        (Network::Regtest, "tcpqregtest1", 71),
    ];
    for (network, hrp, len) in cases {
        let d = derived(network);
        assert!(d.pq_address.starts_with(hrp), "{}", d.pq_address);
        assert_eq!(d.pq_address.len(), len);
        for other in NETWORKS {
            assert_eq!(
                Address::decode(&other.params(), &d.pq_address).is_some(),
                other == network,
                "{network} tcpq decoded on {other}"
            );
        }
        assert!(Address::decode(&MAIN_NETWORK, &d.pq_address).is_none());
        assert!(Address::decode(&TEST_NETWORK, &d.pq_address).is_none());
    }
    let main = derived(Network::Mainnet);
    let test = derived(Network::Testnet);
    let reg = derived(Network::Regtest);
    assert_ne!(main.pq_key_hash, test.pq_key_hash);
    assert_eq!(test.pq_key_hash, reg.pq_key_hash);
    assert_ne!(test.pq_address, reg.pq_address);
    assert_ne!(
        pq_secret_key_hex(seed().as_ref(), Network::Mainnet, 0, 0).unwrap(),
        pq_secret_key_hex(seed().as_ref(), Network::Testnet, 0, 0).unwrap()
    );
}

#[test]
fn pq_secret_key_refuses_out_of_range_input() {
    let seed = seed();
    assert!(matches!(
        pq_secret_key_hex(seed.as_ref(), Network::Testnet, 1 << 31, 0),
        Err(Error::InvalidAccount(_))
    ));
    assert!(matches!(
        pq_secret_key_hex(seed.as_ref(), Network::Testnet, 0, 1 << 31),
        Err(Error::InvalidIndex(_))
    ));
    assert!(pq_secret_key_hex(&[0; 31], Network::Testnet, 0, 0).is_err());
}

/// PLAN P39: the default unified address has an Orchard (Ironwood) receiver and the PQ3
/// receiver (typecode 0x5450, `alg ‖ key_hash` of `pq_address`), and no P2PKH or Sapling
/// receiver. Its Orchard receiver is the legacy UA's. It round-trips through `zcash_address`
/// and `zcash_keys`, and `tcash_pq_transparent_receiver` reads the PQ3 receiver (as zebrad's
/// coinbase builder does, PQ-Z4).
#[test]
fn unified_address_carries_orchard_and_pq3_receivers() {
    for network in NETWORKS {
        for (account, index) in [(0, 0), (1, 7)] {
            let d = derive(seed().as_ref(), network, account, index).unwrap();
            let pq_data = match Address::decode(&network.params(), &d.pq_address) {
                Some(Address::PqTransparent { alg, key_hash }) => {
                    let mut data = vec![alg.to_byte()];
                    data.extend_from_slice(key_hash.as_bytes());
                    data
                }
                other => panic!("{network}: {other:?}"),
            };

            let (net, revision, ua) = unified::Address::decode(&d.unified_address).unwrap();
            assert_eq!(net, network.network_type());
            assert_eq!(revision, unified::Revision::R0);
            assert_eq!(ua.encode(&net), d.unified_address, "round trip");
            let items = ua.items();
            assert_eq!(items.len(), 2, "{items:?}");
            assert!(
                items
                    .iter()
                    .any(|r| matches!(r, unified::Receiver::Orchard(_)))
            );
            assert!(items.iter().any(|r| matches!(
                r,
                unified::Receiver::Unknown { typecode, data }
                    if *typecode == tcash_pq::RECEIVER_TYPECODE && *data == pq_data
            )));
            assert!(!items.iter().any(|r| matches!(
                r,
                unified::Receiver::P2pkh(_)
                    | unified::Receiver::P2sh(_)
                    | unified::Receiver::Sapling(_)
            )));
            assert_eq!(
                ua.tcash_pq_transparent_receiver().map(|r| r.to_vec()),
                Some(pq_data.clone())
            );

            let keys_ua = decode_unified_address(network, &d.unified_address).unwrap();
            assert_eq!(keys_ua.encode(&network.params()), d.unified_address);
            assert!(keys_ua.transparent().is_none());
            assert!(!keys_ua.has_sapling());
            let legacy = decode_unified_address(network, &d.legacy_unified_address).unwrap();
            assert_eq!(
                keys_ua.orchard().unwrap().to_raw_address_bytes(),
                legacy.orchard().unwrap().to_raw_address_bytes()
            );
            assert!(legacy.transparent().is_some());
        }
    }
}
