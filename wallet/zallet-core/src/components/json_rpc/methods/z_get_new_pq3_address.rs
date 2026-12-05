//! `z_getnewpq3address`: a new TCASH post-quantum transparent (PQ3, `tcpq…`) address for an
//! account (PLAN P36, PLAN-PQ3-SPEC §9).

use documented::Documented;
use jsonrpsee::core::{JsonValue, RpcResult};
use schemars::JsonSchema;
use serde::Serialize;
use zcash_client_backend::data_api::{Account as _, WalletRead};
use zcash_client_sqlite::{error::SqliteClientError, tcash_pq3::Pq3Error};

use crate::components::{
    database::DbConnection,
    json_rpc::{
        server::LegacyCode,
        utils::{ensure_seed_is_backed_up, parse_account_parameter},
    },
    keystore::KeyStore,
};

/// Response to a `z_getnewpq3address` RPC request.
pub(crate) type Response = RpcResult<ResultType>;
pub(crate) type ResultType = Pq3Address;

/// A post-quantum transparent (PQ3) address derived from an account's seed.
#[derive(Clone, Debug, Serialize, Documented, JsonSchema)]
pub(crate) struct Pq3Address {
    /// The account's UUID within this Zallet instance.
    account_uuid: String,

    /// The ZIP 32 account ID.
    account: u64,

    /// The hardened PQ3 address index the address's key was derived at.
    address_index: u32,

    /// The `tcpq…` address.
    address: String,
}

pub(super) const PARAM_ACCOUNT_DESC: &str =
    "Either the UUID or ZIP 32 account index of the account to derive from.";

/// Maps a wallet error from PQ3 address generation to an RPC error.
pub(super) fn map_pq3_error(e: SqliteClientError) -> jsonrpsee::types::ErrorObjectOwned {
    match e {
        SqliteClientError::TcashPq3(Pq3Error::NotTcash) => LegacyCode::InvalidParameter
            .with_static("post-quantum transparent (tcpq) addresses exist only on TCASH networks"),
        SqliteClientError::TcashPq3(Pq3Error::AccountNotDerived) => LegacyCode::InvalidAddressOrKey
            .with_static("the account has no seed, so it has no post-quantum transparent keys"),
        // Audit FC-06: the message says how to proceed.
        SqliteClientError::TcashPq3(e @ Pq3Error::GapLimitReached) => {
            LegacyCode::Wallet.with_message(e.to_string())
        }
        SqliteClientError::TcashPq3(e @ Pq3Error::DiversifierIndexOutOfRange) => {
            LegacyCode::InvalidParameter.with_message(e.to_string())
        }
        SqliteClientError::AccountUnknown => {
            LegacyCode::InvalidAddressOrKey.with_static("unknown account")
        }
        e => LegacyCode::Database.with_message(e.to_string()),
    }
}

pub(crate) async fn call(
    wallet: &mut DbConnection,
    keystore: KeyStore,
    account: JsonValue,
) -> Response {
    let account_id = parse_account_parameter(wallet, &keystore, &account).await?;

    let account = wallet
        .get_account(account_id)
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
        .ok_or_else(|| LegacyCode::InvalidAddressOrKey.with_static("unknown account"))?;
    let derivation = account.source().key_derivation().ok_or_else(|| {
        LegacyCode::InvalidAddressOrKey
            .with_static("the account has no seed, so it has no post-quantum transparent keys")
    })?;

    // As for `z_getaddressforaccount`: a fresh address invites funds, so the seed must be backed up.
    ensure_seed_is_backed_up(&keystore, derivation.seed_fingerprint()).await?;

    // PQ3 keys have no viewing key: every address is derived from the seed itself.
    let seed = keystore
        .decrypt_seed(derivation.seed_fingerprint())
        .await
        .map_err(|e| match e.kind() {
            crate::error::ErrorKind::Generic if e.to_string() == "Wallet is locked" => {
                LegacyCode::WalletUnlockNeeded.with_message(e.to_string())
            }
            _ => LegacyCode::Database.with_message(e.to_string()),
        })?;

    let address = wallet
        .with_mut(|mut db| db.tcash_pq3_generate_address(account_id, &seed))
        .map_err(map_pq3_error)?;

    Ok(Pq3Address {
        account_uuid: account_id.expose_uuid().to_string(),
        account: u64::from(u32::from(derivation.account_index())),
        address_index: address.index(),
        address: address.to_address().encode(wallet.params()),
    })
}

#[cfg(test)]
mod tests {
    use zcash_client_sqlite::{error::SqliteClientError, tcash_pq3::Pq3Error};

    use super::map_pq3_error;
    use crate::components::json_rpc::server::LegacyCode;

    /// Audit FC-06: a refusal beyond the PQ3 gap limit is a wallet error that says how to
    /// proceed, not a database error.
    #[test]
    fn gap_limit_refusal_says_how_to_proceed() {
        let e = map_pq3_error(SqliteClientError::TcashPq3(Pq3Error::GapLimitReached));
        assert_eq!(e.code(), i32::from(LegacyCode::Wallet));
        assert!(e.message().contains("listaddresses"), "{}", e.message());
    }
}
