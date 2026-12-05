//! Which receivers, recipients and keys Zallet uses on each chain (PLAN-PHASE4 ZL4).
//!
//! TCASH has no Sapling pool: every TCASH network rejects a transaction with a Sapling bundle
//! (Zebra change Z5). A Sapling receiver in a TCASH address, a payment to a Sapling recipient,
//! or a Sapling key import would only produce funds or transactions the chain refuses, and a
//! refused transaction keeps its selected notes locked until it expires. So on TCASH Zallet
//! never offers Sapling, and refuses it before any proposal is made.
//!
//! The Orchard receiver is TCASH's shielded receiver: payments to it land in the Ironwood pool.
//!
//! This module is the one place that encodes these rules; the RPC methods ask it, and nothing
//! else in Zallet hard-codes "no Sapling on TCASH".

use jsonrpsee::core::RpcResult;
use zcash_client_backend::keys::{ReceiverRequirement, UnifiedAddressRequest};
use zcash_keys::address::{Address, UnifiedAddress};
use zcash_protocol::consensus::{Chain, Parameters};

use crate::components::json_rpc::server::LegacyCode;

/// A receiver type that a Zallet unified address can contain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiverType {
    /// An Orchard receiver (on TCASH, paid into the Ironwood pool).
    Orchard,
    /// A Sapling receiver.
    Sapling,
    /// A transparent P2PKH receiver.
    P2pkh,
    /// A TCASH post-quantum transparent (PQ3) receiver, typecode `0x5450` (PLAN-PQ3-SPEC §8).
    Pq3,
}

impl ReceiverType {
    /// The name used for this receiver type in RPC parameters and results.
    pub(crate) fn name(self) -> &'static str {
        match self {
            ReceiverType::Orchard => "orchard",
            ReceiverType::Sapling => "sapling",
            ReceiverType::P2pkh => "p2pkh",
            ReceiverType::Pq3 => "pq3",
        }
    }
}

/// The receiver and recipient policy of one chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiverPolicy {
    /// Zcash networks: upstream Zallet's behaviour.
    Zcash,
    /// TCASH networks: no Sapling (see the module documentation).
    Tcash,
}

/// The receiver and recipient policy for `params`'s chain.
pub(crate) fn tcash_receiver_policy<P: Parameters>(params: &P) -> ReceiverPolicy {
    match params.network_type().chain() {
        Chain::Zcash => ReceiverPolicy::Zcash,
        Chain::Tcash => ReceiverPolicy::Tcash,
    }
}

/// The error for a TCASH post-quantum transparent (PQ3, `tcpq…`) address used as a source where
/// PQ3 funds cannot be spent: only `z_sendmany` and `z_shieldcoinbase` spend them.
pub(crate) const PQ3_NOT_SUPPORTED: &str = "TCASH post-quantum transparent (tcpq) funds can be spent only with z_sendmany or z_shieldcoinbase";

/// The error for anything Sapling on TCASH.
const SAPLING_NOT_ON_TCASH: &str =
    "TCASH has no Sapling pool: Sapling addresses, receivers and keys are not supported on TCASH";

impl ReceiverPolicy {
    /// The receivers of a new unified address when the caller names none, in `zcashd`'s
    /// order: the best shielded receivers and the transparent (P2PKH) one.
    pub(crate) fn default_receivers(self) -> &'static [ReceiverType] {
        match self {
            ReceiverPolicy::Zcash => &[
                ReceiverType::Orchard,
                ReceiverType::Sapling,
                ReceiverType::P2pkh,
            ],
            // PLAN P39: the PQ3 receiver in place of P2PKH, as tcash-keygen's default address.
            ReceiverPolicy::Tcash => &[ReceiverType::Orchard, ReceiverType::Pq3],
        }
    }

    /// The address request for [`Self::default_receivers`]. A PQ3 receiver is not part of the
    /// request: it is derived from the seed and added to the address afterwards.
    pub(crate) fn default_request(self) -> UnifiedAddressRequest {
        let requirement = |receiver| {
            if self.default_receivers().contains(&receiver) {
                ReceiverRequirement::Require
            } else {
                ReceiverRequirement::Omit
            }
        };
        UnifiedAddressRequest::unsafe_custom(
            requirement(ReceiverType::Orchard),
            requirement(ReceiverType::Sapling),
            requirement(ReceiverType::P2pkh),
        )
    }

    /// Refuses a receiver type this chain does not offer.
    pub(crate) fn check_receiver(self, receiver: ReceiverType) -> RpcResult<()> {
        match (self, receiver) {
            (ReceiverPolicy::Tcash, ReceiverType::Sapling) => {
                Err(LegacyCode::InvalidParameter.with_static(SAPLING_NOT_ON_TCASH))
            }
            (ReceiverPolicy::Zcash, ReceiverType::Pq3) => Err(LegacyCode::InvalidParameter
                .with_static("PQ3 receivers exist only on TCASH networks")),
            (
                ReceiverPolicy::Zcash,
                ReceiverType::Orchard | ReceiverType::Sapling | ReceiverType::P2pkh,
            )
            | (
                ReceiverPolicy::Tcash,
                ReceiverType::Orchard | ReceiverType::P2pkh | ReceiverType::Pq3,
            ) => Ok(()),
        }
    }

    /// Refuses a payment recipient that this chain cannot pay, before any note is selected.
    ///
    /// On TCASH, a Sapling address is refused, and so is a unified address without an
    /// Orchard receiver: its only shielded receiver would be Sapling, and the transaction
    /// would be rejected. A PQ3 (`tcpq…`) address of this network is accepted (PLAN P36).
    pub(crate) fn check_recipient(self, recipient: &Address) -> RpcResult<()> {
        match (self, recipient) {
            (ReceiverPolicy::Zcash, _) => Ok(()),
            (ReceiverPolicy::Tcash, Address::Sapling(_)) => {
                Err(LegacyCode::InvalidParameter.with_static(SAPLING_NOT_ON_TCASH))
            }
            (ReceiverPolicy::Tcash, Address::Unified(ua)) if ua.orchard().is_none() => {
                Err(LegacyCode::InvalidParameter.with_static(
                    "A unified address paid on TCASH must have an Orchard (Ironwood) receiver",
                ))
            }
            (
                ReceiverPolicy::Tcash,
                Address::Unified(_)
                | Address::Transparent(_)
                | Address::Tex(_)
                | Address::PqTransparent { .. },
            ) => Ok(()),
        }
    }

    /// Refuses a source of funds that this chain cannot have: a Sapling address on TCASH. A PQ3
    /// (`tcpq…`) address is refused here: `z_sendmany` and `z_shieldcoinbase` take PQ3 sources
    /// before this check, and no other method spends PQ3 funds.
    pub(crate) fn check_source(self, source: &Address) -> RpcResult<()> {
        match (self, source) {
            (ReceiverPolicy::Tcash, Address::Sapling(_)) => {
                Err(LegacyCode::InvalidParameter.with_static(SAPLING_NOT_ON_TCASH))
            }
            (ReceiverPolicy::Tcash, Address::PqTransparent { .. }) => {
                Err(LegacyCode::InvalidParameter.with_static(PQ3_NOT_SUPPORTED))
            }
            (ReceiverPolicy::Zcash, _)
            | (
                ReceiverPolicy::Tcash,
                Address::Unified(_) | Address::Transparent(_) | Address::Tex(_),
            ) => Ok(()),
        }
    }

    /// The form in which a stored address is shown to the user on this chain (the listing RPCs
    /// `listaddresses`, `z_listaccounts`, `z_getaccount`), or `None` to hide it.
    ///
    /// On TCASH a Sapling address is hidden, and a unified address with a Sapling receiver (one
    /// stored before Zallet stopped generating them) is shown without it: the remaining
    /// receivers are the same, so payments to the shown address reach the same account. A
    /// unified address left without an Orchard receiver is hidden, and so is a PQ3 (`tcpq…`)
    /// address (the wallet stores none until it supports PQ3 funds). Zcash: shown unchanged.
    pub(crate) fn displayed_address(self, address: &Address) -> Option<Address> {
        match (self, address) {
            (ReceiverPolicy::Zcash, _) => Some(address.clone()),
            (ReceiverPolicy::Tcash, Address::Sapling(_) | Address::PqTransparent { .. }) => None,
            (ReceiverPolicy::Tcash, Address::Unified(ua)) if ua.sapling().is_some() => {
                let orchard = ua.orchard().copied()?;
                UnifiedAddress::from_receivers(
                    Some(orchard),
                    None,
                    ua.transparent().copied(),
                    ua.expiry_height(),
                    ua.expiry_time(),
                )
                .map(|ua| Address::Unified(Box::new(ua)))
            }
            (
                ReceiverPolicy::Tcash,
                Address::Unified(_) | Address::Transparent(_) | Address::Tex(_),
            ) => Some(address.clone()),
        }
    }

    /// Refuses the Sapling-only key imports (`z_importkey`, `z_importviewingkey`) and exports
    /// (`z_exportkey`, and `z_exportviewingkey` of a Sapling address) on TCASH.
    pub(crate) fn check_sapling_key_import(self) -> RpcResult<()> {
        match self {
            ReceiverPolicy::Zcash => Ok(()),
            ReceiverPolicy::Tcash => {
                Err(LegacyCode::InvalidParameter.with_static(SAPLING_NOT_ON_TCASH))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use zcash_address::{
        ToAddress, ZcashAddress,
        constants::{hrp_sapling_payment_address, hrp_unified_address},
        tcash_pq, unified,
    };
    use zcash_keys::{
        address::{Address, UnifiedAddress},
        encoding::encode_payment_address,
        keys::UnifiedSpendingKey,
    };
    use zcash_protocol::consensus::{
        MAIN_NETWORK, NetworkConstants, NetworkType, Parameters, TcashNetwork,
    };
    use zip32::AccountId;

    use super::{ReceiverPolicy, ReceiverType, tcash_receiver_policy};
    use crate::network::Network;

    /// A seed for the tests.
    const SEED: [u8; 32] = [7; 32];

    fn tcash_networks() -> [Network; 3] {
        [
            TcashNetwork::Main,
            TcashNetwork::Test,
            TcashNetwork::Regtest,
        ]
        .map(Network::Tcash)
    }

    /// The account-0 unified spending key of [`SEED`] on `params`.
    fn usk<P: Parameters>(params: &P) -> UnifiedSpendingKey {
        UnifiedSpendingKey::from_seed(params, &SEED, AccountId::ZERO).expect("valid seed")
    }

    /// The default address of [`SEED`] on `params`, with every receiver.
    fn full_address<P: Parameters>(params: &P) -> UnifiedAddress {
        usk(params)
            .to_unified_full_viewing_key()
            .default_address(zcash_client_backend::keys::UnifiedAddressRequest::ALLOW_ALL)
            .expect("has a default address")
            .0
    }

    #[test]
    fn policy_follows_the_chain() {
        for params in tcash_networks() {
            assert_eq!(tcash_receiver_policy(&params), ReceiverPolicy::Tcash);
        }
        for params in [
            Network::Consensus(zcash_protocol::consensus::Network::MainNetwork),
            Network::Consensus(zcash_protocol::consensus::Network::TestNetwork),
            Network::from_type(NetworkType::Regtest, &[]),
        ] {
            assert_eq!(tcash_receiver_policy(&params), ReceiverPolicy::Zcash);
        }
    }

    /// A TCASH unified address's default receivers are Orchard and PQ3 (PLAN P39); the derived
    /// part has only the Orchard receiver (the PQ3 one is added from the seed), under TCASH's
    /// unified-address HRP; Zcash keeps all three.
    #[test]
    fn default_tcash_address_is_orchard_and_pq3() {
        assert_eq!(
            ReceiverPolicy::Zcash.default_receivers(),
            &[
                ReceiverType::Orchard,
                ReceiverType::Sapling,
                ReceiverType::P2pkh
            ]
        );
        assert_eq!(
            ReceiverPolicy::Tcash.default_receivers(),
            &[ReceiverType::Orchard, ReceiverType::Pq3]
        );
        assert!(
            ReceiverPolicy::Tcash
                .check_receiver(ReceiverType::Pq3)
                .is_ok()
        );
        assert!(
            ReceiverPolicy::Zcash
                .check_receiver(ReceiverType::Pq3)
                .is_err()
        );
        for params in tcash_networks() {
            let (ua, _) = usk(&params)
                .to_unified_full_viewing_key()
                .default_address(ReceiverPolicy::Tcash.default_request())
                .expect("has a default address");
            assert!(ua.orchard().is_some() && ua.transparent().is_none());
            assert!(ua.sapling().is_none());

            let encoded = ua.encode(&params);
            let hrp = hrp_unified_address(params.network_type());
            assert!(hrp.starts_with("tcu"), "{hrp}");
            assert!(encoded.starts_with(&format!("{hrp}1")), "{encoded}");
            let Some(Address::Unified(decoded)) = Address::decode(&params, &encoded) else {
                panic!("{encoded} decodes as a unified address");
            };
            assert_eq!(decoded.receiver_types(), [unified::Typecode::ORCHARD]);
        }
    }

    /// The same seed gives different TCASH Mainnet receivers from Zcash Mainnet's (coin type
    /// 1034 against 133).
    #[test]
    fn same_seed_gives_different_receivers_on_tcash_mainnet() {
        let tcash = Network::Tcash(TcashNetwork::Main);
        assert_eq!(tcash.coin_type(), 1034);
        assert_eq!(MAIN_NETWORK.coin_type(), 133);
        let (zcash, tcash) = (full_address(&MAIN_NETWORK), full_address(&tcash));
        assert_ne!(
            zcash.orchard().map(|a| a.to_raw_address_bytes()),
            tcash.orchard().map(|a| a.to_raw_address_bytes())
        );
        assert_ne!(zcash.transparent(), tcash.transparent());
    }

    #[test]
    fn sapling_receiver_is_refused_only_on_tcash() {
        for receiver in [
            ReceiverType::Orchard,
            ReceiverType::Sapling,
            ReceiverType::P2pkh,
        ] {
            assert!(ReceiverPolicy::Zcash.check_receiver(receiver).is_ok());
        }
        assert!(
            ReceiverPolicy::Tcash
                .check_receiver(ReceiverType::Orchard)
                .is_ok()
        );
        assert!(
            ReceiverPolicy::Tcash
                .check_receiver(ReceiverType::P2pkh)
                .is_ok()
        );
        let err = ReceiverPolicy::Tcash
            .check_receiver(ReceiverType::Sapling)
            .unwrap_err();
        assert_eq!(
            err.code(),
            i32::from(crate::components::json_rpc::server::LegacyCode::InvalidParameter)
        );
    }

    /// On TCASH: Sapling addresses and Sapling-only unified addresses are refused as recipients,
    /// Sapling addresses as sources, and the Sapling key imports; everything else is allowed.
    /// On Zcash nothing is refused.
    #[test]
    fn tcash_recipients_and_sources() {
        for params in tcash_networks() {
            let full = full_address(&params);
            // The account's Sapling key still exists on TCASH (PLAN-PHASE4 Q4), even though
            // TCASH addresses never carry its receiver.
            let (_, sapling) = usk(&params)
                .sapling()
                .to_diversifiable_full_viewing_key()
                .default_address();
            let transparent = *full.transparent().expect("has a transparent receiver");

            // The Sapling address decodes under TCASH's (decode-only) Sapling HRP.
            let encoded = encode_payment_address(
                hrp_sapling_payment_address(params.network_type()),
                &sapling,
            );
            let sapling_address = Address::decode(&params, &encoded).expect("decodes");
            assert!(matches!(sapling_address, Address::Sapling(_)));

            let sapling_only_ua = Address::Unified(Box::new(
                UnifiedAddress::from_receivers(None, Some(sapling), Some(transparent), None, None)
                    .unwrap(),
            ));
            let tcash_ua = Address::Unified(Box::new(
                UnifiedAddress::from_receivers(
                    full.orchard().copied(),
                    None,
                    Some(transparent),
                    None,
                    None,
                )
                .unwrap(),
            ));
            let full_ua = Address::Unified(Box::new(full.clone()));
            let taddr = Address::Transparent(transparent);

            let policy = tcash_receiver_policy(&params);
            assert!(policy.check_recipient(&sapling_address).is_err());
            assert!(policy.check_recipient(&sapling_only_ua).is_err());
            assert!(policy.check_recipient(&tcash_ua).is_ok());
            assert!(policy.check_recipient(&full_ua).is_ok());
            assert!(policy.check_recipient(&taddr).is_ok());
            assert!(policy.check_source(&sapling_address).is_err());
            assert!(policy.check_source(&tcash_ua).is_ok());
            assert!(policy.check_source(&taddr).is_ok());
            assert!(policy.check_sapling_key_import().is_err());

            // PQ3 (`tcpq…`) addresses: accepted as recipients; refused as general sources (only
            // `z_sendmany` and `z_shieldcoinbase` spend them); never shown from the addresses
            // table (`listaddresses` lists them from their own table).
            let pq3 = pq3_address(&params);
            assert!(policy.check_recipient(&pq3).is_ok());
            {
                let err = policy.check_source(&pq3).unwrap_err();
                assert_eq!(
                    err.code(),
                    i32::from(crate::components::json_rpc::server::LegacyCode::InvalidParameter)
                );
                assert_eq!(err.message(), super::PQ3_NOT_SUPPORTED);
            }
            assert!(policy.displayed_address(&pq3).is_none());

            for address in [&sapling_address, &sapling_only_ua, &tcash_ua, &taddr] {
                assert!(ReceiverPolicy::Zcash.check_recipient(address).is_ok());
                assert!(ReceiverPolicy::Zcash.check_source(address).is_ok());
            }
        }
        assert!(ReceiverPolicy::Zcash.check_sapling_key_import().is_ok());
    }

    /// FA-13: on TCASH the listing RPCs never show a Sapling receiver; Zcash shows addresses
    /// unchanged.
    #[test]
    fn displayed_addresses_never_show_sapling_on_tcash() {
        for params in tcash_networks() {
            let full = full_address(&params);
            let (_, sapling) = usk(&params)
                .sapling()
                .to_diversifiable_full_viewing_key()
                .default_address();
            let transparent = *full.transparent().expect("has a transparent receiver");
            let orchard = full.orchard().copied();
            let with_sapling = Address::Unified(Box::new(
                UnifiedAddress::from_receivers(
                    orchard,
                    Some(sapling),
                    Some(transparent),
                    None,
                    None,
                )
                .unwrap(),
            ));
            let sapling_only = Address::Unified(Box::new(
                UnifiedAddress::from_receivers(None, Some(sapling), Some(transparent), None, None)
                    .unwrap(),
            ));
            let policy = tcash_receiver_policy(&params);

            let Some(Address::Unified(shown)) = policy.displayed_address(&with_sapling) else {
                panic!("a UA with an Orchard receiver stays visible");
            };
            assert!(shown.sapling().is_none());
            assert_eq!(shown.orchard(), orchard.as_ref());
            assert_eq!(shown.transparent(), Some(&transparent));
            assert!(policy.displayed_address(&sapling_only).is_none());
            assert!(
                policy
                    .displayed_address(&Address::Sapling(Box::new(sapling)))
                    .is_none()
            );
            let taddr = Address::Transparent(transparent);
            assert_eq!(policy.displayed_address(&taddr), Some(taddr.clone()));

            for address in [&with_sapling, &sapling_only, &taddr] {
                assert_eq!(
                    ReceiverPolicy::Zcash.displayed_address(address).as_ref(),
                    Some(address)
                );
            }
        }
    }

    /// A bare PQ3 (`tcpq…`) address of `params`' TCASH network, decoded as wallets decode it.
    fn pq3_address(params: &Network) -> Address {
        let mut data = [0x42; tcash_pq::DATA_LEN];
        // The SLH-DSA-SHA2-128s algorithm byte.
        data[0] = 0x01;
        let encoded = ZcashAddress::from_pq_transparent(params.network_type(), data)
            .expect("a TCASH network")
            .encode();
        let address = Address::decode(params, &encoded).expect("decodes on its own network");
        assert!(matches!(address, Address::PqTransparent { .. }));
        address
    }

    /// Zcash addresses do not decode as TCASH addresses (and vice versa), so a Zcash recipient
    /// is refused by the address parser before the policy is consulted.
    #[test]
    fn zcash_addresses_are_not_tcash_addresses() {
        let zcash_main = Network::Consensus(zcash_protocol::consensus::Network::MainNetwork);
        let zcash_test = Network::Consensus(zcash_protocol::consensus::Network::TestNetwork);
        for (zcash, tcash) in [
            (zcash_main, Network::Tcash(TcashNetwork::Main)),
            (zcash_test, Network::Tcash(TcashNetwork::Test)),
            (zcash_test, Network::Tcash(TcashNetwork::Regtest)),
        ] {
            let zcash_ua = full_address(&zcash).encode(&zcash);
            let zcash_t = full_address(&zcash)
                .transparent()
                .map(|t| Address::Transparent(*t).encode(&zcash))
                .unwrap();
            for encoded in [&zcash_ua, &zcash_t] {
                assert!(Address::decode(&tcash, encoded).is_none(), "{encoded}");
            }
            let tcash_ua = full_address(&tcash).encode(&tcash);
            assert!(Address::decode(&zcash, &tcash_ua).is_none(), "{tcash_ua}");
        }
    }
}
