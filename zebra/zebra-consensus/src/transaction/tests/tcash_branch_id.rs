//! TCASH (PLAN P2, I11): the consensus branch ID rule.
//!
//! On TCASH networks every V5/V6 transaction must carry TCASH's NU7 branch ID, and signatures must
//! commit to it. On Zcash networks TCASH's branch ID is rejected.

use std::{collections::HashMap, convert::Infallible, sync::Arc};

use chrono::{DateTime, Utc};
use orchard::{
    keys::{FullViewingKey, Scope, SpendAuthorizingKey, SpendingKey},
    note::{NoteVersion, RandomSeed, Rho},
    tree::{MerkleHashOrchard, MerklePath},
    value::NoteValue,
    Anchor, Note,
};
use rand::{rngs::StdRng, SeedableRng};
use tokio::time::timeout;
use tower::{service_fn, ServiceExt};

use zcash_primitives::transaction::{
    builder::{BuildConfig, Builder, BundlePadding},
    fees::zip317,
};
use zcash_protocol::{consensus::BranchId, memo::MemoBytes, value::Zatoshis};
use zcash_transparent::builder::TransparentSigningSet;
use zebra_chain::{
    amount::Amount,
    block::Height,
    parameters::{
        testnet::{ConfiguredActivationHeights, RegtestParameters},
        ConsensusBranchId, Network, NetworkUpgrade,
    },
    serialization::ZcashDeserializeInto,
    transaction::{Hash, HashType, LockTime, SigHash, Transaction, TransparentSigningKey},
    transparent,
};

use crate::{error::TransactionError, BoxError};

use super::{
    super::{check, BlockRequest, BlockTxVerifier, MempoolRequest, MempoolTxVerifier},
    mock_transparent_transfer, test_timeout,
};

/// The height at which transactions are verified. Every network upgrade up to NU7 is active
/// there on the TCASH networks and on [`zcash_regtest_with_nu7`].
const HEIGHT: Height = Height(2);

/// A Zcash Regtest with every network upgrade up to NU7 active from height 1.
fn zcash_regtest_with_nu7() -> Network {
    Network::new_regtest(RegtestParameters {
        activation_heights: ConfiguredActivationHeights {
            nu7: Some(1),
            ..Default::default()
        },
        ..Default::default()
    })
}

/// A TCASH network in its NU7 epoch at [`HEIGHT`]: TCASH Regtest with `TcashPq` activating
/// later. TCASH Mainnet, Testnet and default Regtest activate `TcashPq` with NU7 at height 1,
/// so their NU7 epoch is empty.
fn tcash_nu7_epoch_network() -> Network {
    Network::new_tcash_regtest_with_tcash_pq_at(TCASH_PQ_LATE_HEIGHT)
}

/// Where [`tcash_nu7_epoch_network`] activates `TcashPq`.
const TCASH_PQ_LATE_HEIGHT: Height = Height(1_000);

fn tcash_nu7() -> ConsensusBranchId {
    BranchId::TcashNu7.into()
}

fn zcash_nu7() -> ConsensusBranchId {
    BranchId::Nu7.into()
}

/// Returns `tx` with its consensus branch ID replaced by `branch_id`. Signatures are kept.
fn with_branch_id(tx: &Transaction, branch_id: ConsensusBranchId) -> Arc<Transaction> {
    let mut tx = tx.clone();
    tx.set_consensus_branch_id(branch_id);
    Arc::new(tx)
}

/// Signature-free V5 and V6 transactions that spend a known UTXO with an `OP_TRUE` P2SH script,
/// carrying Zcash's NU7 branch ID, and the UTXOs they spend.
fn unsigned_spends() -> Vec<(
    Transaction,
    HashMap<transparent::OutPoint, transparent::OrderedUtxo>,
)> {
    [Transaction::test_v5, Transaction::test_v6]
        .into_iter()
        .map(|build| {
            let (input, output, known_utxos) = mock_transparent_transfer(
                Height(1),
                true,
                0,
                Amount::try_from(10_000).expect("valid amount"),
            );
            let tx = build(
                NetworkUpgrade::Nu7,
                vec![input],
                vec![output],
                LockTime::unlocked(),
                Height(0),
            );
            (tx, known_utxos)
        })
        .collect()
}

/// Verifies `tx` with the block transaction verifier on `network`, without state access.
async fn verify_in_block(
    network: &Network,
    tx: Arc<Transaction>,
    known_utxos: &HashMap<transparent::OutPoint, transparent::OrderedUtxo>,
) -> Result<(), TransactionError> {
    let unreachable_state =
        service_fn(|_| async { unreachable!("every spent UTXO is known to the block") });
    timeout(
        test_timeout(),
        BlockTxVerifier::new(network, unreachable_state).oneshot(BlockRequest {
            transaction_hash: tx.hash(),
            transaction: tx,
            known_utxos: Arc::new(known_utxos.clone()),
            height: HEIGHT,
            time: DateTime::<Utc>::MAX_UTC,
        }),
    )
    .await
    .expect("the block verifier completes")
    .map(|_| ())
}

/// Verifies `tx` with the mempool transaction verifier on `network`, which must reject it before
/// any state access.
async fn reject_in_mempool(network: &Network, tx: Arc<Transaction>) -> TransactionError {
    let unreachable_state =
        service_fn(|_| async { unreachable!("the rule fails before any state access") });
    timeout(
        test_timeout(),
        MempoolTxVerifier::new_for_tests(network, unreachable_state).oneshot(MempoolRequest {
            transaction: tx.into(),
            height: HEIGHT,
        }),
    )
    .await
    .expect("the mempool verifier completes")
    .map(|_| ())
    .expect_err("the mempool verifier rejects the transaction")
}

/// On every TCASH network, V5 and V6 transactions with Zcash's NU7 branch ID are rejected by the
/// block and mempool verifiers, and the same transactions with TCASH's branch ID pass.
#[tokio::test]
async fn zcash_branch_id_is_rejected_on_tcash() {
    let _init_guard = zebra_test::init();

    for network in [tcash_nu7_epoch_network()] {
        assert_eq!(
            NetworkUpgrade::current(&network, HEIGHT),
            NetworkUpgrade::Nu7
        );

        for (tx, known_utxos) in unsigned_spends() {
            let version = tx.version();
            let zcash_tx = with_branch_id(&tx, zcash_nu7());
            let tcash_tx = with_branch_id(&tx, tcash_nu7());
            assert_eq!(zcash_tx.network_upgrade(), Some(NetworkUpgrade::Nu7));
            assert_eq!(tcash_tx.network_upgrade(), Some(NetworkUpgrade::Nu7));

            assert_eq!(
                check::consensus_branch_id(&zcash_tx, HEIGHT, &network),
                Err(TransactionError::WrongConsensusBranchId),
                "{network} v{version}"
            );
            assert_eq!(
                verify_in_block(&network, zcash_tx.clone(), &known_utxos).await,
                Err(TransactionError::WrongConsensusBranchId),
                "{network} v{version}"
            );
            assert_eq!(
                reject_in_mempool(&network, zcash_tx).await,
                TransactionError::WrongConsensusBranchId,
                "{network} v{version}"
            );

            assert_eq!(
                check::consensus_branch_id(&tcash_tx, HEIGHT, &network),
                Ok(()),
                "{network} v{version}"
            );
            assert_eq!(
                verify_in_block(&network, tcash_tx, &known_utxos).await,
                Ok(()),
                "{network} v{version}"
            );
        }
    }
}

/// On a Zcash network with NU7 active, V5 and V6 transactions with TCASH's branch ID are rejected
/// by the block and mempool verifiers, and the same transactions with Zcash's NU7 branch ID still
/// pass.
#[tokio::test]
async fn tcash_branch_id_is_rejected_on_zcash() {
    let _init_guard = zebra_test::init();

    let network = zcash_regtest_with_nu7();
    assert_eq!(
        NetworkUpgrade::current(&network, HEIGHT),
        NetworkUpgrade::Nu7
    );

    for (tx, known_utxos) in unsigned_spends() {
        let version = tx.version();
        let zcash_tx = with_branch_id(&tx, zcash_nu7());
        let tcash_tx = with_branch_id(&tx, tcash_nu7());

        assert_eq!(
            check::consensus_branch_id(&tcash_tx, HEIGHT, &network),
            Err(TransactionError::WrongConsensusBranchId),
            "v{version}"
        );
        assert_eq!(
            verify_in_block(&network, tcash_tx.clone(), &known_utxos).await,
            Err(TransactionError::WrongConsensusBranchId),
            "v{version}"
        );
        assert_eq!(
            reject_in_mempool(&network, tcash_tx).await,
            TransactionError::WrongConsensusBranchId,
            "v{version}"
        );

        assert_eq!(
            check::consensus_branch_id(&zcash_tx, HEIGHT, &network),
            Ok(()),
            "v{version}"
        );
        assert_eq!(
            verify_in_block(&network, zcash_tx, &known_utxos).await,
            Ok(()),
            "v{version}"
        );
    }

    // Zcash networks without NU7 reject both NU7 branch IDs, as before.
    for network in [Network::Mainnet, Network::new_default_testnet()] {
        let height = NetworkUpgrade::Nu5
            .activation_height(&network)
            .expect("NU5 is active on the default Zcash networks");
        for (tx, _) in unsigned_spends() {
            for branch_id in [zcash_nu7(), tcash_nu7()] {
                assert_eq!(
                    check::consensus_branch_id(&with_branch_id(&tx, branch_id), height, &network),
                    Err(TransactionError::WrongConsensusBranchId),
                    "{network} {branch_id:?}"
                );
            }
        }
    }
}

/// TCASH (PQ-Z1, I14): TcashPq's branch ID is valid only from TcashPq, and from TcashPq only the
/// TCASH format is valid. V5 and V6 transactions carrying TcashPq's ID are rejected in TCASH's NU7
/// epoch and on Zcash by the branch ID rule, and from TcashPq by the version rule, by the block
/// and mempool verifiers.
#[tokio::test]
async fn zcash_formats_are_rejected_from_tcash_pq() {
    let _init_guard = zebra_test::init();

    let tcash_pq: ConsensusBranchId = BranchId::TcashPq.into();
    for network in [tcash_nu7_epoch_network(), zcash_regtest_with_nu7()] {
        assert_eq!(
            NetworkUpgrade::current(&network, HEIGHT),
            NetworkUpgrade::Nu7
        );
        for (tx, known_utxos) in unsigned_spends() {
            let version = tx.version();
            let pq_tx = with_branch_id(&tx, tcash_pq);
            assert_eq!(pq_tx.network_upgrade(), Some(NetworkUpgrade::TcashPq));
            assert_eq!(
                check::consensus_branch_id(&pq_tx, HEIGHT, &network),
                Err(TransactionError::WrongConsensusBranchId),
                "{network} v{version}"
            );
            assert_eq!(
                verify_in_block(&network, pq_tx.clone(), &known_utxos).await,
                Err(TransactionError::WrongConsensusBranchId),
                "{network} v{version}"
            );
            assert_eq!(
                reject_in_mempool(&network, pq_tx).await,
                TransactionError::WrongConsensusBranchId,
                "{network} v{version}"
            );
        }
    }

    for network in Network::iter_tcash() {
        assert_eq!(
            NetworkUpgrade::current(&network, HEIGHT),
            NetworkUpgrade::TcashPq
        );
        for (tx, known_utxos) in unsigned_spends() {
            let version = tx.version();
            for branch_id in [tcash_pq, tcash_nu7(), zcash_nu7()] {
                let labelled = with_branch_id(&tx, branch_id);
                let block = verify_in_block(&network, labelled.clone(), &known_utxos).await;
                let mempool = reject_in_mempool(&network, labelled).await;
                if branch_id == tcash_pq {
                    // The right branch ID, but a Zcash format.
                    let expected = TransactionError::UnsupportedByNetworkUpgrade(
                        version,
                        NetworkUpgrade::TcashPq,
                    );
                    assert_eq!(block, Err(expected.clone()), "{network} v{version}");
                    assert_eq!(mempool, expected, "{network} v{version}");
                } else {
                    assert_eq!(
                        block,
                        Err(TransactionError::WrongConsensusBranchId),
                        "{network} v{version} {branch_id:?}"
                    );
                    assert_eq!(
                        mempool,
                        TransactionError::WrongConsensusBranchId,
                        "{network} v{version} {branch_id:?}"
                    );
                }
            }
        }
    }
}

/// TCASH (PQ-Z1): from TcashPq, a P2PKH spend in the TCASH format signed for TcashPq verifies on
/// every TCASH network; relabelled with TCASH's NU7 or Zcash's NU7 branch ID it is rejected by the
/// branch ID rule. In TCASH's NU7 epoch the TCASH format is rejected.
#[tokio::test]
async fn tcash_format_spends_verify_from_tcash_pq() {
    let _init_guard = zebra_test::init();

    let key = TransparentSigningKey::random();
    for network in Network::iter_tcash().chain([tcash_nu7_epoch_network()]) {
        let prevout = (
            transparent::OutPoint {
                hash: Hash([0x7e; 32]),
                index: 0,
            },
            transparent::Output::new(
                Amount::try_from(100_000_000).expect("valid amount"),
                key.address(network.kind()).script(),
            ),
        );
        let known_utxos = HashMap::from([(
            prevout.0,
            transparent::OrderedUtxo::new(prevout.1.clone(), Height(1), 1),
        )]);

        let at_pq = Network::iter_tcash().any(|tcash| tcash == network);
        if at_pq {
            let signed = signed_spend(&network, &key, &prevout);
            assert_eq!(
                signed.tx_version(),
                zcash_primitives::transaction::TxVersion::TcashV6
            );
            assert_eq!(signed.embedded_branch_id(), Some(BranchId::TcashPq.into()));
            assert_eq!(
                verify_in_block(&network, Arc::new(signed.clone()), &known_utxos).await,
                Ok(()),
                "{network}"
            );
            for wrong in [tcash_nu7(), zcash_nu7()] {
                let relabelled = with_branch_id(&signed, wrong);
                assert_eq!(
                    verify_in_block(&network, relabelled.clone(), &known_utxos).await,
                    Err(TransactionError::WrongConsensusBranchId),
                    "{network} {wrong:?}"
                );
                assert_eq!(
                    reject_in_mempool(&network, relabelled).await,
                    TransactionError::WrongConsensusBranchId,
                    "{network} {wrong:?}"
                );
            }
        } else {
            // TCASH's NU7 epoch: a TCASH-format spend (signed for a TcashPq network) is rejected.
            let signed = signed_spend(&Network::new_tcash_regtest(), &key, &prevout);
            assert!(
                verify_in_block(&network, Arc::new(signed), &known_utxos)
                    .await
                    .is_err(),
                "{network}"
            );
        }
    }
}

/// A signed transparent spend of a P2PKH output owned by `key`, built for `signing_network`.
fn signed_spend(
    signing_network: &Network,
    key: &TransparentSigningKey,
    prevout: &(transparent::OutPoint, transparent::Output),
) -> Transaction {
    Transaction::signed_transparent(
        signing_network,
        HEIGHT,
        key,
        std::slice::from_ref(prevout),
        &[(
            key.address(signing_network.kind()),
            Amount::try_from(50_000_000).expect("valid amount"),
        )],
    )
    .expect("the spend can be signed")
}

/// TCASH (PLAN I11): signatures commit to the branch ID, and are checked on every spend.
///
/// On every TCASH network, a P2PKH spend signed for TCASH's branch ID verifies. The same spend
/// signed for Zcash's NU7 branch ID fails: with Zcash's ID it breaks the branch ID rule, and with
/// TCASH's ID swapped in its signature doesn't verify. On a Zcash network with NU7 the roles are
/// reversed.
#[tokio::test]
async fn signatures_must_commit_to_the_network_branch_id() {
    let _init_guard = zebra_test::init();

    let zcash = zcash_regtest_with_nu7();
    let key = TransparentSigningKey::random();

    for network in [tcash_nu7_epoch_network()] {
        let prevout = (
            transparent::OutPoint {
                hash: Hash([0x7c; 32]),
                index: 0,
            },
            transparent::Output::new(
                Amount::try_from(100_000_000).expect("valid amount"),
                key.address(network.kind()).script(),
            ),
        );
        let known_utxos = HashMap::from([(
            prevout.0,
            transparent::OrderedUtxo::new(prevout.1.clone(), Height(1), 1),
        )]);

        let tcash_signed = signed_spend(&network, &key, &prevout);
        let zcash_signed = signed_spend(&zcash, &key, &prevout);
        assert_eq!(tcash_signed.embedded_branch_id(), Some(tcash_nu7()));
        assert_eq!(zcash_signed.embedded_branch_id(), Some(zcash_nu7()));

        // Correctly signed: verifies.
        assert_eq!(
            verify_in_block(&network, Arc::new(tcash_signed.clone()), &known_utxos).await,
            Ok(()),
            "{network}"
        );

        // Signed for Zcash and carrying Zcash's ID: the branch ID rule rejects it.
        assert_eq!(
            verify_in_block(&network, Arc::new(zcash_signed.clone()), &known_utxos).await,
            Err(TransactionError::WrongConsensusBranchId),
            "{network}"
        );

        // Signed for Zcash but carrying TCASH's ID: its signature doesn't verify.
        let mislabelled = with_branch_id(&zcash_signed, tcash_nu7());
        assert_eq!(
            check::consensus_branch_id(&mislabelled, HEIGHT, &network),
            Ok(())
        );
        let result = verify_in_block(&network, mislabelled, &known_utxos).await;
        assert!(
            matches!(result, Err(TransactionError::Script(_))),
            "{network}: {result:?}"
        );

        // Signed for TCASH but carrying Zcash's ID: rejected by the branch ID rule (and its
        // signature wouldn't verify either).
        assert_eq!(
            verify_in_block(
                &network,
                with_branch_id(&tcash_signed, zcash_nu7()),
                &known_utxos
            )
            .await,
            Err(TransactionError::WrongConsensusBranchId),
            "{network}"
        );
    }

    // On Zcash, the Zcash-signed spend verifies and the TCASH-signed one doesn't.
    let prevout = (
        transparent::OutPoint {
            hash: Hash([0x7d; 32]),
            index: 0,
        },
        transparent::Output::new(
            Amount::try_from(100_000_000).expect("valid amount"),
            key.address(zcash.kind()).script(),
        ),
    );
    let known_utxos = HashMap::from([(
        prevout.0,
        transparent::OrderedUtxo::new(prevout.1.clone(), Height(1), 1),
    )]);
    let tcash_signed = signed_spend(&tcash_nu7_epoch_network(), &key, &prevout);
    let zcash_signed = signed_spend(&zcash, &key, &prevout);

    assert_eq!(
        verify_in_block(&zcash, Arc::new(zcash_signed), &known_utxos).await,
        Ok(())
    );
    assert_eq!(
        verify_in_block(&zcash, Arc::new(tcash_signed.clone()), &known_utxos).await,
        Err(TransactionError::WrongConsensusBranchId)
    );
    let result = verify_in_block(
        &zcash,
        with_branch_id(&tcash_signed, zcash_nu7()),
        &known_utxos,
    )
    .await;
    assert!(
        matches!(result, Err(TransactionError::Script(_))),
        "{result:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Ironwood spends (PLAN I11, Z12 follow-up)
// ---------------------------------------------------------------------------------------------

/// The value of the Ironwood note spent by [`ironwood_spend`].
const IRONWOOD_NOTE_VALUE: u64 = 1_000_000;

/// The spending key that owns the Ironwood note spent by [`ironwood_spend`].
fn ironwood_key() -> SpendingKey {
    Option::from(SpendingKey::from_bytes([0x5c; 32])).expect("this fixed seed is a valid key")
}

/// An Ironwood (V3 plaintext) note owned by `fvk`, a Merkle path for it, and that path's root.
///
/// The transaction verifiers don't look anchors up: the state does that, when it commits a block
/// or answers the mempool's `CheckBestChainTipNullifiersAndAnchors` request. So the note doesn't
/// have to be on any chain, and the path's sibling hashes can be arbitrary. The Halo2 proof still
/// proves that the note is in a tree with this root, and that `fvk` may spend it.
fn ironwood_note(fvk: &FullViewingKey) -> (Note, MerklePath, Anchor) {
    let rho: Rho = Option::from(Rho::from_bytes(&[0x07; 32])).expect("a canonical field element");
    let note: Note = (0u8..=255)
        .find_map(|seed| {
            let rseed: RandomSeed = Option::from(RandomSeed::from_bytes([seed; 32], &rho))?;
            Option::from(Note::from_parts(
                fvk.address_at(0u32, Scope::External),
                NoteValue::from_raw(IRONWOOD_NOTE_VALUE),
                rho,
                rseed,
                NoteVersion::V3,
            ))
        })
        .expect("some seed gives a valid note");

    let sibling: MerkleHashOrchard = Option::from(MerkleHashOrchard::from_bytes(&[0x03; 32]))
        .expect("a canonical field element");
    let path = MerklePath::from_parts(5, [sibling; 32]);
    let anchor = path.root(note.commitment().into());
    (note, path, anchor)
}

/// A real Ironwood spend built, proved and signed by the librustzcash wallet builder, with
/// `signing_network` as its consensus parameters.
///
/// It spends [`ironwood_note`] back to its owner, and pays the ZIP 317 conventional fee from the
/// Ironwood value balance, so it has no transparent parts. The builder signs the spend
/// authorization and binding signatures over the sighash for `signing_network`'s branch ID at
/// [`HEIGHT`], and puts that branch ID in the transaction.
fn ironwood_spend(signing_network: &Network) -> Transaction {
    let key = ironwood_key();
    let fvk = FullViewingKey::from(&key);
    let (note, path, anchor) = ironwood_note(&fvk);

    let builder = |change: u64| {
        let mut builder = Builder::new(
            signing_network,
            HEIGHT.into(),
            BuildConfig::Standard {
                sapling_anchor: None,
                orchard_anchor: None,
                ironwood_anchor: Some(anchor),
                orchard_padding: BundlePadding::DEFAULT,
                ironwood_padding: BundlePadding::DEFAULT,
            },
        );
        builder
            .add_ironwood_spend::<Infallible>(fvk.clone(), note, path.clone())
            .expect("the note is a V3 note in the anchor's tree");
        builder
            .add_ironwood_output::<Infallible>(
                None,
                fvk.address_at(0u32, Scope::External),
                Zatoshis::from_u64(change).expect("valid amount"),
                MemoBytes::empty(),
            )
            .expect("Ironwood is active");
        builder
    };

    let fee = builder(0)
        .get_fee(&zip317::FeeRule::standard())
        .expect("the fee can be computed")
        .into_u64();
    let prover = crate::sapling_prover();
    let built = builder(IRONWOOD_NOTE_VALUE - fee)
        .build(
            &TransparentSigningSet::new(),
            &[],
            &[SpendAuthorizingKey::from(&key)],
            StdRng::from_seed([0x5d; 32]),
            prover,
            prover,
            &zip317::FeeRule::standard(),
        )
        .expect("the spend builds");

    let mut bytes = Vec::new();
    built
        .transaction()
        .write(&mut bytes)
        .expect("the transaction serializes");
    bytes
        .zcash_deserialize_into()
        .expect("Zebra parses the transaction")
}

/// Verifies `tx` with the mempool transaction verifier on `network`. The state says every anchor
/// and nullifier is valid, and must not be asked anything else.
async fn verify_in_mempool(
    network: &Network,
    tx: Arc<Transaction>,
) -> Result<(), TransactionError> {
    let state = service_fn(|request: zebra_state::Request| async move {
        match request {
            zebra_state::Request::CheckBestChainTipNullifiersAndAnchors(_) => {
                Ok::<_, BoxError>(zebra_state::Response::ValidBestChainTipNullifiersAndAnchors)
            }
            request => unreachable!("an Ironwood-only transaction needs no {request:?}"),
        }
    });
    timeout(
        test_timeout(),
        MempoolTxVerifier::new_for_tests(network, state).oneshot(MempoolRequest {
            transaction: tx.into(),
            height: HEIGHT,
        }),
    )
    .await
    .expect("the mempool verifier completes")
    .map(|_| ())
}

/// TCASH (PLAN I11): Ironwood spend authorization and binding signatures commit to the branch ID.
///
/// On TCASH Regtest, a real Ironwood spend signed by the wallet builder for TCASH verifies in the
/// block and mempool verifiers. The same spend signed for Zcash's NU7 branch ID (on a Zcash Regtest
/// with NU7, where it verifies) is rejected on TCASH: carrying Zcash's ID, by the branch ID rule;
/// carrying TCASH's ID, because its signatures don't verify. The TCASH-signed spend relabelled
/// with Zcash's ID is rejected by the branch ID rule.
///
/// Run in release mode: it creates two Halo2 proofs.
#[test]
fn ironwood_signatures_must_commit_to_the_network_branch_id() {
    let _init_guard = zebra_test::init();

    let tcash = tcash_nu7_epoch_network();
    let zcash = zcash_regtest_with_nu7();
    assert_eq!(NetworkUpgrade::current(&tcash, HEIGHT), NetworkUpgrade::Nu7);
    assert_eq!(NetworkUpgrade::current(&zcash, HEIGHT), NetworkUpgrade::Nu7);

    let tcash_signed = Arc::new(ironwood_spend(&tcash));
    let zcash_signed = Arc::new(ironwood_spend(&zcash));
    let no_utxos = HashMap::new();

    for tx in [&tcash_signed, &zcash_signed] {
        assert!(tx.has_ironwood_shielded_data());
        assert!(!tx.has_orchard_shielded_data());
        assert!(!tx.has_sapling_shielded_data());
        assert!(!tx.has_transparent_inputs_or_outputs());
        assert!(
            tx.ironwood_nullifiers().count() >= 1,
            "the transaction spends a note"
        );
    }
    assert_eq!(tcash_signed.embedded_branch_id(), Some(tcash_nu7()));
    assert_eq!(zcash_signed.embedded_branch_id(), Some(zcash_nu7()));

    // Signed for Zcash but carrying TCASH's ID.
    let mislabelled = with_branch_id(&zcash_signed, tcash_nu7());
    assert_eq!(
        check::consensus_branch_id(&mislabelled, HEIGHT, &tcash),
        Ok(())
    );
    // Signed for TCASH but carrying Zcash's ID.
    let relabelled = with_branch_id(&tcash_signed, zcash_nu7());

    // The mislabelled spend's signatures are valid for the Zcash NU7 sighash it was signed over,
    // and invalid for the TCASH sighash the verifier computes from its branch ID.
    let sighasher = |tx: &Transaction, network: &Network| {
        tx.sighasher_for_network(network, NetworkUpgrade::Nu7, Arc::new(Vec::new()))
            .expect("the branch ID matches the network")
    };
    let zcash_sighash = sighasher(&zcash_signed, &zcash).sighash(HashType::ALL, None);
    let tcash_hasher = sighasher(&mislabelled, &tcash);
    let tcash_sighash = tcash_hasher.sighash(HashType::ALL, None);
    assert_ne!(zcash_sighash, tcash_sighash);
    let bundle = tcash_hasher
        .ironwood_bundle()
        .expect("the spend has an Ironwood bundle");
    let binding = |sighash: &SigHash| {
        bundle
            .binding_validating_key()
            .verify(&sighash.0, bundle.authorization().binding_signature())
            .is_ok()
    };
    let spend_auth = |sighash: &SigHash| {
        bundle
            .actions()
            .iter()
            .map(|action| {
                action
                    .rk()
                    .verify(&sighash.0, action.authorization())
                    .is_ok()
            })
            .collect::<Vec<_>>()
    };
    assert!(binding(&zcash_sighash));
    assert!(!binding(&tcash_sighash));
    assert!(spend_auth(&zcash_sighash).iter().all(|valid| *valid));
    assert!(spend_auth(&tcash_sighash).iter().all(|valid| !*valid));

    zebra_test::MULTI_THREADED_RUNTIME.block_on(async {
        // Control: the correctly signed spends verify on their own chains.
        assert_eq!(
            verify_in_block(&tcash, tcash_signed.clone(), &no_utxos).await,
            Ok(())
        );
        assert_eq!(
            verify_in_mempool(&tcash, tcash_signed.clone()).await,
            Ok(())
        );
        assert_eq!(
            verify_in_block(&zcash, zcash_signed.clone(), &no_utxos).await,
            Ok(())
        );

        // Signed for Zcash, carrying Zcash's ID: the branch ID rule rejects it on TCASH.
        assert_eq!(
            verify_in_block(&tcash, zcash_signed.clone(), &no_utxos).await,
            Err(TransactionError::WrongConsensusBranchId)
        );
        assert_eq!(
            verify_in_mempool(&tcash, zcash_signed.clone()).await,
            Err(TransactionError::WrongConsensusBranchId)
        );

        // Signed for Zcash, carrying TCASH's ID: the proof is valid (it doesn't commit to the
        // sighash), but the spend authorization and binding signatures don't verify (checked
        // directly above). Orchard's batch validator checks the proof and the signatures of a
        // bundle together, so Zebra reports any of them failing as `Halo2VerificationFailed`.
        assert_eq!(
            verify_in_block(&tcash, mislabelled.clone(), &no_utxos).await,
            Err(TransactionError::Halo2VerificationFailed)
        );
        assert_eq!(
            verify_in_mempool(&tcash, mislabelled).await,
            Err(TransactionError::Halo2VerificationFailed)
        );

        // Signed for TCASH, carrying Zcash's ID: the branch ID rule rejects it on TCASH.
        assert_eq!(
            verify_in_block(&tcash, relabelled.clone(), &no_utxos).await,
            Err(TransactionError::WrongConsensusBranchId)
        );
        assert_eq!(
            verify_in_mempool(&tcash, relabelled).await,
            Err(TransactionError::WrongConsensusBranchId)
        );
    });
}
