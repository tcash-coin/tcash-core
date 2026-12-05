use std::convert::Infallible;
use std::ops::{ControlFlow, Range};

use futures::TryStreamExt as _;
use jsonrpsee::tracing::info;
use zcash_client_backend::data_api::wallet::decrypt_and_store_transaction;
use zcash_client_backend::{
    data_api::{
        BlockMetadata, WalletCommitmentTrees, WalletRead, WalletWrite, chain::ChainState,
        scanning::ScanRange,
    },
    scanning::{
        SpendIdentifiers,
        full::{self, ScanBlockError},
    },
};
use zcash_primitives::{block::Block, transaction::Transaction};
use zcash_protocol::consensus::BlockHeight;

use crate::{
    components::{
        chain::{Chain, ChainError, ChainView},
        database::DbConnection,
    },
    network::Network,
};

use super::{SyncError, WalletDecryptorHandle};

pub(super) async fn update_subtree_roots<C: Chain>(
    chain: &C,
    db_data: &mut DbConnection,
) -> Result<(), SyncError> {
    // TODO: Query and insert only the subtree roots added since our last query (via the
    // `start_index` parameter of `get_*_subtree_roots`), instead of re-fetching and
    // re-inserting all historical roots on every call. Not urgent: the cost is small and
    // grows very slowly.
    let sapling_roots = chain
        .get_sapling_subtree_roots()
        .await
        .map_err(SyncError::Chain)?;

    info!("Sapling tree has {} subtrees", sapling_roots.len());
    db_data.put_sapling_subtree_roots(0, &sapling_roots)?;

    let orchard_roots = chain
        .get_orchard_subtree_roots()
        .await
        .map_err(SyncError::Chain)?;

    info!("Orchard tree has {} subtrees", orchard_roots.len());
    db_data.put_orchard_subtree_roots(0, &orchard_roots)?;

    // Ironwood (NU6.3) shares the Orchard tree shape. Inserting its subtree roots is what
    // lets received Ironwood notes become spendable; without them the tree never
    // stabilizes and the notes stay pending.
    let ironwood_roots = chain
        .get_ironwood_subtree_roots()
        .await
        .map_err(SyncError::Chain)?;

    info!("Ironwood tree has {} subtrees", ironwood_roots.len());
    db_data.put_ironwood_subtree_roots(0, &ironwood_roots)?;

    Ok(())
}

/// Maps the error type produced by [`full::scan_block`] into a [`SyncError`].
fn scan_block_error(e: ScanBlockError<Infallible>) -> SyncError {
    match e {
        ScanBlockError::Scan(e) => SyncError::Scan(e),
        // The address lookup is infallible, and `ScanBlockError` is non-exhaustive, so
        // map any future variants to a generic error rather than panicking.
        other => SyncError::Chain(ChainError::backend(other.to_string())),
    }
}

/// Clamps a scan `range` so it stops before a known consensus-divergence height: scanning at
/// or beyond that height would interpret the chain under rules this build does not follow.
///
/// The result distinguishes the three ways a range relates to the boundary:
///
/// * `Break(height)` — the whole range lies at or beyond the boundary; scan nothing and stop
///   at `height`.
/// * `Continue(Some(height))` — the range straddles the boundary; scan `range.start..height`,
///   then stop at `height`.
/// * `Continue(None)` — the range lies entirely below the boundary (or there is no boundary);
///   scan it in full and carry on.
///
/// A range whose exclusive end is exactly the boundary is *not* trimmed: its last block is
/// `boundary - 1`, which is still below the divergence height.
fn clamp_to_boundary(
    range: &Range<BlockHeight>,
    shutdown_height: Option<BlockHeight>,
) -> ControlFlow<BlockHeight, Option<BlockHeight>> {
    let end = shutdown_height.map_or(range.end, |h| h.min(range.end));
    if end <= range.start {
        ControlFlow::Break(end)
    } else if end < range.end {
        ControlFlow::Continue(Some(end))
    } else {
        ControlFlow::Continue(None)
    }
}

/// Loads a predecessor tree state and a complete contiguous block range from one chain
/// view.
///
/// The returned batch is all-or-nothing. If the view expires while its block stream is
/// in flight, the partial vector is dropped with the error before any block is queued for
/// decryption or written to the wallet database.
async fn collect_block_range<V: ChainView>(
    chain_view: &V,
    range: &Range<BlockHeight>,
) -> Result<Option<(ChainState, Vec<Block>)>, SyncError> {
    let Some(from_state) = chain_view
        .tree_state_as_of(range.start - 1)
        .await
        .map_err(SyncError::Chain)?
    else {
        return Ok(None);
    };

    let blocks = chain_view
        .stream_blocks(range)
        .try_collect()
        .await
        .map_err(SyncError::Chain)?;

    Ok(Some((from_state, blocks)))
}

/// Scans a contiguous sequence of blocks in the main chain.
pub(super) async fn scan_blocks<V: ChainView>(
    chain_view: V,
    db_data: &mut DbConnection,
    params: &Network,
    scan_range: &ScanRange,
    decryptor: &WalletDecryptorHandle,
    shutdown_height: Option<BlockHeight>,
) -> Result<ControlFlow<BlockHeight>, SyncError> {
    // Clamp the range to stop before any known consensus-divergence height (see
    // [`clamp_to_boundary`]). If the whole range is at or beyond the boundary there is nothing
    // left to scan; otherwise `boundary` is `Some(height)` when we trimmed, which we report
    // after scanning so the caller can shut down.
    let boundary = match clamp_to_boundary(scan_range.block_range(), shutdown_height) {
        ControlFlow::Break(end) => return Ok(ControlFlow::Break(end)),
        ControlFlow::Continue(boundary) => boundary,
    };
    let clamped;
    let scan_range = if let Some(end) = boundary {
        clamped = ScanRange::from_parts(scan_range.block_range().start..end, scan_range.priority());
        &clamped
    } else {
        scan_range
    };

    // Load the whole fixed-view batch before beginning decryption or database work. An
    // expired view therefore discards every block collected from that view.
    if let Some((from_state, blocks_to_apply)) =
        collect_block_range(&chain_view, scan_range.block_range()).await?
    {
        info!("Scanning blocks {}", scan_range);

        // TCASH PQ3 (PLAN P36): compact scanning does not see PQ3 outputs or inputs, so the
        // blocks' transactions that carry any are stored separately once the blocks are in.
        let mut pq3_txs = vec![];
        for block in &blocks_to_apply {
            pq3_txs.extend(pq3_transactions(block)?);
        }

        // Queue the blocks for batch decryption.
        let mut batch = Vec::with_capacity(scan_range.len());
        for block in blocks_to_apply {
            let height = block.claimed_height();
            let result = decryptor
                .queue_block(block)
                .await
                .ok_or(SyncError::BatchDecryptorUnavailable)?;
            batch.push((height, result));
        }

        let mut prior_block_metadata = Some(BlockMetadata::from_parts(
            from_state.block_height(),
            from_state.block_hash(),
            Some(from_state.final_sapling_tree().tree_size() as u32),
            Some(from_state.final_orchard_tree().tree_size() as u32),
            Some(from_state.final_ironwood_tree().tree_size() as u32),
        ));

        // Get the identifiers of the unspent outputs we are tracking, and the transparent
        // addresses we control.
        let mut spend_ids = SpendIdentifiers::unspent(db_data)?;
        let addresses = db_data.get_transparent_receiver_accounts()?;

        // Now wait on the batch and scan each block as it becomes available.
        let mut scanned_blocks = Vec::with_capacity(scan_range.len());
        for (height, result) in batch {
            let (scanning_keys, header, vtx) = result
                .await
                .map_err(|_| SyncError::BatchDecryptorUnavailable)?;

            let scanned_block = full::scan_block(
                params,
                height,
                &header,
                vtx,
                &scanning_keys,
                &spend_ids,
                prior_block_metadata.as_ref(),
                |address| Ok::<_, Infallible>(addresses.get(address).copied()),
            )
            .map_err(scan_block_error)?;

            spend_ids.update_with(&scanned_block);
            prior_block_metadata = Some(scanned_block.to_block_metadata());
            scanned_blocks.push(scanned_block);
        }

        let mut scanned_blocks = Some(scanned_blocks);
        commit_scanned(db_data, |db_data, pq3| match pq3 {
            Some(()) => store_pq3_transactions(params, db_data, &pq3_txs),
            None => Ok(tokio::task::block_in_place(|| {
                db_data.put_blocks(&from_state, scanned_blocks.take().unwrap_or_default())
            })?),
        })?;
    } else {
        info!(
            "{} is greater than chain view's tip ({}), skipping",
            scan_range.block_range().start - 1,
            chain_view.tip().await.map_err(SyncError::Chain)?.height(),
        );
        // The range starts beyond the chain view's tip (a reorg race), so we scanned nothing
        // and have not reached the divergence boundary; let the caller retry.
        return Ok(ControlFlow::Continue(()));
    }

    Ok(match boundary {
        Some(end) => ControlFlow::Break(end),
        None => ControlFlow::Continue(()),
    })
}

/// Scans a block in the main chain.
pub(super) async fn scan_block<V: ChainView>(
    chain_view: &V,
    db_data: &mut DbConnection,
    params: &Network,
    block: Block,
    decryptor: &WalletDecryptorHandle,
    shutdown_height: Option<BlockHeight>,
) -> Result<ControlFlow<BlockHeight>, SyncError> {
    let height = block.claimed_height();

    // Refuse to scan at or beyond a known consensus-divergence height: from here on the
    // backing node follows rules this build cannot interpret, so scanning would corrupt the
    // wallet's view. Signal the boundary so the caller can shut down gracefully.
    if shutdown_height.is_some_and(|h| height >= h) {
        return Ok(ControlFlow::Break(height));
    }

    let from_state = chain_view
        .tree_state_as_of(height - 1)
        .await
        .map_err(SyncError::Chain)?
        .ok_or_else(|| {
            SyncError::Chain(ChainError::backend(
                "Programming error: tried to scan block ahead of the chain view's tip",
            ))
        })?;

    info!("Scanning block {} ({})", height, block.header().hash());
    let pq3_txs = pq3_transactions(&block)?;
    let result = decryptor
        .queue_block(block)
        .await
        .ok_or(SyncError::BatchDecryptorUnavailable)?;

    let prior_block_metadata = Some(BlockMetadata::from_parts(
        from_state.block_height(),
        from_state.block_hash(),
        Some(from_state.final_sapling_tree().tree_size() as u32),
        Some(from_state.final_orchard_tree().tree_size() as u32),
        Some(from_state.final_ironwood_tree().tree_size() as u32),
    ));

    // Get the identifiers of the unspent outputs we are tracking, and the transparent
    // addresses we control.
    let spend_ids = SpendIdentifiers::unspent(db_data)?;
    let addresses = db_data.get_transparent_receiver_accounts()?;

    let (scanning_keys, header, vtx) = result
        .await
        .map_err(|_| SyncError::BatchDecryptorUnavailable)?;

    let scanned = full::scan_block(
        params,
        height,
        &header,
        vtx,
        &scanning_keys,
        &spend_ids,
        prior_block_metadata.as_ref(),
        |address| Ok::<_, Infallible>(addresses.get(address).copied()),
    )
    .map_err(scan_block_error)?;

    let mut scanned = Some(scanned);
    commit_scanned(db_data, |db_data, pq3| match pq3 {
        Some(()) => store_pq3_transactions(params, db_data, &pq3_txs),
        None => Ok(tokio::task::block_in_place(|| {
            db_data.put_blocks(&from_state, scanned.take().into_iter().collect::<Vec<_>>())
        })?),
    })?;

    Ok(ControlFlow::Continue(()))
}

/// The transactions of `block` that have PQ3 inputs or outputs, with the block's height.
///
/// Copied by re-encoding (a `Transaction` is not `Clone`); PQ3 transactions are rare.
fn pq3_transactions(block: &Block) -> Result<Vec<(BlockHeight, Transaction)>, SyncError> {
    let height = block.claimed_height();
    let mut result = vec![];
    for tx in block.vtx() {
        if tx
            .pq_bundle()
            .is_some_and(|b| !(b.vin().is_empty() && b.vout().is_empty()))
        {
            let mut bytes = vec![];
            tx.write(&mut bytes)
                .and_then(|()| Transaction::read(&bytes[..], tx.consensus_branch_id()))
                .map(|copy| result.push((height, copy)))
                .map_err(|e| SyncError::Chain(ChainError::backend(e.to_string())))?;
        }
    }
    Ok(result)
}

/// Stores the PQ3 transactions of a batch of blocks, as mined at their heights. The wallet
/// records only those that pay or spend its PQ3 addresses' outputs. Storing them again is
/// harmless (the store updates the same rows).
fn store_pq3_transactions(
    params: &Network,
    db_data: &mut DbConnection,
    txs: &[(BlockHeight, Transaction)],
) -> Result<(), SyncError> {
    for (height, tx) in txs {
        tokio::task::block_in_place(|| {
            decrypt_and_store_transaction(params, db_data, tx, Some(*height))
        })?;
    }
    Ok(())
}

/// TCASH FC-09: commits a batch of scanned blocks with its PQ3 transactions, through `step`:
/// `step(db, Some(()))` stores the batch's PQ3 transactions, `step(db, None)` writes the blocks
/// (`put_blocks`, which marks them scanned).
///
/// The PQ3 transactions are stored first: compact scanning doesn't see PQ3 outputs or spends,
/// so once the blocks are marked scanned nothing finds them again. Upstream order (blocks, then
/// PQ3 transactions, each in its own database transaction) lost them for good if the wallet was
/// killed or the store failed in between. Stored first, a failure before the blocks are written
/// leaves the blocks unscanned, so they are scanned (and the PQ3 transactions stored) again. A
/// transaction stored before its block row exists has its mined height but no block link, so
/// the PQ3 transactions are stored once more after the blocks, which links them, as before.
fn commit_scanned<D>(
    db_data: &mut D,
    mut step: impl FnMut(&mut D, Option<()>) -> Result<(), SyncError>,
) -> Result<(), SyncError> {
    step(db_data, Some(()))?;
    step(db_data, None)?;
    step(db_data, Some(()))
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    /// FC-09: a batch's PQ3 transactions are stored before its blocks are marked scanned, so a
    /// failure (or a kill) between the two leaves the blocks to be scanned again rather than
    /// marked scanned without their PQ3 transactions; they are stored again after the blocks.
    #[test]
    fn pq3_transactions_are_stored_before_the_blocks_are_marked_scanned() {
        // The steps that reached the database, in order: "pq3" or "blocks".
        #[derive(Default)]
        struct Db(Vec<&'static str>);
        let fail = || SyncError::BatchDecryptorUnavailable;

        // Without failures: PQ3 transactions, blocks, PQ3 transactions again.
        let mut db = Db::default();
        commit_scanned(&mut db, |db, pq3| {
            db.0.push(if pq3.is_some() { "pq3" } else { "blocks" });
            Ok(())
        })
        .expect("no step fails");
        assert_eq!(db.0, ["pq3", "blocks", "pq3"]);

        // Storing the PQ3 transactions fails: the blocks are not marked scanned.
        let mut db = Db::default();
        commit_scanned(&mut db, |db, pq3| match pq3 {
            Some(()) => Err(fail()),
            None => {
                db.0.push("blocks");
                Ok(())
            }
        })
        .expect_err("the PQ3 store fails");
        assert!(
            db.0.is_empty(),
            "blocks marked scanned without their PQ3 transactions"
        );

        // Writing the blocks fails: the PQ3 transactions are already stored.
        let mut db = Db::default();
        commit_scanned(&mut db, |db, pq3| match pq3 {
            Some(()) => {
                db.0.push("pq3");
                Ok(())
            }
            None => Err(fail()),
        })
        .expect_err("the block write fails");
        assert_eq!(db.0, ["pq3"]);
    }

    use zcash_protocol::consensus::BlockHeight;

    use super::{SyncError, clamp_to_boundary, commit_scanned};

    fn h(height: u32) -> BlockHeight {
        BlockHeight::from_u32(height)
    }

    #[test]
    fn clamp_without_boundary_scans_whole_range() {
        // No known divergence height: never clamp, never signal a stop.
        assert_eq!(
            clamp_to_boundary(&(h(50)..h(80)), None),
            ControlFlow::Continue(None),
        );
    }

    #[test]
    fn clamp_range_entirely_below_boundary_scans_whole_range() {
        assert_eq!(
            clamp_to_boundary(&(h(50)..h(80)), Some(h(100))),
            ControlFlow::Continue(None),
        );
    }

    #[test]
    fn clamp_range_ending_at_boundary_is_not_trimmed() {
        // A half-open range ending exactly at the boundary scans up to `boundary - 1`, which
        // is still below the divergence height, so it is neither trimmed nor stopped early.
        assert_eq!(
            clamp_to_boundary(&(h(95)..h(100)), Some(h(100))),
            ControlFlow::Continue(None),
        );
    }

    #[test]
    fn clamp_range_straddling_boundary_trims_and_stops() {
        // Scan 90..100 (up to block 99); block 100, where the new rules take effect, is left
        // unscanned, and the boundary is reported so the caller shuts down.
        assert_eq!(
            clamp_to_boundary(&(h(90)..h(110)), Some(h(100))),
            ControlFlow::Continue(Some(h(100))),
        );
    }

    #[test]
    fn clamp_range_starting_at_boundary_scans_nothing() {
        assert_eq!(
            clamp_to_boundary(&(h(100)..h(110)), Some(h(100))),
            ControlFlow::Break(h(100)),
        );
    }

    #[test]
    fn clamp_range_entirely_above_boundary_scans_nothing() {
        assert_eq!(
            clamp_to_boundary(&(h(150)..h(200)), Some(h(100))),
            ControlFlow::Break(h(100)),
        );
    }
}
