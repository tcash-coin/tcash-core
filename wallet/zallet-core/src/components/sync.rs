//! The Zallet sync engine.
//!
//! # Design
//!
//! Zallet uses `zcash_client_sqlite` for its wallet, which stores its own view of the
//! chain. The goal of this engine is to keep the wallet's chain view as closely synced to
//! the network's chain as possible. This means handling environmental events such as:
//!
//! - A new block being mined.
//! - A reorg to a different chain.
//! - A transaction being added to the mempool.
//! - A new viewing capability being added to the wallet.
//! - The wallet starting up after being offline for some time.
//!
//! To handle this, we split the chain into two "regions of responsibility":
//!
//! - The [`steady_state`] task handles the region of the chain within 100 blocks of the
//!   network chain tip (corresponding to Zebra's "non-finalized state"). This task is
//!   started once when Zallet starts, and any error will cause Zallet to shut down.
//! - The [`recover_history`] task handles the region of the chain farther than 100 blocks
//!   from the network chain tip (corresponding to Zebra's "finalized state"). This task
//!   is active whenever there are unscanned blocks in this region.
//!
//! Note the boundary between these regions may be less than 100 blocks from the network
//! chain tip at times, due to how reorgs are implemented in Zebra; the boundary ratchets
//! forward as the chain tip height increases, but never backwards.
//!
//! The `ChainView` can be behind the wallet's view of the chain tip: a restarted zebrad (or
//! the wallet's read of it, after a wallet restart) serves its on-disk tip until it reloads
//! or re-syncs its newer blocks, and can lose the newest ones for good. When the node's tip
//! is below the wallet's on the same chain, the wallet keeps its tip and waits for the node
//! (TCASH WR2-5; see `node_is_behind`). It is locked meanwhile (WR2-11), unless the node itself
//! already has the wallet's tip and only the backend's view of it lags (TCASH WR3-1; see
//! `live_node_tip`).

use std::ops::ControlFlow;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use std::time::Duration;

use futures::TryStreamExt as _;
use jsonrpsee::tracing::{self, debug, info, warn};
#[cfg(not(feature = "spend-index"))]
use std::collections::HashSet;
#[cfg(not(feature = "spend-index"))]
use std::ops::Range;
use tokio::{sync::Notify, task::AbortHandle, time};
#[cfg(not(feature = "spend-index"))]
use zcash_client_backend::data_api::{
    CoinbaseFilter, InputSource, TransactionsInvolvingAddress,
    wallet::{ConfirmationsPolicy, TargetHeight, input_selection::LockFilter},
};
use zcash_client_backend::{
    data_api::{
        TransactionDataRequest, TransactionStatus, WalletRead, WalletWrite,
        scanning::{ScanPriority, ScanRange},
        wallet::decrypt_and_store_transaction,
    },
    scanning::ScanningKeys,
    sync::decryptor,
};
use zcash_client_sqlite::AccountUuid;
use zcash_client_sqlite::error::SqliteClientError;
use zcash_primitives::block::BlockHash;
#[cfg(not(feature = "spend-index"))]
use zcash_protocol::TxId;
use zcash_protocol::consensus::BlockHeight;
use zip32::Scope;

use super::{
    TaskHandle,
    chain::{Chain, ChainBlock, ChainError, ChainView},
    database::{Database, DbConnection},
};
use crate::{config::ZalletConfig, error::Error, fl, network::Network};

mod error;
pub(crate) use error::SyncError;

pub(crate) mod status;
pub(crate) use status::{SyncStatus, SyncStatusReader, SyncStatusWriter, fully_synced_height};

mod locator;
mod steps;
mod unmined;

#[derive(Debug)]
pub(crate) struct WalletSync {}

/// Handle the RPC layer uses to reload the sync engine's viewing keys after a key import.
pub(crate) type WalletDecryptorHandle = decryptor::Handle<AccountUuid, (AccountUuid, Scope)>;

/// Engine half of the batch decryptor, driven by the sync tasks spawned by [`WalletSync::spawn`].
pub(crate) type WalletDecryptorEngine = decryptor::Engine<AccountUuid, (AccountUuid, Scope)>;

/// Owns cancellation for wallet-sync tasks until the complete task set is returned.
struct PendingWalletSyncTasks {
    abort_handles: Vec<AbortHandle>,
}

impl PendingWalletSyncTasks {
    fn new(first_task: &TaskHandle) -> Self {
        Self {
            abort_handles: vec![first_task.abort_handle()],
        }
    }

    fn include(&mut self, task: &TaskHandle) {
        self.abort_handles.push(task.abort_handle());
    }

    fn transfer_to_caller(mut self) {
        self.abort_handles.clear();
    }
}

impl Drop for PendingWalletSyncTasks {
    fn drop(&mut self) {
        for abort_handle in &self.abort_handles {
            abort_handle.abort();
        }
    }
}

impl WalletSync {
    /// Builds the batch decryptor. Split from [`WalletSync::spawn`] so the RPC server can be
    /// handed a handle before `spawn`'s initial scan, which would otherwise delay RPC startup.
    pub(crate) fn build_decryptor() -> (WalletDecryptorHandle, WalletDecryptorEngine) {
        // The batch decryptor's built-in queue size (1000) and batch-size threshold (200)
        // are appropriate for Zallet. Its batch start delay is shortened (WR2-6).
        decryptor::new()
            .batch_start_delay(BATCH_START_DELAY)
            .build()
    }

    /// Initializes wallet sync and returns its complete task set.
    ///
    /// On success, the caller owns cancellation for every returned task and must register
    /// that ownership before its next cancellable await.
    pub(crate) async fn spawn<C: Chain>(
        config: &ZalletConfig,
        db: Database,
        chain: C,
        shutdown_height: Option<BlockHeight>,
        decryptor: WalletDecryptorHandle,
        decryptor_engine: WalletDecryptorEngine,
        status: SyncStatusWriter,
    ) -> Result<(TaskHandle, TaskHandle, TaskHandle, TaskHandle), Error> {
        let params = config.consensus.network();
        let recover_batch_size = config.sync.recover_batch_size();
        // TCASH WR1: the wallet's own unmined transactions are handed to the node again on
        // each new tip, and checked for ones that can never be mined, unless the wallet is
        // configured not to broadcast at all.
        let rebroadcast = config.external.broadcast();

        // Spawn the processing tasks.
        let batch_decryptor_task = {
            let mut db_data = db.handle().await?;
            crate::spawn!("Batch decryptor", async move {
                batch_decryptor(params, db_data.as_mut(), decryptor_engine).await?;
                Ok(())
            })
        };
        let mut pending_tasks = PendingWalletSyncTasks::new(&batch_decryptor_task);

        // Ensure the wallet is in a state that the sync tasks can work with.
        let mut db_data = db.handle().await?;
        let initialized = initialize(
            &chain,
            &params,
            db_data.as_mut(),
            decryptor.clone(),
            shutdown_height,
            &status,
        )
        .await;
        let (starting_tip, starting_boundary) = match initialized {
            Ok(tips) => tips,
            Err(e) => {
                // TCASH WR3-9: abort the batch decryptor and wait for it to end before failing.
                // `abort` only requests cancellation, so the engine could otherwise still
                // answer a request (`reload_keys`) after a failed startup returned: the test
                // `wallet_sync_error_shuts_down_the_spawned_batch_decryptor` failed or hung now
                // and then under load.
                drop(pending_tasks);
                let _ = batch_decryptor_task.await;
                return Err(e.into());
            }
        };

        // Manage the boundary between the `steady_state` and `recover_history` tasks with
        // an atomic.
        let current_boundary = Arc::new(SyncBoundary::new(starting_boundary));

        // Wake the data-requests task after sync steps that can add or unblock requests.
        let data_request_signal = Arc::new(Notify::new());
        let data_request_signal_receiver = data_request_signal.clone();

        // Spawn the ongoing sync tasks.
        let steady_state_task = {
            let chain = chain.clone();
            let lower_boundary = current_boundary.clone();
            let decryptor = decryptor.clone();
            let status = status.clone();
            let data_request_signal = data_request_signal.clone();
            crate::spawn!("Steady state sync", async move {
                steady_state(
                    chain,
                    &params,
                    db_data.as_mut(),
                    starting_tip,
                    lower_boundary,
                    data_request_signal,
                    decryptor,
                    shutdown_height,
                    status,
                    rebroadcast,
                )
                .await?;
                Ok(())
            })
        };
        pending_tasks.include(&steady_state_task);

        let recover_history_task = {
            let chain = chain.clone();
            let mut db_data = db.handle().await?;
            let upper_boundary = current_boundary.clone();
            let data_request_signal = data_request_signal.clone();
            crate::spawn!("Recover history", async move {
                recover_history(
                    chain,
                    &params,
                    db_data.as_mut(),
                    upper_boundary,
                    data_request_signal,
                    decryptor,
                    recover_batch_size,
                    shutdown_height,
                    status,
                )
                .await?;
                Ok(())
            })
        };
        pending_tasks.include(&recover_history_task);

        let mut db_data = db.handle().await?;
        let data_requests_task = crate::spawn!("Data requests", async move {
            data_requests(
                chain,
                &params,
                db_data.as_mut(),
                data_request_signal_receiver,
            )
            .await?;
            Ok(())
        });
        pending_tasks.include(&data_requests_task);

        // This handoff and the return must stay free of awaits: the caller registers every
        // returned handle with its own abort-on-drop owner in the same executor poll.
        pending_tasks.transfer_to_caller();

        Ok((
            steady_state_task,
            recover_history_task,
            batch_decryptor_task,
            data_requests_task,
        ))
    }
}

/// How long the batch decryptor waits after the first request of a batch before decrypting a
/// batch that has not reached its size threshold (WR2-6).
///
/// The built-in 500 ms was paid by every block that [`steady_state`] scans: it queues one
/// block and waits for its result, so catching up with the chain ran at about two blocks a
/// second (a restarted wallet took minutes to catch up). [`steps::scan_blocks`] queues a whole
/// range back to back, which takes far less than this, so its batches still fill. The delay
/// only decides when an under-threshold batch is decrypted, never what is decrypted, so a
/// shorter one cannot change any result.
const BATCH_START_DELAY: Duration = Duration::from_millis(20);

/// TCASH WR2-5: whether the node is behind the wallet: its tip `node_tip` is below the wallet's
/// tip `wallet_tip`, and is the wallet's own block at that height or a height where the wallet
/// holds no block (below its birthday, or not yet scanned by history recovery). A restarted
/// zebrad (or the wallet's read of it, after a wallet restart) serves its on-disk tip until it
/// reloads or re-syncs the newer blocks, and can lose the newest ones for good. The wallet then
/// keeps its tip and waits for the node, rather than treating the node's lower tip as a
/// reorganization (rewinding) or as its own tip (rescanning every block in between).
/// `wallet_hash` gives the wallet's block hash at a height.
///
/// A node tip that differs from the wallet's block at its height is a fork, and is left to the
/// fork-point search. A fork where the wallet holds no block is found once the node's tip
/// reaches a height where it does, or passes the wallet's tip.
fn node_is_behind(
    wallet_tip: ChainBlock,
    node_tip: ChainBlock,
    wallet_hash: impl FnOnce(BlockHeight) -> Result<Option<BlockHash>, SyncError>,
) -> Result<bool, SyncError> {
    if node_tip.height() >= wallet_tip.height() {
        return Ok(false);
    }
    Ok(wallet_hash(node_tip.height())?.is_none_or(|hash| hash == node_tip.hash()))
}

/// TCASH WR3-1, WR3-6: the node's live tip height, if the node itself, asked directly rather
/// than through the backend's chain view, has the wallet's tip block `wallet_tip` on its best
/// chain. The zebra backend rebuilds the node's newest (non-finalized) blocks locally after the
/// wallet starts, so its view can trail the node by up to ~1,000 blocks for a while; the node is
/// then not behind the wallet, only the view is. A node that cannot answer counts as not having
/// the block, so the wallet stays locked as for a node behind it (WR2-11).
async fn live_node_tip<C: Chain>(chain: &C, wallet_tip: ChainBlock) -> Option<BlockHeight> {
    match chain.node_tip_holding(wallet_tip).await {
        Ok(tip) => tip,
        Err(e) => {
            debug!(
                "Could not ask the node whether it has the wallet's tip {}: {e}",
                wallet_tip.height()
            );
            None
        }
    }
}

/// TCASH WR3-7: while only the wallet's view of the node is behind the wallet, how long a
/// steady-state pass streams the mempool before it asks the node again whether it still has the
/// wallet's tip. Otherwise the pass ends only when the view's tip changes, so a view that stopped
/// moving would leave the wallet unlocked after the node reorganized the wallet's tip away.
/// (Shorter in tests, which wait for it.)
const NODE_RECHECK_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};

/// TCASH WR3-4: the wallet's tip `wallet_tip` (its highest scanned block), if the wallet was
/// rewound below steady state's tip `prev_tip` by something other than steady state. Adding an
/// account (`z_getnewaccount`, key imports) rewinds the wallet to a checkpoint below the account's
/// birthday and queues the blocks above it for rescanning. Steady state then looks for its tip's
/// fork point with a locator of the wallet's blocks near `prev_tip`; when the rewind went below
/// every locator height, the locator is empty, which reads as a fresh wallet, so steady state went
/// on from `prev_tip`, never rescanning the rewound blocks: the wallet stayed short of fully synced
/// (and locked) for good. That happens when the wallet scanned the blocks in one batch at startup,
/// so its nearest checkpoint is far down.
fn rewound_tip(prev_tip: ChainBlock, wallet_tip: Option<ChainBlock>) -> Option<ChainBlock> {
    wallet_tip.filter(|wallet_tip| wallet_tip.height() < prev_tip.height())
}

/// Publishes the height to which the wallet counts as fully synced (see
/// [`status::fully_synced_height`]), and whether it has no accounts.
fn publish_fully_synced(
    status: &SyncStatusWriter,
    db_data: &DbConnection,
) -> Result<(), SyncError> {
    let has_accounts = db_data.get_wallet_birthday()?.is_some();
    status.set_fully_synced(
        fully_synced_height(
            db_data.block_fully_scanned()?.map(|m| m.block_height()),
            has_accounts,
            db_data.chain_height()?,
        ),
        !has_accounts,
    );
    Ok(())
}

fn update_boundary(current_boundary: BlockHeight, tip_height: BlockHeight) -> BlockHeight {
    current_boundary.max(tip_height - 100)
}

/// The boundary between the [`steady_state`] and [`recover_history`] tasks' regions of the
/// chain: history recovery scans below it, steady state at and above it.
struct SyncBoundary {
    height: AtomicU32,
    /// TCASH WR4: notified when the boundary moves up, so that history recovery, which
    /// otherwise checks for work every 30 s, starts on the blocks now below it.
    raised: Notify,
}

impl SyncBoundary {
    fn new(height: BlockHeight) -> Self {
        Self {
            height: AtomicU32::new(height.into()),
            raised: Notify::new(),
        }
    }

    fn get(&self) -> BlockHeight {
        BlockHeight::from_u32(self.height.load(Ordering::SeqCst))
    }

    /// Ratchets the boundary up to follow the chain tip `tip_height` (see
    /// [`update_boundary`]), waking history recovery if it moved.
    fn follow_tip(&self, tip_height: BlockHeight) {
        let target = u32::from(update_boundary(BlockHeight::from_u32(0), tip_height));
        if self.height.fetch_max(target, Ordering::SeqCst) < target {
            self.raised.notify_one();
        }
    }
}

/// TCASH WR4: while steady state streams the mempool, how often it checks whether scan work was
/// queued at or above the boundary with history recovery (a new account's or a PQ3 gap's rescan,
/// a range extended around a note history recovery found), which it then scans without waiting
/// for the next block. (Shorter in tests, which wait for it.)
const QUEUED_SCAN_CHECK_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(5)
};

/// The next range queued for scanning that is steady state's to scan, given the wallet's tip
/// `wallet_tip` and the boundary with history recovery (see [`select_initial_scan_range`]).
fn queued_scan_range(
    db_data: &DbConnection,
    wallet_tip: BlockHeight,
    boundary: BlockHeight,
) -> Result<Option<ScanRange>, SyncError> {
    Ok(select_initial_scan_range(
        db_data.suggest_scan_ranges()?,
        wallet_tip,
        boundary,
    ))
}

/// Selects the next scan range for [`initialize`]'s catch-up loop from the wallet's
/// suggestions.
///
/// Every candidate is first clamped to `current_tip`: `suggest_scan_ranges` can return
/// ranges beyond the current chain view's tip when the wallet database previously
/// observed a higher tip than the view now serves (e.g. Zebra's read-only secondary
/// exposing finalized state that lags what the wallet saw before a restart). Such
/// ranges contain nothing scannable, and before this clamp existed, handing one to
/// `scan_blocks` returned `Ok` with no progress and no state change, so the
/// `initialize` loop spun at full speed — burning a core and logging tens of lines per
/// second — until the chain view happened to advance past the range (#636). Clamping
/// scans whatever prefix of a range is actually available now; a range entirely above
/// the tip is dropped, and if nothing scannable remains the caller's no-range arm exits
/// to `steady_state`, which waits for tip changes properly.
///
/// Beyond the clamp, `Verify` ranges are taken as-is, and ranges at `Historic` priority
/// or above are truncated to start at `starting_boundary` (history below the boundary
/// belongs to the `recover_history` task). Lower-priority ranges are not scanned here.
fn select_initial_scan_range(
    suggested: impl IntoIterator<Item = ScanRange>,
    current_tip: BlockHeight,
    starting_boundary: BlockHeight,
) -> Option<ScanRange> {
    suggested
        .into_iter()
        .filter_map(|r| {
            let r = r.truncate_end(current_tip + 1)?;
            if r.priority() == ScanPriority::Verify {
                Some(r)
            } else if r.priority() >= ScanPriority::Historic {
                r.truncate_start(starting_boundary)
            } else {
                None
            }
        })
        .next()
}

/// Prepares the wallet state for syncing.
///
/// Returns the boundary block between [`steady_state`] and [`recover_history`] syncing.
#[tracing::instrument(skip_all)]
async fn initialize<C: Chain>(
    chain: &C,
    params: &Network,
    db_data: &mut DbConnection,
    decryptor: WalletDecryptorHandle,
    shutdown_height: Option<BlockHeight>,
    status: &SyncStatusWriter,
) -> Result<(ChainBlock, BlockHeight), SyncError> {
    info!("Initializing wallet for syncing");

    // Notify the wallet of the current subtree roots.
    steps::update_subtree_roots(chain, db_data).await?;

    // Perform initial scanning prior to firing off the main tasks:
    // - Detect reorgs that might have occurred while the wallet was offline, by
    //   explicitly syncing any `ScanPriority::Verify` ranges.
    // - Ensure that the `steady_state` task starts from the wallet's view of the chain
    //   tip, by explicitly syncing any unscanned ranges from the boundary onward.
    //
    // This ensures that the `recover_history` task only operates over the finalized chain
    // state and doesn't attempt to handle reorgs (which are the responsibility of the
    // `steady_state` task).
    let (current_tip, starting_boundary) = loop {
        // Notify the wallet of the current chain tip.
        let chain_view = chain.snapshot().await.map_err(SyncError::Chain)?;
        let current_tip = chain_view.tip().await.map_err(SyncError::Chain)?;
        info!("Latest block height is {}", current_tip.height());
        db_data.update_chain_tip(current_tip.height())?;
        status.set_tip(current_tip.height());

        // Set the starting boundary between the `steady_state` and `recover_history` tasks.
        let starting_boundary = update_boundary(BlockHeight::from_u32(0), current_tip.height());

        let scan_range = match select_initial_scan_range(
            db_data.suggest_scan_ranges()?,
            current_tip.height(),
            starting_boundary,
        ) {
            Some(r) => r,
            None => {
                // The scan-range loop is about to exit without scanning the tip
                // block — e.g. when the wallet has no shielded scan work and
                // `suggest_scan_ranges` returns nothing in the bands the filter
                // accepts. That would leave `block_metadata(chain_height)`
                // unpopulated, which strands any caller asking the wallet for its
                // view of the tip via `getwalletstatus.wallet_tip` (cf.
                // integration-tests `rebuild_cache`).
                //
                // Best-effort: commit metadata for the tip block here, against the
                // *same* `chain_view` snapshot we just read `current_tip` from so
                // tree state and the block payload come from a single consistent
                // chain view. If the indexer can't serve the block right now, log
                // and continue — `steady_state` will populate metadata as soon as
                // the index catches up. We skip at height 0 because `scan_block`
                // would ask for `tree_state_as_of(height - 1)` and underflow on
                // `BlockHeight`; there is also no useful work to do at genesis.
                if current_tip.height() > BlockHeight::from_u32(0)
                    && db_data.block_metadata(current_tip.height())?.is_none()
                {
                    let attempt = async {
                        let tip_block = chain_view
                            .get_block(current_tip.height())
                            .await
                            .map_err(SyncError::Chain)?
                            .ok_or_else(|| {
                                SyncError::Chain(ChainError::backend(format!(
                                    "chain view did not return its own tip \
                                     block at height {}",
                                    current_tip.height()
                                )))
                            })?;
                        steps::scan_block(
                            &chain_view,
                            db_data,
                            params,
                            tip_block,
                            &decryptor,
                            shutdown_height,
                        )
                        .await
                    };
                    // Only transient failures may be swallowed here. `initialize` hands
                    // `current_tip` to `steady_state` as its starting `prev_tip` whether or
                    // not this scan committed anything, so ignoring a real error leaves
                    // `steady_state` believing the wallet is at a block it never stored. The
                    // next tip change then finds no wallet hash at that height, locates a
                    // lower fork point, and misreads the situation as a reorg -- which is
                    // one way the wallet's tree ends up diverging from the chain's.
                    match attempt.await {
                        Ok(_) => {}
                        Err(e) if is_retryable(&e) => warn!(
                            "Best-effort tip scan during initialize failed; \
                             steady_state will populate metadata once the indexer \
                             catches up: {e}"
                        ),
                        Err(e) => return Err(e),
                    }
                }
                break (current_tip, starting_boundary);
            }
        };

        match steps::scan_blocks(
            chain_view,
            db_data,
            params,
            &scan_range,
            &decryptor,
            shutdown_height,
        )
        .await
        {
            Ok(flow) if flow.is_break() => {
                // The chain has already reached the consensus-divergence height during
                // initial scanning. Stop here with the tip we have; `steady_state` will
                // shut the wallet down rather than advance past the boundary.
                break (current_tip, starting_boundary);
            }
            Ok(_) => {}
            // A stale-view error here means the initial "Verify"/catch-up scan captured
            // a snapshot referencing a non-finalized block that was reorged away before
            // it could be read — the same transient condition `steady_state` already
            // tolerates (see `is_retryable`). Unlike `steady_state`'s loop, this one has
            // no built-in retry, so without this it crashed the whole wallet on startup
            // whenever a reorg happened to be in progress right as it started.
            Err(error) if is_retryable(&error) => {
                warn!(
                    "Chain view became stale during initial scan, re-pinning to the current tip: {error}"
                );
                time::sleep(REORG_RETRY_BACKOFF).await;
            }
            Err(error) => return Err(error),
        }
    };

    // TCASH WR2-5: a node behind the wallet on the same chain (a restarted zebrad that has not
    // yet caught up to where it was) is waited for. Steady state resumes from the wallet's own
    // tip; starting from the node's tip would rescan every block in between, one at a time.
    let starting_tip = match db_data.block_max_scanned()? {
        Some(wallet_tip) => {
            let wallet_tip = ChainBlock::new(wallet_tip.block_height(), wallet_tip.block_hash());
            if node_is_behind(wallet_tip, current_tip, |height| {
                Ok(db_data.get_block_hash(height)?)
            })? {
                info!(
                    "The node's tip {} is below the wallet's {} on the same chain; resuming \
                     from the wallet's tip and waiting for the node to catch up",
                    current_tip.height(),
                    wallet_tip.height(),
                );
                wallet_tip
            } else {
                current_tip
            }
        }
        None => current_tip,
    };

    // Publish the height to which the wallet is now fully scanned, so the RPC layer can
    // tell whether the wallet has caught up enough to be usable.
    publish_fully_synced(status, db_data)?;

    info!(
        "Initial boundary between recovery and steady-state sync is {}",
        starting_boundary,
    );
    Ok((starting_tip, starting_boundary))
}

/// How long to wait before re-pinning the chain view after a retryable chain error, so a
/// backend that is briefly unable to serve reads or has expired a non-finalized view is not
/// polled in a tight loop.
const REORG_RETRY_BACKOFF: Duration = Duration::from_millis(200);

/// Whether a sync error should be retried after re-pinning to the current tip, rather than
/// propagated as fatal. `ViewExpired` is the precise fixed-view invalidation signal; the
/// legacy `Unavailable` category remains retryable for backends that cannot classify the
/// transient condition more precisely.
fn is_retryable(error: &SyncError) -> bool {
    matches!(
        error,
        SyncError::Chain(ChainError::Unavailable(_) | ChainError::ViewExpired(_))
    )
}

/// TCASH FR4: how many consecutive steady-state passes may fail with
/// [`SqliteClientError::ChainHeightUnknown`] (each after recording the chain tip again) before
/// the error ends the task.
const TIP_UNKNOWN_RETRIES: u32 = 5;

/// TCASH FR4: whether a sync error is the wallet database lacking a chain tip, which recording
/// the tip ([`record_chain_tip`]) resolves.
fn is_chain_height_unknown(error: &SyncError) -> bool {
    matches!(error, SyncError::Other(e) if matches!(**e, SqliteClientError::ChainHeightUnknown))
}

/// TCASH FR4: records the tip of a fresh view of `chain` as the wallet's chain tip.
async fn record_chain_tip<C: Chain>(
    chain: &C,
    db_data: &mut DbConnection,
) -> Result<(), SyncError> {
    let tip = chain
        .snapshot()
        .await
        .map_err(SyncError::Chain)?
        .tip()
        .await
        .map_err(SyncError::Chain)?;
    db_data.update_chain_tip(tip.height())?;
    Ok(())
}

/// How far back to step each time the wallet's recorded history is found to be off the
/// backend's best chain. Reorgs are almost always only a few blocks, so the fallback walk
/// below is rarely exercised; it mirrors the mobile wallets, which on a hash mismatch
/// truncate and step back a small fixed amount at a time along their own view of the chain.
const FORK_SEARCH_STEP: u32 = 10;

/// Locates the block from which to resume scanning after the wallet's view of the chain
/// diverges from the backend's best chain.
///
/// First asks the backend for the most recent entry of a [block locator](locator) spanning
/// the reorg window that is on the best chain, which resolves ordinary reorgs in a single
/// round-trip. An **empty** locator means the wallet has no recorded history yet (a fresh
/// wallet), so it simply syncs forward from `prev_tip`.
///
/// If the wallet has fallen far enough behind that its recorded history is below the
/// backend's non-finalized state — so `find_fork_point` cannot locate the divergence — the
/// search falls back to the mobile-wallet behaviour: walk the wallet's own view of the
/// chain back [`FORK_SEARCH_STEP`] blocks at a time, comparing each of the wallet's block
/// hashes against the backend's best chain, until one matches (the resume point) or the
/// wallet birthday is reached (a genuine divergence, which halts syncing).
async fn locate_fork_point<V: ChainView>(
    chain_view: &V,
    db_data: &DbConnection,
    prev_tip: ChainBlock,
) -> Result<ChainBlock, SyncError> {
    let birthday = db_data
        .get_wallet_birthday()?
        .unwrap_or(BlockHeight::from_u32(0));

    // Fast path: locate the fork point within the reorg window in one round-trip.
    let locator = locator::build_block_locator(db_data, prev_tip.height())?;
    match chain_view
        .find_fork_point(&locator)
        .await
        .map_err(SyncError::Chain)?
    {
        Some(fork_point) => return Ok(fork_point),
        // A fresh wallet has no recorded history to fork from; sync forward from prev_tip.
        None if locator.hashes().is_empty() => return Ok(prev_tip),
        None => {}
    }

    // The wallet's recent history is not on the best chain. Walk its own view of the chain
    // back a fixed step at a time, looking for one of its blocks still on the best chain.
    debug!(
        "wallet tip {} (height {}) is not on the best chain; stepping back to find a resume point",
        prev_tip.hash(),
        prev_tip.height(),
    );
    step_back_to_best_chain(chain_view, prev_tip, birthday, |height| {
        Ok(db_data.get_block_hash(height)?)
    })
    .await
}

/// How far below the wallet's tip each successive note-commitment-tree recovery attempt rolls
/// back, in blocks.
///
/// The rungs are: one block (a single bad checkpoint); the wallet's per-block checkpoint depth,
/// which drops out of that window onto the retained periodic anchors; then anchor-interval
/// multiples growing by 4x. The last rung reaches roughly two and a half weeks below the tip,
/// which covers a divergence introduced well before it was noticed, without letting a
/// misdiagnosis walk the wallet back to its birthday one attempt at a time.
///
/// These mirror `zcash_client_sqlite`'s pruning depth (100) and `zcash_client_backend`'s anchor
/// retention interval (288). Both are crate-private upstream, so they are duplicated here; the
/// exact values only affect how quickly recovery escalates, not its correctness.
const TREE_RECOVERY_LADDER: &[u32] = &[1, 100, 288, 288 * 4, 288 * 16, 288 * 64];

/// How many times [`recover_history`] re-attempts a scan that failed with a note commitment
/// tree divergence before giving up, and the delay before each retry.
///
/// History recovery does not repair the tree itself; it waits for [`steady_state`], which owns
/// that recovery, to rewind and re-queue the affected ranges underneath it. These bound how
/// long it is willing to wait.
const TREE_DIVERGENCE_RETRIES: u32 = 5;
const TREE_DIVERGENCE_BACKOFF: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];

/// Whether an error means the wallet's note commitment tree disagrees with the chain's.
///
/// This is a different condition from [`SqliteClientError::BlockConflict`], which says the
/// wallet is on a *different chain* at a known height and is resolved by the fork-point search.
/// A tree conflict says the wallet's *tree* disagrees, which happens both after an undetected
/// reorg and while the wallet is on the canonical chain — for instance when it stored a
/// frontier that was wrong at the time and only now meets one that contradicts it. In the
/// latter case the fork-point search finds nothing wrong and cannot help, so this class needs
/// its own recovery.
///
/// All three variants are included because the same physical failure surfaces under different
/// ones depending on which code path hit it.
fn is_tree_divergence(error: &SyncError) -> bool {
    match error {
        SyncError::Tree(_) => true,
        SyncError::Other(e) => matches!(
            **e,
            SqliteClientError::PutBlocksCommitmentTree { .. }
                | SqliteClientError::CommitmentTree(_)
                | SqliteClientError::TruncateCommitmentTree { .. }
        ),
        _ => false,
    }
}

/// Bookkeeping for note-commitment-tree divergence recovery, carried across [`steady_state`]
/// loop iterations.
#[derive(Debug, Default, PartialEq, Eq)]
struct TreeRecovery {
    /// Rollback attempts made since the divergence was first observed.
    attempts: usize,
    /// The wallet tip at which the divergence was first observed.
    ///
    /// Recovery counts as successful, and `attempts` resets, only once the wallet climbs back
    /// *above* this. Resetting on any successful scan instead would let a one-block rollback
    /// followed by a one-block rescan cycle forever: each rescan would look like progress,
    /// clear the counter, and hit the same conflict again with the ladder back at its first
    /// rung.
    high_water: Option<BlockHeight>,
}

impl TreeRecovery {
    /// Records a divergence observed with the wallet at `wallet_tip`, returning how far below
    /// it to roll back, or `None` once the attempt budget is exhausted.
    fn next_depth(&mut self, wallet_tip: BlockHeight) -> Option<u32> {
        self.high_water.get_or_insert(wallet_tip);
        let depth = TREE_RECOVERY_LADDER.get(self.attempts).copied()?;
        self.attempts += 1;
        Some(depth)
    }

    /// Records that the wallet has scanned up to `wallet_tip`, returning whether this cleared
    /// an in-progress recovery.
    fn note_progress(&mut self, wallet_tip: BlockHeight) -> bool {
        match self.high_water {
            Some(high_water) if wallet_tip > high_water => {
                *self = Self::default();
                true
            }
            _ => false,
        }
    }

    /// The tip at which the current divergence was first seen, for error reporting.
    fn observed_at(&self, wallet_tip: BlockHeight) -> BlockHeight {
        self.high_water.unwrap_or(wallet_tip)
    }
}

/// The height to roll back to for a tree-divergence recovery attempt of the given `depth`,
/// floored at the wallet's `birthday`.
///
/// Returns `None` when the floor leaves nowhere to go: rolling back to where the wallet already
/// is cannot make progress, and retrying from there would spin.
fn tree_recovery_target(
    wallet_tip: BlockHeight,
    depth: u32,
    birthday: BlockHeight,
) -> Option<BlockHeight> {
    let target = BlockHeight::from_u32(
        u32::from(wallet_tip)
            .saturating_sub(depth)
            .max(u32::from(birthday)),
    );
    (target < wallet_tip).then_some(target)
}

/// Resolves the block to resume scanning from after a rewind, given the height the wallet was
/// asked to rewind to and the block it actually landed on.
///
/// Split out from [`truncate_to_wallet_checkpoint`] so the decision is testable without a
/// database.
fn resume_point(
    requested: BlockHeight,
    actual: Option<(BlockHeight, BlockHash)>,
) -> Result<ChainBlock, SyncError> {
    let (height, hash) = actual.ok_or_else(|| {
        SyncError::Chain(ChainError::backend(format!(
            "the wallet has no block recorded at {requested} after truncating to it",
        )))
    })?;

    if height < requested {
        warn!(
            "Requested a rewind to {requested}, but the wallet could only rewind to {height} \
             (older checkpoints have been pruned); resuming from {}",
            height + 1,
        );
    }

    Ok(ChainBlock::new(height, hash))
}

/// Truncates the wallet to `target`, returning the block the wallet actually ended up on.
///
/// [`WalletWrite::truncate_to_height`] snaps the request *down* to the highest height that is
/// a checkpoint in every active pool's note commitment tree. Checkpoints are pruned beyond a
/// bounded depth, retaining only periodic anchors below that, so for a rollback deeper than
/// that window the wallet can land well below `target`.
///
/// Callers must resume scanning from the block this returns, not from `target`. Resuming from
/// `target + 1` after landing lower leaves a gap in the wallet's history and applies the
/// blocks above it onto a stale frontier, which silently diverges the wallet's note commitment
/// tree from the chain's and only surfaces later as an unrecoverable `shardtree` conflict.
fn truncate_to_wallet_checkpoint(
    db_data: &mut DbConnection,
    target: BlockHeight,
) -> Result<ChainBlock, SyncError> {
    let actual = match db_data.truncate_to_height(target) {
        Ok(height) => height,
        // No shared checkpoint at or below `target`, but the wallet told us the lowest height
        // it can reach. Rewinding further than asked is always safe: it only means rescanning
        // more. Rewinding *less* far is what corrupts the tree.
        Err(SqliteClientError::RequestedRewindInvalid {
            safe_rewind_height: Some(safe),
            requested_height,
        }) => {
            warn!(
                "The wallet cannot rewind to {requested_height}; rewinding to the lowest \
                 available checkpoint {safe} instead",
            );
            db_data.truncate_to_height(safe)?
        }
        Err(e) => return Err(e.into()),
    };

    // `truncate_to_height` deletes `blocks` rows strictly above the height it returns, so the
    // row at that height survives and its hash is the wallet's new tip.
    resume_point(actual, db_data.get_block_hash(actual)?.map(|h| (actual, h)))
}

/// Rolls the wallet back to recover from a note commitment tree divergence, returning the
/// block to resume scanning from.
///
/// Each call rolls back further than the last (see [`TREE_RECOVERY_LADDER`]), because the
/// conflicting data can be arbitrarily far below where the conflict was noticed: the wallet
/// stores a bad frontier silently and only fails when a later, correct one contradicts it.
/// Truncation removes tree data above the checkpoint it lands on, so a rollback only repairs
/// the wallet if it reaches past the bad data.
///
/// Recovery is bounded, and gives up with [`SyncError::WalletTreeDiverged`] rather than
/// rewinding indefinitely: past the ladder's reach the wallet is rescanning a lot of history
/// on a guess, and the operator is better placed to choose.
fn recover_from_tree_divergence(
    db_data: &mut DbConnection,
    prev_tip: &ChainBlock,
    recovery: &mut TreeRecovery,
) -> Result<ChainBlock, SyncError> {
    let birthday = db_data
        .get_wallet_birthday()?
        .unwrap_or(BlockHeight::from_u32(0));
    // Take the next rung first: it also records the high-water mark that `observed_at` reads.
    let depth = recovery.next_depth(prev_tip.height());
    let observed_at = recovery.observed_at(prev_tip.height());
    let give_up = move |rolled_back_to| SyncError::WalletTreeDiverged {
        observed_at,
        rolled_back_to,
        birthday,
    };

    let target = depth
        .and_then(|depth| tree_recovery_target(prev_tip.height(), depth, birthday))
        .ok_or_else(|| give_up(prev_tip.height()))?;

    let resume_from = truncate_to_wallet_checkpoint(db_data, target)?;

    // A rung that did not actually move the wallet down cannot break the conflict, and
    // retrying from the same place would spin. This is reachable even with a target below
    // `prev_tip`: truncation snaps to a checkpoint, and if the wallet is already sitting on
    // the lowest one it has, it stays put.
    if resume_from.height() >= prev_tip.height() {
        return Err(give_up(resume_from.height()));
    }

    Ok(resume_from)
}

/// The next height to probe when walking back from `height` toward `birthday`, and whether
/// that probe is the birthday floor (so the search must stop after it).
fn rewind_step(height: BlockHeight, birthday: BlockHeight) -> (BlockHeight, bool) {
    let next = u32::from(height)
        .saturating_sub(FORK_SEARCH_STEP)
        .max(u32::from(birthday));
    (BlockHeight::from_u32(next), next <= u32::from(birthday))
}

/// Walks the wallet's own view of the chain back from `prev_tip` a fixed [`FORK_SEARCH_STEP`]
/// at a time, returning the first of the wallet's blocks whose hash is on the backend's best
/// chain — the point to resume scanning from. `wallet_hash` supplies the wallet's recorded
/// block hash at a height (`None` if it has none there).
///
/// Returns [`SyncError::WalletDivergedBelowBirthday`] if the walk reaches the wallet birthday
/// without rejoining the best chain.
async fn step_back_to_best_chain<V, F>(
    chain_view: &V,
    prev_tip: ChainBlock,
    birthday: BlockHeight,
    wallet_hash: F,
) -> Result<ChainBlock, SyncError>
where
    V: ChainView,
    F: Fn(BlockHeight) -> Result<Option<BlockHash>, SyncError>,
{
    let mut height = prev_tip.height();
    loop {
        let (next, reached_birthday) = rewind_step(height, birthday);
        height = next;
        if let Some(wh) = wallet_hash(height)? {
            let best_chain_hash = chain_view
                .get_block_header(height)
                .await
                .map_err(SyncError::Chain)?
                .map(|header| header.hash());
            if best_chain_hash == Some(wh) {
                return Ok(ChainBlock::new(height, wh));
            }
        }
        if reached_birthday {
            return Err(SyncError::WalletDivergedBelowBirthday { birthday });
        }
    }
}

/// Keeps the wallet state up-to-date with the chain tip, and handles the mempool.
#[tracing::instrument(skip_all)]
#[allow(clippy::too_many_arguments)]
async fn steady_state<C: Chain>(
    chain: C,
    params: &Network,
    db_data: &mut DbConnection,
    mut prev_tip: ChainBlock,
    lower_boundary: Arc<SyncBoundary>,
    data_request_signal: Arc<Notify>,
    decryptor: WalletDecryptorHandle,
    shutdown_height: Option<BlockHeight>,
    status: SyncStatusWriter,
    rebroadcast: bool,
) -> Result<(), SyncError> {
    info!("Steady-state sync task started");

    // Process data requests that accumulated while the wallet was offline.
    data_request_signal.notify_one();

    let mut tree_recovery = TreeRecovery::default();
    // TCASH FR4: consecutive passes that failed because the wallet had no chain tip.
    let mut tip_unknown_retries = 0;
    // TCASH WR2-5: the node tip last seen below the wallet's, so the wait is logged once per
    // node tip.
    let mut waiting_for_node = None;

    loop {
        match steady_state_iteration(
            &chain,
            params,
            db_data,
            &mut prev_tip,
            &lower_boundary,
            &data_request_signal,
            &decryptor,
            shutdown_height,
            &status,
            rebroadcast,
            &mut waiting_for_node,
        )
        .await
        {
            Ok(ControlFlow::Continue(())) => {
                tip_unknown_retries = 0;
                if tree_recovery.note_progress(prev_tip.height()) {
                    info!(
                        "Wallet recovered from the note commitment tree divergence; rescanned \
                         past {}",
                        prev_tip.height(),
                    );
                }
            }
            // The chain reached a consensus-divergence height. Warn and end the task, which
            // triggers a graceful shutdown of the whole wallet. The iteration reports the
            // boundary height it stopped at, so we log that directly.
            Ok(ControlFlow::Break(height)) => {
                warn!(
                    "{}",
                    fl!(
                        "warn-init-consensus-divergence-reached",
                        height = u32::from(height)
                    )
                );
                return Ok(());
            }
            Err(error) => {
                // A stale-view error means the captured snapshot referenced a non-finalized
                // block that was reorged away mid-read. Discard the view, pause briefly, and
                // loop to re-pin to the current tip. Progress already committed to the wallet
                // (and recorded in `prev_tip`) is preserved across the retry.
                if is_retryable(&error) {
                    warn!("Chain view became stale, re-pinning to the current tip: {error}");
                    time::sleep(REORG_RETRY_BACKOFF).await;
                    continue;
                }
                // TCASH FR4: a pass that needed the wallet's chain tip before it was recorded
                // records it and tries again, rather than ending the task (and the wallet).
                // Bounded, so that a tip that cannot be recorded still surfaces as an error.
                if is_chain_height_unknown(&error) && tip_unknown_retries < TIP_UNKNOWN_RETRIES {
                    tip_unknown_retries += 1;
                    warn!(
                        "The wallet's chain tip was not recorded; recording it and retrying \
                         (attempt {tip_unknown_retries} of {TIP_UNKNOWN_RETRIES}): {error}"
                    );
                    if let Err(e) = record_chain_tip(&chain, db_data).await {
                        warn!("Could not record the wallet's chain tip: {e}");
                    }
                    time::sleep(REORG_RETRY_BACKOFF).await;
                    continue;
                }
                // A block conflict means the backend's best chain reorged away the block
                // previously stored at this height. The conflict only tells us that
                // *this* height is wrong, not how deep the reorg actually goes — a reorg
                // that replaced more than one block would leave the block just below the
                // conflict wrong too, and `put_block` only ever checks for a collision at
                // the exact height it's writing, not that its parent still matches what's
                // stored one below it. So don't assume a depth-1 rewind is enough: treat
                // the wallet's last known-good position (`height - 1`) as a fresh
                // "previous tip" and run it through the same fork-point search used for
                // ordinary reorg detection, which walks back as far as it actually needs to.
                if let SyncError::Other(ref e) = error
                    && let SqliteClientError::BlockConflict(height) = **e
                {
                    let rewind_height = height - 1;
                    warn!(
                        "Block at height {height} conflicts with previously stored data \
                         (likely a reorg); searching for the fork point and retrying"
                    );
                    let candidate_tip = ChainBlock::new(
                        rewind_height,
                        db_data.get_block_hash(rewind_height)?.ok_or_else(|| {
                            SyncError::WalletDivergedBelowBirthday {
                                birthday: rewind_height,
                            }
                        })?,
                    );
                    let chain_view = chain.snapshot().await.map_err(SyncError::Chain)?;
                    let fork_point = locate_fork_point(&chain_view, db_data, candidate_tip).await?;
                    // Enter the recovering (safe-mode) state for the rewind and rescan;
                    // `steady_state_iteration` clears it once we reach the chain tip again.
                    // The wallet may only be able to rewind below the fork point, so resume
                    // from wherever it actually landed.
                    let resume_from = truncate_to_wallet_checkpoint(db_data, fork_point.height())?;
                    status.begin_recovery(resume_from.height());
                    prev_tip = resume_from;
                    continue;
                }
                // The wallet's note commitment tree disagrees with the chain's. Unlike a block
                // conflict this is not necessarily a reorg, so the fork-point search cannot
                // resolve it -- on the canonical chain it would find nothing wrong and rewind
                // nowhere. `put_blocks` is transactional, so without recovery here the failing
                // write rolls back, the task exits, and (since any sync-task exit shuts the
                // process down) the wallet crash-loops on the same block forever. Roll back to
                // a progressively older checkpoint and rescan instead.
                if is_tree_divergence(&error) {
                    warn!(
                        "The wallet's note commitment tree diverges from the chain's at {}; \
                         rolling back and rescanning (attempt {} of {}): {error}",
                        prev_tip.height(),
                        tree_recovery.attempts + 1,
                        TREE_RECOVERY_LADDER.len(),
                    );
                    let resume_from =
                        recover_from_tree_divergence(db_data, &prev_tip, &mut tree_recovery)?;
                    status.begin_recovery(resume_from.height());
                    prev_tip = resume_from;
                    continue;
                }
                return Err(error);
            }
        }
    }
}

/// Performs one pass of [`steady_state`]: captures a fresh chain view, applies any new or
/// reorged blocks to the wallet (advancing `prev_tip`), scans the ranges queued at or above the
/// boundary with history recovery, then streams the mempool until the view's tip changes or more
/// such scan work is queued (TCASH WR4).
#[allow(clippy::too_many_arguments)]
async fn steady_state_iteration<C: Chain>(
    chain: &C,
    params: &Network,
    db_data: &mut DbConnection,
    prev_tip: &mut ChainBlock,
    lower_boundary: &SyncBoundary,
    data_request_signal: &Notify,
    decryptor: &WalletDecryptorHandle,
    shutdown_height: Option<BlockHeight>,
    status: &SyncStatusWriter,
    rebroadcast: bool,
    waiting_for_node: &mut Option<ChainBlock>,
) -> Result<ControlFlow<BlockHeight>, SyncError> {
    // TCASH WR3-4: resume from the wallet's own tip if the wallet was rewound below this task's.
    let wallet_tip = db_data
        .block_max_scanned()?
        .map(|m| ChainBlock::new(m.block_height(), m.block_hash()));
    if let Some(rewound_to) = rewound_tip(*prev_tip, wallet_tip) {
        info!(
            "The wallet was rewound to {} (below {}, e.g. for a new account); rescanning from there",
            rewound_to.height(),
            prev_tip.height(),
        );
        *prev_tip = rewound_to;
    }

    let chain_view = chain.snapshot().await.map_err(SyncError::Chain)?;
    let current_tip = chain_view.tip().await.map_err(SyncError::Chain)?;
    let tip_changed = current_tip != *prev_tip;
    // TCASH WR2-5: while the node is behind the wallet on the same chain (restarted, still
    // catching up, or having lost its newest blocks), the wallet keeps its tip and waits: no
    // rewind, no rescan, no rebroadcast or dead-transaction check against the node's older
    // view. Once the node passes the wallet's tip, or forks below it, the usual path applies.
    let node_behind = node_is_behind(*prev_tip, current_tip, |height| {
        Ok(db_data.get_block_hash(height)?)
    })?;
    // TCASH WR3-1: only the view is behind when the node itself has the wallet's tip block.
    let live_tip = if node_behind {
        live_node_tip(chain, *prev_tip).await
    } else {
        None
    };
    let only_view_behind = live_tip.is_some();

    if !node_behind && waiting_for_node.take().is_some() {
        info!(
            "The node's tip {} has reached the wallet's {}",
            current_tip.height(),
            prev_tip.height(),
        );
    }

    // TCASH WR4: the boundary with history recovery follows the view's tip on every pass where
    // the view is not behind the wallet, not only when the tip changes. `initialize` sets it from
    // its own view's tip, which can lag (a boundary of 0); steady state then starts from a tip
    // that view caught up to, and with no new block the boundary stayed there, so history
    // recovery scanned nothing. Not from a tip the view lacks (the node's live tip, or the
    // wallet's own): history recovery reads its blocks through the view.
    if !node_behind {
        lower_boundary.follow_tip(current_tip.height());
    }

    if node_behind {
        if *waiting_for_node != Some(current_tip) {
            if let Some(live_tip) = live_tip {
                info!(
                    "The node's tip {} as the wallet reads it is below the wallet's {}, but the \
                     node has the wallet's tip (and is at {live_tip}); the wallet's view of the \
                     node is catching up",
                    current_tip.height(),
                    prev_tip.height(),
                );
            } else {
                info!(
                    "The node's tip {} is below the wallet's {} on the same chain; waiting for it",
                    current_tip.height(),
                    prev_tip.height(),
                );
            }
        }
        *waiting_for_node = Some(current_tip);
        // TCASH WR2-11: the wallet is not usable until the node has the wallet's blocks: a
        // send could spend notes from blocks the node lacks. The reported tip stays the
        // wallet's, and the node's is published with it.
        //
        // TCASH WR3-1: unless the node has them, and only the backend's view of the node lags
        // (a restarted wallet's zebra backend rebuilds the node's newest blocks): balances and
        // spends come from the wallet's own data, and the node that a send goes to has every
        // block the wallet's notes come from. The wallet still scans nothing until the view
        // passes its tip.
        //
        // TCASH WR3-6: the status's tip is then the node's live tip, so the wallet counts as
        // synced only within the lock threshold of it: a node far ahead of the wallet (it
        // stopped while the node went on) leaves the wallet catching up, and locked.
        if let Some(live_tip) = live_tip {
            status.set_node_behind(None);
            status.set_tip(live_tip);
        } else {
            status.set_node_behind(Some((current_tip.height(), prev_tip.height())));
        }
    } else if tip_changed {
        info!(
            "New chain tip: {} {}",
            current_tip.height(),
            current_tip.hash()
        );
        status.set_tip(current_tip.height());

        // Find where the wallet's history rejoins the backend's best chain.
        let fork_point = locate_fork_point(&chain_view, db_data, *prev_tip).await?;
        assert!(fork_point.height() <= current_tip.height());

        // If the fork point is equal to `prev_tip` then no reorg has occurred.
        if fork_point != *prev_tip {
            // Ensured by `find_fork_point`.
            assert!(fork_point.height() < prev_tip.height());

            // Rewind the wallet to the fork point. `truncate_to_height` fully resets
            // the wallet state to that height, so the blocks in the old fork need no
            // further handling.
            info!(
                "Chain reorg detected, rewinding to {} {}",
                fork_point.height(),
                fork_point.hash()
            );
            // Enter the recovering (safe-mode) state for the duration of the rewind and
            // rescan; it is cleared below once we reach the chain tip again.
            // The wallet may only be able to rewind below the fork point, so resume from
            // wherever it actually landed rather than assuming the fork point.
            let resume_from = truncate_to_wallet_checkpoint(db_data, fork_point.height())?;
            status.begin_recovery(resume_from.height());
            *prev_tip = resume_from;
        };

        // TCASH FR4: record the view's tip before scanning any block. Storing a block's PQ3
        // transactions needs the wallet's chain tip, and FC-09 stores them before the block is
        // written (which, upstream, was what first gave the wallet a tip). A wallet whose
        // startup saw only the genesis block (`update_chain_tip(0)` records nothing, as genesis
        // is below Sapling activation) had no tip, so a first block paying its PQ3 address
        // failed with `ChainHeightUnknown`, and the wallet exited. `initialize` does the same
        // before its scans. After any rewind above (the tip is ignored below the wallet's
        // highest scanned block).
        db_data.update_chain_tip(current_tip.height())?;

        // Fetch blocks that need to be applied to the wallet. This must be built *after* any
        // rewind above: the wallet can land below the fork point, and streaming from the fork
        // point would skip the blocks in between, applying the rest onto a stale frontier.
        let blocks_to_apply = chain_view.stream_blocks_to_tip(prev_tip.height() + 1);
        tokio::pin!(blocks_to_apply);

        // Notify the wallet of block connections.
        while let Some(block) = blocks_to_apply.try_next().await.map_err(SyncError::Chain)? {
            let height = block.claimed_height();
            assert_eq!(height, prev_tip.height() + 1);
            let current_block = ChainBlock::new(height, block.header().hash());

            // `scan_block` refuses to scan at or above a known consensus-divergence height,
            // reporting the boundary instead. From there the backing node follows rules this
            // build cannot interpret, so we stop without recording the unscanned block as our
            // tip; ending the task triggers a graceful shutdown.
            match steps::scan_block(
                &chain_view,
                db_data,
                params,
                block,
                decryptor,
                shutdown_height,
            )
            .await?
            {
                ControlFlow::Break(boundary) => return Ok(ControlFlow::Break(boundary)),
                ControlFlow::Continue(()) => {}
            }
            db_data.update_chain_tip(height)?;

            // Now that we're done applying the block, update our chain pointer.
            *prev_tip = current_block;
        }

        // Block scanning can add data requests. Notify after the database writes commit.
        data_request_signal.notify_one();
    }

    // The backing node's tip may itself sit at or beyond the divergence height — e.g. the
    // chain advanced past it between the startup compatibility check and now, leaving the
    // apply loop above with no blocks below the boundary to scan. In that case we must not
    // stream its mempool either, as those transactions are validated under rules this build
    // cannot interpret. Stop and shut down.
    if let Some(boundary) = shutdown_height.filter(|h| current_tip.height() >= *h) {
        return Ok(ControlFlow::Break(boundary));
    }

    // The wallet has applied every block up to the current tip. Publish how far it is
    // fully scanned (which also reflects `recover_history`'s backfill), mark that steady
    // state has reached the tip, and clear any recovering state now that the rewind (if
    // any) has been rescanned.
    //
    // TCASH WR2-11: not while the node is behind the wallet: the wallet has not reached the
    // node's tip but waits above it, and stays unusable (`SyncStatus::NodeBehind`) until the
    // node passes the wallet's tip or forks below it.
    //
    // TCASH WR3-1: when only the view is behind, the wallet has reached the view's tip, so it is
    // published as such, and is synced if the node's live tip is within the lock threshold
    // (WR3-6); a recovery in progress is ended only once the view passes the wallet's tip.
    // TCASH (review of audit FC-06): a rescan queued while the wallet runs (when PQ3 gap growth
    // adds addresses that blocks already scanned may pay) also covers blocks at or above the
    // boundary, which
    // `recover_history` leaves to this task and which only `initialize` would otherwise scan, at
    // the next start. Scan such ranges once the wallet is at the node's tip.
    //
    // TCASH WR4: all of them, not one per pass: a pass ends only when the tip changes, so with no
    // new block the rest waited for good (the CLI E2E's restore stopped at 117 of 218), and on a
    // live chain a restore went one range per block. Each scan can queue more (a range extended
    // around a note found), so the queue is read again after each. A range that is still queued
    // after its scan (the view could not serve it) is left to a later pass, rather than retried
    // here in a tight loop.
    if !node_behind {
        let mut scanned: Option<ScanRange> = None;
        while let Some(range) = queued_scan_range(db_data, prev_tip.height(), lower_boundary.get())?
        {
            if scanned.as_ref() == Some(&range) {
                debug!("Queued range {range} is still queued after its scan; retrying later");
                break;
            }
            info!("Scanning queued range {} again", range);
            let rescan_view = chain.snapshot().await.map_err(SyncError::Chain)?;
            if let ControlFlow::Break(boundary) = steps::scan_blocks(
                rescan_view,
                db_data,
                params,
                &range,
                decryptor,
                shutdown_height,
            )
            .await?
            {
                return Ok(ControlFlow::Break(boundary));
            }
            data_request_signal.notify_one();
            scanned = Some(range);
            // Let other tasks (and an abort) in between ranges.
            tokio::task::yield_now().await;
        }
    }
    if !node_behind || only_view_behind {
        publish_fully_synced(status, db_data)?;
        status.mark_tip_reached();
    }
    if !node_behind {
        status.set_node_behind(None);
        // TODO(zcash/zallet#195): when this actually clears an in-progress recovery (i.e. on
        // the `Recovering` → synced edge, not on every tip-reached), trigger an online backup
        // so the recovered state is durably captured before any subsequent failure.
        status.end_recovery();
    }

    // TCASH WR1: on a new tip, hand the wallet's own unmined, unexpired transactions to the
    // node again, so one dropped from its mempool is not lost until it expires. Bounded, and
    // never fatal to sync.
    let upkeep = unmined::Upkeep::on_tip(tip_changed && !node_behind, rebroadcast);
    if upkeep.rebroadcast {
        unmined::rebroadcast_unmined(chain, params, db_data).await;
    }
    // TCASH WR1: then mark failed any of them that provably can never be mined (an input's
    // source is an orphaned coinbase, or left the best chain and expired), releasing its other
    // inputs and its change now rather than at its expiry height. Decided only while the node's
    // tip is still the block just synced to. Never fatal to sync.
    if upkeep.dead_check {
        unmined::fail_dead_transactions(chain, *prev_tip, db_data).await;
    }

    // If we have caught up to the chain tip, stream the mempool state into the wallet.
    match chain_view
        .get_mempool_stream()
        .await
        .map_err(SyncError::Chain)?
    {
        Some(mempool_stream) => {
            info!("Reached chain tip, streaming mempool");
            tokio::pin!(mempool_stream);
            let wallet_tip = prev_tip.height();
            let stream_mempool = async {
                // TCASH WR4: scan work queued meanwhile at or above the boundary (see
                // `QUEUED_SCAN_CHECK_INTERVAL`) ends the stream, so that the next pass scans it;
                // the stream of a tip that does not change would otherwise hold it until a block.
                // Not while the node is behind: steady state scans nothing then.
                let mut queue_check = time::interval(QUEUED_SCAN_CHECK_INTERVAL);
                queue_check.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
                // The first tick completes immediately; the queue was just drained.
                queue_check.tick().await;
                loop {
                    tokio::select! {
                        tx = mempool_stream.try_next() => {
                            let Some(tx) = tx.map_err(SyncError::Chain)? else {
                                break;
                            };
                            info!("Scanning mempool tx {}", tx.txid());
                            // TODO: Route individual-transaction scanning through the batch
                            // decryptor (`Handle::queue_tx`) once a single-tx store path exists.
                            // See zcash/zallet#477.
                            decrypt_and_store_transaction(params, db_data, &tx, None)?;
                            // This stream stays open until the tip changes. Notify now so
                            // requests do not wait for the next block.
                            data_request_signal.notify_one();
                        }
                        _ = queue_check.tick(), if !node_behind => {
                            if let Some(range) =
                                queued_scan_range(db_data, wallet_tip, lower_boundary.get())?
                            {
                                debug!("Range {range} was queued for scanning; scanning it now");
                                break;
                            }
                        }
                    }
                }
                Ok::<_, SyncError>(())
            };
            if only_view_behind {
                // TCASH WR3-7: ask the node again at least this often (see the constant).
                if let Ok(streamed) = time::timeout(NODE_RECHECK_INTERVAL, stream_mempool).await {
                    streamed?;
                }
            } else {
                stream_mempool.await?;
            }

            // Mempool stream ended, signalling that the chain tip has changed (or, while only
            // the view is behind, the node is due to be asked again; or scan work was queued).
        }
        // The chain tip already changed since this view was captured; loop around
        // immediately to observe it.
        //
        // Yield to the runtime and pause briefly before re-iterating. `snapshot`,
        // `tip`, and `get_mempool_stream` can all return `Poll::Ready` from cached
        // state (MockChain does, and a backend was observed doing so in #136), so without this yield an aborted `steady_state` task
        // can complete a full iteration without ever polling its abort status,
        // spinning until the backend's view changes. The yield lets tokio observe
        // the abort and end the task; the sleep bounds the CPU cost of a non-aborted
        // task that is legitimately re-polling a backend serving a stale cached view
        // (a backend contract violation, but one that has been observed, #136).
        None if tip_changed => {
            tokio::task::yield_now().await;
            time::sleep(Duration::from_millis(500)).await;
        }
        // The chain tip has not changed, and no mempool stream is available (e.g.
        // because the chain indexer is still syncing its finalized state). Pause
        // briefly to avoid spinning.
        None => time::sleep(Duration::from_millis(500)).await,
    }

    Ok(ControlFlow::Continue(()))
}

/// Recovers historic wallet state.
///
/// This function only operates on finalized chain state, and does not handle reorgs.
#[tracing::instrument(skip_all)]
#[allow(clippy::too_many_arguments)]
async fn recover_history<C: Chain>(
    chain: C,
    params: &Network,
    db_data: &mut DbConnection,
    upper_boundary: Arc<SyncBoundary>,
    data_request_signal: Arc<Notify>,
    decryptor: WalletDecryptorHandle,
    batch_size: u32,
    shutdown_height: Option<BlockHeight>,
    status: SyncStatusWriter,
) -> Result<(), SyncError> {
    info!("History recovery sync task started");

    let mut interval = time::interval(Duration::from_secs(30));
    interval.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    // The first tick completes immediately. We want to use it for a conditional delay, so
    // get that out of the way.
    interval.tick().await;

    loop {
        // Get the next suggested scan range. We drop the rest because we re-fetch the
        // entire list regularly.
        let boundary = upper_boundary.get();
        let scan_range = match db_data
            .suggest_scan_ranges()?
            .into_iter()
            .filter_map(|r| r.truncate_end(boundary))
            .next()
        {
            Some(r) => r,
            None => {
                // Wait for scan ranges to become available.
                debug!("No scan ranges, sleeping");
                // TCASH WR4: or until steady state raises the boundary above queued blocks.
                tokio::select! {
                    _ = interval.tick() => {}
                    _ = upper_boundary.raised.notified() => {}
                }
                continue;
            }
        };

        // Limit the number of blocks we download and scan at any one time.
        for scan_range in (0..).scan(Some(scan_range), |acc, _| {
            acc.clone().map(|remaining| {
                if let Some((cur, next)) =
                    remaining.split_at(remaining.block_range().start + batch_size)
                {
                    *acc = Some(next);
                    cur
                } else {
                    *acc = None;
                    remaining
                }
            })
        }) {
            // A note commitment tree divergence can surface here just as easily as in
            // `steady_state`, but this task must not repair it: it holds its own database
            // connection, so rolling back here would race `steady_state` doing the same.
            // `steady_state` owns that recovery and re-queues the affected ranges, so wait
            // for it rather than failing immediately -- an exit here shuts the whole wallet
            // down.
            let mut attempt = 0;
            let outcome = loop {
                let chain_view = chain.snapshot().await.map_err(SyncError::Chain)?;
                match steps::scan_blocks(
                    chain_view,
                    db_data,
                    params,
                    &scan_range,
                    &decryptor,
                    shutdown_height,
                )
                .await
                {
                    Ok(outcome) => break outcome,
                    Err(error) if is_retryable(&error) => {
                        warn!(
                            "History recovery chain view became unavailable; re-pinning before \
                             retrying {scan_range}: {error}"
                        );
                        time::sleep(REORG_RETRY_BACKOFF).await;
                    }
                    Err(error)
                        if is_tree_divergence(&error) && attempt < TREE_DIVERGENCE_RETRIES =>
                    {
                        let backoff = TREE_DIVERGENCE_BACKOFF[attempt as usize];
                        warn!(
                            "History recovery hit a note commitment tree divergence scanning \
                             {scan_range}; waiting {backoff:?} for steady-state sync to repair \
                             it (attempt {} of {TREE_DIVERGENCE_RETRIES}): {error}",
                            attempt + 1,
                        );
                        time::sleep(backoff).await;
                        attempt += 1;
                    }
                    Err(error) => return Err(error),
                }
            };
            // `scan_blocks` may commit the prefix below a consensus-divergence boundary
            // before returning `Break`, so signal before inspecting the outcome.
            data_request_signal.notify_one();

            if outcome.is_break() {
                // Reached the consensus-divergence height. History recovery operates below
                // the boundary in practice, so this is belt-and-suspenders; stop scanning
                // this range and let the next loop re-evaluate.
                break;
            }

            // Backfilling historic ranges advances the fully-scanned height; republish it
            // so the RPC layer sees the wallet approach a complete view of the chain.
            publish_fully_synced(&status, db_data)?;

            // If scanning these blocks caused a suggested range to be added that has a
            // higher priority than the current range, invalidate the current ranges.
            let latest_ranges = db_data.suggest_scan_ranges()?;
            let scan_ranges_updated = latest_ranges
                .first()
                .is_some_and(|range| range.priority() > scan_range.priority());

            if scan_ranges_updated {
                break;
            }
        }
    }
}

/// Computes the half-open block range `[start, end)` to query for a transparent-address data
/// request, and the height to report to `notify_address_checked` as the highest block inspected.
///
/// `block_range_end` is exclusive; when unset it defaults to one past `view_tip` so the tip block
/// is covered, and an explicit end is clamped to that bound. `as_of_height` is the last block
/// covered (`end - 1`).
#[cfg(not(feature = "spend-index"))]
fn address_request_bounds(
    block_range_start: BlockHeight,
    block_range_end: Option<BlockHeight>,
    view_tip: BlockHeight,
) -> (Range<BlockHeight>, BlockHeight) {
    let tip_exclusive = view_tip + 1;
    let end = block_range_end
        .map(|e| std::cmp::min(e, tip_exclusive))
        .unwrap_or(tip_exclusive);
    let end = std::cmp::max(end, block_range_start);
    let as_of_height = BlockHeight::from_u32(u32::from(end).saturating_sub(1));
    (block_range_start..end, as_of_height)
}

/// Services a [`TransactionDataRequest::TransactionsInvolvingAddress`] spend-search request on a
/// backend without a per-outpoint spend index (a build without the `spend-index` feature).
///
/// Cheap path first: diff the wallet's tracked unspent outputs at the address against the chain's
/// current unspent set. Only if one of ours is missing (i.e. actually spent on chain) is the
/// potentially-large address transaction history fetched and ingested to record the spend. The
/// address is then recorded as checked so the request is not re-issued for the same range. (For
/// requests with no tracked outputs at the address — e.g. ephemeral-address discovery — this just
/// advances the watermark; full-block scanning covers those receipts.)
#[cfg(not(feature = "spend-index"))]
async fn service_address_request<V: ChainView>(
    chain_view: &V,
    params: &Network,
    db_data: &mut DbConnection,
    request: TransactionsInvolvingAddress,
    view_tip: BlockHeight,
) -> Result<(), SyncError> {
    let address = request.address();
    let (range, as_of_height) = address_request_bounds(
        request.block_range_start(),
        request.block_range_end(),
        view_tip,
    );

    let chain_unspent: HashSet<(TxId, u32)> = chain_view
        .get_address_unspent_outpoints(&address)
        .await
        .map_err(SyncError::Chain)?
        .into_iter()
        .collect();
    let our_outputs = db_data.get_spendable_transparent_outputs(
        &address,
        TargetHeight::from(view_tip + 1),
        ConfirmationsPolicy::MIN,
        CoinbaseFilter::AllTransparentOutputs,
        // This is spend detection, not input selection: we need every tracked output
        // regardless of lock state to compare against the chain's unspent set, so a
        // locked output is not mistaken for a spent one.
        LockFilter::Unfiltered,
    )?;
    let any_spent = our_outputs.iter().any(|output| {
        let outpoint = output.outpoint();
        !chain_unspent.contains(&(*outpoint.txid(), outpoint.n()))
    });

    if any_spent {
        let txids = chain_view
            .get_address_tx_ids(&address, range)
            .await
            .map_err(SyncError::Chain)?;
        for txid in txids {
            if let Some(tx) = chain_view
                .get_transaction(txid)
                .await
                .map_err(SyncError::Chain)?
            {
                decrypt_and_store_transaction(params, db_data, tx.inner(), tx.mined_height())?;
            }
        }
    }

    db_data.notify_address_checked(request, as_of_height)?;
    Ok(())
}

/// Fetches information that the wallet requests to complete its view of transaction
/// history.
#[tracing::instrument(skip_all)]
async fn data_requests<C: Chain>(
    chain: C,
    params: &Network,
    db_data: &mut DbConnection,
    data_request_signal: Arc<Notify>,
) -> Result<(), SyncError> {
    loop {
        data_request_signal.notified().await;

        let chain_view = chain.snapshot().await.map_err(SyncError::Chain)?;

        let requests = db_data.transaction_data_requests()?;
        if requests.is_empty() {
            debug!("No transaction data requests, waiting for new work.");
            continue;
        }

        let view_tip = chain_view.tip().await.map_err(SyncError::Chain)?.height();
        info!("{} transaction data requests to service", requests.len());
        for request in requests {
            match request {
                TransactionDataRequest::GetStatus(txid) => {
                    if txid.is_null() {
                        continue;
                    }

                    info!("Getting status of {txid}");
                    match chain_view.get_transaction_status(txid).await {
                        Ok(status) => db_data.set_transaction_status(txid, status)?,
                        // Invalid data from the chain source indicates a bug, corruption,
                        // or a version mismatch; retrying cannot help.
                        Err(e @ ChainError::InvalidData(_)) => return Err(SyncError::Chain(e)),
                        Err(e) => warn!("Failed to get status of {txid} (will retry): {e}"),
                    }
                }
                TransactionDataRequest::Enhancement(txid) => {
                    if txid.is_null() {
                        continue;
                    }

                    info!("Enhancing {txid}");
                    match chain_view.get_transaction(txid).await {
                        Ok(Some(tx)) => {
                            // TODO: Route individual-transaction scanning through the batch
                            // decryptor (`Handle::queue_tx`) once a single-tx store path
                            // exists. See zcash/zallet#477.
                            decrypt_and_store_transaction(
                                params,
                                db_data,
                                tx.inner(),
                                tx.mined_height(),
                            )?;
                        }
                        Ok(None) => {
                            db_data.set_transaction_status(
                                txid,
                                TransactionStatus::TxidNotRecognized,
                            )?;
                        }
                        // Invalid data from the chain source indicates a bug, corruption,
                        // or a version mismatch; retrying cannot help.
                        Err(e @ ChainError::InvalidData(_)) => return Err(SyncError::Chain(e)),
                        Err(e) => warn!("Failed to enhance {txid} (will retry): {e}"),
                    }
                }
                // With `spend-index`, spend detection uses `GetSpendingTx` (below) and any
                // remaining `TransactionsInvolvingAddress` requests are ephemeral-address
                // discovery, covered by full-block scanning. Without `spend-index`,
                // these carry the spend-search requests and are serviced via address queries.
                #[cfg(feature = "spend-index")]
                TransactionDataRequest::TransactionsInvolvingAddress(_) => (),
                #[cfg(not(feature = "spend-index"))]
                TransactionDataRequest::TransactionsInvolvingAddress(request) => {
                    if let Err(e) =
                        service_address_request(&chain_view, params, db_data, request, view_tip)
                            .await
                    {
                        warn!("Failed to service transparent-address data request: {e}");
                    }
                }
                #[cfg(feature = "spend-index")]
                TransactionDataRequest::GetSpendingTx(outpoint) => {
                    use crate::components::chain::SpendStatus;
                    match chain_view.outpoint_spend_status(&outpoint).await {
                        Ok(SpendStatus::Unspent) => {
                            // Confirmed unspent through the snapshot tip; record so the request
                            // is not re-issued for this range.
                            db_data.notify_output_verified_unspent(outpoint, view_tip)?;
                        }
                        Ok(SpendStatus::SpentBy(txid)) => {
                            info!("Recovering spend of {outpoint:?} by {txid}");
                            if let Some(tx) = chain_view
                                .get_transaction(txid)
                                .await
                                .map_err(SyncError::Chain)?
                            {
                                decrypt_and_store_transaction(
                                    params,
                                    db_data,
                                    tx.inner(),
                                    tx.mined_height(),
                                )?;
                            }
                        }
                        Ok(SpendStatus::SpentSpenderUnknown) => {
                            // Spent, but the spend index has not yet recorded the spender
                            // (ZcashFoundation/zebra#10806); leave queued to retry later.
                            debug!("Spend of {outpoint:?} not yet resolvable; will retry");
                        }
                        Err(e) => warn!("Failed to service spend query for {outpoint:?}: {e}"),
                    }
                }
            }
        }
    }
}

/// Processes the queue of transactions that need to be scanned with the wallet's viewing
/// keys.
#[tracing::instrument(skip_all)]
async fn batch_decryptor(
    params: Network,
    db_data: &mut DbConnection,
    decryptor: decryptor::Engine<AccountUuid, (AccountUuid, Scope)>,
) -> Result<(), SyncError> {
    decryptor
        .run(params, || {
            // Fetch the UnifiedFullViewingKeys we are tracking.
            let account_ufvks = db_data.get_unified_full_viewing_keys()?;
            let scanning_keys = ScanningKeys::from_account_ufvks(account_ufvks);
            Ok::<_, SyncError>(scanning_keys)
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::{
        ChainError, PendingWalletSyncTasks, SyncBoundary, SyncError, SyncStatus,
        TREE_RECOVERY_LADDER, TreeRecovery, WalletSync, is_chain_height_unknown, is_retryable,
        is_tree_divergence, node_is_behind, record_chain_tip, resume_point, rewind_step,
        rewound_tip, select_initial_scan_range, status, steady_state, steady_state_iteration,
        tree_recovery_target,
    };
    use crate::{
        components::{
            TaskHandle,
            chain::{Chain as _, ChainBlock, MockBlocks, MockChain, MockNode},
            database::Database,
        },
        config::ZalletConfig,
        error::{Error, ErrorKind},
    };
    use shardtree::error::{QueryError, ShardTreeError};
    use std::sync::Arc;
    use tokio::sync::Notify;
    use zcash_client_backend::data_api::scanning::{ScanPriority, ScanRange};
    use zcash_primitives::block::BlockHash;
    use zcash_protocol::{ShieldedPool, consensus::BlockHeight};

    struct TaskCancellationProbe(mpsc::Sender<()>);

    impl Drop for TaskCancellationProbe {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    async fn observed_pending_task(task_cancelled: mpsc::Sender<()>) -> TaskHandle {
        let cancellation_probe = TaskCancellationProbe(task_cancelled);
        let (task_started, task_started_receiver) = futures::channel::oneshot::channel();
        let task = tokio::spawn(async move {
            let _cancellation_probe = cancellation_probe;
            let _ = task_started.send(());
            std::future::pending::<Result<(), Error>>().await
        });
        task_started_receiver
            .await
            .expect("cancellation-observed task starts");
        task
    }

    async fn assert_task_cancelled(task_cancelled: mpsc::Receiver<()>) {
        tokio::task::spawn_blocking(move || task_cancelled.recv_timeout(Duration::from_secs(1)))
            .await
            .expect("cancellation observer does not panic")
            .expect("partially initialized wallet sync task is cancelled");
    }

    fn h(height: u32) -> BlockHeight {
        BlockHeight::from_u32(height)
    }

    fn hash(seed: u8) -> BlockHash {
        BlockHash([seed; 32])
    }

    // `truncate_to_height` snaps the requested height down to the highest height that is a
    // checkpoint in every pool's tree, so the wallet can land below where it was asked to
    // rewind to. Resuming from the requested height rather than the real one leaves a gap in
    // the wallet's history and applies later blocks onto a stale frontier -- the silent
    // divergence that only surfaces much later as an unrecoverable shardtree conflict.
    /// WR2-5: the node is behind the wallet when its tip is below the wallet's and is the
    /// wallet's own block there, or a height where the wallet holds no block. A lower tip that
    /// differs from the wallet's block (a fork), and a tip at or above the wallet's, are not
    /// waited for.
    /// WR3-4: steady state resumes from the wallet's tip only when the wallet was rewound below
    /// its own tip.
    #[test]
    fn steady_state_resumes_from_a_wallet_rewound_below_its_tip() {
        let prev_tip = ChainBlock::new(h(101), hash(1));
        let rewound = ChainBlock::new(h(2), hash(2));
        assert_eq!(rewound_tip(prev_tip, Some(rewound)), Some(rewound));
        assert_eq!(rewound_tip(prev_tip, Some(prev_tip)), None, "not rewound");
        assert_eq!(
            rewound_tip(prev_tip, Some(ChainBlock::new(h(102), hash(3)))),
            None,
            "ahead (history recovery's blocks are below it)"
        );
        assert_eq!(rewound_tip(prev_tip, None), None, "nothing scanned yet");
    }

    #[test]
    fn node_is_behind_only_on_the_wallets_own_chain() {
        let wallet_tip = ChainBlock::new(h(1369), hash(9));
        let on_chain = |height: BlockHeight| Ok((height == h(429)).then(|| hash(4)));
        let behind = |node_tip, wallet_hash: &dyn Fn(BlockHeight) -> _| {
            node_is_behind(wallet_tip, node_tip, wallet_hash).unwrap()
        };
        assert!(behind(ChainBlock::new(h(429), hash(4)), &on_chain));
        assert!(!behind(ChainBlock::new(h(429), hash(5)), &on_chain));
        assert!(!behind(ChainBlock::new(h(430), hash(4)), &|_| Ok(Some(
            hash(3)
        ))));
        assert!(!behind(wallet_tip, &on_chain));
        assert!(!behind(ChainBlock::new(h(1370), hash(1)), &on_chain));
        assert!(behind(ChainBlock::new(h(429), hash(4)), &|_| Ok(None)));
    }

    /// WR2-6: the decryptor's batch start delay is short enough for steady state to scan many
    /// blocks a second (it waits the delay once per block).
    #[test]
    fn batch_start_delay_allows_many_blocks_a_second() {
        assert!(super::BATCH_START_DELAY <= Duration::from_millis(50));
    }

    #[test]
    fn resume_point_uses_the_height_the_wallet_actually_reached() {
        let resumed = resume_point(h(3_438_008), Some((h(3_434_976), hash(7)))).unwrap();
        assert_eq!(resumed.height(), h(3_434_976));
        assert_eq!(resumed.hash(), hash(7));
    }

    #[test]
    fn resume_point_is_the_request_when_the_rewind_was_exact() {
        let resumed = resume_point(h(500), Some((h(500), hash(1)))).unwrap();
        assert_eq!(resumed.height(), h(500));
        assert_eq!(resumed.hash(), hash(1));
    }

    // The wallet should always have a block at the height it truncated to, since truncation
    // deletes only rows strictly above it. If it does not, resuming would fabricate a tip.
    #[test]
    fn resume_point_errors_when_the_wallet_has_no_block_there() {
        assert!(matches!(
            resume_point(h(500), None),
            Err(SyncError::Chain(ChainError::Backend(_))),
        ));
    }

    #[test]
    fn tree_recovery_rolls_back_further_each_attempt() {
        let mut recovery = TreeRecovery::default();
        let depths: Vec<_> = std::iter::from_fn(|| recovery.next_depth(h(1_000_000))).collect();
        assert_eq!(depths, TREE_RECOVERY_LADDER);
        // Budget exhausted: the caller must give up rather than keep rewinding.
        assert_eq!(recovery.next_depth(h(1_000_000)), None);
    }

    #[test]
    fn tree_recovery_records_the_tip_where_the_divergence_was_first_seen() {
        let mut recovery = TreeRecovery::default();
        recovery.next_depth(h(1_000));
        // Later attempts happen from lower tips as the wallet rolls back, but the reported
        // origin stays where the problem was first noticed.
        recovery.next_depth(h(900));
        assert_eq!(recovery.observed_at(h(900)), h(1_000));
    }

    // The invariant that keeps recovery from spinning. Resetting on any successful scan would
    // let "roll back one block, rescan one block, conflict again" repeat forever, because each
    // rescan looks like progress and puts the ladder back on its first rung.
    #[test]
    fn tree_recovery_does_not_reset_below_the_high_water_mark() {
        let mut recovery = TreeRecovery::default();
        recovery.next_depth(h(1_000));
        recovery.next_depth(h(999));
        let attempts = recovery.attempts;

        assert!(!recovery.note_progress(h(999)));
        assert!(!recovery.note_progress(h(1_000)));
        assert_eq!(recovery.attempts, attempts);
        assert_eq!(recovery.observed_at(h(999)), h(1_000));
    }

    #[test]
    fn tree_recovery_resets_once_resynced_past_the_high_water_mark() {
        let mut recovery = TreeRecovery::default();
        recovery.next_depth(h(1_000));

        assert!(recovery.note_progress(h(1_001)));
        assert_eq!(recovery, TreeRecovery::default());
        // A fresh divergence starts the ladder over from the new tip.
        assert_eq!(
            recovery.next_depth(h(1_001)),
            TREE_RECOVERY_LADDER.first().copied()
        );
    }

    #[test]
    fn tree_recovery_progress_is_a_no_op_when_no_recovery_is_underway() {
        let mut recovery = TreeRecovery::default();
        assert!(!recovery.note_progress(h(5_000)));
        assert_eq!(recovery, TreeRecovery::default());
    }

    #[test]
    fn tree_recovery_target_rolls_back_by_the_depth() {
        assert_eq!(tree_recovery_target(h(1_000), 288, h(0)), Some(h(712)));
    }

    #[test]
    fn tree_recovery_target_is_floored_at_the_birthday() {
        assert_eq!(
            tree_recovery_target(h(1_000), 100_000, h(950)),
            Some(h(950))
        );
    }

    // Once the birthday floor coincides with where the wallet already is, rolling back cannot
    // make progress; recovery must give up rather than retry in place.
    #[test]
    fn tree_recovery_target_gives_up_at_the_birthday() {
        assert_eq!(tree_recovery_target(h(950), 100_000, h(950)), None);
        assert_eq!(tree_recovery_target(h(940), 100_000, h(950)), None);
    }

    #[test]
    fn tree_conflicts_are_recognised_as_divergence() {
        use zcash_client_sqlite::error::SqliteClientError;

        assert!(is_tree_divergence(&SyncError::Other(Box::new(
            SqliteClientError::TruncateCommitmentTree {
                pool: ShieldedPool::Ironwood,
                height: h(3_438_008),
                error: ShardTreeError::Query(QueryError::CheckpointPruned),
            }
        ))));
    }

    #[test]
    fn other_errors_are_not_tree_divergence() {
        use zcash_client_sqlite::error::SqliteClientError;

        // A block conflict is the wallet being on a different *chain*, which the fork-point
        // search already handles; routing it into tree recovery would rewind unnecessarily.
        assert!(!is_tree_divergence(&SyncError::Other(Box::new(
            SqliteClientError::BlockConflict(h(3_438_008))
        ))));
        assert!(!is_tree_divergence(&SyncError::BatchDecryptorUnavailable));
        assert!(!is_tree_divergence(&SyncError::Chain(
            ChainError::unavailable("indexer is catching up")
        )));
    }

    fn range(start: u32, end: u32, priority: ScanPriority) -> ScanRange {
        ScanRange::from_parts(h(start)..h(end), priority)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn late_wallet_sync_error_cancels_all_earlier_tasks() {
        let (batch_cancelled, batch_cancelled_receiver) = mpsc::channel();
        let batch_task = observed_pending_task(batch_cancelled).await;
        let (steady_cancelled, steady_cancelled_receiver) = mpsc::channel();
        let steady_task = observed_pending_task(steady_cancelled).await;
        let (recovery_cancelled, recovery_cancelled_receiver) = mpsc::channel();
        let recovery_task = observed_pending_task(recovery_cancelled).await;

        let initialization: Result<(), Error> = async {
            let mut pending_tasks = PendingWalletSyncTasks::new(&batch_task);
            pending_tasks.include(&steady_task);
            pending_tasks.include(&recovery_task);
            Err(ErrorKind::Init
                .context("simulated late wallet sync failure")
                .into())
        }
        .await;

        initialization.expect_err("late wallet sync initialization fails");
        assert_task_cancelled(batch_cancelled_receiver).await;
        assert_task_cancelled(steady_cancelled_receiver).await;
        assert_task_cancelled(recovery_cancelled_receiver).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wallet_sync_initialization_cancellation_stops_all_earlier_tasks() {
        let (batch_cancelled, batch_cancelled_receiver) = mpsc::channel();
        let batch_task = observed_pending_task(batch_cancelled).await;
        let (steady_cancelled, steady_cancelled_receiver) = mpsc::channel();
        let steady_task = observed_pending_task(steady_cancelled).await;
        let (recovery_cancelled, recovery_cancelled_receiver) = mpsc::channel();
        let recovery_task = observed_pending_task(recovery_cancelled).await;
        let (initialization_waiting, initialization_waiting_receiver) =
            futures::channel::oneshot::channel();

        let initialization = tokio::spawn(async move {
            let mut pending_tasks = PendingWalletSyncTasks::new(&batch_task);
            pending_tasks.include(&steady_task);
            pending_tasks.include(&recovery_task);
            let _ = initialization_waiting.send(());
            std::future::pending::<()>().await;
            pending_tasks.transfer_to_caller();
        });

        initialization_waiting_receiver
            .await
            .expect("wallet sync initialization reaches its cancellable await");
        initialization.abort();
        initialization
            .await
            .expect_err("wallet sync initialization is cancelled");

        assert_task_cancelled(batch_cancelled_receiver).await;
        assert_task_cancelled(steady_cancelled_receiver).await;
        assert_task_cancelled(recovery_cancelled_receiver).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wallet_sync_error_shuts_down_the_spawned_batch_decryptor() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        let decryptor_observer = decryptor.clone();
        let (status, _status_reader) = status::channel(config.sync.lock_threshold());

        let result = WalletSync::spawn(
            &config,
            database,
            MockChain::reporting(Vec::new(), 0),
            None,
            decryptor,
            decryptor_engine,
            status,
        )
        .await;

        assert!(result.is_err(), "mock chain rejects wallet sync startup");
        // `reload_keys` returns `None` only when the decryptor handle has no engine to
        // reload, which itself indicates the engine was dropped during the failed
        // startup. Either outcome proves the batch decryptor is not left running;
        // assert the `Some` case explicitly, and accept `None` as equivalent shutdown.
        if let Some(reload_finished) = decryptor_observer.reload_keys().await {
            assert!(
                reload_finished.await.is_err(),
                "failed wallet sync startup must not leave its batch decryptor running",
            );
        }
        // `None` means there is no engine to reload — the decryptor is already down.
    }

    // Regression for zallet#136: when a sibling task fails and `steady_state` is
    // aborted, the task must exit at its next yield point. The `None if tip_changed`
    // arm of `steady_state_iteration` previously returned without an intervening
    // await, so against a `ChainView` whose `snapshot`, `tip`, and
    // `get_mempool_stream` all return `Poll::Ready` from cached state (the in-tree
    // `MockChain`, and a backend as reported in #136), the
    // task could complete a full iteration without ever polling its abort status and
    // spin indefinitely. The fix inserts `tokio::task::yield_now().await` in that arm;
    // this test asserts the aborted task now exits within a bounded time.
    #[tokio::test(flavor = "multi_thread")]
    async fn aborted_steady_state_exits_when_the_backend_returns_cached_state() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        // Drop the engine half; the steady-state task only needs the handle, and we
        // do not drive batch decryption here.
        drop(decryptor_engine);

        // A MockChain whose every view operation returns `Poll::Ready`: `snapshot`
        // and `tip` are synchronous, and `get_mempool_stream` returns `Ok(None)`.
        // Its tip sits at height 100, while the wallet starts from height 0, so
        // every iteration takes the `tip_changed` branch and lands in the
        // `None if tip_changed` arm — the exact no-yield fast path from #136.
        let chain = MockChain::reporting(Vec::new(), 100);
        let params = config.consensus.network();
        // The status channel is write-only here; the reader half is dropped and the
        // steady-state task's status writes go unobserved.
        let (status, _status_reader) = status::channel(config.sync.lock_threshold());

        let mut db_data = database.handle().await.expect("opens the wallet database");
        // `prev_tip` differs from the chain tip in height, so `tip_changed` is true;
        // the fresh wallet has an empty block locator, so `locate_fork_point`
        // returns `prev_tip` and no reorg rewind or block scanning occurs. The
        // `stream_blocks_to_tip` call yields an empty stream, so the inner while
        // loop never updates `prev_tip`, leaving `tip_changed` true on every
        // subsequent iteration as well.
        let prev_tip = ChainBlock::new(BlockHeight::from_u32(0), BlockHash([0xff; 32]));
        let lower_boundary = Arc::new(SyncBoundary::new(h(0)));
        let data_request_signal = Arc::new(Notify::new());

        let steady_state_task = tokio::spawn(async move {
            steady_state(
                chain,
                &params,
                db_data.as_mut(),
                prev_tip,
                lower_boundary,
                data_request_signal,
                decryptor,
                None,
                status,
                true,
            )
            .await
        });

        // Give the task a chance to enter its loop, then abort it. Without the
        // `yield_now().await` in the `None if tip_changed` arm, the task never
        // yields to check its abort status and the timeout below fires.
        tokio::time::sleep(Duration::from_millis(50)).await;
        steady_state_task.abort();

        let join_result = tokio::time::timeout(Duration::from_secs(2), steady_state_task)
            .await
            .expect(
                "aborted steady_state must exit within a bounded time when the backend \
                 returns cached state (zallet#136)",
            );
        // A tokio task aborted before completion joins with `Err(JoinError::Cancelled)`.
        assert!(
            join_result.is_err(),
            "aborted steady_state task must not complete normally: {join_result:?}",
        );
    }

    /// WR2-11: while the node's tip is below the wallet's, one steady-state pass neither marks
    /// the tip reached nor reports the wallet synced: the status says the node is behind, so
    /// balance and spend operations are refused. Once the node is past the wallet's tip, the
    /// status no longer says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_behind_the_wallet_is_reported_and_not_synced() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        drop(decryptor_engine);
        let params = config.consensus.network();
        let (status, reader) = status::channel(config.sync.lock_threshold());
        let mut db_data = database.handle().await.expect("opens the wallet database");
        let lower_boundary = SyncBoundary::new(h(0));
        let data_request_signal = Notify::new();

        // The wallet was synced at 200 (an empty wallet holds no block at 100, so a node tip
        // there is on the wallet's chain as far as it knows).
        let wallet_tip = ChainBlock::new(h(200), BlockHash([0xff; 32]));
        status.set_tip(h(200));
        status.set_fully_synced(Some(h(200)), false);
        status.mark_tip_reached();
        assert_eq!(reader.status(|| false), SyncStatus::Synced);

        let mut prev_tip = wallet_tip;
        let mut waiting_for_node = None;
        let flow = steady_state_iteration(
            &MockChain::reporting(Vec::new(), 100),
            &params,
            db_data.as_mut(),
            &mut prev_tip,
            &lower_boundary,
            &data_request_signal,
            &decryptor,
            None,
            &status,
            false,
            &mut waiting_for_node,
        )
        .await
        .expect("a pass against a node behind the wallet succeeds");
        assert!(flow.is_continue());
        assert_eq!(prev_tip, wallet_tip, "the wallet keeps its tip");
        assert_eq!(
            reader.status(|| false),
            SyncStatus::NodeBehind {
                node_tip: h(100),
                wallet_tip: h(200)
            }
        );

        let flow = steady_state_iteration(
            &MockChain::reporting(Vec::new(), 300),
            &params,
            db_data.as_mut(),
            &mut prev_tip,
            &lower_boundary,
            &data_request_signal,
            &decryptor,
            None,
            &status,
            false,
            &mut waiting_for_node,
        )
        .await
        .expect("a pass against a node ahead of the wallet succeeds");
        assert!(flow.is_continue());
        assert!(
            !matches!(reader.status(|| false), SyncStatus::NodeBehind { .. }),
            "the node caught up"
        );
    }

    /// WR3-1: when the wallet's view of the node is below the wallet's tip but the node itself
    /// has the wallet's tip block on its best chain, only the view lags: one steady-state pass
    /// keeps the wallet's tip and leaves the wallet usable. When the node's best chain holds a
    /// different block at the wallet's height (or lacks it, as in the WR2-11 test above), the
    /// node really is behind or on another chain, and the wallet is locked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_view_behind_a_node_that_has_the_wallets_tip_leaves_the_wallet_usable() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        drop(decryptor_engine);
        let params = config.consensus.network();
        let mut db_data = database.handle().await.expect("opens the wallet database");
        let lower_boundary = SyncBoundary::new(h(0));
        let data_request_signal = Notify::new();
        // Above Sapling activation on Mainnet, so that the empty wallet records its tip (with no
        // accounts, the wallet counts as fully synced to it).
        let (wallet_height, view_height) = (h(1_000_200), h(1_000_100));
        let wallet_tip = ChainBlock::new(wallet_height, BlockHash([0xff; 32]));
        zcash_client_backend::data_api::WalletWrite::update_chain_tip(
            db_data.as_mut(),
            wallet_height,
        )
        .expect("records the wallet's tip");

        // One pass from a freshly started wallet (not yet marked synced), against a view below
        // its tip, of a node whose best chain holds `live`.
        let mut pass = async |live: ChainBlock| {
            let (status, reader) = status::channel(config.sync.lock_threshold());
            status.set_tip(view_height);
            let mut prev_tip = wallet_tip;
            let mut waiting_for_node = None;
            let flow = steady_state_iteration(
                &MockChain::reporting(Vec::new(), view_height.into()).with_live_block(live),
                &params,
                db_data.as_mut(),
                &mut prev_tip,
                &lower_boundary,
                &data_request_signal,
                &decryptor,
                None,
                &status,
                false,
                &mut waiting_for_node,
            )
            .await
            .expect("a pass against a view behind the wallet succeeds");
            assert!(flow.is_continue());
            assert_eq!(prev_tip, wallet_tip, "the wallet keeps its tip");
            reader.status(|| false)
        };

        assert_eq!(
            pass(wallet_tip).await,
            SyncStatus::Synced,
            "the node has the wallet's tip: only the view lags"
        );
        assert_eq!(
            pass(ChainBlock::new(wallet_height, BlockHash([0xee; 32]))).await,
            SyncStatus::NodeBehind {
                node_tip: view_height,
                wallet_tip: wallet_height
            },
            "the node's best chain holds another block at the wallet's tip"
        );
    }

    /// FR4: a wallet that started on a chain at its genesis block has no chain tip recorded
    /// (genesis is below Sapling activation, so `update_chain_tip(0)` records nothing). When
    /// block 1 arrives, steady state records the view's tip before it fetches or scans any block:
    /// scanning a block that pays the wallet's PQ3 address needs it (FC-09 stores the PQ3
    /// transactions before the block), and without it the pass failed with
    /// `ChainHeightUnknown`, which ended the wallet. Here the view cannot serve the block, so the
    /// pass ends there; the tip must already be recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn steady_state_records_the_tip_before_scanning_from_genesis() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let mut config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        config.consensus.network = zcash_protocol::consensus::NetworkType::TcashRegtest;
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        drop(decryptor_engine);
        let params = config.consensus.network();
        let mut db_data = database.handle().await.expect("opens the wallet database");

        // As `initialize` leaves a wallet that saw only the genesis block.
        zcash_client_backend::data_api::WalletWrite::update_chain_tip(db_data.as_mut(), h(0))
            .expect("records the genesis tip");
        assert_eq!(
            zcash_client_backend::data_api::WalletRead::chain_height(db_data.as_ref())
                .expect("reads the chain tip"),
            None,
            "genesis is not recorded as a tip"
        );

        let node = Arc::new(MockNode {
            blocks_unavailable: true,
            ..Default::default()
        });
        let chain = MockChain::reporting_on(params, Vec::new(), 1).with_node(node);
        let (status, _reader) = status::channel(config.sync.lock_threshold());
        let mut prev_tip = ChainBlock::new(h(0), hash(0x6e));
        let result = steady_state_iteration(
            &chain,
            &params,
            db_data.as_mut(),
            &mut prev_tip,
            &SyncBoundary::new(h(0)),
            &Notify::new(),
            &decryptor,
            None,
            &status,
            false,
            &mut None,
        )
        .await;
        assert!(
            result.as_ref().is_err_and(is_retryable),
            "the view's blocks are unavailable: {:?}",
            result.map(|_| ())
        );
        assert_eq!(
            zcash_client_backend::data_api::WalletRead::chain_height(db_data.as_ref())
                .expect("reads the chain tip"),
            Some(h(1)),
            "the view's tip is recorded before any block is fetched"
        );
    }

    /// FR4: a steady-state pass that fails for want of a recorded chain tip is retried after the
    /// tip is recorded, rather than ending the task (and the wallet); other errors are not.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unknown_chain_tip_is_recorded_and_retried() {
        use zcash_client_sqlite::error::SqliteClientError;

        assert!(is_chain_height_unknown(&SyncError::from(
            SqliteClientError::ChainHeightUnknown
        )));
        assert!(!is_chain_height_unknown(&SyncError::from(
            SqliteClientError::BlockConflict(h(1))
        )));
        assert!(!is_chain_height_unknown(
            &SyncError::BatchDecryptorUnavailable
        ));

        crate::i18n::load_languages(&[]);
        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let mut config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        config.consensus.network = zcash_protocol::consensus::NetworkType::TcashRegtest;
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let params = config.consensus.network();
        let mut db_data = database.handle().await.expect("opens the wallet database");
        record_chain_tip(
            &MockChain::reporting_on(params, Vec::new(), 7),
            db_data.as_mut(),
        )
        .await
        .expect("records the tip");
        assert_eq!(
            zcash_client_backend::data_api::WalletRead::chain_height(db_data.as_ref())
                .expect("reads the chain tip"),
            Some(h(7))
        );
    }

    /// WR3-6: a wallet whose view of the node is behind it, but whose node has its tip and is far
    /// ahead of it (the wallet stopped while the node went on), is not synced: the status's tip
    /// is the node's live tip, so the wallet is catching up (and locked) unless that tip is
    /// within the lock threshold of the wallet's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_view_behind_a_node_far_ahead_of_the_wallet_leaves_it_catching_up() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        drop(decryptor_engine);
        let params = config.consensus.network();
        let mut db_data = database.handle().await.expect("opens the wallet database");
        let lower_boundary = SyncBoundary::new(h(0));
        let data_request_signal = Notify::new();
        let (wallet_height, view_height) = (h(1_000_200), h(1_000_100));
        let wallet_tip = ChainBlock::new(wallet_height, BlockHash([0xff; 32]));
        zcash_client_backend::data_api::WalletWrite::update_chain_tip(
            db_data.as_mut(),
            wallet_height,
        )
        .expect("records the wallet's tip");
        let threshold = config.sync.lock_threshold();

        let mut pass = async |live_tip: BlockHeight| {
            let (status, reader) = status::channel(threshold);
            status.set_tip(view_height);
            let mut prev_tip = wallet_tip;
            let mut waiting_for_node = None;
            let flow = steady_state_iteration(
                &MockChain::reporting(Vec::new(), view_height.into())
                    .with_live_block(wallet_tip)
                    .with_live_tip(live_tip),
                &params,
                db_data.as_mut(),
                &mut prev_tip,
                &lower_boundary,
                &data_request_signal,
                &decryptor,
                None,
                &status,
                false,
                &mut waiting_for_node,
            )
            .await
            .expect("a pass against a view behind the wallet succeeds");
            assert!(flow.is_continue());
            assert_eq!(prev_tip, wallet_tip, "the wallet keeps its tip");
            reader.status(|| false)
        };

        let far_ahead = wallet_height + threshold + 1;
        assert_eq!(
            pass(far_ahead).await,
            SyncStatus::CatchingUp {
                fully_synced: Some(wallet_height),
                tip: far_ahead
            },
            "the node is past the lock threshold above the wallet"
        );
        assert_eq!(
            pass(wallet_height + threshold).await,
            SyncStatus::Synced,
            "the node is within the lock threshold of the wallet"
        );
    }

    /// WR3-7: while only the wallet's view of the node is behind it, a steady-state pass asks the
    /// node again every `NODE_RECHECK_INTERVAL`, even while the view's tip doesn't move (its
    /// mempool stream stays open): the next pass then finds a node that no longer has the
    /// wallet's tip (it reorganized it away), and locks the wallet.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_view_behind_the_wallet_is_rechecked_against_the_node_while_it_stands_still() {
        crate::i18n::load_languages(&[]);

        let datadir = tempfile::tempdir().expect("creates temporary data directory");
        let config = ZalletConfig {
            datadir: Some(datadir.path().to_path_buf()),
            ..Default::default()
        };
        let database = Database::open(&config)
            .await
            .expect("creates a wallet database");
        let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
        drop(decryptor_engine);
        let params = config.consensus.network();
        let mut db_data = database.handle().await.expect("opens the wallet database");
        let lower_boundary = SyncBoundary::new(h(0));
        let data_request_signal = Notify::new();
        let (wallet_height, view_height) = (h(1_000_200), h(1_000_100));
        let wallet_tip = ChainBlock::new(wallet_height, BlockHash([0xff; 32]));
        zcash_client_backend::data_api::WalletWrite::update_chain_tip(
            db_data.as_mut(),
            wallet_height,
        )
        .expect("records the wallet's tip");
        let (status, reader) = status::channel(config.sync.lock_threshold());
        let node = Arc::new(MockNode {
            open_mempool_stream: true,
            ..Default::default()
        });
        let mut prev_tip = wallet_tip;
        let mut waiting_for_node = None;

        // The open mempool stream holds the pass until it asks the node again.
        let has_tip = MockChain::reporting(Vec::new(), view_height.into())
            .with_node(node.clone())
            .with_live_block(wallet_tip);
        let flow = tokio::time::timeout(
            Duration::from_secs(5),
            steady_state_iteration(
                &has_tip,
                &params,
                db_data.as_mut(),
                &mut prev_tip,
                &lower_boundary,
                &data_request_signal,
                &decryptor,
                None,
                &status,
                false,
                &mut waiting_for_node,
            ),
        )
        .await
        .expect("the pass ends to ask the node again")
        .expect("the pass succeeds");
        assert!(flow.is_continue());
        assert!(
            !matches!(reader.status(|| false), SyncStatus::NodeBehind { .. }),
            "the node has the wallet's tip"
        );

        // (Without an open mempool stream: a pass that finds the node behind the wallet waits for
        // the view's tip to change, as before.)
        let reorganized = MockChain::reporting(Vec::new(), view_height.into());
        let flow = tokio::time::timeout(
            Duration::from_secs(5),
            steady_state_iteration(
                &reorganized,
                &params,
                db_data.as_mut(),
                &mut prev_tip,
                &lower_boundary,
                &data_request_signal,
                &decryptor,
                None,
                &status,
                false,
                &mut waiting_for_node,
            ),
        )
        .await
        .expect("the pass ends")
        .expect("the pass succeeds");
        assert!(flow.is_continue());
        assert_eq!(
            reader.status(|| false),
            SyncStatus::NodeBehind {
                node_tip: view_height,
                wallet_tip: wallet_height
            },
            "the node no longer has the wallet's tip"
        );
    }

    /// TCASH WR4: the tip of the restore tests' chain: the CLI E2E's restore step restored a
    /// wallet over 218 blocks, with no new block coming.
    const RESTORE_TIP: u32 = 218;

    /// TCASH WR4: how long the restore tests give the wallet to scan the chain (it needs well
    /// under a second; the stalls these tests catch never end).
    const RESTORE_DEADLINE: Duration = Duration::from_secs(20);

    /// TCASH WR4: a TCASH Regtest wallet with one account born at block 1 (as `z_recoveraccounts`
    /// makes it), its chain tip recorded at [`RESTORE_TIP`] (so its whole history is queued for
    /// scanning), its batch decryptor running, and the chain's blocks.
    struct RestoredWallet {
        _datadir: tempfile::TempDir,
        config: ZalletConfig,
        database: Database,
        decryptor: super::WalletDecryptorHandle,
        decryptor_task: tokio::task::JoinHandle<()>,
        blocks: Arc<MockBlocks>,
    }

    impl RestoredWallet {
        async fn new() -> Self {
            use secrecy::SecretVec;
            use zcash_client_backend::data_api::{
                AccountBirthday, WalletWrite as _, chain::ChainState,
            };

            crate::i18n::load_languages(&[]);
            let datadir = tempfile::tempdir().expect("creates temporary data directory");
            let mut config = ZalletConfig {
                datadir: Some(datadir.path().to_path_buf()),
                ..Default::default()
            };
            config.consensus.network = zcash_protocol::consensus::NetworkType::TcashRegtest;
            let database = Database::open(&config)
                .await
                .expect("creates a wallet database");
            let params = config.consensus.network();
            let blocks = Arc::new(MockBlocks::new(params, RESTORE_TIP));

            let mut db_data = database.handle().await.expect("opens the wallet database");
            let birthday = AccountBirthday::from_parts(
                ChainState::empty(h(0), blocks.hash(h(0)).expect("has genesis")),
                None,
            );
            db_data
                .as_mut()
                .create_account("restored", &SecretVec::new(vec![7; 32]), &birthday, None)
                .expect("creates the account");
            db_data
                .as_mut()
                .update_chain_tip(h(RESTORE_TIP))
                .expect("records the tip");

            let (decryptor, decryptor_engine) = WalletSync::build_decryptor();
            let decryptor_task = tokio::spawn(async move {
                let _ = super::batch_decryptor(params, db_data.as_mut(), decryptor_engine).await;
            });
            Self {
                _datadir: datadir,
                config,
                database,
                decryptor,
                decryptor_task,
                blocks,
            }
        }

        fn params(&self) -> crate::network::Network {
            self.config.consensus.network()
        }

        /// The chain, at [`RESTORE_TIP`] for good, with a node whose mempool stream stays open
        /// (a tip that never changes never ends it) if `open_mempool` (otherwise views serve no
        /// mempool stream).
        fn chain(&self, open_mempool: bool) -> MockChain {
            let chain = MockChain::reporting_on(self.params(), Vec::new(), RESTORE_TIP)
                .with_blocks(self.blocks.clone());
            if open_mempool {
                chain.with_node(Arc::new(MockNode {
                    open_mempool_stream: true,
                    ..Default::default()
                }))
            } else {
                chain
            }
        }

        /// The chain's tip block.
        fn tip(&self) -> ChainBlock {
            ChainBlock::new(
                h(RESTORE_TIP),
                self.blocks.hash(h(RESTORE_TIP)).expect("has the tip"),
            )
        }

        /// Scans `range` as a sync task does.
        async fn scan(&self, range: std::ops::Range<u32>) {
            let mut db_data = self
                .database
                .handle()
                .await
                .expect("opens the wallet database");
            let flow = super::steps::scan_blocks(
                self.chain(false).snapshot().await.expect("a view"),
                db_data.as_mut(),
                &self.params(),
                &ScanRange::from_parts(h(range.start)..h(range.end), ScanPriority::Historic),
                &self.decryptor,
                None,
            )
            .await
            .expect("scans the blocks");
            assert!(flow.is_continue());
        }

        /// The block ranges the wallet still has to scan, lowest first.
        async fn unscanned(&self) -> Vec<std::ops::Range<u32>> {
            let db_data = self
                .database
                .handle()
                .await
                .expect("opens the wallet database");
            let mut ranges =
                zcash_client_backend::data_api::WalletRead::suggest_scan_ranges(db_data.as_ref())
                    .expect("reads the scan queue")
                    .into_iter()
                    .map(|r| u32::from(r.block_range().start)..u32::from(r.block_range().end))
                    .collect::<Vec<_>>();
            ranges.sort_by_key(|r| r.start);
            ranges
        }

        /// The height `getwalletstatus` reports the wallet fully synced to (its
        /// `fully_synced_height`, which the `tcash` CLI compares with the node's tip).
        async fn fully_synced(&self) -> Option<BlockHeight> {
            let db_data = self
                .database
                .handle()
                .await
                .expect("opens the wallet database");
            super::fully_synced_height(
                zcash_client_backend::data_api::WalletRead::block_fully_scanned(db_data.as_ref())
                    .expect("reads the scanned height")
                    .map(|m| m.block_height()),
                true,
                Some(h(RESTORE_TIP)),
            )
        }

        /// Waits until the wallet has nothing left to scan, failing after [`RESTORE_DEADLINE`].
        async fn wait_until_scanned(&self) {
            let scanned = async {
                while !self.unscanned().await.is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            if tokio::time::timeout(RESTORE_DEADLINE, scanned)
                .await
                .is_err()
            {
                panic!(
                    "the wallet still has {:?} to scan after {RESTORE_DEADLINE:?} (fully synced \
                     to {:?})",
                    self.unscanned().await,
                    self.fully_synced().await,
                );
            }
        }
    }

    impl Drop for RestoredWallet {
        fn drop(&mut self) {
            self.decryptor_task.abort();
        }
    }

    /// TCASH WR4 (the CLI E2E's restore stalled at 117): with no new block coming, steady state
    /// scans every range queued at or above the boundary with recovery (here two, left between
    /// what history recovery and steady state had scanned), not one per pass, and does not park
    /// on the mempool with work queued: the stream of a tip that never changes never ends.
    /// Until then the wallet reports itself fully synced only to below the first queued range.
    #[tokio::test(flavor = "multi_thread")]
    async fn steady_state_scans_every_queued_range_without_a_new_block() {
        let wallet = RestoredWallet::new().await;
        wallet.scan(1..118).await;
        wallet.scan(150..160).await;
        wallet.scan(209..219).await;
        assert_eq!(wallet.unscanned().await, [118..150, 160..209]);
        assert_eq!(
            wallet.fully_synced().await,
            Some(h(117)),
            "queued blocks are not reported scanned"
        );

        let (status, reader) = status::channel(wallet.config.sync.lock_threshold());
        status.set_tip(h(RESTORE_TIP));
        let mut db_data = wallet
            .database
            .handle()
            .await
            .expect("opens the wallet database");
        let (chain, params, decryptor, tip) = (
            wallet.chain(true),
            wallet.params(),
            wallet.decryptor.clone(),
            wallet.tip(),
        );
        let task = tokio::spawn(async move {
            steady_state(
                chain,
                &params,
                db_data.as_mut(),
                tip,
                Arc::new(SyncBoundary::new(h(RESTORE_TIP - 100))),
                Arc::new(Notify::new()),
                decryptor,
                None,
                status,
                false,
            )
            .await
        });

        wallet.wait_until_scanned().await;
        assert_eq!(wallet.fully_synced().await, Some(h(RESTORE_TIP)));
        // Steady state publishes the status once a pass has scanned the queue.
        let synced = async {
            while reader.status(|| true) != SyncStatus::Synced {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(RESTORE_DEADLINE, synced)
            .await
            .expect("the wallet is reported synced");
        assert!(!task.is_finished(), "steady state still runs");

        // A rescan queued while steady state streams the mempool (as a PQ3 gap top-up or a new
        // account queues one) is scanned without waiting for a block; until then the wallet is
        // not reported fully synced.
        wallet
            .database
            .handle()
            .await
            .expect("opens the wallet database")
            .as_mut()
            .queue_rescans(
                nonempty::NonEmpty::singleton(h(180)..h(RESTORE_TIP + 1)),
                ScanPriority::Historic,
            )
            .expect("queues a rescan");
        assert_eq!(wallet.fully_synced().await, Some(h(179)));
        wallet.wait_until_scanned().await;
        assert_eq!(wallet.fully_synced().await, Some(h(RESTORE_TIP)));
        assert!(!task.is_finished(), "steady state still runs");
        task.abort();
    }

    /// TCASH WR4: a wallet whose startup saw a lagging view (so `initialize` set the boundary
    /// with recovery from that view's tip, here 0) and whose steady state starts at the view's
    /// tip, which then stays put, raises the boundary on its first pass, though the tip did not
    /// change; history recovery then scans the blocks queued below it.
    #[tokio::test(flavor = "multi_thread")]
    async fn history_below_the_boundary_is_scanned_when_the_tip_stays_put() {
        let wallet = RestoredWallet::new().await;
        wallet.scan(50..60).await;
        wallet.scan(118..219).await;
        assert_eq!(wallet.unscanned().await, [1..50, 60..118]);

        let (status, _reader) = status::channel(wallet.config.sync.lock_threshold());
        let boundary = Arc::new(SyncBoundary::new(h(0)));
        let mut db_data = wallet
            .database
            .handle()
            .await
            .expect("opens the wallet database");
        let mut prev_tip = wallet.tip();
        let flow = steady_state_iteration(
            &wallet.chain(false),
            &wallet.params(),
            db_data.as_mut(),
            &mut prev_tip,
            &boundary,
            &Notify::new(),
            &wallet.decryptor,
            None,
            &status,
            false,
            &mut None,
        )
        .await
        .expect("the pass succeeds");
        assert!(flow.is_continue());
        assert_eq!(prev_tip, wallet.tip(), "no new block");
        assert_eq!(
            boundary.get(),
            h(RESTORE_TIP - 100),
            "the boundary follows the tip"
        );

        let mut db_data = wallet
            .database
            .handle()
            .await
            .expect("opens the wallet database");
        let (chain, params, decryptor) = (
            wallet.chain(false),
            wallet.params(),
            wallet.decryptor.clone(),
        );
        let batch_size = wallet.config.sync.recover_batch_size();
        let task = tokio::spawn(async move {
            super::recover_history(
                chain,
                &params,
                db_data.as_mut(),
                boundary,
                Arc::new(Notify::new()),
                decryptor,
                batch_size,
                None,
                status,
            )
            .await
        });
        wallet.wait_until_scanned().await;
        assert_eq!(wallet.fully_synced().await, Some(h(RESTORE_TIP)));
        task.abort();
    }

    // The #636 repro: the wallet DB has recorded a higher chain tip than the current
    // chain view serves, so the only suggestion starts above the tip. It must be
    // dropped entirely (letting `initialize` exit to `steady_state`) instead of being
    // handed to `scan_blocks`, which would return `Ok` without progress and spin the
    // loop at full speed.
    #[test]
    fn initial_scan_range_above_tip_is_dropped() {
        let suggested = vec![range(3_413_618, 3_414_133, ScanPriority::Historic)];
        assert_eq!(
            select_initial_scan_range(suggested, h(3_413_617), h(3_413_517)),
            None,
        );
    }

    #[test]
    fn initial_scan_range_straddling_tip_is_clamped() {
        // Only the prefix up to and including the tip is scannable now.
        let suggested = vec![range(1_000, 1_500, ScanPriority::ChainTip)];
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(1_000, 1_201, ScanPriority::ChainTip)),
        );
    }

    #[test]
    fn initial_scan_range_at_or_below_tip_is_unchanged() {
        // A range ending exactly at the tip (exclusive end == tip + 1) is untouched.
        let suggested = vec![range(1_000, 1_201, ScanPriority::ChainTip)];
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(1_000, 1_201, ScanPriority::ChainTip)),
        );
    }

    #[test]
    fn initial_scan_range_verify_is_kept_whole_but_clamped() {
        // Verify ranges are not truncated at the starting boundary...
        let suggested = vec![range(500, 600, ScanPriority::Verify)];
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(500, 600, ScanPriority::Verify)),
        );
        // ...but are still clamped to the tip like everything else.
        let suggested = vec![range(1_100, 1_500, ScanPriority::Verify)];
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(1_100, 1_201, ScanPriority::Verify)),
        );
    }

    #[test]
    fn initial_scan_range_historic_is_truncated_to_boundary() {
        let suggested = vec![range(500, 1_000, ScanPriority::Historic)];
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(900, 1_000, ScanPriority::Historic)),
        );
        // Entirely below the boundary: nothing left for the initialize loop.
        let suggested = vec![range(500, 800, ScanPriority::Historic)];
        assert_eq!(select_initial_scan_range(suggested, h(1_200), h(900)), None);
    }

    #[test]
    fn initial_scan_range_low_priority_is_skipped() {
        let suggested = vec![
            range(1_000, 1_100, ScanPriority::Scanned),
            range(1_100, 1_150, ScanPriority::Ignored),
            range(950, 1_000, ScanPriority::OpenAdjacent),
        ];
        // The two low-priority ranges are skipped; the first acceptable one wins.
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(950, 1_000, ScanPriority::OpenAdjacent)),
        );
    }

    #[test]
    fn initial_scan_range_skips_above_tip_to_next_candidate() {
        // An above-tip range must not mask a scannable one later in the list.
        let suggested = vec![
            range(1_300, 1_400, ScanPriority::ChainTip),
            range(1_000, 1_100, ScanPriority::Historic),
        ];
        assert_eq!(
            select_initial_scan_range(suggested, h(1_200), h(900)),
            Some(range(1_000, 1_100, ScanPriority::Historic)),
        );
    }

    #[test]
    fn rewind_step_jumps_back_by_the_step() {
        // Well above the birthday: step back exactly FORK_SEARCH_STEP, not the floor.
        assert_eq!(rewind_step(h(5000), h(1000)), (h(4990), false));
    }

    #[test]
    fn rewind_step_is_floored_at_the_birthday() {
        // A step that would cross the birthday is clamped to it and flagged as the last.
        assert_eq!(rewind_step(h(5000), h(4995)), (h(4995), true));
        // Landing exactly on the birthday is also the last step.
        assert_eq!(rewind_step(h(1010), h(1000)), (h(1000), true));
        // A normal step that happens to land on the birthday is the last step.
        assert_eq!(rewind_step(h(1009), h(1000)), (h(1000), true));
        // Two clear steps above the birthday is a normal, non-final step.
        assert_eq!(rewind_step(h(1015), h(1000)), (h(1005), false));
    }

    #[test]
    fn rewind_step_at_birthday_stops() {
        // Already at the birthday: cannot step further, so this is the final probe.
        assert_eq!(rewind_step(h(1000), h(1000)), (h(1000), true));
    }

    #[test]
    fn stale_view_errors_are_retryable() {
        assert!(is_retryable(&SyncError::Chain(ChainError::unavailable(
            "pinned block reorged away",
        ))));
    }

    #[test]
    fn expired_view_errors_are_retryable() {
        assert!(is_retryable(&SyncError::Chain(ChainError::view_expired(
            "pinned block reorged away",
        ))));
    }

    #[test]
    fn other_errors_are_fatal() {
        assert!(!is_retryable(&SyncError::Chain(ChainError::backend(
            "boom"
        ))));
        assert!(!is_retryable(&SyncError::Chain(ChainError::invalid_data(
            "bad bytes",
        ))));
        assert!(!is_retryable(&SyncError::BatchDecryptorUnavailable));
    }

    #[cfg(not(feature = "spend-index"))]
    #[test]
    fn address_request_bounds_clamps_and_reports_as_of() {
        use super::address_request_bounds;

        let tip = BlockHeight::from_u32(4_090_000);

        // Explicit end below the tip is used as-is; as_of is end - 1.
        let (range, as_of) = address_request_bounds(
            BlockHeight::from_u32(1_810_000),
            Some(BlockHeight::from_u32(1_900_000)),
            tip,
        );
        assert_eq!(
            range,
            BlockHeight::from_u32(1_810_000)..BlockHeight::from_u32(1_900_000)
        );
        assert_eq!(as_of, BlockHeight::from_u32(1_899_999));

        // Open end defaults to tip + 1; as_of is the tip.
        let (range, as_of) = address_request_bounds(BlockHeight::from_u32(1_810_000), None, tip);
        assert_eq!(
            range,
            BlockHeight::from_u32(1_810_000)..BlockHeight::from_u32(4_090_001)
        );
        assert_eq!(as_of, tip);

        // An end past the tip is clamped to tip + 1.
        let (range, as_of) = address_request_bounds(
            BlockHeight::from_u32(1_810_000),
            Some(BlockHeight::from_u32(9_000_000)),
            tip,
        );
        assert_eq!(
            range,
            BlockHeight::from_u32(1_810_000)..BlockHeight::from_u32(4_090_001)
        );
        assert_eq!(as_of, tip);
    }
}

#[cfg(test)]
mod fork_fallback_tests {
    use std::collections::BTreeMap;
    use std::ops::Range;

    use futures::{
        StreamExt as _,
        stream::{self, BoxStream},
    };
    use zcash_client_backend::data_api::{TransactionStatus, chain::ChainState};
    use zcash_primitives::{
        block::{Block, BlockHash, BlockHeader, BlockHeaderData},
        transaction::Transaction,
    };
    use zcash_protocol::{TxId, consensus::BlockHeight};

    use super::{ChainBlock, ChainView, SyncError, step_back_to_best_chain};
    #[cfg(feature = "spend-index")]
    use crate::components::chain::SpendStatus;
    use crate::components::chain::{BlockLocator, ChainError, ChainTx};
    #[cfg(not(feature = "spend-index"))]
    use transparent::address::TransparentAddress;
    #[cfg(feature = "spend-index")]
    use transparent::bundle::OutPoint;

    fn h(height: u32) -> BlockHeight {
        BlockHeight::from_u32(height)
    }

    /// Builds a distinct, deterministic block header whose hash varies with `seed`.
    fn header(seed: u8) -> BlockHeader {
        BlockHeaderData {
            version: 4,
            prev_block: BlockHash([0; 32]),
            merkle_root: [0; 32],
            final_sapling_root: [0; 32],
            time: 0,
            bits: 0,
            nonce: [seed; 32],
            solution: vec![],
        }
        .freeze()
        .unwrap()
    }

    /// A [`ChainView`] whose best chain is a fixed set of header seeds by height (`BlockHeader`
    /// is not `Clone`, so headers are rebuilt from their seed on demand). `find_fork_point`
    /// always returns `None` (forcing the step-back fallback); every other method is a stub.
    #[derive(Clone)]
    struct MockChainView {
        headers: BTreeMap<BlockHeight, u8>,
    }

    impl ChainView for MockChainView {
        async fn tip(&self) -> Result<ChainBlock, ChainError> {
            unimplemented!("not used by the fork-point fallback")
        }

        async fn find_fork_point(
            &self,
            _locator: &BlockLocator,
        ) -> Result<Option<ChainBlock>, ChainError> {
            Ok(None)
        }

        async fn tree_state_as_of(
            &self,
            _height: BlockHeight,
        ) -> Result<Option<ChainState>, ChainError> {
            Ok(None)
        }

        async fn get_block_header(
            &self,
            height: BlockHeight,
        ) -> Result<Option<BlockHeader>, ChainError> {
            Ok(self.headers.get(&height).map(|&seed| header(seed)))
        }

        async fn get_block(&self, _height: BlockHeight) -> Result<Option<Block>, ChainError> {
            Ok(None)
        }

        fn stream_blocks_to_tip(
            &self,
            _start: BlockHeight,
        ) -> BoxStream<'_, Result<Block, ChainError>> {
            stream::empty().boxed()
        }

        fn stream_blocks(
            &self,
            _range: &Range<BlockHeight>,
        ) -> BoxStream<'_, Result<Block, ChainError>> {
            stream::empty().boxed()
        }

        async fn get_mempool_stream(
            &self,
        ) -> Result<Option<BoxStream<'_, Result<Transaction, ChainError>>>, ChainError> {
            Ok(None)
        }

        async fn get_transaction(&self, _txid: TxId) -> Result<Option<ChainTx>, ChainError> {
            Ok(None)
        }

        async fn get_transaction_status(
            &self,
            _txid: TxId,
        ) -> Result<TransactionStatus, ChainError> {
            Ok(TransactionStatus::TxidNotRecognized)
        }

        #[cfg(feature = "spend-index")]
        async fn outpoint_spend_status(
            &self,
            _outpoint: &OutPoint,
        ) -> Result<SpendStatus, ChainError> {
            Ok(SpendStatus::Unspent)
        }

        #[cfg(not(feature = "spend-index"))]
        async fn get_address_unspent_outpoints(
            &self,
            _address: &TransparentAddress,
        ) -> Result<Vec<(TxId, u32)>, ChainError> {
            Ok(Vec::new())
        }

        #[cfg(not(feature = "spend-index"))]
        async fn get_address_tx_ids(
            &self,
            _address: &TransparentAddress,
            _range: Range<BlockHeight>,
        ) -> Result<Vec<TxId>, ChainError> {
            Ok(Vec::new())
        }

        #[cfg(all(zallet_build = "wallet", feature = "zcashd-import"))]
        async fn block_height(&self, _hash: &BlockHash) -> Result<Option<BlockHeight>, ChainError> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn steps_back_to_the_matching_block() {
        // Backend best chain: distinct header seeds at the heights the walk will probe.
        let view = MockChainView {
            headers: BTreeMap::from([(h(90), 90), (h(80), 80), (h(70), 70)]),
        };

        // Wallet view: on a fork at 90 and 80 (mismatched hashes), rejoining the best chain
        // at 70 (its recorded hash there matches the backend's).
        let wallet = BTreeMap::from([
            (h(90), header(190).hash()),
            (h(80), header(180).hash()),
            (h(70), header(70).hash()),
        ]);

        let prev_tip = ChainBlock::new(h(100), header(200).hash());
        let resume = step_back_to_best_chain(&view, prev_tip, h(0), |height| {
            Ok(wallet.get(&height).copied())
        })
        .await
        .unwrap();

        assert_eq!(resume, ChainBlock::new(h(70), header(70).hash()));
    }

    #[tokio::test]
    async fn halts_at_the_birthday_when_never_rejoining() {
        let view = MockChainView {
            headers: BTreeMap::from([(h(90), 90), (h(80), 80), (h(70), 70)]),
        };

        // Wallet view is on a fork all the way down to the birthday at height 70.
        let wallet = BTreeMap::from([
            (h(90), header(190).hash()),
            (h(80), header(180).hash()),
            (h(70), header(170).hash()),
        ]);

        let prev_tip = ChainBlock::new(h(100), header(200).hash());
        let result = step_back_to_best_chain(&view, prev_tip, h(70), |height| {
            Ok(wallet.get(&height).copied())
        })
        .await;

        assert!(matches!(
            result,
            Err(SyncError::WalletDivergedBelowBirthday { birthday }) if birthday == h(70)
        ));
    }
}
