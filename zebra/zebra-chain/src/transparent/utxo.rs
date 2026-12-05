//! Unspent transparent output data structures and functions.

use std::collections::HashMap;

use crate::{
    block::{self, Block, Height},
    transaction::{self, Transaction},
    transparent,
};

/// An unspent `transparent::Output`, with accompanying metadata.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(
    any(test, feature = "proptest-impl"),
    derive(proptest_derive::Arbitrary, serde::Serialize)
)]
pub struct Utxo {
    /// The output itself.
    pub output: transparent::Output,

    // TODO: replace the height and from_coinbase fields with OutputLocation,
    //       and provide lookup/calculation methods for height and from_coinbase
    //
    /// The height at which the output was created.
    pub height: block::Height,
    /// Whether the output originated in a coinbase transaction.
    pub from_coinbase: bool,

    /// TCASH: the post-quantum (PQ3) lock of this output, if it is a PQ3 output
    /// (PLAN-PQ3-SPEC §2.1, §2.3). Only a PQ3 input can spend a PQ3 output, and only a
    /// legacy input a legacy output.
    ///
    /// A PQ3 UTXO's `output` holds its value and the lock script [`PQ_UTXO_LOCK_SCRIPT`]
    /// (`OP_RETURN`), which no legacy input can satisfy, so the value pools and value
    /// balances treat it as a transparent output (invariant I13).
    #[cfg_attr(any(test, feature = "proptest-impl"), proptest(value = "None"))]
    #[cfg_attr(any(test, feature = "proptest-impl"), serde(skip))]
    pub pq_lock: Option<PqLock>,
}

/// The lock script stored in a PQ3 UTXO's [`transparent::Output`]: a lone `OP_RETURN`.
///
/// It is never evaluated for a valid spend (a legacy input spending a PQ3 UTXO is rejected
/// explicitly), but if that rule were ever bypassed, script evaluation would still fail.
/// An empty script would not be safe: it is satisfied by any `scriptSig` that leaves a true
/// value on the stack.
pub const PQ_UTXO_LOCK_SCRIPT: [u8; 1] = [0x6a];

/// The lock of a TCASH post-quantum transparent (PQ3) output: its signature algorithm and the
/// hash of the public key that can spend it (PLAN-PQ3-SPEC §2.1, §4).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PqLock {
    /// The signature algorithm.
    pub alg: zcash_transparent::pq::Alg,
    /// `KeyHash(alg, pk)` of the spending key.
    pub key_hash: zcash_transparent::pq::KeyHash,
}

impl PqLock {
    /// Returns the lock of a PQ3 output.
    pub fn from_tx_out(out: &zcash_transparent::pq::TxOut) -> Self {
        PqLock {
            alg: out.alg(),
            key_hash: *out.key_hash(),
        }
    }

    /// Returns the PQ3 output with this lock and `value`, as the signature hash commits to it.
    pub fn to_tx_out(
        &self,
        value: crate::amount::Amount<crate::amount::NonNegative>,
    ) -> zcash_transparent::pq::TxOut {
        zcash_transparent::pq::TxOut::new(
            zcash_protocol::value::Zatoshis::from_nonnegative_i64(value.zatoshis())
                .expect("a non-negative amount is a valid Zatoshis value"),
            self.alg,
            self.key_hash,
        )
    }
}

/// TCASH: the mempool dust threshold for an SLH-DSA-SHA2-128s PQ3 output, in zatoshis (PLAN P30,
/// superseding P22's 2,391; audit FB-02).
///
/// It is 3 × the ZIP 317 fee of spending one PQ3 input at Zebra's relay fee: one 7,930-byte
/// input is ⌈7,930 / 150⌉ = 53 logical actions, 53 × 400 = 21,200 zatoshi, so 63,600. An output
/// worth less costs more than a third of its value to spend, which is what the dust rule means.
/// The derivation is checked against `MARGINAL_FEE` and the input size by a test.
pub const PQ_SLH_DSA_SHA2_128S_DUST_THRESHOLD: u64 = 63_600;

/// TCASH: returns the mempool dust threshold for a PQ3 output of algorithm `alg`, in zatoshis
/// (PLAN-PQ3-SPEC §7, PLAN P30).
///
/// This is relay policy, not consensus: a block may contain a PQ3 output below it.
pub fn pq_dust_threshold(alg: zcash_transparent::pq::Alg) -> u64 {
    match alg {
        zcash_transparent::pq::Alg::SlhDsaSha2_128s => PQ_SLH_DSA_SHA2_128S_DUST_THRESHOLD,
    }
}

impl PqLock {
    /// TCASH: returns `true` if a PQ3 output with this lock and `value` is dust (mempool policy,
    /// see [`pq_dust_threshold`]).
    pub fn is_dust(&self, value: crate::amount::Amount<crate::amount::NonNegative>) -> bool {
        u64::from(value) < pq_dust_threshold(self.alg)
    }
}

/// A [`Utxo`], and the index of its transaction within its block.
///
/// This extra index is used to check that spends come after outputs,
/// when a new output and its spend are both in the same block.
///
/// The extra index is only used during block verification,
/// so it does not need to be sent to the state.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "proptest-impl"),
    derive(proptest_derive::Arbitrary)
)]
//
// TODO: after modifying UTXO to contain an OutputLocation, replace this type with UTXO
pub struct OrderedUtxo {
    /// An unspent transaction output.
    pub utxo: Utxo,
    /// The index of the transaction that created the output, in the block at `height`.
    ///
    /// Used to make sure that transaction can only spend outputs
    /// that were created earlier in the chain.
    ///
    /// Note: this is different from `OutPoint.index`,
    /// which is the index of the output in its transaction.
    pub tx_index_in_block: usize,
}

impl AsRef<Utxo> for Utxo {
    fn as_ref(&self) -> &Utxo {
        self
    }
}

impl AsRef<Utxo> for OrderedUtxo {
    fn as_ref(&self) -> &Utxo {
        &self.utxo
    }
}

impl Utxo {
    /// Create a new UTXO from its fields.
    pub fn new(output: transparent::Output, height: block::Height, from_coinbase: bool) -> Utxo {
        Utxo {
            output,
            height,
            from_coinbase,
            pq_lock: None,
        }
    }

    /// Create a new TCASH PQ3 UTXO with `value` and `lock`.
    pub fn new_pq(
        value: crate::amount::Amount<crate::amount::NonNegative>,
        lock: PqLock,
        height: block::Height,
        from_coinbase: bool,
    ) -> Utxo {
        Utxo {
            output: transparent::Output {
                value,
                lock_script: transparent::Script::new(&PQ_UTXO_LOCK_SCRIPT),
            },
            height,
            from_coinbase,
            pq_lock: Some(lock),
        }
    }

    /// Returns `true` if this is a TCASH PQ3 UTXO.
    pub fn is_pq(&self) -> bool {
        self.pq_lock.is_some()
    }

    /// Returns the address this UTXO pays, if it has one: the legacy address of its lock script,
    /// or, for a TCASH PQ3 UTXO, its PQ3 `tcpq…` address (PLAN P26 (3)).
    ///
    /// The address indexes use this, so PQ3 outputs are indexed by their PQ3 address. A PQ3
    /// address uses `network`'s own kind, since each TCASH network has its own PQ3 encoding.
    pub fn address(&self, network: &crate::parameters::Network) -> Option<transparent::Address> {
        match self.pq_lock {
            Some(lock) => transparent::Address::from_pq_lock(network.kind(), lock),
            None => self.output.address(network),
        }
    }

    /// Create a new UTXO from an output and its transaction location.
    pub fn from_location(
        output: transparent::Output,
        height: block::Height,
        tx_index_in_block: usize,
    ) -> Utxo {
        // Coinbase transactions are always the first transaction in their block,
        // we check the other consensus rules separately.
        let from_coinbase = tx_index_in_block == 0;

        Utxo {
            output,
            height,
            from_coinbase,
            pq_lock: None,
        }
    }
}

impl OrderedUtxo {
    /// Create a new ordered UTXO from its fields.
    pub fn new(
        output: transparent::Output,
        height: block::Height,
        tx_index_in_block: usize,
    ) -> OrderedUtxo {
        // Coinbase transactions are always the first transaction in their block,
        // we check the other consensus rules separately.
        let from_coinbase = tx_index_in_block == 0;

        OrderedUtxo {
            utxo: Utxo::new(output, height, from_coinbase),
            tx_index_in_block,
        }
    }

    /// Create a new ordered UTXO from a UTXO and transaction index.
    pub fn from_utxo(utxo: Utxo, tx_index_in_block: usize) -> OrderedUtxo {
        OrderedUtxo {
            utxo,
            tx_index_in_block,
        }
    }
}

/// A restriction that must be checked before spending a transparent output of a
/// coinbase transaction.
///
/// See the function `transparent_coinbase_spend` in `zebra-state` for the
/// consensus rules.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "proptest-impl"),
    derive(proptest_derive::Arbitrary)
)]
pub enum CoinbaseSpendRestriction {
    /// The UTXO is spent in a transaction with one or more transparent outputs
    /// on a network where coinbase outputs must not be spent by transactions
    /// with transparent outputs.
    DisallowCoinbaseSpend,

    /// The UTXO is spent in a transaction which only has shielded outputs, or
    /// transactions spending coinbase outputs may have transparent outputs on
    /// this network.
    CheckCoinbaseMaturity {
        /// The height at which the UTXO is spent
        spend_height: block::Height,
    },
}

/// Compute an index of [`Utxo`]s from outpoint and [`OrderedUtxo`] pairs.
pub fn utxos_from_ordered_utxos(
    ordered_utxos: impl IntoIterator<Item = (transparent::OutPoint, OrderedUtxo)>,
) -> HashMap<transparent::OutPoint, Utxo> {
    ordered_utxos
        .into_iter()
        .map(|(outpoint, ordered_utxo)| (outpoint, ordered_utxo.utxo))
        .collect()
}

/// Compute an index of [`transparent::Output`]s, given an index of [`Utxo`]s.
pub fn outputs_from_utxos(
    utxos: HashMap<transparent::OutPoint, Utxo>,
) -> HashMap<transparent::OutPoint, transparent::Output> {
    utxos
        .into_iter()
        .map(|(outpoint, utxo)| (outpoint, utxo.output))
        .collect()
}

/// Compute an index of newly created [`Utxo`]s, given a block and a
/// list of precomputed transaction hashes.
pub fn new_outputs(
    block: &Block,
    transaction_hashes: &[transaction::Hash],
) -> HashMap<transparent::OutPoint, Utxo> {
    utxos_from_ordered_utxos(new_ordered_outputs(block, transaction_hashes))
}

/// Compute an index of newly created [`Utxo`]s, given a block and a
/// list of precomputed transaction hashes.
///
/// This is a test-only function, prefer [`new_outputs`].
#[cfg(any(test, feature = "proptest-impl"))]
pub fn new_outputs_with_height(
    block: &Block,
    height: Height,
    transaction_hashes: &[transaction::Hash],
) -> HashMap<transparent::OutPoint, Utxo> {
    utxos_from_ordered_utxos(new_ordered_outputs_with_height(
        block,
        height,
        transaction_hashes,
    ))
}

/// Compute an index of newly created [`OrderedUtxo`]s, given a block and a
/// list of precomputed transaction hashes.
pub fn new_ordered_outputs(
    block: &Block,
    transaction_hashes: &[transaction::Hash],
) -> HashMap<transparent::OutPoint, OrderedUtxo> {
    let height = block.coinbase_height().expect("block has coinbase height");

    new_ordered_outputs_with_height(block, height, transaction_hashes)
}

/// Compute an index of newly created [`OrderedUtxo`]s, given a block and a
/// list of precomputed transaction hashes.
///
/// This function is intended for use in this module, and in tests.
/// Prefer [`new_ordered_outputs`].
pub fn new_ordered_outputs_with_height(
    block: &Block,
    height: Height,
    transaction_hashes: &[transaction::Hash],
) -> HashMap<transparent::OutPoint, OrderedUtxo> {
    let mut new_ordered_outputs = HashMap::new();

    for (tx_index_in_block, (transaction, hash)) in block
        .transactions
        .iter()
        .zip(transaction_hashes.iter().cloned())
        .enumerate()
    {
        new_ordered_outputs.extend(new_transaction_ordered_outputs(
            transaction,
            hash,
            tx_index_in_block,
            height,
        ));
    }

    new_ordered_outputs
}

/// Compute an index of newly created [`OrderedUtxo`]s, given a transaction,
/// its precomputed transaction hash, the transaction's index in its block,
/// and the block's height.
///
/// This function is only for use in this module, and in tests.
pub fn new_transaction_ordered_outputs(
    transaction: &Transaction,
    hash: transaction::Hash,
    tx_index_in_block: usize,
    height: block::Height,
) -> HashMap<transparent::OutPoint, OrderedUtxo> {
    let mut new_ordered_outputs = HashMap::new();

    for (output_index_in_transaction, output) in transaction.outputs().iter().cloned().enumerate() {
        let output_index_in_transaction = output_index_in_transaction
            .try_into()
            .expect("unexpectedly large number of outputs");

        new_ordered_outputs.insert(
            transparent::OutPoint {
                hash,
                index: output_index_in_transaction,
            },
            OrderedUtxo::new(output, height, tx_index_in_block),
        );
    }

    // TCASH PQ3 outputs follow the legacy outputs in the same index space
    // (PLAN-PQ3-SPEC §2.3, decision Q-PQ3-7).
    for (output_index_in_transaction, (value, lock)) in transaction.pq_outputs_with_index() {
        new_ordered_outputs.insert(
            transparent::OutPoint {
                hash,
                index: output_index_in_transaction,
            },
            OrderedUtxo::from_utxo(
                Utxo::new_pq(value, lock, height, tx_index_in_block == 0),
                tx_index_in_block,
            ),
        );
    }

    new_ordered_outputs
}
