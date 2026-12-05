//! Transaction and per-pool data.

use super::{
    CompactCiphertext, EphemeralKey, NoteCommitment, Nullifier, OutputIndex, Script,
    SignedZatoshis, TransactionId, Zatoshis,
};

/// A transaction within a block.
///
/// A transaction carries no position field. Its slot in the block — and so
/// whether it is the coinbase (position 0) — is a property of the
/// [`Block`](super::Block) that holds it, read from the order of
/// [`Block::transactions`](super::Block::transactions), never restated here.
/// A `Transaction` outside a block (a mempool transaction) has no position at
/// all, so there is no value to invent for one.
#[derive(Debug, Clone)]
pub struct Transaction {
    /// Transaction id.
    ///
    /// NOTE: Transaction hash vs transaction ID
    /// - In pre V5 transactions this is the transaction hash (sha256 of serialized tx).
    /// - From V5 onwards this field is the transaction ID (as defined in [zip 224](https://github.com/zcash/zips/blob/main/zips/zip-0244.rst).
    pub txid: TransactionId,
    /// Transparent pool data.
    pub transparent: TransparentData,
    /// Sapling pool data.
    pub sapling: SaplingData,
    /// Orchard pool data.
    pub orchard: OrchardData,
    /// Ironwood pool data (NU6.3).
    ///
    /// Ironwood actions are structurally identical to Orchard actions, so the
    /// pool reuses [`OrchardData`] rather than duplicating the shape. It is a
    /// separate field, not merged into `orchard`: the two pools have separate
    /// commitment trees, separate value balances, and are independently
    /// selectable by the compact-block pool filter.
    pub ironwood: OrchardData,
    /// TCASH post-quantum transparent (PQ3) data (PLAN-PQ3-SPEC §2).
    ///
    /// Empty for every transaction on a Zcash network and for every transaction not in the
    /// TCASH format. Kept apart from [`TransparentData`]: a PQ3 output has no script, and its
    /// lock is a 33-byte `alg ‖ key_hash` rather than a 20-byte script hash.
    pub pq: PqData,
}

/// TCASH: a post-quantum transparent (PQ3) lock, `alg ‖ key_hash` (PLAN-PQ3-SPEC §2.1, §4).
///
/// The same 33 bytes are the data of the `tcpq…` address that receives the output, so an index
/// keyed by the lock is an index by address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PqLock(pub [u8; PqLock::LEN]);

impl PqLock {
    /// The length of a lock: the algorithm byte and the 32-byte key hash.
    pub const LEN: usize = 33;
}

/// TCASH: the post-quantum transparent (PQ3) inputs and outputs of a transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PqData {
    /// PQ3 inputs, in transaction order.
    pub inputs: Vec<PqInput>,
    /// PQ3 outputs, in transaction order.
    pub outputs: Vec<PqOutput>,
}

impl PqData {
    /// Whether the transaction has no PQ3 input or output.
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty()
    }
}

/// TCASH: a PQ3 input: the output it spends, and the lock of the key that signs it.
///
/// The lock is `alg ‖ KeyHash(alg, pk)` of the input's public key. Consensus requires it to equal
/// the spent output's lock, so an input is filed under the same address as the output it spends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PqInput {
    /// Transaction containing the output being spent.
    pub prev_txid: TransactionId,
    /// Index of the output being spent, in that transaction's shared legacy + PQ3 index space.
    pub prev_index: OutputIndex,
    /// The spending key's lock.
    pub lock: PqLock,
}

/// TCASH: a PQ3 output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PqOutput {
    /// The output index: PQ3 outputs follow the legacy transparent outputs in one index space
    /// (PLAN-PQ3-SPEC §2.3), so the first has the index `n`, the number of legacy outputs.
    pub index: OutputIndex,
    /// Value in zatoshis.
    pub value: Zatoshis,
    /// The lock: who can spend it.
    pub lock: PqLock,
}

/// Transparent pool data within a transaction.
#[derive(Debug, Clone, Default)]
pub struct TransparentData {
    /// Transparent inputs (spent outpoints).
    pub inputs: Vec<TransparentInput>,
    /// Transparent outputs.
    pub outputs: Vec<TransparentOutput>,
}

/// A transparent input: reference to a previous output being spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransparentInput {
    /// Transaction containing the output being spent.
    pub prev_txid: TransactionId,
    /// Index of the output being spent.
    pub prev_index: OutputIndex,
}

/// A transparent output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransparentOutput {
    /// Value in zatoshis.
    pub value: Zatoshis,
    /// Output script.
    pub script: Script,
}

/// Sapling pool data within a transaction.
#[derive(Debug, Clone, Default)]
pub struct SaplingData {
    /// Sapling spends (nullifiers).
    pub spends: Vec<SaplingSpend>,
    /// Sapling outputs.
    pub outputs: Vec<SaplingOutput>,
    /// Net value balance (positive = value flows out of the pool).
    pub value_balance: SignedZatoshis,
}

/// A Sapling spend: the nullifier that marks a note as consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaplingSpend {
    /// Nullifier.
    pub nullifier: Nullifier,
}

/// A Sapling output: commitment + detection material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaplingOutput {
    /// Note commitment (cmu).
    pub cmu: NoteCommitment,
    /// Ephemeral key for recipient detection.
    pub ephemeral_key: EphemeralKey,
    /// Compact ciphertext head (52 bytes, enough for scanning).
    pub enc_ciphertext: CompactCiphertext,
}

/// Orchard pool data within a transaction.
#[derive(Debug, Clone, Default)]
pub struct OrchardData {
    /// Orchard actions (each is both a spend and an output).
    pub actions: Vec<OrchardAction>,
    /// Net value balance (positive = value flows out of the pool).
    pub value_balance: SignedZatoshis,
}

/// An Orchard action: nullifier + commitment + detection material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchardAction {
    /// Nullifier.
    pub nullifier: Nullifier,
    /// Note commitment (cmx).
    pub cmx: NoteCommitment,
    /// Ephemeral key for recipient detection.
    pub ephemeral_key: EphemeralKey,
    /// Compact ciphertext head (52 bytes, enough for scanning).
    pub enc_ciphertext: CompactCiphertext,
}
