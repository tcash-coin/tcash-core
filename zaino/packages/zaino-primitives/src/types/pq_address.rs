//! TCASH (PLAN-PHASE4 ZN7, PLAN P28): post-quantum transparent (PQ3) address history.
//!
//! A `tcpq…` address is its 33-byte [`PqLock`]. Every PQ3 output paid to it and every PQ3 input
//! signed by its key is an [`PqAddressEvent`] under that lock: consensus requires a PQ3 input's
//! key to hash to the spent output's lock (PLAN-PQ3-SPEC §3), so an address's spends are found
//! under the same lock as its outputs, and its balance, UTXOs and txids are folds over its events
//! alone. The finalised store answers for its range and the recent window for the rest; the two
//! sets of events are concatenated before folding.

use std::collections::{BTreeMap, HashSet};

use super::{
    AddressBalance, Height, Outpoint, OutputIndex, PqLock, TransactionId, Zatoshis, ZatoshisFlowSum,
};

/// What happened to a PQ3 lock in one transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PqAddressEventKind {
    /// A PQ3 output paid to the lock.
    Output {
        /// The output index (after the legacy outputs, PLAN-PQ3-SPEC §2.3).
        index: OutputIndex,
        /// The output value.
        value: Zatoshis,
    },
    /// A PQ3 input signed by the lock's key.
    Spend {
        /// The outpoint it spends.
        spent: Outpoint,
    },
}

/// One entry of a PQ3 address's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PqAddressEvent {
    /// The address.
    pub lock: PqLock,
    /// The block height.
    pub height: Height,
    /// The transaction's position in its block.
    pub tx_index: u32,
    /// The transaction.
    pub txid: TransactionId,
    /// Output or spend.
    pub kind: PqAddressEventKind,
}

/// An unspent PQ3 output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PqUtxo {
    /// The address it pays.
    pub lock: PqLock,
    /// The outpoint.
    pub outpoint: Outpoint,
    /// The value.
    pub value: Zatoshis,
    /// The height of the block that created it.
    pub height: Height,
}

/// The outpoints spent by `events`.
fn spent_outpoints(events: &[PqAddressEvent]) -> HashSet<Outpoint> {
    events
        .iter()
        .filter_map(|event| match event.kind {
            PqAddressEventKind::Spend { spent } => Some(spent),
            PqAddressEventKind::Output { .. } => None,
        })
        .collect()
}

/// The unspent outputs among `events`, in chain order: every output no spend in `events` names.
///
/// `events` must hold every spend of the addresses' outputs up to the tip asked about; history
/// across the whole chain gives that, because an output can only be spent by its own lock.
pub fn pq_utxos(events: &[PqAddressEvent]) -> Vec<PqUtxo> {
    let spent = spent_outpoints(events);
    let mut utxos: Vec<(Height, u32, PqUtxo)> = events
        .iter()
        .filter_map(|event| match event.kind {
            PqAddressEventKind::Output { index, value } => {
                let outpoint = Outpoint {
                    txid: event.txid,
                    index,
                };
                (!spent.contains(&outpoint)).then_some((
                    event.height,
                    event.tx_index,
                    PqUtxo {
                        lock: event.lock,
                        outpoint,
                        value,
                        height: event.height,
                    },
                ))
            }
            PqAddressEventKind::Spend { .. } => None,
        })
        .collect();
    utxos.sort_by_key(|(height, tx_index, utxo)| (*height, *tx_index, utxo.outpoint.index));
    utxos.dedup_by_key(|(_, _, utxo)| utxo.outpoint);
    utxos.into_iter().map(|(_, _, utxo)| utxo).collect()
}

/// The balance of `events`: the unspent value, and the lifetime receipts (every output, a flow
/// total). `None` if the unspent value passes the money supply (overlapping or corrupt data).
pub fn pq_balance(events: &[PqAddressEvent]) -> Option<AddressBalance> {
    let mut seen = HashSet::new();
    let received = ZatoshisFlowSum::try_accumulate(events.iter().filter_map(|event| {
        match event.kind {
            PqAddressEventKind::Output { index, value } => seen
                .insert(Outpoint {
                    txid: event.txid,
                    index,
                })
                .then_some(value),
            PqAddressEventKind::Spend { .. } => None,
        }
    }))?;
    let mut balance = Zatoshis::ZERO;
    for utxo in pq_utxos(events) {
        balance = balance.checked_add(utxo.value)?;
    }
    Some(AddressBalance { balance, received })
}

/// The txids of `events` within `start..=end`, in chain order, each once.
pub fn pq_txids(events: &[PqAddressEvent], start: Height, end: Height) -> Vec<TransactionId> {
    let by_position: BTreeMap<(Height, u32), TransactionId> = events
        .iter()
        .filter(|event| event.height >= start && event.height <= end)
        .map(|event| ((event.height, event.tx_index), event.txid))
        .collect();
    by_position.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(tag: u8) -> PqLock {
        let mut bytes = [tag; PqLock::LEN];
        bytes[0] = 1;
        PqLock(bytes)
    }

    fn txid(tag: u8) -> TransactionId {
        TransactionId::from([tag; 32])
    }

    fn height(h: u32) -> Height {
        Height::try_from(h).expect("a valid height")
    }

    fn output(tag: u8, h: u32, tx: u8, index: u32, value: u64) -> PqAddressEvent {
        PqAddressEvent {
            lock: lock(tag),
            height: height(h),
            tx_index: u32::from(tx),
            txid: txid(tx),
            kind: PqAddressEventKind::Output {
                index,
                value: Zatoshis::new(value).expect("a valid value"),
            },
        }
    }

    fn spend(tag: u8, h: u32, tx: u8, prev_tx: u8, prev_index: u32) -> PqAddressEvent {
        PqAddressEvent {
            lock: lock(tag),
            height: height(h),
            tx_index: u32::from(tx),
            txid: txid(tx),
            kind: PqAddressEventKind::Spend {
                spent: Outpoint {
                    txid: txid(prev_tx),
                    index: prev_index,
                },
            },
        }
    }

    /// Two outputs received, one spent in a later block: the balance is the other, received
    /// counts both, the UTXO set is the other, and the txids are the three transactions in
    /// chain order (each once, though transaction 3 both spends and creates).
    #[test]
    fn folds_balance_utxos_and_txids() {
        let events = vec![
            spend(1, 7, 3, 2, 0),
            output(1, 5, 2, 0, 300),
            output(1, 5, 2, 1, 200),
            output(1, 7, 3, 1, 50),
            output(1, 3, 1, 4, 1_000),
        ];

        let utxos = pq_utxos(&events);
        let outpoints: Vec<_> = utxos
            .iter()
            .map(|u| (u.outpoint.txid, u.outpoint.index))
            .collect();
        assert_eq!(outpoints, vec![(txid(1), 4), (txid(2), 1), (txid(3), 1)]);
        assert_eq!(utxos[0].height, height(3));

        let balance = pq_balance(&events).expect("within the money supply");
        assert_eq!(u64::from(balance.balance), 1_250);
        assert_eq!(u128::from(balance.received), 1_550);

        assert_eq!(
            pq_txids(&events, height(0), height(10)),
            vec![txid(1), txid(2), txid(3)]
        );
        assert_eq!(pq_txids(&events, height(4), height(6)), vec![txid(2)]);
    }

    /// The same output reported twice (an overlap between the store and the window) counts
    /// once.
    #[test]
    fn duplicate_events_count_once() {
        let events = vec![output(1, 5, 2, 0, 300), output(1, 5, 2, 0, 300)];
        assert_eq!(pq_utxos(&events).len(), 1);
        let balance = pq_balance(&events).expect("within the money supply");
        assert_eq!(
            (u64::from(balance.balance), u128::from(balance.received)),
            (300, 300)
        );
    }

    /// No events: zero balance, no UTXOs, no txids.
    #[test]
    fn empty_history() {
        assert!(pq_utxos(&[]).is_empty());
        let balance = pq_balance(&[]).expect("an empty history has a balance");
        assert_eq!(
            (u64::from(balance.balance), u128::from(balance.received)),
            (0, 0)
        );
        assert!(pq_txids(&[], height(0), height(10)).is_empty());
    }
}
