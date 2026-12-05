//! Spending TCASH post-quantum transparent (PQ3, `tcpq…`) funds (PLAN P36).
//!
//! `z_sendmany` and `z_shieldcoinbase` with a `tcpq…` `fromaddress` come here. Inputs are the
//! source address's PQ3 outputs; the transaction is built and signed (SLH-DSA, each signature
//! verified before release) by `zcash_client_backend`'s PQ3 builder, recorded in the wallet and
//! broadcast. Coinbase outputs are spent only by `z_shieldcoinbase`, and only into Ironwood
//! (PLAN P6), as for legacy transparent coinbase.

use std::num::NonZeroU32;

use abscissa_core::Application;

use rand::{rand_core::UnwrapErr, rngs::SysRng};
use secrecy::SecretVec;
use transparent::pq;
use zcash_client_backend::{
    data_api::{
        Account as _, WalletCommitmentTrees, WalletRead,
        wallet::{
            decrypt_and_store_transaction,
            tcash_pq3::{
                Pq3ChangeTargets, Pq3InputOrigin, Pq3Payment, Pq3Recipient, Pq3SpendCandidate,
                build_pq3_transaction, plan_pq3_spend, pq3_sweep_value,
            },
        },
    },
    zip321::TransactionRequest,
};
use zcash_client_sqlite::tcash_pq3::{Pq3Address, Pq3OutputOrigin, Pq3Spendability};
use zcash_keys::{address::Address, keys::UnifiedSpendingKey};
use zcash_primitives::transaction::Transaction;
use zcash_proofs::prover::LocalTxProver;
use zcash_protocol::{consensus::BlockHeight, memo::MemoBytes, value::Zatoshis};
use zip32::Scope;

use crate::{
    components::{
        chain::Chain,
        database::{DbConnection, DbHandle},
        json_rpc::{
            payments::{IncompatiblePrivacyPolicy, PrivacyPolicy, SendResult},
            server::LegacyCode,
        },
        keystore::KeyStore,
    },
    prelude::APP,
};

type RpcError = jsonrpsee::types::ErrorObjectOwned;

/// Resolves a `tcpq…` `fromaddress` to the wallet's PQ3 address.
pub(super) fn source_address(
    wallet: &DbConnection,
    alg: pq::Alg,
    key_hash: &pq::KeyHash,
) -> Result<Pq3Address, RpcError> {
    wallet
        .with(|db| db.tcash_pq3_find_address(alg, key_hash))
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
        .ok_or_else(|| {
            LegacyCode::InvalidAddressOrKey
                .with_static("Invalid from address, no payment source found for address.")
        })
}

/// The payments of `request`, as PQ3 spend payments. Recipients must decode on this wallet's
/// network (another network's or a Zcash address is refused): `tcpq…`, legacy transparent, or
/// a unified address with an Orchard receiver (paid in Ironwood). Sapling, TEX and unified
/// addresses without an Orchard receiver are refused; so is a memo to a transparent recipient.
pub(super) fn payments(
    wallet: &DbConnection,
    request: &TransactionRequest,
) -> Result<Vec<Pq3Payment>, RpcError> {
    let params = wallet.params();
    let mut result = vec![];
    for payment in request.payments().values() {
        let value = payment
            .amount()
            .expect("Every payment built by `build_request` has an amount");
        let address = Address::try_from_zcash_address(params, payment.recipient_address().clone())
            .map_err(|e| LegacyCode::InvalidParameter.with_message(e.to_string()))?;
        let recipient = match address {
            Address::PqTransparent { alg, key_hash } => Pq3Recipient::Pq3 { alg, key_hash },
            Address::Transparent(addr) => Pq3Recipient::Transparent(addr),
            Address::Unified(ua) => match ua.orchard() {
                Some(orchard) => Pq3Recipient::Ironwood {
                    address: *orchard,
                    memo: payment.memo().cloned().unwrap_or_else(MemoBytes::empty),
                },
                None => {
                    return Err(LegacyCode::InvalidParameter.with_static(
                        "post-quantum transparent funds can pay a unified address only through its Orchard (Ironwood) receiver",
                    ));
                }
            },
            Address::Sapling(_) | Address::Tex(_) => {
                return Err(LegacyCode::InvalidParameter.with_static(
                    "post-quantum transparent funds can pay only tcpq, transparent or Ironwood (Orchard-receiver) addresses",
                ));
            }
        };
        if payment.memo().is_some() && !matches!(recipient, Pq3Recipient::Ironwood { .. }) {
            return Err(LegacyCode::InvalidParameter
                .with_static("Memos can only be sent to shielded recipients."));
        }
        result.push(Pq3Payment::new(recipient, value));
    }
    Ok(result)
}

/// The privacy policy a PQ3 spend requires: spending PQ3 outputs reveals the sender; a
/// transparent (legacy or PQ3) recipient or PQ3 change makes it fully transparent.
pub(super) fn required_privacy_policy(
    payments: &[Pq3Payment],
    pq3_change: bool,
) -> (PrivacyPolicy, IncompatiblePrivacyPolicy) {
    let transparent_output = pq3_change
        || payments
            .iter()
            .any(|p| !matches!(p.recipient(), Pq3Recipient::Ironwood { .. }));
    if transparent_output {
        (
            PrivacyPolicy::AllowFullyTransparent,
            IncompatiblePrivacyPolicy::FullyTransparent,
        )
    } else {
        (
            PrivacyPolicy::AllowRevealedSenders,
            IncompatiblePrivacyPolicy::TransparentSender,
        )
    }
}

/// Which of the source address's outputs a spend uses.
#[derive(Clone, Copy, Debug)]
pub(super) enum Pq3Funds {
    /// Spendable non-coinbase outputs with at least this many confirmations (`z_sendmany`).
    Regular(u32),
    /// Mature coinbase outputs, at most this many (`z_shieldcoinbase`).
    Coinbase(Option<usize>),
}

/// The candidates of `source` for a spend at the wallet's next height, oldest first, and that
/// height. Also returns the value of the coinbase outputs left out by the limit, and their
/// count (for `z_shieldcoinbase`'s preflight).
pub(super) fn candidates(
    wallet: &DbConnection,
    source: &Pq3Address,
    funds: Pq3Funds,
) -> Result<(BlockHeight, Vec<Pq3SpendCandidate>, usize, Zatoshis), RpcError> {
    let db_err = |e: zcash_client_sqlite::error::SqliteClientError| {
        LegacyCode::Database.with_message(e.to_string())
    };
    let tip = wallet.chain_height().map_err(db_err)?.ok_or_else(|| {
        crate::components::json_rpc::utils::wallet_sync_required_for(wallet, None)
    })?;
    let target = tip + 1;
    let outputs = wallet
        .with(|db| db.tcash_pq3_unspent_outputs(source.account(), Some(source), target))
        .map_err(db_err)?;
    let mut chosen = vec![];
    let (mut remaining, mut remaining_value) = (0, Zatoshis::ZERO);
    for output in outputs {
        let (wanted, min_conf) = match (funds, output.origin()) {
            (Pq3Funds::Regular(min_conf), Pq3OutputOrigin::Regular) => (true, min_conf),
            (Pq3Funds::Coinbase(_), Pq3OutputOrigin::Coinbase) => (true, 1),
            _ => (false, 1),
        };
        if !wanted || output.spendability(target, min_conf) != Pq3Spendability::Spendable {
            continue;
        }
        let origin = match output.origin() {
            Pq3OutputOrigin::Coinbase => Pq3InputOrigin::Coinbase,
            Pq3OutputOrigin::Regular => Pq3InputOrigin::Regular,
        };
        if let Pq3Funds::Coinbase(Some(limit)) = funds
            && chosen.len() >= limit
        {
            remaining += 1;
            remaining_value = (remaining_value + output.value())
                .ok_or_else(|| LegacyCode::Wallet.with_static("balance overflow"))?;
            continue;
        }
        chosen.push(Pq3SpendCandidate::from_parts(
            output.outpoint().clone(),
            output.txout().clone(),
            origin,
        ));
    }
    Ok((target, chosen, remaining, remaining_value))
}

/// A planned PQ3 spend, ready to sign once the seed is available.
pub(super) struct PlannedPq3Spend {
    source: Pq3Address,
    target: BlockHeight,
    candidates: Vec<Pq3SpendCandidate>,
    payments: Vec<Pq3Payment>,
}

impl PlannedPq3Spend {
    /// Plans a spend of `candidates` paying `payments`, checking the privacy policy.
    pub(super) fn new(
        wallet: &DbConnection,
        source: Pq3Address,
        target: BlockHeight,
        candidates: Vec<Pq3SpendCandidate>,
        payments: Vec<Pq3Payment>,
        privacy_policy: PrivacyPolicy,
    ) -> Result<Self, RpcError> {
        // A placeholder Ironwood change target: the real one (the account's internal receiver)
        // is chosen at signing time and has the same shape.
        let targets = Pq3ChangeTargets::new(
            Some((source.alg(), *source.key_hash())),
            placeholder_receiver(wallet, &source)?,
        );
        let plan = plan_pq3_spend::<_, std::convert::Infallible>(
            wallet.params(),
            target,
            None,
            &candidates,
            &payments,
            &targets,
        )
        .map_err(|e| LegacyCode::Wallet.with_message(e.to_string()))?;
        let (required, incompatible) = required_privacy_policy(&payments, plan.has_pq3_change());
        if !privacy_policy.is_compatible_with(required) {
            return Err(incompatible.into());
        }
        Ok(Self {
            source,
            target,
            candidates,
            payments,
        })
    }

    /// Plans sweeping every candidate (less the fee) to `to`, an Ironwood receiver for coinbase.
    /// Returns the spend and the value it shields.
    pub(super) fn sweep(
        wallet: &DbConnection,
        source: Pq3Address,
        target: BlockHeight,
        candidates: Vec<Pq3SpendCandidate>,
        to: Pq3Recipient,
        privacy_policy: PrivacyPolicy,
    ) -> Result<(Self, Zatoshis), RpcError> {
        let (value, _fee) = pq3_sweep_value::<_, std::convert::Infallible>(
            wallet.params(),
            target,
            &candidates,
            &to,
        )
        .map_err(|e| LegacyCode::Wallet.with_message(e.to_string()))?;
        let payments = vec![Pq3Payment::new(to, value)];
        Ok((
            Self::new(wallet, source, target, candidates, payments, privacy_policy)?,
            value,
        ))
    }
}

/// The account's internal Orchard receiver, used for Ironwood change.
fn placeholder_receiver(
    wallet: &DbConnection,
    source: &Pq3Address,
) -> Result<orchard::Address, RpcError> {
    let account = wallet
        .get_account(source.account())
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
        .ok_or_else(|| LegacyCode::Database.with_static("account vanished"))?;
    let ufvk = account
        .ufvk()
        .ok_or_else(|| LegacyCode::Wallet.with_static("the account has no full viewing key"))?;
    let fvk = ufvk
        .orchard()
        .ok_or_else(|| LegacyCode::Wallet.with_static("the account has no Orchard key"))?;
    Ok(fvk.address_at(0u32, Scope::Internal))
}

/// Decrypts the seed of the source address's account (the wallet must be unlocked).
pub(super) async fn decrypt_seed(
    wallet: &DbConnection,
    keystore: &KeyStore,
    source: &Pq3Address,
) -> Result<(SecretVec<u8>, zip32::AccountId), RpcError> {
    let account = wallet
        .get_account(source.account())
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
        .ok_or_else(|| LegacyCode::Database.with_static("account vanished"))?;
    let derivation = account
        .source()
        .key_derivation()
        .ok_or_else(|| LegacyCode::InvalidAddressOrKey.with_static("the account has no seed"))?;
    let seed = keystore
        .decrypt_seed(derivation.seed_fingerprint())
        .await
        .map_err(|e| match e.kind() {
            crate::error::ErrorKind::Generic if e.to_string() == "Wallet is locked" => {
                LegacyCode::WalletUnlockNeeded.with_message(e.to_string())
            }
            _ => LegacyCode::Database.with_message(e.to_string()),
        })?;
    // Keep the gap limit topped up past outputs found since it was last extended.
    wallet
        .tcash_pq3_reserve_gap(source.account(), &seed)
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?;
    Ok((seed, derivation.account_index()))
}

/// Signs, records and (if configured) broadcasts a planned PQ3 spend.
///
/// The signing key is derived from the seed for this spend only and never logged.
pub(super) async fn run<C: Chain>(
    mut wallet: DbHandle,
    chain: C,
    spend: PlannedPq3Spend,
    seed: SecretVec<u8>,
    account_index: zip32::AccountId,
) -> Result<SendResult, RpcError> {
    let (wallet, tx) = crate::spawn_blocking!("PQ3 spend", move || {
        let params = *wallet.params();
        let usk = UnifiedSpendingKey::from_seed(
            &params,
            secrecy::ExposeSecret::expose_secret(&seed),
            account_index,
        )
        .map_err(|e| LegacyCode::InvalidAddressOrKey.with_message(e.to_string()))?;
        let ufvk = usk.to_unified_full_viewing_key();
        let fvk = ufvk
            .orchard()
            .ok_or_else(|| LegacyCode::Wallet.with_static("the account has no Orchard key"))?;
        let ovk = fvk.to_ovk(Scope::External);
        let targets = Pq3ChangeTargets::new(
            Some((spend.source.alg(), *spend.source.key_hash())),
            fvk.address_at(0u32, Scope::Internal),
        );
        let key = wallet
            .with(|db| db.tcash_pq3_signing_key(&spend.source, &seed))
            .map_err(|e| LegacyCode::Wallet.with_message(e.to_string()))?;
        let anchor = ironwood_anchor(wallet.as_mut())?;
        let prover = LocalTxProver::bundled();
        let built = build_pq3_transaction(
            &params,
            spend.target,
            anchor,
            &spend.candidates,
            &spend.payments,
            &targets,
            Some(&ovk),
            |txout: &pq::TxOut| {
                if txout.key_hash() == &key.key_hash() {
                    Ok(key.clone())
                } else {
                    Err("an input does not belong to the source address")
                }
            },
            UnwrapErr(SysRng),
            &prover,
            &prover,
        )
        .map_err(|e| {
            LegacyCode::Wallet.with_message(format!("Failed to build transaction: {e}"))
        })?;
        let mut bytes = vec![];
        let tx = built.transaction();
        tx.write(&mut bytes)
            .and_then(|()| Transaction::read(&bytes[..], tx.consensus_branch_id()))
            .map_err(|e| LegacyCode::Wallet.with_message(e.to_string()))
            .and_then(|tx| {
                // Recording the transaction marks its PQ3 inputs spent and its outputs to the
                // wallet (PQ3 or Ironwood change) received, as for any wallet transaction.
                decrypt_and_store_transaction(&params, wallet.as_mut(), &tx, None)
                    .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?;
                Ok(tx)
            })
            .map(|tx| (wallet, tx))
    })
    .await
    .map_err(|e| LegacyCode::Wallet.with_message(e.to_string()))??;
    drop(wallet);

    let broadcast = APP.config().external.broadcast();
    if broadcast {
        chain.broadcast_transaction(&tx).await.map_err(|e| {
            LegacyCode::Wallet
                .with_message(format!("SendTransaction: Transaction commit failed:: {e}"))
        })?;
    }
    Ok(SendResult::new(vec![tx.txid()], broadcast))
}

/// The Ironwood anchor at the wallet's anchor height for one confirmation, if the wallet has
/// a checkpoint there.
fn ironwood_anchor(wallet: &mut DbConnection) -> Result<Option<orchard::Anchor>, RpcError> {
    let Some((_, anchor_height)) = wallet
        .get_target_and_anchor_heights(NonZeroU32::MIN)
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?
    else {
        return Ok(None);
    };
    let root = wallet
        .with_ironwood_tree_mut::<_, _, shardtree::error::ShardTreeError<_>>(|tree| {
            tree.root_at_checkpoint_id(&anchor_height)
        })
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?;
    Ok(root.flatten().map(orchard::Anchor::from))
}

#[cfg(test)]
mod tests {
    use transparent::pq;
    use zcash_client_backend::data_api::wallet::tcash_pq3::{Pq3Payment, Pq3Recipient};
    use zcash_protocol::{memo::MemoBytes, value::Zatoshis};

    use super::required_privacy_policy;
    use crate::components::json_rpc::payments::PrivacyPolicy;

    fn ironwood() -> Pq3Payment {
        let sk: orchard::keys::SpendingKey =
            Option::from(orchard::keys::SpendingKey::from_bytes([1; 32])).unwrap();
        let address = orchard::keys::FullViewingKey::from(&sk)
            .address_at(0u32, orchard::keys::Scope::External);
        Pq3Payment::new(
            Pq3Recipient::Ironwood {
                address,
                memo: MemoBytes::empty(),
            },
            Zatoshis::const_from_u64(100_000),
        )
    }

    fn pq3() -> Pq3Payment {
        Pq3Payment::new(
            Pq3Recipient::Pq3 {
                alg: pq::Alg::SlhDsaSha2_128s,
                key_hash: pq::KeyHash::from_bytes([2; pq::KEY_HASH_LEN]),
            },
            Zatoshis::const_from_u64(100_000),
        )
    }

    /// Spending PQ3 always reveals the sender; a transparent (PQ3) output, payment or change,
    /// makes the transaction fully transparent.
    #[test]
    fn pq3_spends_require_revealed_senders_or_full_transparency() {
        assert_eq!(
            required_privacy_policy(&[ironwood()], false).0,
            PrivacyPolicy::AllowRevealedSenders
        );
        assert_eq!(
            required_privacy_policy(&[ironwood()], true).0,
            PrivacyPolicy::AllowFullyTransparent
        );
        assert_eq!(
            required_privacy_policy(&[pq3()], false).0,
            PrivacyPolicy::AllowFullyTransparent
        );
        assert!(
            !PrivacyPolicy::FullPrivacy.is_compatible_with(PrivacyPolicy::AllowRevealedSenders)
        );
    }
}
