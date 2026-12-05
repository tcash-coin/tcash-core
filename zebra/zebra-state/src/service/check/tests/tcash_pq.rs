//! TCASH PQ3 UTXOs in the state (PQ-Z3b; PLAN-PQ3-SPEC §2.3, §3 rules 3, 5, 7; I13): creation at
//! output indexes after the legacy outputs, spends by PQ3 inputs, the kind rule, P6, value pools,
//! the disk record and reorgs.

use std::sync::Arc;

use zcash_protocol::value::Zatoshis;
use zcash_transparent::{bundle::OutPoint as ZpOutPoint, pq};

use zebra_chain::{
    amount::Amount,
    block::{Block, Height},
    serialization::ZcashDeserializeInto,
    transaction::{LockTime, Transaction},
    transparent::{self, PqLock},
};

use crate::{
    arbitrary::Prepare,
    service::{
        finalized_state::{FinalizedState, IntoDisk, StoredUtxoOutput},
        non_finalized_state::NonFinalizedState,
        write::validate_and_commit_non_finalized,
    },
    tests::{
        setup::{new_state_with_mainnet_genesis, transaction_v4_from_coinbase},
        FakeChainHelper,
    },
    CheckpointVerifiedBlock, FromDisk, ValidateContextError,
};

const ALG: pq::Alg = pq::Alg::SlhDsaSha2_128s;

fn key_hash(seed: u8) -> pq::KeyHash {
    pq::KeyHash::derive(ALG, &[seed; 32])
}

fn lock(seed: u8) -> PqLock {
    PqLock {
        alg: ALG,
        key_hash: key_hash(seed),
    }
}

fn pq_input(outpoint: transparent::OutPoint) -> pq::TxIn<pq::Authorized> {
    let witness = pq::Witness::from_parts(
        ALG,
        vec![1; ALG.public_key_len()],
        vec![2; ALG.signature_len()],
        pq::SIGHASH_ALL,
    )
    .unwrap();
    pq::TxIn::from_parts(
        ZpOutPoint::new(outpoint.hash.0, outpoint.index),
        u32::MAX,
        ALG,
        witness,
    )
}

/// A TCASH-format transaction with the given legacy inputs and outputs and PQ3 inputs and
/// (zero-valued, so every transaction balances) PQ3 outputs.
fn tcash_tx(
    legacy_in: Vec<transparent::Input>,
    legacy_out: Vec<transparent::Output>,
    pq_in: Vec<transparent::OutPoint>,
    pq_out_seeds: Vec<u8>,
) -> Arc<Transaction> {
    let bundle = pq::Bundle::from_parts(
        pq_in.into_iter().map(pq_input).collect(),
        pq_out_seeds
            .into_iter()
            .map(|seed| pq::TxOut::new(Zatoshis::ZERO, ALG, key_hash(seed)))
            .collect(),
        pq::Authorized,
    );
    Arc::new(Transaction::test_tcash(
        legacy_in,
        legacy_out,
        bundle,
        LockTime::unlocked(),
        Height(0),
    ))
}

fn legacy_input(outpoint: transparent::OutPoint) -> transparent::Input {
    transparent::Input::PrevOut {
        outpoint,
        unlock_script: transparent::Script::new(&[0x51]),
        sequence: u32::MAX,
    }
}

fn zero_legacy_output() -> transparent::Output {
    transparent::Output {
        value: Amount::zero(),
        lock_script: transparent::Script::new(&[0x51]),
    }
}

/// Mainnet block 1 with a v4 coinbase, followed by `transactions`.
fn block1_with(transactions: Vec<Arc<Transaction>>) -> Arc<Block> {
    let mut block1 = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
        .zcash_deserialize_into::<Block>()
        .unwrap();
    block1.transactions[0] = transaction_v4_from_coinbase(&block1.transactions[0]).into();
    block1.transactions.extend(transactions);
    Arc::new(block1)
}

/// The PQ3 disk record round-trips, legacy records keep their encoding, and the tag is
/// unambiguous.
#[test]
fn pq_utxo_disk_record() {
    let _init_guard = zebra_test::init();

    let pq_record = StoredUtxoOutput {
        output: transparent::Output {
            value: Amount::try_from(12_345).unwrap(),
            lock_script: transparent::Script::new(&transparent::PQ_UTXO_LOCK_SCRIPT),
        },
        pq_lock: Some(lock(7)),
    };
    let bytes = pq_record.as_bytes();
    assert_eq!(bytes.len(), 42);
    assert_eq!(&bytes[..8], &12_345i64.to_le_bytes());
    assert_eq!(bytes[8], 0xFF);
    assert_eq!(bytes[9], ALG.to_byte());
    assert_eq!(&bytes[10..], key_hash(7).as_bytes());
    assert_eq!(StoredUtxoOutput::from_bytes(&bytes), pq_record);

    // Legacy records: unchanged encoding, including scripts that make the record 42 bytes.
    for script_len in [0, 1, 25, 33, 253] {
        let output = transparent::Output {
            value: Amount::try_from(9).unwrap(),
            lock_script: transparent::Script::new(&vec![0xFF; script_len]),
        };
        let record = StoredUtxoOutput {
            output: output.clone(),
            pq_lock: None,
        };
        assert_eq!(record.as_bytes(), output.as_bytes());
        assert_eq!(StoredUtxoOutput::from_bytes(record.as_bytes()), record);
    }
}

/// A PQ3 output (after the legacy output, at index 1) is spent by a PQ3 input in a later
/// transaction of the same block, in the finalized and the non-finalized state.
#[test]
fn pq_output_spent_by_pq_input() {
    let _init_guard = zebra_test::init();

    for use_finalized_state in [false, true] {
        let create = tcash_tx(vec![], vec![zero_legacy_output()], vec![], vec![3]);
        let outpoint = transparent::OutPoint {
            hash: create.hash(),
            index: 1,
        };
        let spend = tcash_tx(vec![], vec![], vec![outpoint], vec![]);
        let block1 = block1_with(vec![create, spend]);
        let (mut finalized_state, mut non_finalized_state, _genesis) =
            new_state_with_mainnet_genesis();

        if use_finalized_state {
            finalized_state
                .commit_finalized_direct(CheckpointVerifiedBlock::from(block1).into(), None, "test")
                .unwrap();
            assert!(finalized_state.utxo(&outpoint).is_none());
        } else {
            validate_and_commit_non_finalized(
                &finalized_state.db,
                &mut non_finalized_state,
                block1.prepare(),
            )
            .unwrap();
            let chain = non_finalized_state.best_chain().unwrap();
            let created = chain.created_ordered_utxo(&outpoint).unwrap();
            assert_eq!(created.utxo.pq_lock, Some(lock(3)));
            assert!(!chain.unspent_utxos().contains_key(&outpoint));
        }
    }
}

/// The kind rule: a legacy input can't spend a PQ3 output, nor a PQ3 input a legacy output.
#[test]
fn spend_kind_mismatch_is_rejected() {
    let _init_guard = zebra_test::init();

    let create = tcash_tx(vec![], vec![zero_legacy_output()], vec![], vec![3]);
    let legacy_outpoint = transparent::OutPoint {
        hash: create.hash(),
        index: 0,
    };
    let pq_outpoint = transparent::OutPoint {
        hash: create.hash(),
        index: 1,
    };
    for (spend, outpoint, spent_is_pq) in [
        (
            tcash_tx(vec![legacy_input(pq_outpoint)], vec![], vec![], vec![]),
            pq_outpoint,
            true,
        ),
        (
            tcash_tx(vec![], vec![], vec![legacy_outpoint], vec![]),
            legacy_outpoint,
            false,
        ),
    ] {
        let block1 = block1_with(vec![create.clone(), spend]);
        let (finalized_state, mut non_finalized_state, _genesis) = new_state_with_mainnet_genesis();
        let result = validate_and_commit_non_finalized(
            &finalized_state.db,
            &mut non_finalized_state,
            block1.prepare(),
        );
        assert_eq!(
            result,
            Err(ValidateContextError::TransparentSpendKindMismatch {
                outpoint,
                spent_is_pq,
            }),
        );
    }
}

/// A PQ3 coinbase output is stored with its lock and value, adds to the transparent value pool
/// (I13), and survives a reopen of the finalized database.
#[test]
fn pq_coinbase_output_in_finalized_state_and_value_pool() {
    let _init_guard = zebra_test::init();

    let mut block1 = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
        .zcash_deserialize_into::<Block>()
        .unwrap();
    let coinbase = &block1.transactions[0];
    let pq_value = 1_234u64;
    let pq_coinbase = Transaction::test_tcash(
        coinbase.inputs(),
        coinbase.outputs(),
        pq::Bundle::from_parts(
            vec![],
            vec![pq::TxOut::new(
                Zatoshis::const_from_u64(pq_value),
                ALG,
                key_hash(5),
            )],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(0),
    );
    let legacy_total: i64 = coinbase.outputs().iter().map(|o| o.value.zatoshis()).sum();
    let outpoint = transparent::OutPoint {
        hash: pq_coinbase.hash(),
        index: u32::try_from(coinbase.outputs().len()).unwrap(),
    };
    block1.transactions[0] = pq_coinbase.into();

    let (mut finalized_state, _non_finalized_state, _genesis) = new_state_with_mainnet_genesis();
    finalized_state
        .commit_finalized_direct(
            CheckpointVerifiedBlock::from(Arc::new(block1)).into(),
            None,
            "test",
        )
        .unwrap();

    let utxo = finalized_state.utxo(&outpoint).unwrap().utxo;
    assert_eq!(utxo.pq_lock, Some(lock(5)));
    assert_eq!(utxo.output.value.zatoshis(), pq_value as i64);
    assert!(utxo.from_coinbase);
    assert_eq!(utxo.height, Height(1));
    assert_eq!(
        finalized_state
            .db
            .finalized_value_pool()
            .transparent_amount()
            .zatoshis(),
        legacy_total + pq_value as i64,
    );
}

/// P6 with PQ3 (PLAN-PQ3-SPEC §3 rule 3): a transaction with a PQ3 output can't spend a
/// transparent coinbase output on a network that requires shielding.
#[test]
fn pq_output_counts_for_p6() {
    let _init_guard = zebra_test::init();

    let tx = tcash_tx(vec![], vec![], vec![], vec![1]);
    let network = zebra_chain::parameters::Network::Mainnet;
    assert!(!network.should_allow_unshielded_coinbase_spends());
    assert_eq!(
        tx.coinbase_spend_restriction(&network, Height(200)),
        transparent::CoinbaseSpendRestriction::DisallowCoinbaseSpend
    );
}

/// A reorg that drops the block spending a PQ3 UTXO restores it, with its lock.
#[test]
fn reorg_restores_pq_utxo() {
    let _init_guard = zebra_test::init();

    let create = tcash_tx(vec![], vec![], vec![], vec![4]);
    let outpoint = transparent::OutPoint {
        hash: create.hash(),
        index: 0,
    };
    let block1 = block1_with(vec![create]);
    let spend = tcash_tx(vec![], vec![], vec![outpoint], vec![]);
    let mut block2a = Block::clone(&block1.make_fake_child());
    block2a.transactions.truncate(1);
    block2a.transactions.push(spend);
    let block2a = Arc::new(block2a).set_work(10);
    let mut block2b = Block::clone(&block1.make_fake_child());
    block2b.transactions.truncate(1);
    let block2b = Arc::new(block2b).set_work(100);

    let (finalized_state, mut non_finalized_state, _genesis): (
        FinalizedState,
        NonFinalizedState,
        _,
    ) = new_state_with_mainnet_genesis();
    for block in [block1, block2a] {
        validate_and_commit_non_finalized(
            &finalized_state.db,
            &mut non_finalized_state,
            block.prepare(),
        )
        .unwrap();
    }
    assert!(!non_finalized_state
        .best_chain()
        .unwrap()
        .unspent_utxos()
        .contains_key(&outpoint));

    validate_and_commit_non_finalized(
        &finalized_state.db,
        &mut non_finalized_state,
        block2b.prepare(),
    )
    .unwrap();
    let best = non_finalized_state.best_chain().unwrap();
    let restored = best.unspent_utxos().remove(&outpoint).unwrap();
    assert_eq!(restored.utxo.pq_lock, Some(lock(4)));
}

/// TCASH Regtest: the network whose PQ3 addresses the address-index tests use.
fn tcash_regtest() -> zebra_chain::parameters::Network {
    zebra_chain::parameters::Network::new_tcash_regtest()
}

/// The PQ3 address of `lock(seed)` on TCASH Regtest.
fn pq_address(seed: u8) -> transparent::Address {
    transparent::Address::from_pq_lock(tcash_regtest().kind(), lock(seed)).unwrap()
}

/// Block 1 with a TCASH-format coinbase that also pays `value` to `lock(seed)` as a PQ3 output,
/// and block 2 with a transaction that spends that output with a PQ3 input and pays
/// `spend_value` to `lock(seed + 1)`. Returns the blocks and the spent PQ3 outpoint.
fn pq_address_blocks(
    seed: u8,
    value: u64,
    spend_value: u64,
) -> (Arc<Block>, Arc<Block>, transparent::OutPoint) {
    let mut block1 = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
        .zcash_deserialize_into::<Block>()
        .unwrap();
    let coinbase = &block1.transactions[0];
    let (coinbase_inputs, coinbase_outputs) = (coinbase.inputs(), coinbase.outputs());
    let pq_coinbase = Transaction::test_tcash(
        coinbase_inputs.clone(),
        coinbase_outputs.clone(),
        pq::Bundle::from_parts(
            vec![],
            vec![pq::TxOut::new(
                Zatoshis::const_from_u64(value),
                ALG,
                key_hash(seed),
            )],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(0),
    );
    let outpoint = transparent::OutPoint {
        hash: pq_coinbase.hash(),
        index: u32::try_from(coinbase.outputs().len()).unwrap(),
    };
    block1.transactions[0] = pq_coinbase.into();
    let block1 = Arc::new(block1);

    let spend = Transaction::test_tcash(
        vec![],
        vec![],
        pq::Bundle::from_parts(
            vec![pq_input(outpoint)],
            vec![pq::TxOut::new(
                Zatoshis::const_from_u64(spend_value),
                ALG,
                key_hash(seed + 1),
            )],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(0),
    );
    // Block 2's coinbase must differ from block 1's: transactions are unique in a chain.
    let mut block2 = Block::clone(&block1.make_fake_child());
    let coinbase2_inputs = coinbase_inputs
        .into_iter()
        .map(|input| match input {
            transparent::Input::Coinbase { data, sequence, .. } => transparent::Input::Coinbase {
                height: Height(2),
                data,
                sequence,
            },
            input => input,
        })
        .collect();
    let coinbase2 = Transaction::test_tcash(
        coinbase2_inputs,
        coinbase_outputs,
        None,
        LockTime::unlocked(),
        Height(0),
    );
    block2.transactions = vec![Arc::new(coinbase2), Arc::new(spend)];

    (block1, Arc::new(block2), outpoint)
}

/// PLAN P26 (3): the non-finalized address index records PQ3 outputs and PQ3 spends under their
/// `tcpq` address, on TCASH networks, and a rollback (fork) restores the spent output and
/// removes the spend.
#[test]
fn pq_address_index_in_non_finalized_chain_and_rollback() {
    use std::collections::{HashMap, HashSet};

    use zebra_chain::{
        amount::DeferredPoolBalanceChange, history_tree::HistoryTree, value_balance::ValueBalance,
    };

    use crate::{service::non_finalized_state::Chain, ContextuallyVerifiedBlock, OutputLocation};

    let _init_guard = zebra_test::init();

    let network = tcash_regtest();
    let (block1, block2, outpoint) = pq_address_blocks(5, 1_234, 1_000);
    let sender = HashSet::from([pq_address(5)]);
    let receiver = HashSet::from([pq_address(6)]);

    let chain = Chain::new(
        &network,
        Height(0),
        Default::default(),
        Arc::new(HistoryTree::default()),
        ValueBalance::zero(),
    );
    let block1_contextual = ContextuallyVerifiedBlock::with_block_and_spent_utxos(
        block1.clone().prepare(),
        HashMap::new(),
        DeferredPoolBalanceChange::zero(),
        &network,
        chain.chain_value_pools,
    )
    .unwrap();
    let chain = chain.push(block1_contextual).unwrap();

    let all = Height(0)..=Height::MAX;
    let created_location = OutputLocation::from_outpoint(
        crate::TransactionLocation::from_usize(Height(1), 0),
        &outpoint,
    );

    // Block 1: the PQ3 coinbase output is indexed under its PQ3 address.
    assert_eq!(
        chain.partial_transparent_balance_change(&sender),
        (Amount::try_from(1_234).unwrap(), 1_234)
    );
    let (created, spent) = chain.partial_transparent_utxo_changes(&sender, &all, None);
    assert_eq!(
        created.keys().copied().collect::<Vec<_>>(),
        vec![created_location]
    );
    assert_eq!(created[&created_location].pq_lock, Some(lock(5)));
    assert_eq!(
        created[&created_location].address(&network),
        Some(pq_address(5))
    );
    assert!(spent.is_empty());
    assert_eq!(
        chain
            .partial_transparent_tx_ids(&sender, all.clone(), None)
            .into_values()
            .collect::<Vec<_>>(),
        vec![block1.transactions[0].hash()]
    );

    // Block 2: the PQ3 spend debits the sender and credits the receiver.
    let spent_utxo = chain
        .created_ordered_utxo(&outpoint)
        .unwrap()
        .as_ref()
        .clone();
    let block2_contextual = ContextuallyVerifiedBlock::with_block_and_spent_utxos(
        block2.clone().prepare(),
        HashMap::from([(outpoint, spent_utxo)]),
        DeferredPoolBalanceChange::zero(),
        &network,
        chain.chain_value_pools,
    )
    .unwrap();
    let block1_hash = block1.hash();
    let chain = chain.push(block2_contextual).unwrap();

    assert_eq!(
        chain.partial_transparent_balance_change(&sender),
        (Amount::zero(), 1_234)
    );
    assert_eq!(
        chain.partial_transparent_balance_change(&receiver),
        (Amount::try_from(1_000).unwrap(), 1_000)
    );
    let (created, spent) = chain.partial_transparent_utxo_changes(&sender, &all, None);
    assert!(created.is_empty());
    assert_eq!(spent, [created_location].into());
    assert_eq!(
        chain
            .partial_transparent_tx_ids(&sender, all.clone(), None)
            .into_values()
            .collect::<Vec<_>>(),
        vec![block1.transactions[0].hash(), block2.transactions[1].hash()]
    );
    let (created, _) = chain.partial_transparent_utxo_changes(&receiver, &all, None);
    assert_eq!(created.len(), 1);
    assert_eq!(created.values().next().unwrap().pq_lock, Some(lock(6)));

    // Rollback of block 2: the spent output is back, the receiver has nothing.
    let rolled_back = chain.fork(block1_hash).unwrap();
    assert_eq!(
        rolled_back.partial_transparent_balance_change(&sender),
        (Amount::try_from(1_234).unwrap(), 1_234)
    );
    assert_eq!(
        rolled_back.partial_transparent_balance_change(&receiver),
        (Amount::zero(), 0)
    );
    let (created, spent) = rolled_back.partial_transparent_utxo_changes(&sender, &all, None);
    assert_eq!(
        created.keys().copied().collect::<Vec<_>>(),
        vec![created_location]
    );
    assert!(spent.is_empty());
    assert_eq!(
        rolled_back
            .partial_transparent_tx_ids(&receiver, all, None)
            .len(),
        0
    );
}

/// Pushes `block1` and `block2` (from [`pq_address_blocks`]) to a new TCASH Regtest chain.
fn pq_address_chain(
    block1: &Arc<Block>,
    block2: &Arc<Block>,
    outpoint: transparent::OutPoint,
) -> crate::service::non_finalized_state::Chain {
    use std::collections::HashMap;

    use zebra_chain::{
        amount::DeferredPoolBalanceChange, history_tree::HistoryTree, value_balance::ValueBalance,
    };

    use crate::{service::non_finalized_state::Chain, ContextuallyVerifiedBlock};

    let network = tcash_regtest();
    let chain = Chain::new(
        &network,
        Height(0),
        Default::default(),
        Arc::new(HistoryTree::default()),
        ValueBalance::zero(),
    );
    let block1 = ContextuallyVerifiedBlock::with_block_and_spent_utxos(
        block1.clone().prepare(),
        HashMap::new(),
        DeferredPoolBalanceChange::zero(),
        &network,
        chain.chain_value_pools,
    )
    .unwrap();
    let chain = chain.push(block1).unwrap();
    let spent_utxo = chain
        .created_ordered_utxo(&outpoint)
        .unwrap()
        .as_ref()
        .clone();
    let block2 = ContextuallyVerifiedBlock::with_block_and_spent_utxos(
        block2.clone().prepare(),
        HashMap::from([(outpoint, spent_utxo)]),
        DeferredPoolBalanceChange::zero(),
        &network,
        chain.chain_value_pools,
    )
    .unwrap();
    chain.push(block2).unwrap()
}

/// PLAN P26 (3): when the blocks are finalized, the finalized address index stores PQ3 address
/// balances, UTXOs and transactions, with keys that legacy addresses never use.
#[test]
fn pq_address_index_in_finalized_state() {
    use zebra_chain::amount::NonNegative;

    use crate::{request::FinalizableBlock, service::finalized_state::FinalizedState, Config};

    let _init_guard = zebra_test::init();

    let network = tcash_regtest();
    let mut finalized_state =
        FinalizedState::new_with_debug(&Config::ephemeral(), &network, true, false).unwrap();
    let genesis = zebra_test::vectors::BLOCK_MAINNET_GENESIS_BYTES
        .zcash_deserialize_into::<Arc<Block>>()
        .unwrap();
    finalized_state
        .commit_finalized_direct(CheckpointVerifiedBlock::from(genesis).into(), None, "test")
        .unwrap();

    // Finalize both blocks from the non-finalized chain, as the state does.
    let (block1, block2, outpoint) = pq_address_blocks(5, 1_234, 1_000);
    let mut chain = pq_address_chain(&block1, &block2, outpoint);
    for _ in 0..2 {
        let (contextually_verified, treestate) = chain.pop_root();
        finalized_state
            .commit_finalized_direct(
                FinalizableBlock::Contextual {
                    contextually_verified: Arc::unwrap_or_clone(contextually_verified),
                    treestate,
                },
                None,
                "test",
            )
            .unwrap();
    }
    let db = &finalized_state.db;
    let all = Height(0)..=Height::MAX;

    let sender = db.address_balance_location(&pq_address(5)).unwrap();
    assert_eq!(sender.balance(), Amount::<NonNegative>::zero());
    assert_eq!(sender.received(), 1_234);
    assert_eq!(sender.address_location().height(), Height(1));
    assert!(db
        .address_utxos(&pq_address(5), all.clone(), None)
        .is_empty());
    assert_eq!(
        db.address_tx_ids(&pq_address(5), all.clone(), None)
            .into_values()
            .collect::<Vec<_>>(),
        vec![block1.transactions[0].hash(), block2.transactions[1].hash()]
    );
    assert!(db.utxo(&outpoint).is_none());

    let receiver = db.address_balance_location(&pq_address(6)).unwrap();
    assert_eq!(
        receiver.balance(),
        Amount::<NonNegative>::try_from(1_000).unwrap()
    );
    assert_eq!(receiver.received(), 1_000);
    let utxos = db.address_utxos(&pq_address(6), all.clone(), None);
    assert_eq!(utxos.len(), 1);
    let utxo = utxos.values().next().unwrap();
    assert_eq!(utxo.pq_lock, Some(lock(6)));
    assert_eq!(utxo.address(&network), Some(pq_address(6)));
    assert_eq!(
        db.address_tx_ids(&pq_address(6), all, None)
            .into_values()
            .collect::<Vec<_>>(),
        vec![block2.transactions[1].hash()]
    );

    // Another TCASH network's PQ3 address with the same lock is a different index key.
    let testnet_address = transparent::Address::from_pq_lock(
        zebra_chain::parameters::NetworkKind::TcashTestnet,
        lock(6),
    )
    .unwrap();
    assert!(db.address_balance_location(&testnet_address).is_none());
}

/// Audit 2026-12-03 (Fable, PQ3): returns a child of `parent` holding its coinbase and
/// `transactions`.
fn audit_child_with(parent: &Arc<Block>, transactions: Vec<Arc<Transaction>>) -> Arc<Block> {
    let mut child = Block::clone(&parent.make_fake_child());
    child.transactions.truncate(1);
    child.transactions.extend(transactions);
    Arc::new(child)
}

/// Audit 2026-12-03 (Fable, PQ3), confirmation of PLAN-PQ3-SPEC §3 rule 5: a PQ3 output can't be
/// spent twice, whether the two spends are in one block, in two non-finalized blocks, or on
/// either side of the finalized tip.
#[test]
fn audit_pq_utxo_cannot_be_spent_twice() {
    let _init_guard = zebra_test::init();

    let create = tcash_tx(vec![], vec![], vec![], vec![6]);
    let outpoint = transparent::OutPoint {
        hash: create.hash(),
        index: 0,
    };
    // Two different transactions that spend the same PQ3 output.
    let spend = tcash_tx(vec![], vec![], vec![outpoint], vec![]);
    let respend = tcash_tx(vec![], vec![], vec![outpoint], vec![7]);
    assert_ne!(spend.hash(), respend.hash());

    let block1 = block1_with(vec![create.clone()]);

    // Both spends in one block.
    {
        let (finalized_state, mut non_finalized_state, _genesis) = new_state_with_mainnet_genesis();
        let block1 = block1_with(vec![create.clone(), spend.clone(), respend.clone()]);
        let error = validate_and_commit_non_finalized(
            &finalized_state.db,
            &mut non_finalized_state,
            block1.prepare(),
        )
        .unwrap_err();
        assert!(
            format!("{error:?}").contains("DuplicateTransparentSpend"),
            "{error:?}"
        );
    }

    // `finalized_blocks` of [block1, block2 (first spend)] are finalized; the rest are
    // non-finalized. The second spend is always in block 3.
    for finalized_blocks in 0..=2 {
        let (mut finalized_state, mut non_finalized_state, _genesis) =
            new_state_with_mainnet_genesis();
        let block2 = audit_child_with(&block1, vec![spend.clone()]);
        let block3 = audit_child_with(&block2, vec![respend.clone()]);

        for (index, block) in [block1.clone(), block2].into_iter().enumerate() {
            if index < finalized_blocks {
                finalized_state
                    .commit_finalized_direct(
                        CheckpointVerifiedBlock::from(block).into(),
                        None,
                        "test",
                    )
                    .unwrap();
            } else {
                validate_and_commit_non_finalized(
                    &finalized_state.db,
                    &mut non_finalized_state,
                    block.prepare(),
                )
                .unwrap();
            }
        }

        let error = validate_and_commit_non_finalized(
            &finalized_state.db,
            &mut non_finalized_state,
            block3.prepare(),
        )
        .unwrap_err();
        let error = format!("{error:?}");
        assert!(
            error.contains("DuplicateTransparentSpend")
                || error.contains("MissingTransparentOutput"),
            "{finalized_blocks} finalized blocks: {error}"
        );
    }
}

/// Audit 2026-12-03 (Fable, PQ3), confirmation of PLAN-PQ3-SPEC §3 rule 2: a PQ3 coinbase output
/// can't be spent before it matures, from the non-finalized state or from the disk record.
#[test]
fn audit_immature_pq_coinbase_output_cannot_be_spent() {
    let _init_guard = zebra_test::init();

    for use_finalized_state in [false, true] {
        let mut block1 = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
            .zcash_deserialize_into::<Block>()
            .unwrap();
        let coinbase = transaction_v4_from_coinbase(&block1.transactions[0]);
        let pq_coinbase = Transaction::test_tcash(
            coinbase.inputs(),
            coinbase.outputs(),
            pq::Bundle::from_parts(
                vec![],
                vec![pq::TxOut::new(Zatoshis::ZERO, ALG, key_hash(8))],
                pq::Authorized,
            ),
            LockTime::unlocked(),
            Height(0),
        );
        let outpoint = transparent::OutPoint {
            hash: pq_coinbase.hash(),
            index: u32::try_from(coinbase.outputs().len()).unwrap(),
        };
        block1.transactions[0] = pq_coinbase.into();
        let block1 = Arc::new(block1);

        // No legacy or PQ3 outputs, so the spend restriction is maturity alone.
        let spend = tcash_tx(vec![], vec![], vec![outpoint], vec![]);
        let block2 = audit_child_with(&block1, vec![spend]);

        let (mut finalized_state, mut non_finalized_state, _genesis) =
            new_state_with_mainnet_genesis();
        if use_finalized_state {
            finalized_state
                .commit_finalized_direct(CheckpointVerifiedBlock::from(block1).into(), None, "test")
                .unwrap();
            assert!(finalized_state.utxo(&outpoint).unwrap().utxo.from_coinbase);
        } else {
            validate_and_commit_non_finalized(
                &finalized_state.db,
                &mut non_finalized_state,
                block1.prepare(),
            )
            .unwrap();
        }

        let error = validate_and_commit_non_finalized(
            &finalized_state.db,
            &mut non_finalized_state,
            block2.prepare(),
        )
        .unwrap_err();
        assert!(
            format!("{error:?}").contains("ImmatureTransparentCoinbaseSpend"),
            "finalized: {use_finalized_state}: {error:?}"
        );
    }
}
