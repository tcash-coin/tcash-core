use documented::Documented;
use jsonrpsee::{
    core::{JsonValue, RpcResult},
    types::{ErrorCode as RpcErrorCode, ErrorObjectOwned},
};
use schemars::JsonSchema;
use serde::Serialize;
use zcash_address::{ToAddress, ZcashAddress, tcash_pq, unified, unified::Encoding as _};
#[cfg(zallet_build = "wallet")]
use zcash_client_backend::data_api::{Account as _, WalletRead};
use zcash_client_backend::{
    data_api::WalletWrite,
    keys::{AddressGenerationError, ReceiverRequirement, UnifiedAddressRequest},
};
use zcash_client_sqlite::error::SqliteClientError;
#[cfg(zallet_build = "wallet")]
use zcash_client_sqlite::tcash_pq3::{PQ3_EXPLICIT_INDEX_BASE, Pq3ReceiverChoice};
use zcash_protocol::consensus::Parameters;

use crate::components::{
    database::DbConnection,
    json_rpc::{
        receiver_policy::{ReceiverType, tcash_receiver_policy},
        server::LegacyCode,
        unified_encoding::encode_unified_address,
        utils::{parse_account_parameter, parse_diversifier_index},
    },
};

#[cfg(zallet_build = "wallet")]
use crate::components::{json_rpc::utils::ensure_seed_is_backed_up, keystore::KeyStore};

/// Response to a `z_getaddressforaccount` RPC request.
pub(crate) type Response = RpcResult<ResultType>;
pub(crate) type ResultType = Address;

/// Information about a derived Unified Address.
#[derive(Clone, Debug, Serialize, Documented, JsonSchema)]
pub(crate) struct Address {
    /// The account's UUID within this Zallet instance.
    account_uuid: String,

    /// The ZIP 32 account ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<u64>,

    /// The diversifier index specified or chosen.
    diversifier_index: u128,

    /// The receiver types that the UA contains (valid values are "p2pkh", "sapling", "orchard").
    receiver_types: Vec<String>,

    /// The unified address corresponding to the diversifier.
    address: String,
}

pub(super) const PARAM_ACCOUNT_DESC: &str =
    "Either the UUID or ZIP 32 account index of the account to derive from.";
pub(super) const PARAM_RECEIVER_TYPES_DESC: &str =
    "Receiver types to include in the derived address.";
pub(super) const PARAM_DIVERSIFIER_INDEX_DESC: &str = "A specific diversifier index to derive at.";

pub(crate) async fn call(
    wallet: &mut DbConnection,
    #[cfg(zallet_build = "wallet")] keystore: KeyStore,
    account: JsonValue,
    receiver_types: Option<Vec<String>>,
    diversifier_index: Option<u128>,
) -> Response {
    let account_id = parse_account_parameter(
        #[cfg(zallet_build = "wallet")]
        wallet,
        #[cfg(zallet_build = "wallet")]
        &keystore,
        &account,
    )
    .await?;

    // Deriving a fresh address invites new funds into the account, so it is gated on the
    // account's seed having a confirmed backup just as account creation is.
    //
    // Since accounts can no longer be created from an unconfirmed seed at all, in practice
    // this catches new usage of accounts that already existed before that gate was added:
    // a wallet whose phrase Zallet generated, and whose operator never recorded it.
    // Accounts with no key derivation (an imported viewing key, say) are not covered by
    // any mnemonic, so there is nothing to have backed up and nothing to check.
    #[cfg(zallet_build = "wallet")]
    if let Some(seed_fp) = wallet
        .get_account(account_id)
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
        .and_then(|account| {
            account
                .source()
                .key_derivation()
                .map(|derivation| *derivation.seed_fingerprint())
        })
    {
        ensure_seed_is_backed_up(&keystore, &seed_fp).await?;
    }

    // TCASH (PLAN-PHASE4 ZL4): the chain decides which receivers are offered.
    let policy = tcash_receiver_policy(wallet.params());

    let (receiver_types, request, pq3, default_receivers) = match receiver_types {
        Some(receiver_types) if !receiver_types.is_empty() => {
            let mut orchard = ReceiverRequirement::Omit;
            let mut sapling = ReceiverRequirement::Omit;
            let mut p2pkh = ReceiverRequirement::Omit;
            let mut pq3 = false;
            let mut invalid_receivers = vec![];
            for receiver_type in &receiver_types {
                match receiver_type.as_str() {
                    "orchard" => orchard = ReceiverRequirement::Require,
                    "sapling" => {
                        policy.check_receiver(ReceiverType::Sapling)?;
                        sapling = ReceiverRequirement::Require
                    }
                    "p2sh" => {
                        return Err(LegacyCode::Wallet.with_static(
                            "Error: P2SH addresses can not be created using this RPC method.",
                        ));
                    }
                    "p2pkh" => p2pkh = ReceiverRequirement::Require,
                    "pq3" => {
                        policy.check_receiver(ReceiverType::Pq3)?;
                        pq3 = true
                    }
                    _ => invalid_receivers.push(receiver_type),
                }
            }

            if invalid_receivers.is_empty() {
                UnifiedAddressRequest::custom(orchard, sapling, p2pkh)
                    .map(|request| (receiver_types, request, pq3, false))
                    .map_err(|_| {
                        LegacyCode::InvalidParameter.with_static(
                            "Error: cannot generate an address containing no shielded receivers.",
                        )
                    })
            } else {
                Err(LegacyCode::InvalidParameter.with_message(format!(
                    "{:?} {}. Arguments must be “p2pkh”, “sapling”, or “orchard”",
                    // TODO: Format nicely (matching zcashd).
                    invalid_receivers,
                    if invalid_receivers.len() == 1 {
                        "is an invalid receiver type"
                    } else {
                        "are invalid receiver types"
                    }
                )))
            }
        }
        _ => {
            // zcashd default is the best and second-best shielded receiver types, and the
            // transparent (P2PKH) receiver type. On Zcash that corresponds to all possible
            // receiver types; on TCASH, which has no Sapling pool, to Orchard (Ironwood) and
            // P2PKH.
            Ok((
                policy
                    .default_receivers()
                    .iter()
                    .map(|receiver| receiver.name().into())
                    .collect(),
                policy.default_request(),
                policy.default_receivers().contains(&ReceiverType::Pq3),
                true,
            ))
        }
    }?;

    let diversifier_index = diversifier_index.map(parse_diversifier_index).transpose()?;
    #[cfg(zallet_build = "wallet")]
    let pq3_choice = pq3_receiver_choice(default_receivers, diversifier_index);
    // Checked before any address is stored. An address already handed out at that index (for
    // example a default address, whose wallet-chosen index may be large) is returned again.
    #[cfg(zallet_build = "wallet")]
    if pq3 && explicit_index_out_of_range(pq3_choice) {
        let handed_out = match diversifier_index {
            Some(index) => already_handed_out(wallet, account_id, index, request)?,
            None => false,
        };
        check_pq3_choice(pq3_choice, handed_out)?;
    }
    #[cfg(not(zallet_build = "wallet"))]
    let _ = default_receivers;

    let (address, diversifier_index) = if let Some(diversifier_index) = diversifier_index {
        match wallet
            .get_address_for_index(account_id, diversifier_index, request)
            .map_err(|e| map_address_error(wallet, e, &account))?
        {
            Some(address) => Ok((address, diversifier_index)),
            // zcash_client_sqlite only returns `Ok(None)` if the diversifier index is
            // invalid for one of the requested receiver types.
            None => Err(LegacyCode::Wallet.with_message(format!(
                "Error: diversifier index {} cannot generate an address with the requested receivers.",
                u128::from(diversifier_index),
            ))),
        }
    } else {
        wallet
            .get_next_available_address(account_id, request)
            .map_err(|e| map_address_error(wallet, e, &account))?
            // This would be a race condition between this and account deletion.
            .ok_or(RpcErrorCode::InternalError.into())
    }?;

    // Only include `account` in the response if it was provided in the request. We rely
    // on the checks performed in `parse_account_parameter`.
    let account = match account {
        JsonValue::Number(n) => n.as_u64(),
        _ => None,
    };

    // TCASH (PLAN P39): the PQ3 receiver is derived from the seed (there is no PQ3 viewing key)
    // at the account's next PQ3 address index, and added to the derived address.
    #[cfg(zallet_build = "wallet")]
    let encoded = if pq3 {
        let account_info = wallet
            .get_account(account_id)
            .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
            .ok_or(RpcErrorCode::InternalError)?;
        let derivation = account_info.source().key_derivation().ok_or_else(|| {
            LegacyCode::InvalidAddressOrKey
                .with_static("the account has no seed, so it has no post-quantum transparent keys")
        })?;
        let seed = keystore
            .decrypt_seed(derivation.seed_fingerprint())
            .await
            .map_err(|e| match e.kind() {
                crate::error::ErrorKind::Generic if e.to_string() == "Wallet is locked" => {
                    LegacyCode::WalletUnlockNeeded.with_message(e.to_string())
                }
                _ => LegacyCode::Database.with_message(e.to_string()),
            })?;
        // TCASH (WR2-8): the handed-out encoding is recorded with the PQ3 address, so that the
        // transaction list reports deposits under the address as handed out.
        let params = *wallet.params();
        let wallet_address = encode_unified_address(&address, &params);
        wallet
            .with_mut(|mut db| {
                db.tcash_pq3_generate_unified_address(
                    account_id,
                    &seed,
                    pq3_choice,
                    &wallet_address,
                    |pq3| {
                        with_pq3_receiver(&params, &address, pq3)
                            .map_err(HandedOutAddressError::Encode)
                    },
                )
            })
            .map_err(|e| match e {
                // Audit FC-06: a refusal beyond the PQ3 gap limit says how to proceed.
                HandedOutAddressError::Database(e) => {
                    super::z_get_new_pq3_address::map_pq3_error(e)
                }
                HandedOutAddressError::Encode(e) => e,
            })?
            .1
    } else {
        encode_unified_address(&address, wallet.params())
    };
    #[cfg(not(zallet_build = "wallet"))]
    let encoded = {
        let _ = pq3;
        encode_unified_address(&address, wallet.params())
    };

    Ok(Address {
        account_uuid: account_id.expose_uuid().to_string(),
        account,
        diversifier_index: diversifier_index.into(),
        receiver_types,
        address: encoded,
    })
}

/// TCASH (PLAN P49 (2); review of audit FC-06): how the PQ3 receiver of the requested unified
/// address is chosen. Only a default address at a wallet-chosen index may share the PQ3
/// receiver of an earlier one; explicitly requested receivers get their own; and a caller-chosen
/// diversifier index gets the PQ3 receiver derived from it, outside the gap limit (the caller
/// keeps track of its indices, as for transparent receivers at explicit indices).
#[cfg(zallet_build = "wallet")]
fn pq3_receiver_choice(
    default_receivers: bool,
    diversifier_index: Option<zip32::DiversifierIndex>,
) -> Pq3ReceiverChoice {
    match (diversifier_index, default_receivers) {
        (Some(index), _) => Pq3ReceiverChoice::AtDiversifierIndex(index),
        (None, true) => Pq3ReceiverChoice::SharedDefault,
        (None, false) => Pq3ReceiverChoice::Next,
    }
}

/// TCASH (review of audit FC-06): a PQ3 receiver can be derived at an explicit diversifier
/// index only below `PQ3_EXPLICIT_INDEX_BASE` (2^30); a larger index is refused before anything
/// is derived or stored.
#[cfg(zallet_build = "wallet")]
fn check_pq3_choice(choice: Pq3ReceiverChoice, already_handed_out: bool) -> RpcResult<()> {
    match choice {
        _ if already_handed_out => Ok(()),
        _ if explicit_index_out_of_range(choice) => {
            Err(LegacyCode::InvalidParameter.with_message(format!(
                "Error: a post-quantum transparent (pq3) receiver can be derived only at a \
                 diversifier index below {PQ3_EXPLICIT_INDEX_BASE}; use a lower index, or \
                 request the address without \"pq3\""
            )))
        }
        _ => Ok(()),
    }
}

/// Whether `choice` is an explicit diversifier index of 2^30 or more.
#[cfg(zallet_build = "wallet")]
fn explicit_index_out_of_range(choice: Pq3ReceiverChoice) -> bool {
    matches!(choice, Pq3ReceiverChoice::AtDiversifierIndex(index)
        if u128::from(index) >= u128::from(PQ3_EXPLICIT_INDEX_BASE))
}

/// Whether a unified address with a PQ3 receiver was already handed out for the account's
/// address at `index` with the receivers of `request` (derived here without storing anything).
#[cfg(zallet_build = "wallet")]
fn already_handed_out(
    wallet: &DbConnection,
    account_id: zcash_client_sqlite::AccountUuid,
    index: zip32::DiversifierIndex,
    request: UnifiedAddressRequest,
) -> RpcResult<bool> {
    let Some(ufvk) = wallet
        .get_account(account_id)
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
        .and_then(|account| account.ufvk().cloned())
    else {
        return Ok(false);
    };
    let Ok(address) = ufvk.address(index, request) else {
        return Ok(false);
    };
    let wallet_address = encode_unified_address(&address, wallet.params());
    wallet
        .with_mut(|db| db.tcash_pq3_unified_address_encoding(&wallet_address))
        .map(|encoding| encoding.is_some())
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))
}

/// TCASH (WR2-8): why a unified address with a PQ3 receiver could not be generated.
#[cfg(zallet_build = "wallet")]
enum HandedOutAddressError {
    /// The wallet database failed.
    Database(SqliteClientError),
    /// The address could not be encoded.
    Encode(ErrorObjectOwned),
}

#[cfg(zallet_build = "wallet")]
impl From<SqliteClientError> for HandedOutAddressError {
    fn from(e: SqliteClientError) -> Self {
        Self::Database(e)
    }
}

#[cfg(zallet_build = "wallet")]
impl From<rusqlite::Error> for HandedOutAddressError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e.into())
    }
}

/// The unified address `ua` with the PQ3 receiver of `pq3` added (typecode `0x5450`, data
/// `alg ‖ key_hash`; PLAN-PQ3-SPEC §8), as ZIP 316 Revision 0 like `tcash-keygen`'s.
pub(super) fn with_pq3_receiver(
    params: &crate::network::Network,
    ua: &zcash_keys::address::UnifiedAddress,
    pq3: &zcash_client_sqlite::tcash_pq3::Pq3Address,
) -> RpcResult<String> {
    let mut items = vec![];
    if let Some(orchard) = ua.orchard() {
        items.push(unified::Uitem::Data(unified::Receiver::Orchard(
            orchard.to_raw_address_bytes(),
        )));
    }
    if let Some(transparent::address::TransparentAddress::PublicKeyHash(hash)) = ua.transparent() {
        items.push(unified::Uitem::Data(unified::Receiver::P2pkh(*hash)));
    }
    let mut data = vec![pq3.alg().to_byte()];
    data.extend_from_slice(pq3.key_hash().as_bytes());
    debug_assert_eq!(data.len(), tcash_pq::DATA_LEN);
    items.push(unified::Uitem::Data(unified::Receiver::Unknown {
        typecode: tcash_pq::RECEIVER_TYPECODE,
        data,
    }));
    let address = unified::Address::try_from_items(unified::Revision::R0, items)
        .map_err(|e| LegacyCode::Wallet.with_message(format!("unified address: {e}")))?;
    Ok(ZcashAddress::from_unified(params.network_type(), address).encode())
}

fn map_address_generation_error(
    e: AddressGenerationError,
    account: &JsonValue,
) -> ErrorObjectOwned {
    match e {
        AddressGenerationError::InvalidTransparentChildIndex(diversifier_index) => {
            LegacyCode::Wallet.with_message(format!(
                "Error: diversifier index {} cannot generate an address with a transparent receiver.",
                u128::from(diversifier_index),
            ))
        }
        AddressGenerationError::InvalidSaplingDiversifierIndex(diversifier_index) => {
            LegacyCode::Wallet.with_message(format!(
                "Error: diversifier index {} cannot generate an address with a Sapling receiver.",
                u128::from(diversifier_index),
            ))
        }
        AddressGenerationError::DiversifierSpaceExhausted => LegacyCode::Wallet.with_static(
            "Error: ran out of diversifier indices. Generate a new account with z_getnewaccount"
        ),
        AddressGenerationError::ReceiverTypeNotSupported(typecode) => match typecode {
            unified::Typecode::P2SH =>  LegacyCode::Wallet.with_static(
                "Error: P2SH addresses can not be created using this RPC method.",
            ),
            _ => LegacyCode::Wallet.with_message(format!(
                "Error: receiver type {typecode:?} is not supported.",
            ))
        }
        AddressGenerationError::KeyNotAvailable(typecode) => {
            LegacyCode::Wallet.with_message(format!(
                "Error: account {account} cannot generate a receiver component with type {typecode:?}.",
            ))
        }
        AddressGenerationError::NoSatisfiableReceiver => {
            LegacyCode::Wallet.with_static(
                "Error: cannot generate an address containing no shielded receivers."
            )
        }
        AddressGenerationError::UnsupportedTransparentKeyScope(s) => {
            LegacyCode::Wallet.with_message(format!(
                "Error: Address generation is not supported for transparent key scope {s:?}", 
            ))
        }
        AddressGenerationError::Bip32DerivationError(e) => {
            LegacyCode::Wallet.with_message(format!(
                "An error occurred in BIP 32 address derivation: {e}"
            ))
        }
    }
}

fn map_sqlite_error(e: SqliteClientError, account: &JsonValue) -> ErrorObjectOwned {
    match e {
        SqliteClientError::TransparentDerivation(error) => LegacyCode::Wallet.with_message(format!(
            "Error: failed to derive a transparent component: {error}",
        )),
        SqliteClientError::AddressGeneration(e) => map_address_generation_error(e, account),
        SqliteClientError::AccountUnknown => LegacyCode::Wallet.with_message(format!(
            "Error: account {account} has not been generated by z_getnewaccount."
        )),
        SqliteClientError::ChainHeightUnknown => LegacyCode::Wallet.with_static(
            "Error: chain height is unknown. Wait for syncing to progress and then try again."
        ),
        SqliteClientError::ReachedGapLimit(_, index) => LegacyCode::Wallet.with_message(format!(
            "Error: reached the transparent gap limit while attempting to generate a new address at index {index}.",
        )),
        _ => LegacyCode::Database.with_message(e.to_string()),
    }
}

/// As [`map_sqlite_error`], and a refusal to reuse a diversifier index names the address held
/// there (as handed out, with its PQ3 receiver if it was given one) and its receiver types.
fn map_address_error(
    wallet: &DbConnection,
    e: SqliteClientError,
    account: &JsonValue,
) -> ErrorObjectOwned {
    match e {
        SqliteClientError::DiversifierIndexReuse(diversifier_index, held) => {
            let wallet_address = encode_unified_address(&held, wallet.params());
            #[cfg(zallet_build = "wallet")]
            let handed_out = wallet
                .with_mut(|db| db.tcash_pq3_unified_address_encoding(&wallet_address))
                .ok()
                .flatten();
            #[cfg(not(zallet_build = "wallet"))]
            let handed_out: Option<String> = None;
            let pq3 = handed_out.is_some();
            LegacyCode::Wallet.with_message(index_reuse_message(
                u128::from(diversifier_index),
                &handed_out.unwrap_or(wallet_address),
                &receiver_type_names(&held, pq3),
            ))
        }
        e => map_sqlite_error(e, account),
    }
}

/// The message of the refusal to give an address at a diversifier index with other receiver
/// types than those it is held with.
///
/// TCASH (WR5): integrators match the text up to "receiver types." (code -4,
/// `LegacyCode::Wallet`); it is kept as it was, and the held address and its receiver types
/// follow it.
fn index_reuse_message(diversifier_index: u128, held_address: &str, held_types: &[&str]) -> String {
    format!(
        "Error: address at diversifier index {diversifier_index} was already generated with \
         different receiver types. It is held as {held_address} with receiver types {}; \
         request it with those receiver types, or use another diversifier index.",
        serde_json::to_string(held_types).expect("a list of strings serializes"),
    )
}

/// The receiver type names (as `z_getaddressforaccount` takes them) of `ua`, and "pq3" if the
/// address was handed out with a PQ3 receiver.
pub(super) fn receiver_type_names(
    ua: &zcash_keys::address::UnifiedAddress,
    pq3: bool,
) -> Vec<&'static str> {
    let mut names = vec![];
    if ua.has_orchard() {
        names.push("orchard");
    }
    if ua.has_sapling() {
        names.push("sapling");
    }
    match ua.transparent() {
        Some(transparent::address::TransparentAddress::PublicKeyHash(_)) => names.push("p2pkh"),
        Some(transparent::address::TransparentAddress::ScriptHash(_)) => names.push("p2sh"),
        None => (),
    }
    if pq3 {
        names.push("pq3");
    }
    names
}

#[cfg(all(test, zallet_build = "wallet"))]
mod tests {
    use zcash_client_sqlite::tcash_pq3::Pq3ReceiverChoice;

    use zcash_keys::keys::{ReceiverRequirement::*, UnifiedAddressRequest, UnifiedSpendingKey};
    use zcash_protocol::consensus::Network;

    use super::{check_pq3_choice, index_reuse_message, pq3_receiver_choice, receiver_type_names};

    /// Review of audit FC-06: only a default address at a wallet-chosen index shares a PQ3
    /// receiver; explicit receivers get the next one; a caller-chosen index, with any receivers,
    /// gets the receiver derived from that index.
    #[test]
    fn pq3_receivers_are_shared_only_by_default_addresses_at_wallet_chosen_indices() {
        let seven = zip32::DiversifierIndex::from(7u32);
        assert_eq!(
            pq3_receiver_choice(true, None),
            Pq3ReceiverChoice::SharedDefault
        );
        assert_eq!(pq3_receiver_choice(false, None), Pq3ReceiverChoice::Next);
        for default_receivers in [true, false] {
            assert_eq!(
                pq3_receiver_choice(default_receivers, Some(seven)),
                Pq3ReceiverChoice::AtDiversifierIndex(seven)
            );
        }
    }

    /// Explicit indices from 2^30 up are refused for a PQ3 receiver, before anything is stored.
    #[test]
    fn explicit_pq3_indices_from_2_30_are_refused() {
        let at = |d: u32| Pq3ReceiverChoice::AtDiversifierIndex(zip32::DiversifierIndex::from(d));
        assert!(check_pq3_choice(at((1 << 30) - 1), false).is_ok());
        // An address already handed out at a large index (a default address) is returned.
        assert!(check_pq3_choice(at(1 << 30), true).is_ok());
        let refused = check_pq3_choice(at(1 << 30), false).unwrap_err();
        assert!(
            refused.message().contains("1073741824"),
            "{}",
            refused.message()
        );
        assert!(check_pq3_choice(Pq3ReceiverChoice::SharedDefault, false).is_ok());
    }

    /// WR5: the refusal to reuse a diversifier index keeps the text integrators match (code -4)
    /// and then names the address held and its receiver types, as a list to request it with.
    #[test]
    fn index_reuse_message_names_the_held_address() {
        let message = index_reuse_message(7, "utest1held", &["orchard", "p2pkh", "pq3"]);
        assert_eq!(
            message,
            "Error: address at diversifier index 7 was already generated with different \
             receiver types. It is held as utest1held with receiver types \
             [\"orchard\",\"p2pkh\",\"pq3\"]; request it with those receiver types, or use \
             another diversifier index."
        );
        assert!(message.contains("already generated with different receiver types"));
    }

    /// The receiver types of a held address, as `z_getaddressforaccount` takes them.
    #[test]
    fn held_receiver_types_are_named_as_requested() {
        const SEED: [u8; 32] = [7; 32];
        let ufvk =
            UnifiedSpendingKey::from_seed(&Network::MainNetwork, &SEED, zip32::AccountId::ZERO)
                .unwrap()
                .to_unified_full_viewing_key();
        let index = zip32::DiversifierIndex::from(1_000u32);
        let orchard_p2pkh = ufvk
            .address(
                index,
                UnifiedAddressRequest::unsafe_custom(Require, Omit, Require),
            )
            .unwrap();
        assert_eq!(
            receiver_type_names(&orchard_p2pkh, false),
            ["orchard", "p2pkh"]
        );
        assert_eq!(
            receiver_type_names(&orchard_p2pkh, true),
            ["orchard", "p2pkh", "pq3"]
        );
        let orchard = ufvk
            .address(
                index,
                UnifiedAddressRequest::unsafe_custom(Require, Omit, Omit),
            )
            .unwrap();
        assert_eq!(receiver_type_names(&orchard, true), ["orchard", "pq3"]);
    }
}
