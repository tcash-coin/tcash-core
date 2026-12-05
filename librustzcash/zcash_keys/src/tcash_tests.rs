//! Tests that TCASH keys are separated from Zcash keys derived from the same seed.

use ff::{FromUniformBytes, PrimeField};
use pasta_curves::{pallas, vesta};
use zcash_protocol::consensus::{
    MAIN_NETWORK, NetworkType, TCASH_MAIN_NETWORK, TCASH_TEST_NETWORK,
};
use zip32::AccountId;

use crate::{
    encoding::UnifiedDecodingError,
    keys::{UnifiedFullViewingKey, UnifiedSpendingKey},
};

/// A fixed ZIP 32 seed; ZIP 32 requires at least 32 bytes.
const SEED: [u8; 32] = [0x5e; 32];

fn usk<P: zcash_protocol::consensus::Parameters>(params: &P) -> UnifiedSpendingKey {
    UnifiedSpendingKey::from_seed(params, &SEED, AccountId::ZERO).unwrap()
}

/// The same seed yields unrelated keys on TCASH (coin type 1034) and Zcash (coin type 133),
/// so a user who reuses a seed does not get linkable receivers across the two chains.
#[test]
fn same_seed_gives_different_keys() {
    let zcash = usk(&MAIN_NETWORK);
    let tcash = usk(&TCASH_MAIN_NETWORK);
    assert_ne!(zcash.orchard().to_bytes(), tcash.orchard().to_bytes());
    assert_ne!(
        zcash
            .to_unified_full_viewing_key()
            .orchard()
            .unwrap()
            .to_bytes(),
        tcash
            .to_unified_full_viewing_key()
            .orchard()
            .unwrap()
            .to_bytes(),
    );
    #[cfg(feature = "transparent-inputs")]
    assert_ne!(
        zcash
            .to_unified_full_viewing_key()
            .p2pkh()
            .unwrap()
            .serialize(),
        tcash
            .to_unified_full_viewing_key()
            .p2pkh()
            .unwrap()
            .serialize(),
    );
}

/// A TCASH UFVK encodes with the TCASH HRP and is refused by Zcash parameters, and vice versa.
#[test]
fn ufvks_do_not_decode_across_chains() {
    let tcash = usk(&TCASH_MAIN_NETWORK)
        .to_unified_full_viewing_key()
        .encode(&TCASH_MAIN_NETWORK)
        .unwrap();
    let zcash = usk(&MAIN_NETWORK)
        .to_unified_full_viewing_key()
        .encode(&MAIN_NETWORK)
        .unwrap();
    assert!(
        tcash.starts_with(zcash_address::constants::tcash_mainnet::HRP_UNIFIED_FVK),
        "{tcash}"
    );
    UnifiedFullViewingKey::decode(&TCASH_MAIN_NETWORK, &tcash).unwrap();
    assert!(matches!(
        UnifiedFullViewingKey::decode(&MAIN_NETWORK, &tcash),
        Err(UnifiedDecodingError::NetworkMismatch {
            expected: NetworkType::Main,
            actual: NetworkType::TcashMain,
        })
    ));
    assert!(matches!(
        UnifiedFullViewingKey::decode(&TCASH_MAIN_NETWORK, &zcash),
        Err(UnifiedDecodingError::NetworkMismatch {
            expected: NetworkType::TcashMain,
            actual: NetworkType::Main,
        })
    ));
}

/// TCASH PQ2: Ironwood keys derive from the seed alone, as [ZIP 2005] requires for quantum
/// recoverability with `use_qsk = false`: the account's spending key `sk` comes from the seed
/// by ZIP 32, and `nk` and `rivk` are exactly `ToBase(PRF^expand_sk([7]))` and
/// `ToScalar(PRF^expand_sk([8]))`, recomputed here independently of `orchard`. No extra
/// secret (a `qsk`) enters, so a post-quantum recovery proof can be made from the seed.
/// The pinned full viewing keys catch any change to the derivation.
///
/// [ZIP 2005]: https://zips.z.cash/zip-2005
#[test]
fn ironwood_keys_derive_from_the_seed_alone() {
    /// The ZIP 32 `PRF^expand` personalization.
    const PRF_EXPAND_PERSONALIZATION: &[u8; 16] = b"Zcash_ExpandSeed";
    /// `PRF^expand` domain separators for Orchard `nk` and `rivk` (protocol spec 4.2.3).
    const NK_DOMAIN: u8 = 0x07;
    const RIVK_DOMAIN: u8 = 0x08;

    fn prf_expand(sk: &[u8; 32], domain: u8) -> [u8; 64] {
        *blake2b_simd::Params::new()
            .hash_length(64)
            .personal(PRF_EXPAND_PERSONALIZATION)
            .to_state()
            .update(sk)
            .update(&[domain])
            .finalize()
            .as_array()
    }

    /// TCASH Mainnet (coin type 1034) and Testnet (coin type 1) full viewing keys
    /// (`ak ‖ nk ‖ rivk`) for `SEED`, account 0.
    const MAINNET_FVK: &str = "b1594f6b78c0bef0976154b1abe5879b04bea84533615b1aeb19505f7906560da867150489ff4bc775c4a48a4db1e343b0856ee50cf29a5ebe75631f0286670beda5aa257df79b15f4e693e74f49175de049a4feda06d9ef15ebd94f612a623d";
    const TESTNET_FVK: &str = "25d9c13a15b358982a55e8936e98809c9a11f02c217b99588a86e780c296702c0053b59a1249e42ee2920837b726d4cfb83869f551174e7f15627432a86ecf2ab2bf1ded8ed086047fdf8ab99c3937d70409f660fd9ec4b0c8043f6c4ab87706";

    for (usk, pinned) in [
        (usk(&TCASH_MAIN_NETWORK), MAINNET_FVK),
        (usk(&TCASH_TEST_NETWORK), TESTNET_FVK),
    ] {
        let sk = usk.orchard().to_bytes();
        let fvk = usk
            .to_unified_full_viewing_key()
            .orchard()
            .unwrap()
            .to_bytes();

        // `pallas::Base` is `Fp` (ToBase), `pallas::Scalar` is `Fq` (ToScalar).
        let nk = pallas::Base::from_uniform_bytes(&prf_expand(sk, NK_DOMAIN));
        let rivk = vesta::Base::from_uniform_bytes(&prf_expand(sk, RIVK_DOMAIN));
        assert_eq!(fvk[32..64], nk.to_repr());
        assert_eq!(fvk[64..96], rivk.to_repr());

        assert_eq!(hex::encode(fvk), pinned);
    }
}

/// PLAN P26 (2): a bare `tcpq…` address decodes to [`crate::address::Address::PqTransparent`]
/// on its own TCASH network and re-encodes identically; it is not a legacy transparent address
/// and has no unified receiver. A `tcpq` address of another TCASH network, and any `tcpq`
/// address on a Zcash network, does not decode.
#[test]
fn bare_pq3_addresses_decode_on_their_tcash_network_only() {
    use transparent::pq::{Alg, KeyHash};
    use zcash_address::{ToAddress, ZcashAddress};
    use zcash_protocol::{
        PoolType, ShieldedPool,
        consensus::{TCASH_REGTEST_NETWORK, TEST_NETWORK},
    };

    use crate::address::Address;

    let key_hash = KeyHash::from_bytes([0x42; 32]);
    let mut data = [0; zcash_address::tcash_pq::DATA_LEN];
    data[0] = Alg::SlhDsaSha2_128s.to_byte();
    data[1..].copy_from_slice(key_hash.as_bytes());
    let expected = Address::PqTransparent {
        alg: Alg::SlhDsaSha2_128s,
        key_hash,
    };

    let encode = |net| {
        ZcashAddress::from_pq_transparent(net, data)
            .expect("a TCASH network")
            .encode()
    };
    let mainnet = encode(NetworkType::TcashMain);
    let testnet = encode(NetworkType::TcashTest);
    let regtest = encode(NetworkType::TcashRegtest);
    assert!(mainnet.starts_with("tcpq1"));
    assert!(testnet.starts_with("tcpqtest1"));
    assert!(regtest.starts_with("tcpqregtest1"));

    for (decoded, own) in [
        (Address::decode(&TCASH_MAIN_NETWORK, &mainnet), &mainnet),
        (Address::decode(&TCASH_TEST_NETWORK, &testnet), &testnet),
        (Address::decode(&TCASH_REGTEST_NETWORK, &regtest), &regtest),
    ] {
        let decoded = decoded.expect("decodes on its own network");
        assert_eq!(decoded, expected, "{own}");
        assert_eq!(decoded.to_transparent_address(), None);
        assert!(decoded.as_understood_unified_receivers().is_empty());
        for pool in [
            PoolType::Transparent,
            PoolType::Shielded(ShieldedPool::Sapling),
            PoolType::Shielded(ShieldedPool::Orchard),
            PoolType::Shielded(ShieldedPool::Ironwood),
        ] {
            assert!(!decoded.can_receive_as(pool));
        }
    }

    // Round trip, and wrong TCASH networks.
    assert_eq!(expected.encode(&TCASH_MAIN_NETWORK), mainnet);
    assert_eq!(expected.encode(&TCASH_TEST_NETWORK), testnet);
    assert_eq!(expected.encode(&TCASH_REGTEST_NETWORK), regtest);
    for (address, wrong) in [
        (
            &mainnet,
            [NetworkType::TcashTest, NetworkType::TcashRegtest],
        ),
        (
            &testnet,
            [NetworkType::TcashMain, NetworkType::TcashRegtest],
        ),
        (&regtest, [NetworkType::TcashMain, NetworkType::TcashTest]),
    ] {
        for net in wrong {
            let decoded = match net {
                NetworkType::TcashMain => Address::decode(&TCASH_MAIN_NETWORK, address),
                NetworkType::TcashTest => Address::decode(&TCASH_TEST_NETWORK, address),
                NetworkType::TcashRegtest => Address::decode(&TCASH_REGTEST_NETWORK, address),
                NetworkType::Main | NetworkType::Test | NetworkType::Regtest => unreachable!(),
            };
            assert_eq!(decoded, None, "{address} on {net:?}");
        }
        // Zcash networks never decode a PQ3 address.
        assert_eq!(Address::decode(&MAIN_NETWORK, address), None);
        assert_eq!(Address::decode(&TEST_NETWORK, address), None);
    }
}

/// PLAN P23: on the TCASH networks an exported UFVK or UIVK has no Sapling item, but still
/// views the account's Orchard (Ironwood) and transparent funds; the key the wallet keeps is
/// unchanged. On the Zcash networks the exported key is the key itself.
#[cfg(feature = "sapling")]
#[test]
fn exported_viewing_keys_omit_sapling_on_tcash_only() {
    use zcash_address::unified::{self, Container, Encoding};
    use zcash_protocol::consensus::{Parameters, TCASH_REGTEST_NETWORK, TEST_NETWORK};

    use crate::keys::{ReceiverRequirement, UnifiedAddressRequest, UnifiedIncomingViewingKey};

    fn ironwood_and_transparent() -> UnifiedAddressRequest {
        UnifiedAddressRequest::custom(
            ReceiverRequirement::Require,
            ReceiverRequirement::Omit,
            ReceiverRequirement::Allow,
        )
        .unwrap()
    }

    fn check_tcash<P: Parameters>(params: &P) {
        let ufvk = usk(params).to_unified_full_viewing_key();
        assert!(ufvk.has_sapling(), "internal derivation keeps Sapling");

        // UFVK: no Sapling item in the encoding; the wallet's own key is untouched.
        let exported = ufvk.encode_exported(params).unwrap();
        let (_, _, container) = unified::Ufvk::decode(&exported).unwrap();
        assert!(
            container
                .items()
                .iter()
                .all(|item| !matches!(item, unified::Fvk::Sapling(_)))
        );
        assert!(ufvk.has_sapling());
        assert_ne!(exported, ufvk.encode(params).unwrap());

        // Re-import: the exported key decodes and derives the same Ironwood and transparent
        // receivers as the wallet's key.
        let imported = UnifiedFullViewingKey::decode(params, &exported).unwrap();
        assert!(!imported.has_sapling());
        assert!(imported.has_orchard());
        assert_eq!(
            imported.orchard().unwrap().to_bytes(),
            ufvk.orchard().unwrap().to_bytes()
        );
        for index in [0u32, 1, 7] {
            let index = zip32::DiversifierIndex::from(index);
            let original = ufvk.address(index, ironwood_and_transparent()).unwrap();
            let reimported = imported.address(index, ironwood_and_transparent()).unwrap();
            assert_eq!(reimported, original);
            assert!(reimported.orchard().is_some() && reimported.sapling().is_none());
            #[cfg(feature = "transparent-inputs")]
            assert!(reimported.transparent().is_some());
        }
        let (default_original, _) = ufvk.default_address(ironwood_and_transparent()).unwrap();
        let (default_imported, _) = imported
            .default_address(UnifiedAddressRequest::AllAvailableKeys)
            .unwrap();
        assert_eq!(default_imported, default_original);

        // UIVK: the same.
        let uivk = ufvk.to_unified_incoming_viewing_key();
        let exported = uivk.encode_exported(params).unwrap();
        let (_, _, container) = unified::Uivk::decode(&exported).unwrap();
        assert!(
            container
                .items()
                .iter()
                .all(|item| !matches!(item, unified::Ivk::Sapling(_)))
        );
        let imported = UnifiedIncomingViewingKey::decode(params, &exported).unwrap();
        assert!(!imported.has_sapling() && imported.has_orchard());
        assert!(uivk.has_sapling());
        let index = zip32::DiversifierIndex::from(3u32);
        assert_eq!(
            imported.address(index, ironwood_and_transparent()).unwrap(),
            uivk.address(index, ironwood_and_transparent()).unwrap(),
        );
        assert_eq!(
            imported
                .default_address(UnifiedAddressRequest::AllAvailableKeys)
                .unwrap()
                .0,
            uivk.default_address(ironwood_and_transparent()).unwrap().0,
        );
    }

    fn check_zcash<P: Parameters>(params: &P) {
        let ufvk = usk(params).to_unified_full_viewing_key();
        let exported = ufvk.encode_exported(params).unwrap();
        assert_eq!(exported, ufvk.encode(params).unwrap());
        assert!(
            UnifiedFullViewingKey::decode(params, &exported)
                .unwrap()
                .has_sapling()
        );
        let uivk = ufvk.to_unified_incoming_viewing_key();
        let exported = uivk.encode_exported(params).unwrap();
        assert_eq!(exported, uivk.encode(params).unwrap());
        assert!(
            UnifiedIncomingViewingKey::decode(params, &exported)
                .unwrap()
                .has_sapling()
        );
    }

    check_tcash(&TCASH_MAIN_NETWORK);
    check_tcash(&TCASH_TEST_NETWORK);
    check_tcash(&TCASH_REGTEST_NETWORK);
    check_zcash(&MAIN_NETWORK);
    check_zcash(&TEST_NETWORK);
}
