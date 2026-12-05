//! TCASH (PLAN-PHASE4 ZN7, PLAN P28): the PQ3 address index.
//!
//! Two tables, both introduced in schema v1.4.0 and both empty on a Zcash network (no Zcash
//! transaction has PQ3 data):
//!
//! - `pq_transparent`: `Height -> StoredEntryVar<PqTxList>`, a block's PQ3 inputs and outputs,
//!   sparse like `ironwood`;
//! - `pq_address_history`: `lock -> StoredEntryFixed<PqAddrEvent>` (`DUP_SORT | DUP_FIXED`), one
//!   entry per PQ3 output paid to a lock and per PQ3 input signed by it.
//!
//! Both are written in the same LMDB transaction as the rest of a block, and deleted with it on a
//! rollback, so the index always describes exactly the blocks the store holds. The per-block row is
//! what makes the delete exact: the entries to remove are recomputed from it.

use std::collections::HashSet;

use lmdb::{Cursor as _, Database, RwTransaction, Transaction as _, WriteFlags};
use zaino_encoding::ZainoVersionedSerde as _;

use super::DbV1;
use crate::entry::{StoredEntryFixed, StoredEntryVar};
use crate::error::StoreError;
use crate::types::{IndexedBlock, PqAddrEvent, PqCompactTx, PqTxList, PQ_LOCK_LEN};

/// One block's PQ3 rows, ready to put or delete.
#[derive(Debug, Default)]
pub(crate) struct BlockPqRows {
    /// The `pq_transparent` row; `None` when the block has no PQ3 data.
    row: Option<StoredEntryVar<PqTxList>>,
    /// The `pq_address_history` entries, sorted by lock then entry bytes.
    events: Vec<([u8; PQ_LOCK_LEN], Vec<u8>)>,
}

impl BlockPqRows {
    /// Builds `block`'s PQ3 rows. `height_bytes` is the block's encoded height key.
    pub(crate) fn of_block<Work>(
        block: &IndexedBlock<Work>,
        height_bytes: &[u8],
    ) -> Result<Self, StoreError> {
        let height = block.context.index.height.0;
        let transactions = block.transactions();
        if transactions.iter().all(|tx| tx.pq().is_empty()) {
            return Ok(Self::default());
        }

        let mut events = Vec::new();
        let mut list = Vec::with_capacity(transactions.len());
        for (position, tx) in transactions.iter().enumerate() {
            let pq: &PqCompactTx = tx.pq();
            if pq.is_empty() {
                list.push(None);
                continue;
            }
            let tx_index = u16::try_from(position).map_err(|_| StoreError::InvalidBlock {
                height,
                hash: *block.hash(),
                reason: format!("transaction index {position} out of range"),
            })?;
            let txid = tx.txid().0;
            for output in pq.outputs() {
                let event =
                    PqAddrEvent::output(height, tx_index, txid, output.index(), output.value());
                events.push((*output.lock(), event));
            }
            for (input_index, input) in pq.inputs().iter().enumerate() {
                let input_index = u32::try_from(input_index).map_err(|_| {
                    StoreError::Custom(format!("PQ3 input index out of range at {height}"))
                })?;
                let event = PqAddrEvent::spend(
                    height,
                    tx_index,
                    txid,
                    input_index,
                    *input.prev_txid(),
                    input.prev_index(),
                );
                events.push((*input.lock(), event));
            }
            list.push(Some(pq.clone()));
        }

        let mut events = events
            .into_iter()
            .map(|(lock, event)| Ok((lock, StoredEntryFixed::new(lock, event).to_bytes()?)))
            .collect::<Result<Vec<_>, StoreError>>()?;
        events.sort();

        Ok(Self {
            row: Some(StoredEntryVar::new(height_bytes, PqTxList::new(list))),
            events,
        })
    }

    /// Puts these rows in `txn`.
    ///
    /// The `pq_transparent` row is put `NO_OVERWRITE` unless `idempotent`, where an existing
    /// byte-identical row is accepted (a resumed migration). History entries are duplicate values;
    /// putting an identical one again is a no-op in LMDB, so they are idempotent either way.
    pub(crate) fn put(
        &self,
        txn: &mut RwTransaction<'_>,
        pq_transparent: Database,
        pq_address_history: Database,
        height_bytes: &[u8],
        idempotent: bool,
    ) -> Result<(), StoreError> {
        let Some(row) = &self.row else {
            return Ok(());
        };
        let bytes = row.to_bytes()?;
        match txn.put(
            pq_transparent,
            &height_bytes,
            &bytes,
            WriteFlags::NO_OVERWRITE,
        ) {
            Ok(()) => {}
            Err(lmdb::Error::KeyExist) if idempotent => {
                if txn.get(pq_transparent, &height_bytes)? != bytes.as_slice() {
                    return Err(StoreError::Custom(format!(
                        "conflicting existing pq_transparent row at {}",
                        hex::encode(height_bytes)
                    )));
                }
            }
            Err(error) => return Err(StoreError::LmdbError(error)),
        }
        for (lock, entry) in &self.events {
            txn.put(pq_address_history, lock, entry, WriteFlags::empty())?;
        }
        Ok(())
    }

    /// Deletes these rows in `txn`. Missing rows are tolerated, as for every other table on the
    /// delete path.
    pub(crate) fn delete(
        &self,
        txn: &mut RwTransaction<'_>,
        pq_transparent: Database,
        pq_address_history: Database,
        height_bytes: &[u8],
    ) -> Result<(), StoreError> {
        // One duplicate at a time through a cursor (`MDB_GET_BOTH`, then delete at the cursor):
        // `lmdb` 0.8's `RwTransaction::del` with `Some(data)` passes `mdb_del` a pointer to a
        // value that no longer exists, so it cannot delete a single duplicate.
        {
            let mut cursor = txn.open_rw_cursor(pq_address_history)?;
            for (lock, entry) in &self.events {
                match cursor.get(Some(lock), Some(entry), lmdb_sys::MDB_GET_BOTH) {
                    Ok(_) => cursor.del(WriteFlags::empty())?,
                    Err(lmdb::Error::NotFound) => {}
                    Err(error) => return Err(StoreError::LmdbError(error)),
                }
            }
        }
        match txn.del(pq_transparent, &height_bytes, None) {
            Ok(()) | Err(lmdb::Error::NotFound) => Ok(()),
            Err(error) => Err(StoreError::LmdbError(error)),
        }
    }
}

impl DbV1 {
    /// Every PQ3 history entry of `locks` within heights `start..=end`, in lock order and, for
    /// each lock, chain order. A lock asked for twice is answered once.
    pub(crate) async fn pq_address_events(
        &self,
        locks: &[[u8; PQ_LOCK_LEN]],
        start: u32,
        end: u32,
    ) -> Result<Vec<([u8; PQ_LOCK_LEN], PqAddrEvent)>, StoreError> {
        let mut unique: Vec<[u8; PQ_LOCK_LEN]> = locks
            .iter()
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        unique.sort();
        tokio::task::block_in_place(|| {
            let txn = self.env.begin_ro_txn()?;
            let mut events = Vec::new();
            for lock in &unique {
                let mut cursor = txn.open_ro_cursor(self.pq_address_history)?;
                let iter = match cursor.iter_dup_of(lock) {
                    Ok(iter) => iter,
                    Err(lmdb::Error::NotFound) => continue,
                    Err(error) => return Err(StoreError::LmdbError(error)),
                };
                for (key, value) in iter {
                    if key != lock.as_slice() {
                        break;
                    }
                    let entry =
                        StoredEntryFixed::<PqAddrEvent>::from_bytes(value).map_err(|e| {
                            StoreError::Custom(format!("pq_address_history decode error: {e}"))
                        })?;
                    if !entry.verify(lock) {
                        return Err(StoreError::Custom(
                            "pq_address_history checksum mismatch".to_string(),
                        ));
                    }
                    let event = *entry.inner();
                    if event.height() > end {
                        break;
                    }
                    if event.height() >= start {
                        events.push((*lock, event));
                    }
                }
            }
            Ok(events)
        })
    }
}
