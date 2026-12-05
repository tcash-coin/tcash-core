//! TCASH PQ3 consensus rules and SLH-DSA verification (PQ-Z2; PLAN-PQ3-SPEC §2.3, §3, §5.3).
//!
//! Every PQ3 input's signature is checked on the block and mempool paths. Each test that makes
//! an invalid spend checks both verifiers.

use std::{collections::HashMap, convert::Infallible, sync::Arc};

use chrono::{DateTime, Utc};
use tokio::time::timeout;
use tower::{service_fn, ServiceExt};

use zcash_protocol::consensus::BranchId;
use zcash_transparent::pq::{self, SpendError};
use zebra_chain::{
    amount::{Amount, NonNegative},
    block::Height,
    parameters::{Network, NetworkUpgrade},
    transaction::{
        pq_test_key, Hash, LockTime, PqTestSpend, TcashPqTestTx, Transaction, TransparentSigningKey,
    },
    transparent::{self, PqLock},
};
use zebra_state as zs;

use crate::error::TransactionError;

use super::{
    super::{
        check, BlockRequest, BlockResponse, BlockTxVerifier, MempoolRequest, MempoolResponse,
        MempoolTxVerifier,
    },
    test_timeout,
};

/// The height transactions are verified at: TcashPq is active from height 1 on TCASH Regtest.
const HEIGHT: Height = Height(2);

/// The value of each spent output in these tests.
const SPENT_VALUE: i64 = 10_000_000;

/// The fee these tests pay: more than the PQ3 conventional fee (PLAN-PQ3-SPEC §7).
const FEE: i64 = 300_000;

fn network() -> Network {
    let network = Network::new_tcash_regtest();
    assert_eq!(
        NetworkUpgrade::current(&network, HEIGHT),
        NetworkUpgrade::TcashPq
    );
    network
}

fn amount(zatoshis: i64) -> Amount<NonNegative> {
    Amount::try_from(zatoshis).expect("valid amount")
}

fn outpoint(byte: u8, index: u32) -> transparent::OutPoint {
    transparent::OutPoint {
        hash: Hash([byte; 32]),
        index,
    }
}

/// A PQ3 UTXO paying `value` to `key`, created at height 1 by a non-coinbase transaction.
fn pq_utxo(key: &pq::SigningKey, value: i64) -> transparent::Utxo {
    transparent::Utxo::new_pq(amount(value), PqLock::of_key(key), Height(1), false)
}

/// A legacy P2PKH UTXO paying `value` to `key`.
fn legacy_utxo(network: &Network, key: &TransparentSigningKey, value: i64) -> transparent::Utxo {
    transparent::Utxo::new(
        transparent::Output::new(amount(value), key.address(network.kind()).script()),
        Height(1),
        false,
    )
}

/// The UTXOs that test transactions can spend.
type Utxos = HashMap<transparent::OutPoint, transparent::Utxo>;

/// Verifies `tx` in a block at [`HEIGHT`], with `utxos` as UTXOs created earlier in the block.
async fn verify_in_block(
    network: &Network,
    tx: &Transaction,
    utxos: &Utxos,
) -> Result<BlockResponse, TransactionError> {
    let known_utxos = utxos
        .iter()
        .map(|(outpoint, utxo)| {
            (
                *outpoint,
                transparent::OrderedUtxo {
                    utxo: utxo.clone(),
                    tx_index_in_block: 0,
                },
            )
        })
        .collect();
    let unreachable_state =
        service_fn(|_| async { unreachable!("every spent UTXO is known to the block") });
    let tx = Arc::new(tx.clone());
    timeout(
        test_timeout(),
        BlockTxVerifier::new(network, unreachable_state).oneshot(BlockRequest {
            transaction_hash: tx.hash(),
            transaction: tx,
            known_utxos: Arc::new(known_utxos),
            height: HEIGHT,
            time: DateTime::<Utc>::MAX_UTC,
        }),
    )
    .await
    .expect("the block verifier completes")
}

/// Verifies `tx` for the mempool at next height [`HEIGHT`], with `utxos` in the best chain.
async fn verify_in_mempool(
    network: &Network,
    tx: &Transaction,
    utxos: &Utxos,
) -> Result<MempoolResponse, TransactionError> {
    let utxos = Arc::new(utxos.clone());
    let state = service_fn(move |request: zs::Request| {
        let utxos = utxos.clone();
        async move {
            Ok::<_, Infallible>(match request {
                zs::Request::UnspentBestChainUtxo(outpoint) => {
                    zs::Response::UnspentBestChainUtxo(utxos.get(&outpoint).cloned())
                }
                zs::Request::CheckBestChainTipNullifiersAndAnchors(_) => {
                    zs::Response::ValidBestChainTipNullifiersAndAnchors
                }
                other => unreachable!("unexpected state request {other:?}"),
            })
        }
    })
    .map_err(|never| match never {});
    let tx = Arc::new(tx.clone());
    timeout(
        test_timeout(),
        MempoolTxVerifier::new_for_tests(network, state).oneshot(MempoolRequest {
            transaction: tx.into(),
            height: HEIGHT,
        }),
    )
    .await
    .expect("the mempool verifier completes")
}

/// Asserts that `tx` is rejected with `expected` in a block and in the mempool.
async fn assert_rejected_everywhere(
    network: &Network,
    tx: &Transaction,
    utxos: &Utxos,
    expected: TransactionError,
    what: &str,
) {
    assert_eq!(
        verify_in_block(network, tx, utxos).await.map(|_| ()),
        Err(expected.clone()),
        "block: {what}"
    );
    assert_eq!(
        verify_in_mempool(network, tx, utxos).await.map(|_| ()),
        Err(expected),
        "mempool: {what}"
    );
}

fn pq_spend_error(error: SpendError) -> TransactionError {
    TransactionError::PqSpend {
        pq_input_index: 0,
        error,
    }
}

/// A PQ3 → PQ3 + legacy transfer: spends `SPENT_VALUE` from `spender`'s PQ3 output, pays a PQ3
/// output to `recipient` and a legacy output to `legacy`, and pays [`FEE`].
struct Transfer {
    network: Network,
    spender: pq::SigningKey,
    recipient: pq::SigningKey,
    legacy: TransparentSigningKey,
    spend: PqTestSpend,
    utxos: Utxos,
}

impl Transfer {
    fn new() -> Self {
        let network = network();
        let spender = pq_test_key(1);
        let recipient = pq_test_key(2);
        let legacy = TransparentSigningKey::random();
        let spend = PqTestSpend {
            key: spender.clone(),
            outpoint: outpoint(0x51, 3),
            value: amount(SPENT_VALUE),
        };
        let utxos = HashMap::from([(spend.outpoint, pq_utxo(&spender, SPENT_VALUE))]);
        Transfer {
            network,
            spender,
            recipient,
            legacy,
            spend,
            utxos,
        }
    }

    fn pq_outputs(&self) -> [(PqLock, Amount<NonNegative>); 1] {
        [(PqLock::of_key(&self.recipient), amount(6_000_000))]
    }

    fn legacy_outputs(&self) -> [(transparent::Address, Amount<NonNegative>); 1] {
        [(
            self.legacy.address(self.network.kind()),
            amount(SPENT_VALUE - 6_000_000 - FEE),
        )]
    }

    /// Builds the transfer, signing under `branch_id` with `signer`.
    fn build_with(
        &self,
        branch_id: BranchId,
        signer: impl Fn(usize, &pq::SigningKey, &[u8; 32]) -> pq::Witness,
    ) -> Transaction {
        let pq_inputs = [self.spend.clone()];
        let pq_outputs = self.pq_outputs();
        let legacy_outputs = self.legacy_outputs();
        Transaction::signed_tcash_pq_with(
            HEIGHT,
            &TcashPqTestTx {
                pq_inputs: &pq_inputs,
                pq_outputs: &pq_outputs,
                legacy_outputs: &legacy_outputs,
                ..Default::default()
            },
            branch_id,
            signer,
        )
        .expect("the transfer builds")
    }

    fn build(&self) -> Transaction {
        self.build_with(BranchId::TcashPq, |_, key, sighash| {
            key.sign(sighash, &[7; 16])
        })
    }
}

/// A valid PQ3 spend verifies in a block and in the mempool, and its fee counts PQ3 inputs and
/// outputs (the fee that the block's coinbase may claim, on the full block path and on the path
/// that reuses mempool verifications, audit FA-02).
#[tokio::test]
async fn pq_spend_verifies_in_block_and_mempool() {
    let _init_guard = zebra_test::init();

    let transfer = Transfer::new();
    let tx = transfer.build();
    assert!(tx.has_pq_inputs() && tx.has_pq_outputs());

    let block = verify_in_block(&transfer.network, &tx, &transfer.utxos)
        .await
        .expect("a valid PQ3 spend verifies in a block");
    assert_eq!(block.miner_fee, Some(amount(FEE)));
    // Only the legacy P2PKH output's OP_CHECKSIG counts: PQ3 inputs and outputs count none.
    assert_eq!(block.sigops, 1, "PQ3 inputs and outputs count no sigops");

    let mempool = verify_in_mempool(&transfer.network, &tx, &transfer.utxos)
        .await
        .expect("a valid PQ3 spend verifies in the mempool");
    assert_eq!(mempool.transaction.miner_fee, amount(FEE));
}

/// Mutation tests (PLAN-PQ3-SPEC §3 rule 6, §5.3): the wrong key, a hash type other than
/// `SIGHASH_ALL`, a signature for another branch ID, and a change to any output, amount or
/// sequence after signing are each rejected by the block and mempool verifiers.
#[tokio::test]
async fn invalid_pq_spends_are_rejected() {
    let _init_guard = zebra_test::init();

    let transfer = Transfer::new();
    let network = &transfer.network;
    let valid = transfer.build();
    let other_key = pq_test_key(9);

    // The wrong key: another key's public key and signature.
    let wrong_key = transfer.build_with(BranchId::TcashPq, |_, _, sighash| {
        other_key.sign(sighash, &[7; 16])
    });
    assert_rejected_everywhere(
        network,
        &wrong_key,
        &transfer.utxos,
        pq_spend_error(SpendError::KeyHashMismatch),
        "another key",
    )
    .await;

    // The right public key with another key's signature.
    let forged = transfer.build_with(BranchId::TcashPq, |_, key, sighash| {
        let forged = other_key.sign(sighash, &[7; 16]);
        pq::Witness::from_parts(
            key.alg(),
            key.public_key(),
            forged.signature().to_vec(),
            pq::SIGHASH_ALL,
        )
        .expect("valid lengths")
    });
    assert_rejected_everywhere(
        network,
        &forged,
        &transfer.utxos,
        pq_spend_error(SpendError::InvalidSignature),
        "signature by another key",
    )
    .await;

    // Any hash type other than SIGHASH_ALL, over a valid signature.
    for sighash_type in [0x00, 0x02, 0x03, 0x81, 0xff] {
        let relabelled = transfer.build_with(BranchId::TcashPq, |_, key, sighash| {
            let witness = key.sign(sighash, &[7; 16]);
            pq::Witness::from_parts(
                key.alg(),
                witness.public_key().to_vec(),
                witness.signature().to_vec(),
                sighash_type,
            )
            .expect("valid lengths")
        });
        assert_rejected_everywhere(
            network,
            &relabelled,
            &transfer.utxos,
            pq_spend_error(SpendError::UnsupportedSighashType),
            &format!("sighash type {sighash_type:#04x}"),
        )
        .await;
    }

    // Signed for another branch ID, carrying TcashPq's.
    for branch_id in [BranchId::TcashNu7, BranchId::Nu6_3] {
        let other_branch =
            transfer.build_with(branch_id, |_, key, sighash| key.sign(sighash, &[7; 16]));
        assert_eq!(
            other_branch.embedded_branch_id(),
            valid.embedded_branch_id()
        );
        assert_rejected_everywhere(
            network,
            &other_branch,
            &transfer.utxos,
            pq_spend_error(SpendError::InvalidSignature),
            &format!("signed for {branch_id:?}"),
        )
        .await;
    }

    // Changes after signing: a PQ3 output's value and key hash, the legacy output's value, and
    // the PQ3 input's sequence number.
    let mutations: [(&str, Transaction); 4] = [
        (
            "PQ3 output value",
            valid.with_tcash_bundles_mapped(|_, pq_bundle| {
                let bundle = pq_bundle.take().expect("PQ3 bundle");
                let out = &bundle.vout()[0];
                let vout = vec![pq::TxOut::new(
                    (out.value() - zcash_protocol::value::Zatoshis::const_from_u64(1))
                        .expect("positive"),
                    out.alg(),
                    *out.key_hash(),
                )];
                *pq_bundle = pq::Bundle::from_parts(bundle.vin().to_vec(), vout, pq::Authorized);
            }),
        ),
        (
            "PQ3 output key hash",
            valid.with_tcash_bundles_mapped(|_, pq_bundle| {
                let bundle = pq_bundle.take().expect("PQ3 bundle");
                let out = &bundle.vout()[0];
                let vout = vec![pq::TxOut::new(out.value(), out.alg(), other_key.key_hash())];
                *pq_bundle = pq::Bundle::from_parts(bundle.vin().to_vec(), vout, pq::Authorized);
            }),
        ),
        (
            "legacy output value",
            valid.with_tcash_bundles_mapped(|transparent_bundle, _| {
                let bundle = transparent_bundle.as_mut().expect("legacy bundle");
                let out = &bundle.vout[0];
                bundle.vout[0] = zcash_transparent::bundle::TxOut::new(
                    (out.value() - zcash_protocol::value::Zatoshis::const_from_u64(1))
                        .expect("positive"),
                    out.script_pubkey().clone(),
                );
            }),
        ),
        (
            "PQ3 input sequence",
            valid.with_tcash_bundles_mapped(|_, pq_bundle| {
                let bundle = pq_bundle.take().expect("PQ3 bundle");
                let txin = &bundle.vin()[0];
                let vin = vec![pq::TxIn::from_parts(
                    txin.prevout().clone(),
                    txin.sequence() - 1,
                    txin.alg(),
                    txin.witness().clone(),
                )];
                *pq_bundle = pq::Bundle::from_parts(vin, bundle.vout().to_vec(), pq::Authorized);
            }),
        ),
    ];
    for (what, mutated) in mutations {
        assert_ne!(mutated.hash(), valid.hash(), "{what}");
        assert_rejected_everywhere(
            network,
            &mutated,
            &transfer.utxos,
            pq_spend_error(SpendError::InvalidSignature),
            what,
        )
        .await;
    }

    // The spent amount differs from the one signed: the UTXO holds one more zatoshi.
    let mut wrong_amount = transfer.utxos.clone();
    wrong_amount.insert(
        transfer.spend.outpoint,
        pq_utxo(&transfer.spender, SPENT_VALUE + 1),
    );
    assert_rejected_everywhere(
        network,
        &valid,
        &wrong_amount,
        pq_spend_error(SpendError::InvalidSignature),
        "spent amount",
    )
    .await;

    // A UTXO paying the right key hash under another algorithm is impossible to express (only
    // one algorithm is defined, and unknown algorithms don't parse), so the algorithm check is
    // covered by librustzcash's `verify_spend` tests.

    // The valid spend still verifies.
    verify_in_block(network, &valid, &transfer.utxos)
        .await
        .expect("valid");
}

/// Invariant I15 on the verifier: a legacy input's signature commits to the PQ3 outputs, and to
/// the outputs spent by PQ3 inputs.
#[tokio::test]
async fn legacy_signatures_commit_to_pq3_data() {
    let _init_guard = zebra_test::init();

    let network = network();
    let legacy_key = TransparentSigningKey::random();
    let recipient = pq_test_key(3);
    let legacy_prevout = outpoint(0x61, 0);
    let legacy_spent = legacy_utxo(&network, &legacy_key, SPENT_VALUE);
    let legacy_inputs = [(legacy_prevout, legacy_spent.output.clone())];
    let pq_outputs = [(PqLock::of_key(&recipient), amount(SPENT_VALUE - FEE))];
    let utxos = HashMap::from([(legacy_prevout, legacy_spent)]);

    // Legacy → PQ3 (the shape of a sweep to a PQ3 address).
    let tx = Transaction::signed_tcash_pq(
        &network,
        HEIGHT,
        &TcashPqTestTx {
            legacy_key: Some(&legacy_key),
            legacy_inputs: &legacy_inputs,
            pq_outputs: &pq_outputs,
            ..Default::default()
        },
    )
    .expect("builds");
    verify_in_block(&network, &tx, &utxos)
        .await
        .expect("a legacy → PQ3 transfer verifies");
    verify_in_mempool(&network, &tx, &utxos)
        .await
        .expect("a legacy → PQ3 transfer verifies");

    // Redirecting the PQ3 output to another key invalidates the legacy signature.
    let redirected = tx.with_tcash_bundles_mapped(|_, pq_bundle| {
        let bundle = pq_bundle.take().expect("PQ3 bundle");
        let out = &bundle.vout()[0];
        let vout = vec![pq::TxOut::new(
            out.value(),
            out.alg(),
            pq_test_key(4).key_hash(),
        )];
        *pq_bundle = pq::Bundle::from_parts(Vec::new(), vout, pq::Authorized);
    });
    for result in [
        verify_in_block(&network, &redirected, &utxos)
            .await
            .map(|_| ()),
        verify_in_mempool(&network, &redirected, &utxos)
            .await
            .map(|_| ()),
    ] {
        assert!(
            matches!(result, Err(TransactionError::Script(_))),
            "{result:?}"
        );
    }

    // Mixed legacy + PQ3 inputs: if the PQ3 spent amount differs from the signed one, the legacy
    // signature fails too, so the transaction is rejected whichever check finishes first.
    let pq_key = pq_test_key(5);
    let pq_spend = PqTestSpend {
        key: pq_key.clone(),
        outpoint: outpoint(0x62, 1),
        value: amount(SPENT_VALUE),
    };
    let mut utxos = utxos;
    utxos.insert(pq_spend.outpoint, pq_utxo(&pq_key, SPENT_VALUE));
    let pq_inputs = [pq_spend.clone()];
    let pq_outputs = [(PqLock::of_key(&recipient), amount(2 * SPENT_VALUE - FEE))];
    let mixed = Transaction::signed_tcash_pq(
        &network,
        HEIGHT,
        &TcashPqTestTx {
            legacy_key: Some(&legacy_key),
            legacy_inputs: &legacy_inputs,
            pq_inputs: &pq_inputs,
            pq_outputs: &pq_outputs,
            ..Default::default()
        },
    )
    .expect("builds");
    let block = verify_in_block(&network, &mixed, &utxos)
        .await
        .expect("a mixed legacy + PQ3 spend verifies");
    assert_eq!(block.miner_fee, Some(amount(FEE)));
    verify_in_mempool(&network, &mixed, &utxos)
        .await
        .expect("a mixed legacy + PQ3 spend verifies");

    utxos.insert(pq_spend.outpoint, pq_utxo(&pq_key, SPENT_VALUE - 1));
    for result in [
        verify_in_block(&network, &mixed, &utxos).await.map(|_| ()),
        verify_in_mempool(&network, &mixed, &utxos)
            .await
            .map(|_| ()),
    ] {
        assert!(
            matches!(
                result,
                Err(TransactionError::Script(_) | TransactionError::PqSpend { .. })
            ),
            "{result:?}"
        );
    }
}

/// PLAN-PQ3-SPEC §2.3: a legacy input can't spend a PQ3 output, and a PQ3 input can't spend a
/// legacy output, on either path.
#[tokio::test]
async fn spend_kind_mismatch_is_rejected() {
    let _init_guard = zebra_test::init();

    let network = network();
    let legacy_key = TransparentSigningKey::random();
    let pq_key = pq_test_key(6);
    let target = outpoint(0x71, 0);

    // A PQ3 input spending a legacy output.
    let pq_inputs = [PqTestSpend {
        key: pq_key.clone(),
        outpoint: target,
        value: amount(SPENT_VALUE),
    }];
    let pq_outputs = [(PqLock::of_key(&pq_key), amount(SPENT_VALUE - FEE))];
    let tx = Transaction::signed_tcash_pq(
        &network,
        HEIGHT,
        &TcashPqTestTx {
            pq_inputs: &pq_inputs,
            pq_outputs: &pq_outputs,
            ..Default::default()
        },
    )
    .expect("builds");
    let utxos = HashMap::from([(target, legacy_utxo(&network, &legacy_key, SPENT_VALUE))]);
    assert_rejected_everywhere(
        &network,
        &tx,
        &utxos,
        TransactionError::TransparentSpendKindMismatch {
            outpoint: target,
            spent_is_pq: false,
        },
        "PQ3 input, legacy output",
    )
    .await;

    // A legacy input spending a PQ3 output.
    let legacy_inputs = [(
        target,
        transparent::Output::new(
            amount(SPENT_VALUE),
            legacy_key.address(network.kind()).script(),
        ),
    )];
    let tx = Transaction::signed_tcash_pq(
        &network,
        HEIGHT,
        &TcashPqTestTx {
            legacy_key: Some(&legacy_key),
            legacy_inputs: &legacy_inputs,
            pq_outputs: &pq_outputs,
            ..Default::default()
        },
    )
    .expect("builds");
    let utxos = HashMap::from([(target, pq_utxo(&pq_key, SPENT_VALUE))]);
    assert_rejected_everywhere(
        &network,
        &tx,
        &utxos,
        TransactionError::TransparentSpendKindMismatch {
            outpoint: target,
            spent_is_pq: true,
        },
        "legacy input, PQ3 output",
    )
    .await;
}

/// The mempool doesn't chain unconfirmed PQ3 outputs: a PQ3 input must spend an output in the
/// best chain (policy).
#[tokio::test]
async fn mempool_pq_inputs_must_spend_chain_outputs() {
    let _init_guard = zebra_test::init();

    let transfer = Transfer::new();
    let tx = transfer.build();
    assert_eq!(
        verify_in_mempool(&transfer.network, &tx, &HashMap::new())
            .await
            .map(|_| ()),
        Err(TransactionError::TransparentInputNotFound)
    );
}

/// PLAN-PQ3-SPEC §3 rules 2, 4, 5 and 8 in the shared checks.
#[test]
fn pq3_structural_rules() {
    let _init_guard = zebra_test::init();

    let key = pq_test_key(8);
    let lock = PqLock::of_key(&key);
    let pq_in = |prevout: transparent::OutPoint, sequence: u32| {
        let witness = pq::Witness::from_parts(
            key.alg(),
            key.public_key(),
            vec![0; key.alg().signature_len()],
            pq::SIGHASH_ALL,
        )
        .expect("valid lengths");
        pq::TxIn::from_parts(
            zcash_transparent::bundle::OutPoint::new(prevout.hash.0, prevout.index),
            sequence,
            key.alg(),
            witness,
        )
    };
    let bundle = |vin: Vec<pq::TxIn<pq::Authorized>>, outputs: usize| {
        pq::Bundle::from_parts(
            vin,
            vec![lock.to_tx_out(amount(1_000)); outputs],
            pq::Authorized,
        )
    };
    let legacy_input = |prevout| transparent::Input::PrevOut {
        outpoint: prevout,
        unlock_script: transparent::Script::new(&[]),
        sequence: u32::MAX,
    };
    let legacy_output = transparent::Output::new(amount(1_000), transparent::Script::new(&[]));
    let a = outpoint(0x81, 0);
    let b = outpoint(0x82, 0);

    // Rule 4: PQ3 inputs and outputs count as transparent inputs and outputs.
    let pq_only = Transaction::test_tcash(
        vec![],
        vec![],
        bundle(vec![pq_in(a, u32::MAX)], 1),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(check::has_inputs_and_outputs(&pq_only), Ok(()));
    let no_outputs = Transaction::test_tcash(
        vec![],
        vec![],
        bundle(vec![pq_in(a, u32::MAX)], 0),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(
        check::has_inputs_and_outputs(&no_outputs),
        Err(TransactionError::NoOutputs)
    );
    let no_inputs = Transaction::test_tcash(
        vec![],
        vec![],
        bundle(vec![], 1),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(
        check::has_inputs_and_outputs(&no_inputs),
        Err(TransactionError::NoInputs)
    );

    // Rule 5: no outpoint twice across legacy and PQ3 inputs.
    let duplicate = Transaction::test_tcash(
        vec![legacy_input(a)],
        vec![legacy_output.clone()],
        bundle(vec![pq_in(a, u32::MAX)], 0),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(
        check::spend_conflicts(&duplicate),
        Err(TransactionError::DuplicateTransparentSpend(a))
    );
    let twice_pq = Transaction::test_tcash(
        vec![],
        vec![],
        bundle(vec![pq_in(a, u32::MAX), pq_in(a, u32::MAX)], 1),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(
        check::spend_conflicts(&twice_pq),
        Err(TransactionError::DuplicateTransparentSpend(a))
    );
    let distinct = Transaction::test_tcash(
        vec![legacy_input(a)],
        vec![legacy_output.clone()],
        bundle(vec![pq_in(b, u32::MAX)], 0),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(check::spend_conflicts(&distinct), Ok(()));

    // Rule 8: the lock time is enforced unless every legacy and PQ3 input is final.
    let lock_height = Height(10);
    for (pq_sequence, expected) in [
        (u32::MAX, Ok(())),
        (
            0,
            Err(TransactionError::LockedUntilAfterBlockHeight(lock_height)),
        ),
    ] {
        let tx = Transaction::test_tcash(
            vec![legacy_input(a)],
            vec![legacy_output.clone()],
            bundle(vec![pq_in(b, pq_sequence)], 0),
            LockTime::Height(lock_height),
            Height(100),
        );
        assert_eq!(
            check::lock_time_has_passed(&tx, Height(5), None),
            expected,
            "PQ3 sequence {pq_sequence:#x}"
        );
        assert_eq!(check::lock_time_has_passed(&tx, Height(11), None), Ok(()));
    }

    // Rule 2: a coinbase transaction has no PQ3 inputs, but may have PQ3 outputs.
    let coinbase_input = transparent::Input::Coinbase {
        height: HEIGHT,
        data: vec![0],
        sequence: u32::MAX,
    };
    let coinbase_with_pq_input = Transaction::test_tcash(
        vec![coinbase_input.clone()],
        vec![legacy_output.clone()],
        bundle(vec![pq_in(a, u32::MAX)], 0),
        LockTime::unlocked(),
        Height(100),
    );
    assert!(coinbase_with_pq_input.is_coinbase());
    assert_eq!(
        check::coinbase_tx_no_prevout_joinsplit_spend(&coinbase_with_pq_input),
        Err(TransactionError::CoinbaseHasPqInput)
    );
    let coinbase_with_pq_output = Transaction::test_tcash(
        vec![coinbase_input],
        vec![],
        bundle(vec![], 1),
        LockTime::unlocked(),
        Height(100),
    );
    assert!(coinbase_with_pq_output.is_coinbase());
    assert_eq!(
        check::coinbase_tx_no_prevout_joinsplit_spend(&coinbase_with_pq_output),
        Ok(())
    );
}

/// A coinbase transaction with a PQ3 input is rejected by the block verifier.
#[tokio::test]
async fn coinbase_with_pq_input_is_rejected_in_block() {
    let _init_guard = zebra_test::init();

    let network = network();
    let key = pq_test_key(10);
    let witness = pq::Witness::from_parts(
        key.alg(),
        key.public_key(),
        vec![0; key.alg().signature_len()],
        pq::SIGHASH_ALL,
    )
    .expect("valid lengths");
    let coinbase = Transaction::test_tcash(
        vec![transparent::Input::Coinbase {
            height: HEIGHT,
            data: vec![0],
            sequence: u32::MAX,
        }],
        vec![transparent::Output::new(
            amount(1_000),
            transparent::Script::new(&[]),
        )],
        pq::Bundle::from_parts(
            vec![pq::TxIn::from_parts(
                zcash_transparent::bundle::OutPoint::new([0x91; 32], 0),
                u32::MAX,
                key.alg(),
                witness,
            )],
            vec![],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        HEIGHT,
    );
    assert_eq!(
        verify_in_block(&network, &coinbase, &HashMap::new())
            .await
            .map(|_| ()),
        Err(TransactionError::CoinbaseHasPqInput)
    );
}

/// PLAN-PQ3-SPEC §3 rules 2 and 3: a PQ3 coinbase output matures after 100 blocks, like a legacy
/// one, and P6 applies to transactions that spend it (they can't have legacy or PQ3 outputs).
#[test]
fn pq_coinbase_outputs_mature_and_must_be_shielded() {
    let _init_guard = zebra_test::init();

    let network = network();
    let key = pq_test_key(11);
    let prevout = outpoint(0xa1, 0);
    let created = Height(10);
    let coinbase_utxo =
        transparent::Utxo::new_pq(amount(1_000), PqLock::of_key(&key), created, true);
    let spent_utxos = HashMap::from([(prevout, coinbase_utxo)]);

    let witness = pq::Witness::from_parts(
        key.alg(),
        key.public_key(),
        vec![0; key.alg().signature_len()],
        pq::SIGHASH_ALL,
    )
    .expect("valid lengths");
    let spend = |pq_outputs: usize| {
        Transaction::test_tcash(
            vec![],
            vec![],
            pq::Bundle::from_parts(
                vec![pq::TxIn::from_parts(
                    zcash_transparent::bundle::OutPoint::new(prevout.hash.0, prevout.index),
                    u32::MAX,
                    key.alg(),
                    witness.clone(),
                )],
                vec![PqLock::of_key(&key).to_tx_out(amount(500)); pq_outputs],
                pq::Authorized,
            ),
            LockTime::unlocked(),
            Height(1_000),
        )
    };
    let maturity = |tx: &Transaction, height: Height| {
        check::tx_transparent_coinbase_spends_maturity(
            &network,
            tx,
            height,
            Arc::new(HashMap::new()),
            &spent_utxos,
        )
    };

    // No transparent outputs (a shielding spend): maturity 99 vs 100.
    let shielding = spend(0);
    assert!(matches!(
        maturity(&shielding, Height(created.0 + 99)),
        Err(TransactionError::ValidateContextError(_))
            | Err(TransactionError::ImmatureTransparentCoinbaseSpend { .. })
    ));
    assert_eq!(maturity(&shielding, Height(created.0 + 100)), Ok(()));

    // P6: a PQ3 output makes the spend unshielded.
    let unshielded = spend(1);
    assert!(matches!(
        maturity(&unshielded, Height(created.0 + 100)),
        Err(TransactionError::ValidateContextError(_))
            | Err(TransactionError::UnshieldedTransparentCoinbaseSpend { .. })
    ));
}

/// PLAN P26 (1), PLAN-PQ3-SPEC §7: the librustzcash builder's standard ZIP 317 rule pays Zebra's
/// relay fee on TCASH, so a builder-made 1-in-2-out PQ3 transfer pays exactly the mempool
/// minimum, 53 logical actions × 400 = 21,200 zatoshis, and is accepted; one zatoshi less is
/// rejected for unpaid actions.
#[tokio::test]
async fn builder_pq3_transfer_pays_exactly_the_mempool_minimum() {
    use rand::{rngs::StdRng, SeedableRng};
    use zcash_primitives::transaction::{
        builder::{BuildConfig, Builder, BundlePadding},
        fees::{fixed, zip317},
    };
    use zcash_protocol::value::Zatoshis;
    use zcash_transparent::{builder::TransparentSigningSet, bundle::OutPoint};
    use zebra_chain::serialization::ZcashDeserializeInto;

    let _init_guard = zebra_test::init();

    let network = network();
    let sender = pq_test_key(1);
    let recipient = pq_test_key(2);
    let prev = outpoint(0x52, 0);
    let utxos = HashMap::from([(prev, pq_utxo(&sender, SPENT_VALUE))]);
    let spent = PqLock::of_key(&sender).to_tx_out(amount(SPENT_VALUE));
    const PAYMENT: u64 = 6_000_000;

    let builder = |change: u64| {
        let mut builder = Builder::new(
            &network,
            HEIGHT.into(),
            BuildConfig::Standard {
                sapling_anchor: None,
                orchard_anchor: None,
                ironwood_anchor: None,
                orchard_padding: BundlePadding::DEFAULT,
                ironwood_padding: BundlePadding::DEFAULT,
            },
        );
        builder
            .add_pq_input::<Infallible>(
                sender.clone(),
                OutPoint::new(prev.hash.0, prev.index),
                spent.clone(),
            )
            .expect("the key owns the spent output");
        for (key, value) in [(&recipient, PAYMENT), (&sender, change)] {
            builder
                .add_pq_output::<Infallible>(
                    Zatoshis::from_u64(value).expect("valid amount"),
                    pq::Alg::SlhDsaSha2_128s,
                    key.key_hash(),
                )
                .expect("TcashPq is active");
        }
        builder
    };
    let build = |fee: u64, rule: &dyn Fn(Builder<&Network, ()>) -> Transaction| {
        rule(builder(SPENT_VALUE as u64 - PAYMENT - fee))
    };
    let to_zebra = |tx: &zcash_primitives::transaction::Transaction| -> Transaction {
        let mut bytes = Vec::new();
        tx.write(&mut bytes).expect("the transaction serializes");
        bytes
            .zcash_deserialize_into()
            .expect("Zebra parses the transaction")
    };
    let prover = crate::sapling_prover();

    let standard_fee = builder(0)
        .get_fee(&zip317::FeeRule::standard())
        .expect("the fee can be computed")
        .into_u64();
    assert_eq!(standard_fee, 21_200, "53 logical actions at 400 zatoshis");
    assert_eq!(
        standard_fee,
        zebra_chain::transaction::zip317::MARGINAL_FEE * 53
    );

    let standard = build(standard_fee, &|builder| {
        let built = builder
            .build(
                &TransparentSigningSet::new(),
                &[],
                &[],
                StdRng::from_seed([0x5e; 32]),
                prover,
                prover,
                &zip317::FeeRule::standard(),
            )
            .expect("the transfer builds");
        to_zebra(built.transaction())
    });
    assert_eq!(
        zebra_chain::transaction::zip317::conventional_actions(&standard),
        53
    );
    let accepted = verify_in_mempool(&network, &standard, &utxos)
        .await
        .expect("the builder's fee is enough for the mempool");
    assert_eq!(accepted.transaction.miner_fee, amount(21_200));
    assert_eq!(accepted.transaction.unpaid_actions, 0);

    let underpaid_fee = standard_fee - 1;
    let underpaid = build(underpaid_fee, &|builder| {
        let rule =
            fixed::FeeRule::non_standard(Zatoshis::from_u64(underpaid_fee).expect("valid amount"));
        let built = builder
            .build(
                &TransparentSigningSet::new(),
                &[],
                &[],
                StdRng::from_seed([0x5e; 32]),
                prover,
                prover,
                &rule,
            )
            .expect("the transfer builds");
        to_zebra(built.transaction())
    });
    assert_eq!(
        verify_in_mempool(&network, &underpaid, &utxos)
            .await
            .map(|_| ()),
        Err(TransactionError::Zip317(
            zebra_chain::transaction::zip317::Error::UnpaidActions
        ))
    );
}
