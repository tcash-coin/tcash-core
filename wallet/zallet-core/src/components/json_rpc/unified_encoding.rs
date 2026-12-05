//! ZIP 316 encodings of unified addresses and viewing keys for JSON-RPC responses.
//!
//! JSON-RPC responses give each unified address or viewing key in its ZIP 316 Revision 0
//! form (`u1…`, `uview1…`, `uivk1…`), as `zcashd` did, so that software that understands
//! only Revision 0 can parse them. A value that Revision 0 cannot represent (no shielded
//! component, metadata such as an expiry, or a P2SH viewing key item) is given in its
//! Revision 2 form (`zu…`/`tu…`, `uvf…`, `uvi…`) instead.

#[cfg(zallet_build = "wallet")]
use jsonrpsee::core::RpcResult;
use zcash_keys::address::UnifiedAddress;
use zcash_protocol::consensus::Parameters;

#[cfg(zallet_build = "wallet")]
use {
    super::server::LegacyCode,
    zcash_keys::{
        encoding::UnifiedEncodingError,
        keys::{UnifiedFullViewingKey, UnifiedIncomingViewingKey},
    },
};

/// Encodes a unified address with every one of its receivers.
///
/// A transparent receiver is retained, as in `zcashd`'s Revision 0 addresses.
pub(super) fn encode_unified_address(ua: &UnifiedAddress, params: &impl Parameters) -> String {
    ua.encode(params)
}

/// Encodes a unified full viewing key for export.
///
/// On the TCASH networks the encoding has no Sapling item (PLAN P23,
/// `UnifiedFullViewingKey::to_exported`); the wallet's stored key is unchanged. On the Zcash
/// networks the key is encoded as it is.
///
/// Returns an RPC error if the key has no encoding at either revision.
#[cfg(zallet_build = "wallet")]
pub(super) fn encode_ufvk(
    ufvk: &UnifiedFullViewingKey,
    params: &impl Parameters,
) -> RpcResult<String> {
    ufvk.encode_exported(params).map_err(encoding_error)
}

/// Encodes a unified incoming viewing key for export.
///
/// On the TCASH networks the encoding has no Sapling item (PLAN P23,
/// `UnifiedIncomingViewingKey::to_exported`); on the Zcash networks the key is encoded as it is.
///
/// Returns an RPC error if the key has no encoding at either revision.
#[cfg(zallet_build = "wallet")]
pub(super) fn encode_uivk(
    uivk: &UnifiedIncomingViewingKey,
    params: &impl Parameters,
) -> RpcResult<String> {
    uivk.encode_exported(params).map_err(encoding_error)
}

#[cfg(zallet_build = "wallet")]
fn encoding_error(e: UnifiedEncodingError) -> jsonrpsee::types::ErrorObjectOwned {
    LegacyCode::Misc.with_message(format!("Cannot encode the viewing key: {e}"))
}

#[cfg(test)]
mod tests {
    use zcash_address::constants as address_constants;
    use zcash_address::unified::{self, Container, Encoding, Revision};
    use zcash_keys::{
        address::UnifiedAddress,
        keys::{UnifiedAddressRequest, UnifiedFullViewingKey, UnifiedSpendingKey},
    };
    use zcash_protocol::consensus::{BlockHeight, MAIN_NETWORK, NetworkType, TEST_NETWORK};

    use super::encode_unified_address;
    #[cfg(zallet_build = "wallet")]
    use super::{encode_ufvk, encode_uivk};

    /// Height used as an address expiry in tests.
    const EXPIRY_HEIGHT: u32 = 3_000_000;

    fn test_ufvk() -> UnifiedFullViewingKey {
        UnifiedSpendingKey::from_seed(&MAIN_NETWORK, &[7; 32], zip32::AccountId::ZERO)
            .expect("test seed derives a spending key")
            .to_unified_full_viewing_key()
    }

    fn test_address() -> UnifiedAddress {
        test_ufvk()
            .default_address(UnifiedAddressRequest::ALLOW_ALL)
            .expect("the test key has a default address")
            .0
    }

    fn hrp_prefix(hrp: &str) -> String {
        format!("{hrp}1")
    }

    #[test]
    fn unified_address_is_revision_0_with_every_receiver() {
        let ua = test_address();
        assert!(ua.transparent().is_some() && ua.orchard().is_some());

        let encoded = encode_unified_address(&ua, &MAIN_NETWORK);
        assert!(encoded.starts_with(&hrp_prefix(address_constants::mainnet::HRP_UNIFIED_ADDRESS)));

        let (network, revision, decoded) =
            unified::Address::decode(&encoded).expect("the encoding decodes");
        assert_eq!(network, NetworkType::Main);
        assert_eq!(revision, Revision::R0);
        assert_eq!(decoded.items().len(), ua.receiver_types().len());

        let testnet = encode_unified_address(&ua, &TEST_NETWORK);
        assert!(testnet.starts_with(&hrp_prefix(address_constants::testnet::HRP_UNIFIED_ADDRESS)));
    }

    #[test]
    fn address_with_expiry_keeps_revision_2() {
        let ua = test_address();
        let ua = UnifiedAddress::from_receivers(
            ua.orchard().copied(),
            ua.sapling().copied(),
            ua.transparent().copied(),
            Some(BlockHeight::from_u32(EXPIRY_HEIGHT)),
            None,
        )
        .expect("the test address has receivers");

        let encoded = encode_unified_address(&ua, &MAIN_NETWORK);
        let (_, revision, _) = unified::Address::decode(&encoded).expect("the encoding decodes");
        assert_eq!(revision, Revision::R2);
    }

    #[cfg(zallet_build = "wallet")]
    #[test]
    fn ufvk_is_revision_0_and_round_trips() {
        let ufvk = test_ufvk();
        let encoded = encode_ufvk(&ufvk, &MAIN_NETWORK).expect("the test UFVK has an encoding");
        assert!(encoded.starts_with(&hrp_prefix(address_constants::mainnet::HRP_UNIFIED_FVK)));

        let decoded = UnifiedFullViewingKey::decode(&MAIN_NETWORK, &encoded)
            .expect("the Revision 0 encoding decodes");
        assert_eq!(
            decoded
                .encode(&MAIN_NETWORK)
                .expect("the decoded UFVK has an encoding"),
            encoded,
        );

        let testnet = encode_ufvk(&ufvk, &TEST_NETWORK).expect("the test UFVK has an encoding");
        assert!(testnet.starts_with(&hrp_prefix(address_constants::testnet::HRP_UNIFIED_FVK)));
    }

    #[cfg(zallet_build = "wallet")]
    #[test]
    fn uivk_is_revision_0_and_round_trips() {
        let uivk = test_ufvk().to_unified_incoming_viewing_key();
        let encoded = encode_uivk(&uivk, &MAIN_NETWORK).expect("the test UIVK has an encoding");
        assert!(encoded.starts_with(&hrp_prefix(address_constants::mainnet::HRP_UNIFIED_IVK)));

        let (_, revision, _) = unified::Uivk::decode(&encoded).expect("the encoding decodes");
        assert_eq!(revision, Revision::R0);

        let testnet = encode_uivk(&uivk, &TEST_NETWORK).expect("the test UIVK has an encoding");
        assert!(testnet.starts_with(&hrp_prefix(address_constants::testnet::HRP_UNIFIED_IVK)));
    }

    /// PLAN P23: on TCASH the exported UFVK and UIVK have no Sapling item, and an exported
    /// UFVK re-imports to a key that derives the same Ironwood and transparent receivers;
    /// on Zcash the exported keys keep every item.
    #[cfg(zallet_build = "wallet")]
    #[test]
    fn exported_viewing_keys_omit_sapling_on_tcash_only() {
        use zcash_keys::keys::{ReceiverRequirement, UnifiedIncomingViewingKey};
        use zcash_protocol::consensus::{Network, Parameters, TcashNetwork};
        use zip32::DiversifierIndex;

        fn ironwood_and_p2pkh() -> UnifiedAddressRequest {
            UnifiedAddressRequest::custom(
                ReceiverRequirement::Require,
                ReceiverRequirement::Omit,
                ReceiverRequirement::Require,
            )
            .expect("valid request")
        }

        fn ufvk_for(params: &impl Parameters) -> UnifiedFullViewingKey {
            UnifiedSpendingKey::from_seed(params, &[7; 32], zip32::AccountId::ZERO)
                .expect("test seed derives a spending key")
                .to_unified_full_viewing_key()
        }

        for params in [
            TcashNetwork::Main,
            TcashNetwork::Test,
            TcashNetwork::Regtest,
        ] {
            let ufvk = ufvk_for(&params);
            assert!(ufvk.sapling().is_some(), "the wallet's key keeps Sapling");

            let encoded = encode_ufvk(&ufvk, &params).expect("the UFVK has an encoding");
            let (network, _, container) =
                unified::Ufvk::decode(&encoded).expect("the encoding decodes");
            assert_eq!(network, params.network_type());
            assert!(
                container
                    .items()
                    .iter()
                    .all(|item| !matches!(item, unified::Fvk::Sapling(_))),
                "{params:?}: exported UFVK has a Sapling item"
            );

            let imported =
                UnifiedFullViewingKey::decode(&params, &encoded).expect("the export re-imports");
            assert!(imported.sapling().is_none());
            for j in [0u32, 1, 5] {
                let j = DiversifierIndex::from(j);
                let original = ufvk.address(j, ironwood_and_p2pkh()).expect("derives");
                let reimported = imported.address(j, ironwood_and_p2pkh()).expect("derives");
                assert_eq!(reimported, original);
                assert_eq!(
                    encode_unified_address(&reimported, &params),
                    encode_unified_address(&original, &params),
                );
            }
            assert_eq!(
                imported
                    .default_address(UnifiedAddressRequest::ALLOW_ALL)
                    .expect("derives")
                    .0,
                ufvk.default_address(ironwood_and_p2pkh())
                    .expect("derives")
                    .0,
            );

            let encoded = encode_uivk(&ufvk.to_unified_incoming_viewing_key(), &params)
                .expect("the UIVK has an encoding");
            let (_, _, container) = unified::Uivk::decode(&encoded).expect("the encoding decodes");
            assert!(
                container
                    .items()
                    .iter()
                    .all(|item| !matches!(item, unified::Ivk::Sapling(_))),
                "{params:?}: exported UIVK has a Sapling item"
            );
            let imported = UnifiedIncomingViewingKey::decode(&params, &encoded)
                .expect("the export re-imports");
            assert!(imported.sapling().is_none() && imported.orchard().is_some());
        }

        for params in [Network::MainNetwork, Network::TestNetwork] {
            let ufvk = ufvk_for(&params);
            let encoded = encode_ufvk(&ufvk, &params).expect("the UFVK has an encoding");
            assert_eq!(encoded, ufvk.encode(&params).expect("encodes"));
            assert!(
                UnifiedFullViewingKey::decode(&params, &encoded)
                    .expect("decodes")
                    .sapling()
                    .is_some()
            );
            let uivk = ufvk.to_unified_incoming_viewing_key();
            let encoded = encode_uivk(&uivk, &params).expect("the UIVK has an encoding");
            assert_eq!(encoded, uivk.encode(&params).expect("encodes"));
        }
    }
}
