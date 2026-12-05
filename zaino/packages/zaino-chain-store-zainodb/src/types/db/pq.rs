//! TCASH (PLAN-PHASE4 ZN7, PLAN P28): post-quantum transparent (PQ3) data, as this backend stores
//! it.
//!
//! A PQ3 output (PLAN-PQ3-SPEC §2.1) has no script: it is locked to `alg ‖ key_hash`, 33 bytes,
//! which are also the data of the `tcpq…` address that receives it (§8). A PQ3 input names the
//! output it spends and carries the spending public key, whose lock `alg ‖ KeyHash(alg, pk)`
//! consensus requires to equal the spent output's. So both halves of an address's PQ3 history are
//! keyed by the same 33 bytes, and the index needs no previous-output lookup.
//!
//! - [`PqCompactTx`] / [`PqTxList`]: one block's PQ3 inputs and outputs per transaction, stored in
//!   the sparse `pq_transparent` table (a row only for blocks with PQ3 data).
//! - [`PqAddrEvent`]: one entry of the `pq_address_history` table (`lock -> events`, duplicate
//!   keys sorted by chain position).

use corez::io::{self, Read, Write};

use zaino_encoding::{
    read_fixed_le, read_u16_be, read_u32_be, read_u32_le, read_u64_le, read_vec, version,
    write_fixed_le, write_u16_be, write_u32_be, write_u32_le, write_u64_le, write_vec,
    FixedEncodedLen, ZainoVersionedSerde,
};

/// The length of a PQ3 lock: the algorithm byte and the 32-byte key hash.
pub const PQ_LOCK_LEN: usize = 33;

/// A PQ3 input: the outpoint it spends and its signing key's lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PqTxInCompact {
    prev_txid: [u8; 32],
    prev_index: u32,
    lock: [u8; PQ_LOCK_LEN],
}

impl PqTxInCompact {
    /// A PQ3 input spending `prev_txid:prev_index`, signed by the key with `lock`.
    pub fn new(prev_txid: [u8; 32], prev_index: u32, lock: [u8; PQ_LOCK_LEN]) -> Self {
        Self {
            prev_txid,
            prev_index,
            lock,
        }
    }

    /// The txid of the spent output's transaction.
    pub fn prev_txid(&self) -> &[u8; 32] {
        &self.prev_txid
    }

    /// The spent output's index.
    pub fn prev_index(&self) -> u32 {
        self.prev_index
    }

    /// The signing key's lock, `alg ‖ key_hash`.
    pub fn lock(&self) -> &[u8; PQ_LOCK_LEN] {
        &self.lock
    }
}

impl ZainoVersionedSerde for PqTxInCompact {
    const VERSION: u8 = version::V1;

    fn encode_latest<W: Write>(&self, w: &mut W) -> io::Result<()> {
        Self::encode_v1(self, w)
    }

    fn decode_latest<R: Read>(r: &mut R) -> io::Result<Self> {
        Self::decode_v1(r)
    }

    fn encode_v1<W: Write>(&self, w: &mut W) -> io::Result<()> {
        write_fixed_le::<32, _>(&mut *w, &self.prev_txid)?;
        write_u32_le(&mut *w, self.prev_index)?;
        write_fixed_le::<PQ_LOCK_LEN, _>(&mut *w, &self.lock)
    }

    fn decode_v1<R: Read>(r: &mut R) -> io::Result<Self> {
        let prev_txid = read_fixed_le::<32, _>(&mut *r)?;
        let prev_index = read_u32_le(&mut *r)?;
        let lock = read_fixed_le::<PQ_LOCK_LEN, _>(&mut *r)?;
        Ok(Self::new(prev_txid, prev_index, lock))
    }
}

/// A PQ3 output: its index in the transaction's shared legacy + PQ3 index space, value and lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PqTxOutCompact {
    index: u32,
    value: u64,
    lock: [u8; PQ_LOCK_LEN],
}

impl PqTxOutCompact {
    /// A PQ3 output at `index` paying `value` zatoshis to `lock`.
    pub fn new(index: u32, value: u64, lock: [u8; PQ_LOCK_LEN]) -> Self {
        Self { index, value, lock }
    }

    /// The output index (after the legacy outputs, PLAN-PQ3-SPEC §2.3).
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The value in zatoshis.
    pub fn value(&self) -> u64 {
        self.value
    }

    /// The lock, `alg ‖ key_hash`.
    pub fn lock(&self) -> &[u8; PQ_LOCK_LEN] {
        &self.lock
    }
}

impl ZainoVersionedSerde for PqTxOutCompact {
    const VERSION: u8 = version::V1;

    fn encode_latest<W: Write>(&self, w: &mut W) -> io::Result<()> {
        Self::encode_v1(self, w)
    }

    fn decode_latest<R: Read>(r: &mut R) -> io::Result<Self> {
        Self::decode_v1(r)
    }

    fn encode_v1<W: Write>(&self, w: &mut W) -> io::Result<()> {
        write_u32_le(&mut *w, self.index)?;
        write_u64_le(&mut *w, self.value)?;
        write_fixed_le::<PQ_LOCK_LEN, _>(&mut *w, &self.lock)
    }

    fn decode_v1<R: Read>(r: &mut R) -> io::Result<Self> {
        let index = read_u32_le(&mut *r)?;
        let value = read_u64_le(&mut *r)?;
        let lock = read_fixed_le::<PQ_LOCK_LEN, _>(&mut *r)?;
        Ok(Self::new(index, value, lock))
    }
}

/// One transaction's PQ3 inputs and outputs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PqCompactTx {
    inputs: Vec<PqTxInCompact>,
    outputs: Vec<PqTxOutCompact>,
}

impl PqCompactTx {
    /// A transaction's PQ3 inputs and outputs.
    pub fn new(inputs: Vec<PqTxInCompact>, outputs: Vec<PqTxOutCompact>) -> Self {
        Self { inputs, outputs }
    }

    /// PQ3 inputs, in transaction order.
    pub fn inputs(&self) -> &[PqTxInCompact] {
        &self.inputs
    }

    /// PQ3 outputs, in transaction order.
    pub fn outputs(&self) -> &[PqTxOutCompact] {
        &self.outputs
    }

    /// Whether the transaction has no PQ3 input or output.
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty()
    }
}

impl ZainoVersionedSerde for PqCompactTx {
    const VERSION: u8 = version::V1;

    fn encode_latest<W: Write>(&self, w: &mut W) -> io::Result<()> {
        Self::encode_v1(self, w)
    }

    fn decode_latest<R: Read>(r: &mut R) -> io::Result<Self> {
        Self::decode_v1(r)
    }

    fn encode_v1<W: Write>(&self, w: &mut W) -> io::Result<()> {
        write_vec(&mut *w, &self.inputs, |w, input| {
            input.serialize_with_version(w, version::V1)
        })?;
        write_vec(&mut *w, &self.outputs, |w, output| {
            output.serialize_with_version(w, version::V1)
        })
    }

    fn decode_v1<R: Read>(r: &mut R) -> io::Result<Self> {
        let inputs = read_vec(&mut *r, |r| PqTxInCompact::deserialize(r))?;
        let outputs = read_vec(&mut *r, |r| PqTxOutCompact::deserialize(r))?;
        Ok(Self::new(inputs, outputs))
    }
}

/// One block's PQ3 data, index-aligned with its txids: `Some` for a transaction with PQ3 inputs or
/// outputs, `None` otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PqTxList {
    tx: Vec<Option<PqCompactTx>>,
}

impl PqTxList {
    /// A block's per-transaction PQ3 data.
    pub fn new(tx: Vec<Option<PqCompactTx>>) -> Self {
        Self { tx }
    }

    /// The per-transaction PQ3 data.
    pub fn tx(&self) -> &[Option<PqCompactTx>] {
        &self.tx
    }
}

impl ZainoVersionedSerde for PqTxList {
    const VERSION: u8 = version::V1;

    fn encode_latest<W: Write>(&self, w: &mut W) -> io::Result<()> {
        Self::encode_v1(self, w)
    }

    fn decode_latest<R: Read>(r: &mut R) -> io::Result<Self> {
        Self::decode_v1(r)
    }

    fn encode_v1<W: Write>(&self, w: &mut W) -> io::Result<()> {
        zaino_encoding::write_vec(w, &self.tx, |w, opt| {
            zaino_encoding::write_option(w, opt, |w, t| t.serialize_with_version(w, version::V1))
        })
    }

    fn decode_v1<R: Read>(r: &mut R) -> io::Result<Self> {
        let tx = read_vec(r, |r| {
            zaino_encoding::read_option(r, |r| PqCompactTx::deserialize(r))
        })?;
        Ok(Self::new(tx))
    }
}

/// What a [`PqAddrEvent`] records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PqEventKind {
    /// A PQ3 output paid to the lock.
    Output = 0,
    /// A PQ3 input spending an output of the lock.
    Spend = 1,
}

/// One entry of the PQ3 address history under a lock.
///
/// Fixed length, so the history table is `DUP_SORT | DUP_FIXED`. The encoding starts with the
/// height and transaction index in big-endian order, so a lock's entries sort by chain position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PqAddrEvent {
    height: u32,
    tx_index: u16,
    kind: PqEventKind,
    /// The output index for an output; the PQ3 input's position for a spend.
    index: u32,
    /// The output's value for an output; 0 for a spend.
    value: u64,
    /// The txid of the transaction at `(height, tx_index)`.
    txid: [u8; 32],
    /// The spent outpoint for a spend; zero for an output.
    prev_txid: [u8; 32],
    prev_index: u32,
}

impl PqAddrEvent {
    /// An output at `txid:index`, at `(height, tx_index)`, worth `value`.
    pub fn output(height: u32, tx_index: u16, txid: [u8; 32], index: u32, value: u64) -> Self {
        Self {
            height,
            tx_index,
            kind: PqEventKind::Output,
            index,
            value,
            txid,
            prev_txid: [0; 32],
            prev_index: 0,
        }
    }

    /// The PQ3 input at position `input_index` of `txid`, at `(height, tx_index)`, spending
    /// `prev_txid:prev_index`.
    pub fn spend(
        height: u32,
        tx_index: u16,
        txid: [u8; 32],
        input_index: u32,
        prev_txid: [u8; 32],
        prev_index: u32,
    ) -> Self {
        Self {
            height,
            tx_index,
            kind: PqEventKind::Spend,
            index: input_index,
            value: 0,
            txid,
            prev_txid,
            prev_index,
        }
    }

    /// The block height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The transaction's index in its block.
    pub fn tx_index(&self) -> u16 {
        self.tx_index
    }

    /// Output or spend.
    pub fn kind(&self) -> PqEventKind {
        self.kind
    }

    /// The output index (output) or the PQ3 input position (spend).
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The output value (output); 0 (spend).
    pub fn value(&self) -> u64 {
        self.value
    }

    /// The txid of the transaction that created the output or spent it.
    pub fn txid(&self) -> &[u8; 32] {
        &self.txid
    }

    /// The spent outpoint (spend).
    pub fn prev_outpoint(&self) -> ([u8; 32], u32) {
        (self.prev_txid, self.prev_index)
    }
}

impl ZainoVersionedSerde for PqAddrEvent {
    const VERSION: u8 = version::V1;

    fn encode_latest<W: Write>(&self, w: &mut W) -> io::Result<()> {
        Self::encode_v1(self, w)
    }

    fn decode_latest<R: Read>(r: &mut R) -> io::Result<Self> {
        Self::decode_v1(r)
    }

    fn encode_v1<W: Write>(&self, w: &mut W) -> io::Result<()> {
        write_u32_be(&mut *w, self.height)?;
        write_u16_be(&mut *w, self.tx_index)?;
        w.write_all(&[self.kind as u8])?;
        write_u32_be(&mut *w, self.index)?;
        write_u64_le(&mut *w, self.value)?;
        write_fixed_le::<32, _>(&mut *w, &self.txid)?;
        write_fixed_le::<32, _>(&mut *w, &self.prev_txid)?;
        write_u32_le(&mut *w, self.prev_index)
    }

    fn decode_v1<R: Read>(r: &mut R) -> io::Result<Self> {
        let height = read_u32_be(&mut *r)?;
        let tx_index = read_u16_be(&mut *r)?;
        let mut kind = [0u8; 1];
        r.read_exact(&mut kind)?;
        let kind = match kind[0] {
            0 => PqEventKind::Output,
            1 => PqEventKind::Spend,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown PQ3 event kind {other}"),
                ))
            }
        };
        let index = read_u32_be(&mut *r)?;
        let value = read_u64_le(&mut *r)?;
        let txid = read_fixed_le::<32, _>(&mut *r)?;
        let prev_txid = read_fixed_le::<32, _>(&mut *r)?;
        let prev_index = read_u32_le(&mut *r)?;
        Ok(Self {
            height,
            tx_index,
            kind,
            index,
            value,
            txid,
            prev_txid,
            prev_index,
        })
    }
}

/// v1: `BE(u32) height ‖ BE(u16) tx_index ‖ u8 kind ‖ BE(u32) index ‖ LE(u64) value ‖ [32] txid ‖
/// [32] prev_txid ‖ LE(u32) prev_index` = 87 bytes.
impl FixedEncodedLen for PqAddrEvent {
    fn encoded_len(version: u8) -> Option<usize> {
        match version {
            version::V1 => Some(87),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::StoredEntryFixed;

    fn lock(tag: u8) -> [u8; PQ_LOCK_LEN] {
        let mut lock = [tag; PQ_LOCK_LEN];
        lock[0] = 1;
        lock
    }

    /// Every stored PQ3 type round-trips through its encoding.
    #[test]
    fn pq_types_round_trip() {
        let tx = PqCompactTx::new(
            vec![PqTxInCompact::new([3; 32], 2, lock(4))],
            vec![
                PqTxOutCompact::new(1, 5_000, lock(5)),
                PqTxOutCompact::new(2, 7, lock(6)),
            ],
        );
        let list = PqTxList::new(vec![None, Some(tx.clone()), None]);
        let bytes = list.to_bytes().expect("encodes");
        assert_eq!(PqTxList::from_bytes(&bytes).expect("decodes"), list);

        for event in [
            PqAddrEvent::output(7, 1, [8; 32], 3, 9_000),
            PqAddrEvent::spend(9, 2, [10; 32], 0, [8; 32], 3),
        ] {
            let entry = StoredEntryFixed::new(lock(5), event);
            let bytes = entry.to_bytes().expect("encodes");
            // Every entry has one length (the table is `DUP_FIXED`): the entry's version tag,
            // the event's version tag, the 87-byte body and the 32-byte checksum.
            assert_eq!(bytes.len(), 1 + 1 + 87 + 32);
            let decoded = StoredEntryFixed::<PqAddrEvent>::from_bytes(&bytes).expect("decodes");
            assert!(decoded.verify(lock(5)));
            assert!(!decoded.verify(lock(6)), "the checksum binds the lock");
            assert_eq!(*decoded.inner(), event);
        }
    }

    /// A lock's history entries sort by chain position as stored bytes (the table is
    /// `DUP_SORT`), whatever their kind, value or txid.
    #[test]
    fn stored_events_sort_by_chain_position() {
        let events = [
            PqAddrEvent::spend(2, 0, [0xff; 32], 9, [1; 32], 1),
            PqAddrEvent::output(1, 300, [0; 32], 0, u64::MAX),
            PqAddrEvent::output(256, 0, [0; 32], 0, 1),
            PqAddrEvent::output(1, 2, [0xff; 32], 7, 0),
        ];
        let mut encoded: Vec<Vec<u8>> = events
            .iter()
            .map(|event| {
                StoredEntryFixed::new(lock(1), *event)
                    .to_bytes()
                    .expect("encodes")
            })
            .collect();
        encoded.sort();
        let order: Vec<(u32, u16)> = encoded
            .iter()
            .map(|bytes| {
                let event = *StoredEntryFixed::<PqAddrEvent>::from_bytes(bytes)
                    .expect("decodes")
                    .inner();
                (event.height(), event.tx_index())
            })
            .collect();
        assert_eq!(order, vec![(1, 2), (1, 300), (2, 0), (256, 0)]);
    }
}
