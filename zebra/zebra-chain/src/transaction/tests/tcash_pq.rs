//! TCASH PQ3 representation in Zebra (PQ-Z3a; PLAN-PQ3-SPEC §2.3, §3 rules 2 and 7):
//! output indexes, spent outpoints, value balances and the coinbase miner-fees total.

use std::collections::HashMap;

use zcash_protocol::value::Zatoshis;
use zcash_transparent::{bundle::OutPoint as ZpOutPoint, pq};

use crate::{
    amount::{Amount, DeferredPoolBalanceChange, NonNegative},
    block::Height,
    parameters::{
        subsidy::{miner_fees_are_valid, CoinbaseTransactionError, SubsidyError},
        Network,
    },
    transaction::{LockTime, Transaction},
    transparent::{self, new_transaction_ordered_outputs, PqLock, Utxo, PQ_UTXO_LOCK_SCRIPT},
};

const ALG: pq::Alg = pq::Alg::SlhDsaSha2_128s;

fn key_hash(seed: u8) -> pq::KeyHash {
    pq::KeyHash::derive(ALG, &[seed; 32])
}

fn pq_out(value: u64, seed: u8) -> pq::TxOut {
    pq::TxOut::new(Zatoshis::const_from_u64(value), ALG, key_hash(seed))
}

fn witness() -> pq::Witness {
    pq::Witness::from_parts(
        ALG,
        vec![1; ALG.public_key_len()],
        vec![2; ALG.signature_len()],
        pq::SIGHASH_ALL,
    )
    .unwrap()
}

fn legacy_out(value: i64) -> transparent::Output {
    transparent::Output {
        value: Amount::try_from(value).unwrap(),
        lock_script: transparent::Script::new(&[0x51]),
    }
}

fn amount(value: i64) -> Amount<NonNegative> {
    Amount::try_from(value).unwrap()
}

/// PQ3 outputs follow the legacy outputs in one index space and become PQ3 UTXOs with their
/// lock; PQ3 prevouts are spent outpoints; PQ3 inputs and outputs are in the transparent value
/// balance (I13).
#[test]
fn pq_outputs_inputs_and_value_balance() {
    let _init_guard = zebra_test::init();

    let legacy_prev = transparent::OutPoint {
        hash: crate::transaction::Hash([7; 32]),
        index: 1,
    };
    let pq_prev = ZpOutPoint::new([8; 32], 4);
    let bundle = pq::Bundle::from_parts(
        vec![pq::TxIn::from_parts(pq_prev, 0xffff_ffff, ALG, witness())],
        vec![pq_out(30_000, 3), pq_out(40_000, 4)],
        pq::Authorized,
    );
    let tx = Transaction::test_tcash(
        vec![transparent::Input::PrevOut {
            outpoint: legacy_prev,
            unlock_script: transparent::Script::new(&[]),
            sequence: 0xffff_ffff,
        }],
        vec![legacy_out(5_000)],
        bundle,
        LockTime::unlocked(),
        Height(100),
    );
    assert!(tx.has_pq_inputs() && tx.has_pq_outputs());

    // Outpoints: legacy first, then PQ3.
    let pq_prev = transparent::OutPoint {
        hash: crate::transaction::Hash([8; 32]),
        index: 4,
    };
    assert_eq!(
        tx.spent_outpoints().collect::<Vec<_>>(),
        vec![legacy_prev, pq_prev]
    );
    assert_eq!(tx.pq_spent_outpoints(), vec![pq_prev]);

    // Output indexes: the legacy output is 0, the PQ3 outputs 1 and 2.
    let hash = tx.hash();
    let outputs = new_transaction_ordered_outputs(&tx, hash, 3, Height(50));
    assert_eq!(outputs.len(), 3);
    let at = |index| &outputs[&transparent::OutPoint { hash, index }].utxo;
    assert!(!at(0).is_pq());
    for (index, value, seed) in [(1, 30_000, 3), (2, 40_000, 4)] {
        let utxo = at(index);
        assert_eq!(
            utxo.pq_lock,
            Some(PqLock {
                alg: ALG,
                key_hash: key_hash(seed)
            })
        );
        assert_eq!(utxo.output.value, amount(value));
        assert_eq!(utxo.output.lock_script.as_raw_bytes(), PQ_UTXO_LOCK_SCRIPT);
        assert_eq!(utxo.height, Height(50));
        assert!(!utxo.from_coinbase);
        assert_eq!(
            utxo.pq_lock.unwrap().to_tx_out(utxo.output.value),
            pq_out(value as u64, seed)
        );
    }
    assert_eq!(tx.pq_outputs_value(), Ok(amount(70_000)));

    // Value balance: (legacy 10,000 + PQ3 90,000) in, (5,000 + 70,000) out.
    let spent: HashMap<transparent::OutPoint, Utxo> = [
        (legacy_prev, Utxo::new(legacy_out(10_000), Height(1), false)),
        (
            pq_prev,
            Utxo::new_pq(
                amount(90_000),
                PqLock {
                    alg: ALG,
                    key_hash: key_hash(9),
                },
                Height(1),
                false,
            ),
        ),
    ]
    .into();
    let balance = tx.value_balance(&spent).unwrap();
    assert_eq!(
        balance.transparent_amount(),
        Amount::<crate::amount::NegativeAllowed>::try_from(25_000).unwrap()
    );
    let outputs: HashMap<_, _> = spent
        .iter()
        .map(|(outpoint, utxo)| (*outpoint, utxo.output.clone()))
        .collect();
    assert_eq!(
        tx.transparent_value_balance_from_outputs(&outputs)
            .unwrap()
            .transparent_amount(),
        Amount::<crate::amount::NegativeAllowed>::try_from(25_000).unwrap()
    );
}

/// [MINT] FA-02 (PLAN-PQ3-SPEC §3 rule 2): the coinbase total output value includes its PQ3
/// outputs. A PQ3-only and a mixed coinbase pass with exactly the allowed total and fail with
/// one zatoshi more or less.
#[test]
fn coinbase_pq_outputs_count_towards_miner_fees() {
    let _init_guard = zebra_test::init();

    let network = Network::new_tcash_regtest();
    let height = Height(10);
    let subsidy = amount(1_000_000);
    let coinbase = |legacy: Vec<transparent::Output>, pq_values: Vec<u64>| {
        let bundle = if pq_values.is_empty() {
            None
        } else {
            pq::Bundle::from_parts(
                vec![],
                pq_values
                    .iter()
                    .enumerate()
                    .map(|(i, value)| pq_out(*value, i as u8))
                    .collect(),
                pq::Authorized,
            )
        };
        Transaction::test_tcash(
            vec![transparent::Input::Coinbase {
                height,
                data: vec![0],
                sequence: u32::MAX,
            }],
            legacy,
            bundle,
            LockTime::unlocked(),
            Height(0),
        )
    };
    let check = |tx: &Transaction| {
        miner_fees_are_valid(
            tx,
            height,
            Amount::zero(),
            subsidy,
            DeferredPoolBalanceChange::zero(),
            &network,
        )
    };
    let invalid = Err(CoinbaseTransactionError::Subsidy(
        SubsidyError::InvalidMinerFees,
    ));

    for delta in [-1i64, 0, 1] {
        let pq_only = coinbase(vec![], vec![600_000, (400_000 + delta) as u64]);
        let mixed = coinbase(vec![legacy_out(250_000)], vec![(750_000 + delta) as u64]);
        for tx in [&pq_only, &mixed] {
            assert!(tx.is_coinbase());
            if delta == 0 {
                assert_eq!(check(tx), Ok(()), "delta {delta}");
            } else {
                assert_eq!(check(tx), invalid, "delta {delta}");
            }
        }
    }
    // Without its PQ3 output the same coinbase would underpay, so the PQ3 output is counted.
    assert_eq!(check(&coinbase(vec![legacy_out(250_000)], vec![])), invalid);
}

/// TCASH (PQ-Z4, PLAN-PQ3-SPEC §7): ZIP 317 counts PQ3 input and output bytes in the transparent
/// totals. A 1-in-2-out PQ3 transfer is max(⌈7,930/150⌉, ⌈82/34⌉) = 53 logical actions, so its
/// conventional fee is 53 × Zebra's `MARGINAL_FEE`; legacy-only fees are unchanged.
#[test]
fn zip317_counts_pq3_bytes() {
    use crate::transaction::unmined::zip317::{
        conventional_actions, conventional_fee, MARGINAL_FEE,
    };

    let _init_guard = zebra_test::init();

    let pq_in = pq::TxIn::from_parts(ZpOutPoint::new([9; 32], 0), u32::MAX, ALG, witness());
    assert_eq!(pq_in.serialized_size(), 7_930);
    let transfer = Transaction::test_tcash(
        vec![],
        vec![],
        pq::Bundle::from_parts(
            vec![pq_in.clone()],
            vec![pq_out(1_000_000, 1), pq_out(2_000_000, 2)],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(conventional_actions(&transfer), 53);
    assert_eq!(
        conventional_fee(&transfer),
        amount(53 * i64::try_from(MARGINAL_FEE).unwrap())
    );

    // PLAN P30 (audit FB-02): the PQ3 dust threshold is 3 × the ZIP 317 fee of spending one PQ3
    // input. A transaction with only that input (and no outputs) is exactly its 53 actions.
    let one_input = Transaction::test_tcash(
        vec![],
        vec![],
        pq::Bundle::from_parts(vec![pq_in.clone()], vec![], pq::Authorized),
        LockTime::unlocked(),
        Height(100),
    );
    let input_actions = u64::from(conventional_actions(&one_input));
    assert_eq!(input_actions, 53);
    assert_eq!(
        crate::transparent::pq_dust_threshold(ALG),
        3 * input_actions * MARGINAL_FEE
    );
    assert_eq!(
        crate::transparent::PQ_SLH_DSA_SHA2_128S_DUST_THRESHOLD,
        63_600
    );

    // Two PQ3 inputs: ⌈15,860/150⌉ = 106 actions.
    let two_inputs = Transaction::test_tcash(
        vec![],
        vec![],
        pq::Bundle::from_parts(
            vec![pq_in.clone(), pq_in],
            vec![pq_out(1_000_000, 1)],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(conventional_actions(&two_inputs), 106);

    // Legacy → many PQ3 outputs: 10 outputs are 410 bytes, ⌈410/34⌉ = 13 actions.
    let outputs = Transaction::test_tcash(
        vec![transparent::Input::PrevOut {
            outpoint: transparent::OutPoint {
                hash: crate::transaction::Hash([3; 32]),
                index: 0,
            },
            unlock_script: transparent::Script::new(&[0; 107]),
            sequence: u32::MAX,
        }],
        vec![],
        pq::Bundle::from_parts(
            vec![],
            (0..10).map(|i| pq_out(1_000_000, i)).collect(),
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(conventional_actions(&outputs), 13);

    // Without PQ3 data, a TCASH-format transaction costs what the legacy rule says.
    let legacy = Transaction::test_tcash(
        vec![],
        vec![legacy_out(5_000)],
        None,
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(conventional_actions(&legacy), 2);
}

/// TCASH PQ-L2 (PLAN-PQ3-SPEC §9, PLAN P22): the `tcpq` addresses of librustzcash's pinned seed
/// derivation vectors (seed `00 01 … 1f`, account 0, index 0; coin type 1034 on Mainnet, 1 on
/// Testnet and Regtest). The encodings were checked independently with a Python Bech32m decoder
/// (HRP, checksum constant 0x2bc830a3, data `0x01 ‖ key_hash`).
#[test]
fn tcash_pq3_key_vectors_encode_to_pinned_addresses() {
    use zcash_address::{ToAddress, ZcashAddress};
    use zcash_protocol::consensus::{NetworkConstants as _, Parameters as _};

    let pinned = [
        "tcpq1q9ywcp35rykfqavehznn6c393kctw7ngs6ze4gzmp6y5qf0z8psu2yz7vm7",
        "tcpqtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3c5xd7lt",
        "tcpqregtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3cmj7quk",
    ];
    let seed: [u8; 32] = core::array::from_fn(|i| i as u8);
    let networks: Vec<Network> = Network::iter_tcash().collect();
    assert_eq!(networks.len(), pinned.len());
    for (network, pinned) in networks.into_iter().zip(pinned) {
        let coin_type = network.network_type().coin_type();
        let key = pq::SigningKey::from_seed(&seed, coin_type, 0, 0).unwrap();
        let mut data = [0; 33];
        data[0] = key.alg().to_byte();
        data[1..].copy_from_slice(key.key_hash().as_bytes());
        let address = ZcashAddress::from_pq_transparent(network.network_type(), data)
            .unwrap()
            .encode();
        assert_eq!(address, pinned, "{network} (coin type {coin_type})");
    }
}

/// Audit FB-01: `created_output` finds an output by its index in the one legacy-then-PQ3 index
/// space, with the PQ3 lock for a PQ3 output, and nothing past the last index.
#[test]
fn created_output_spans_legacy_and_pq3_indexes() {
    let _init_guard = zebra_test::init();

    let tx = Transaction::test_tcash(
        vec![],
        vec![legacy_out(5_000)],
        pq::Bundle::from_parts(
            vec![],
            vec![pq_out(30_000, 3), pq_out(40_000, 4)],
            pq::Authorized,
        ),
        LockTime::unlocked(),
        Height(100),
    );
    assert_eq!(tx.created_output(0), Some((legacy_out(5_000), None)));
    for (index, value, seed) in [(1, 30_000, 3), (2, 40_000, 4)] {
        let (output, lock) = tx.created_output(index).expect("a PQ3 output");
        assert_eq!(output.value, amount(value));
        assert_eq!(output.lock_script.as_raw_bytes(), PQ_UTXO_LOCK_SCRIPT);
        assert_eq!(
            lock,
            Some(PqLock {
                alg: ALG,
                key_hash: key_hash(seed)
            })
        );
    }
    assert_eq!(tx.created_output(3), None);
    assert_eq!(tx.created_output(u32::MAX), None);
}
