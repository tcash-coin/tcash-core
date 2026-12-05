//! Syncer task for maintaining a non-finalized state in Zebra's ReadStateService and updating `ChainTipSender` via RPCs

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::FutureExt;
use tokio::task::JoinHandle;
use tonic::{Status, Streaming};
use tower::BoxError;
use zebra_chain::{
    block::{self, Block, Height},
    parameters::Network,
    serialization::BytesInDisplayOrder,
};
use zebra_state::{
    spawn_init_read_only, ChainTipBlock, ChainTipChange, ChainTipSender, CheckpointVerifiedBlock,
    HashOrHeight, LatestChainTip, NonFinalizedState, ReadStateService, SemanticallyVerifiedBlock,
    ValidateContextError, ZebraDb,
};

use zebra_chain::diagnostic::task::WaitForPanics;

use crate::indexer::{
    indexer_client::IndexerClient, BlockAndHash, BlockRequest, Empty,
    NonFinalizedStateChangeRequest,
};

#[cfg(test)]
mod tests;

/// How long to wait between calls to `subscribe_to_non_finalized_state_change` when it returns an error.
const POLL_DELAY: Duration = Duration::from_secs(5);

/// How long to wait for a message on a gRPC subscription stream before assuming the stream is dead
/// and re-subscribing.
///
/// Generous, because legitimate gaps between blocks/tip changes can be several minutes; this is a
/// backstop against a wedged connection that the keep-alive ping below doesn't catch. Re-subscribing
/// is cheap and resumes from the syncer's current chain tips, so an occasional false trigger during
/// a quiet period is harmless.
const STREAM_MESSAGE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// HTTP/2 keep-alive ping interval for the indexer gRPC connection, so a half-open connection is
/// detected promptly instead of hanging a stream read indefinitely.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(60);

/// How long to wait for a keep-alive ping response before treating the connection as dead.
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long to wait before re-subscribing after a block fails to commit to the non-finalized state.
///
/// A block can persistently fail to commit (e.g. [`ValidateContextError::NotReadyToBeCommitted`])
/// when the secondary finalized state hasn't yet caught up with the primary. Without this delay,
/// re-subscribing immediately turns that into a full-speed busy loop that saturates the logs.
const COMMIT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// How long to wait before re-subscribing after a subscription stream ends or returns an error.
///
/// A stream ending isn't necessarily a connection failure: the server can drop a subscription while
/// it's still reachable, and re-subscribing then succeeds and is dropped again. Without this delay
/// that becomes a full-speed subscribe/drop loop that saturates the logs on both sides.
const STREAM_RESTART_DELAY: Duration = Duration::from_secs(1);

/// How long to wait for a single `get_block` fetch while bridging the finalized gap before giving
/// up. A single block fetch from a co-located node should return promptly, so this bounds a wedged
/// connection without false-triggering; the bridge retries on the next subscription.
const GET_BLOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long to wait to establish a gRPC subscription stream before assuming the request is wedged
/// and retrying. The subscription handshake should complete promptly.
const SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(30);

/// The most blocks the syncer commits before it publishes its non-finalized state and chain tip.
///
/// Blocks already waiting on the subscription stream (the node's whole non-finalized chain, up to
/// [`zebra_state::MAX_BLOCK_REORG_HEIGHT`] blocks, right after the syncer starts) are committed as
/// one batch and published once: the secondary database catches up with the primary once per
/// batch instead of once per block, and fewer snapshots are published. A block that arrives on its
/// own (steady state) is published as soon as it is committed, as before. This bound keeps the
/// published tip moving during a long catch-up.
const MAX_UNPUBLISHED_BLOCKS: usize = 100;

/// Syncs non-finalized blocks in the best chain from a trusted Zebra node's RPC methods.
#[derive(Debug)]
pub struct TrustedChainSync {
    /// gRPC client for calling Zebra's indexer methods.
    pub indexer_rpc_client: IndexerClient<tonic::transport::Channel>,
    /// The read state service.
    db: ZebraDb,
    /// The non-finalized state - currently only contains the best chain.
    non_finalized_state: NonFinalizedState,
    /// The chain tip sender for updating [`LatestChainTip`] and [`ChainTipChange`].
    chain_tip_sender: ChainTipSender,
    /// The non-finalized state sender, for updating the [`ReadStateService`] when the non-finalized best chain changes.
    non_finalized_state_sender: tokio::sync::watch::Sender<NonFinalizedState>,
    /// Flipped to `true` once `sync()` receives its first parseable block from the
    /// `non_finalized_state_change` stream, which stops [`update_finalized_chain_tip`] so `sync()`
    /// becomes the sole caller of `try_catch_up_with_primary` on the shared secondary db.
    started_sync_sender: tokio::sync::watch::Sender<bool>,
    /// The blocks committed since the non-finalized state and chain tip were last published.
    unpublished_blocks: usize,
}

async fn update_finalized_chain_tip(
    db: ZebraDb,
    mut indexer_rpc_client: IndexerClient<tonic::transport::Channel>,
    mut finalized_chain_tip_sender: ChainTipSender,
    mut started_sync_receiver: tokio::sync::watch::Receiver<bool>,
) {
    let mut chain_tip_change_stream = None;
    let mut pending_tip_update = false;

    loop {
        // Stop as soon as `sync()` has received its first parseable non-finalized block. From then
        // on `sync()` is the sole caller of `try_catch_up_with_primary` on the shared secondary, so
        // this task must not advance the secondary's view concurrently (which would let a block be
        // finalized between `sync()`'s check and its commit, failing as a duplicate-effects error).
        // `sync()` also owns the published chain tip from then on, via its (higher) non-finalized
        // tip, so publishing our lagging finalized tip would drag the reported tip backwards.
        if *started_sync_receiver.borrow() {
            return;
        }

        let Some(ref mut chain_tip_change) = chain_tip_change_stream else {
            chain_tip_change_stream = match tokio::time::timeout(
                SUBSCRIBE_TIMEOUT,
                indexer_rpc_client.chain_tip_change(Empty {}),
            )
            .await
            {
                Ok(Ok(response)) => Some(response.into_inner()),
                Ok(Err(err)) => {
                    tracing::warn!(?err, "failed to subscribe to chain tip changes");
                    tokio::time::sleep(POLL_DELAY).await;
                    None
                }
                Err(_) => {
                    tracing::warn!("timed out subscribing to chain tip changes");
                    tokio::time::sleep(POLL_DELAY).await;
                    None
                }
            };

            continue;
        };

        // The message is only a signal that the primary's best chain advanced. We publish our own
        // finalized tip below, not the primary's (non-finalized) best tip, so the hash is unused.
        //
        // Stop immediately if `sync()` takes over while we're parked here, rather than waiting for
        // the next chain-tip change, so we never catch up concurrently with `sync()`'s commits.
        let message = tokio::select! {
            biased;
            _ = started_sync_receiver.changed() => return,
            _ = tokio::time::sleep(POLL_DELAY), if pending_tip_update => None,
            message = tokio::time::timeout(STREAM_MESSAGE_TIMEOUT, chain_tip_change.message()),
                if !pending_tip_update => Some(message),
        };

        match message {
            None | Some(Ok(Ok(Some(_)))) => {}
            Some(Ok(Ok(None))) => {
                tracing::warn!("chain_tip_change stream ended unexpectedly");
                chain_tip_change_stream = None;
                tokio::time::sleep(STREAM_RESTART_DELAY).await;
                continue;
            }
            Some(Ok(Err(err))) => {
                tracing::warn!(?err, "error receiving chain tip change");
                chain_tip_change_stream = None;
                tokio::time::sleep(STREAM_RESTART_DELAY).await;
                continue;
            }
            Some(Err(_)) => {
                tracing::debug!("chain tip change stream timed out, re-subscribing");
                chain_tip_change_stream = None;
                continue;
            }
        }
        // Keep the consumed notification until a complete secondary tip can be published.
        pending_tip_update = true;

        // Don't advance the secondary or publish once `sync()` has taken over (it may have done so
        // while we waited above), so we never catch up concurrently with `sync()`'s commits.
        if *started_sync_receiver.borrow() {
            return;
        }

        // Catch the secondary's finalized state up to the primary, then publish its finalized tip.
        //
        // This keeps the finalized tip current while the secondary is still catching up, before
        // `TrustedChainSync::sync()` has any non-finalized blocks of its own to publish.
        //
        // # Correctness
        //
        // Catching up with the primary db instance concurrent with commits to the non-finalized state
        // when the underlying Zebra node is syncing blocks rapidly could cause repeated commit failures.
        if let Err(error) = db.spawn_try_catch_up_with_primary().await {
            tracing::debug!(
                ?error,
                "failed to catch up to the primary database while updating the finalized tip"
            );
            continue;
        }

        if let Some(tip_block) = finalized_chain_tip_block(&db)
            .await
            .expect("`db` is a read-only secondary that returns `None` for incomplete blocks")
        {
            // Re-check immediately before publishing, after the awaits above: `sync()` can take over
            // while we wait on `spawn_try_catch_up_with_primary` or `finalized_chain_tip_block`, so
            // checking any earlier would leave a window where we still publish the stale tip.
            //
            // `sync()`'s `ChainTipSender` latches onto the non-finalized tip, but this task holds a
            // separate `finalized_sender()` handle that doesn't, so `set_finalized_tip` would keep
            // overwriting the non-finalized tip rather than becoming a no-op. The task therefore
            // stops itself. The non-finalized state only grows once populated, so this handover is
            // permanent.
            if *started_sync_receiver.borrow() {
                return;
            }

            finalized_chain_tip_sender.set_finalized_tip(tip_block);
            pending_tip_update = false;
        }
        #[cfg(test)]
        if pending_tip_update {
            let _ = tests::INCOMPLETE_TIP_READ.try_with(|notify| notify.notify_one());
        }
    }
}

/// Reads the finalized tip block from the secondary db instance and converts it to a
/// [`ChainTipBlock`].
async fn finalized_chain_tip_block(
    db: &ZebraDb,
) -> Result<Option<ChainTipBlock>, zebra_state::BlockReadError> {
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        let Some((height, hash)) = db.tip() else {
            return Ok(None);
        };
        Ok(db
            .block(height.into())?
            .map(|block| CheckpointVerifiedBlock::with_hash(block, hash))
            .map(ChainTipBlock::from))
    })
    .wait_for_panics()
    .await
}

impl TrustedChainSync {
    /// Creates a new [`TrustedChainSync`] with a [`ChainTipSender`], then spawns a task to sync blocks
    /// from the node's non-finalized best chain.
    ///
    /// Returns the [`LatestChainTip`], [`ChainTipChange`], and a [`JoinHandle`] for the sync task.
    pub async fn spawn(
        indexer_rpc_address: SocketAddr,
        db: ZebraDb,
        non_finalized_state_sender: tokio::sync::watch::Sender<NonFinalizedState>,
    ) -> Result<(LatestChainTip, ChainTipChange, JoinHandle<()>), BoxError> {
        let non_finalized_state = NonFinalizedState::new(&db.network());
        let (chain_tip_sender, latest_chain_tip, chain_tip_change) =
            ChainTipSender::new(None, &db.network());
        let channel =
            tonic::transport::Endpoint::from_shared(format!("http://{indexer_rpc_address}"))?
                .keep_alive_while_idle(true)
                .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
                .keep_alive_timeout(KEEPALIVE_TIMEOUT)
                .connect()
                .await?;
        let indexer_rpc_client = IndexerClient::new(channel);
        let finalized_chain_tip_sender = chain_tip_sender.finalized_sender();

        // `sync()` flips this to `true` as soon as it receives its first parseable non-finalized
        // block, which stops `update_finalized_chain_tip` so `sync()` becomes the sole caller of
        // `try_catch_up_with_primary` on the shared secondary db.
        let (started_sync_sender, started_sync_receiver) = tokio::sync::watch::channel(false);

        let mut syncer = Self {
            indexer_rpc_client: indexer_rpc_client.clone(),
            db: db.clone(),
            non_finalized_state,
            chain_tip_sender,
            non_finalized_state_sender,
            started_sync_sender,
            unpublished_blocks: 0,
        };

        // Spawn a task to send finalized chain tip changes to the chain tip change and latest chain tip channels.
        tokio::spawn(async move {
            update_finalized_chain_tip(
                db,
                indexer_rpc_client,
                finalized_chain_tip_sender,
                started_sync_receiver,
            )
            .await
        });

        let sync_task = tokio::spawn(async move {
            syncer.sync().await;
        });

        Ok((latest_chain_tip, chain_tip_change, sync_task))
    }

    /// Starts syncing blocks from the node's non-finalized best chain and checking for chain tip changes in the finalized state.
    ///
    /// When the best chain tip in Zebra is not available in the finalized state or the local non-finalized state,
    /// gets any unavailable blocks in Zebra's best chain from the RPC server, adds them to the local non-finalized state, then
    /// sends the updated chain tip block and non-finalized state to the [`ChainTipSender`] and non-finalized state sender.
    #[tracing::instrument(skip_all)]
    async fn sync(&mut self) {
        let mut non_finalized_blocks_listener = None;
        // The hash of the block that most recently failed to commit, used to avoid re-logging the
        // same warning at full rate while a block persistently fails to commit.
        let mut last_failed_commit_hash = None;
        // Whether we've signalled `update_finalized_chain_tip` to stop, so we only send once.
        let mut signalled_started = false;
        self.try_catch_up_with_primary().await;
        if let Some(finalized_tip_block) = finalized_chain_tip_block(&self.db)
            .await
            .expect("`db` is a read-only secondary that returns `None` for incomplete blocks")
        {
            self.chain_tip_sender.set_finalized_tip(finalized_tip_block);
        }

        loop {
            let Some(ref mut non_finalized_state_change) = non_finalized_blocks_listener else {
                self.publish().await;
                non_finalized_blocks_listener = match self
                    .subscribe_to_non_finalized_state_change()
                    .await
                {
                    Ok(listener) => Some(listener),
                    Err(err) => {
                        tracing::warn!(?err, "failed to subscribe to non-finalized state changes");
                        tokio::time::sleep(POLL_DELAY).await;
                        None
                    }
                };

                continue;
            };

            // Commit the blocks already waiting on the stream as one batch, and publish it before
            // waiting for more (or once it is full).
            let ready = if self.unpublished_blocks > 0
                && self.unpublished_blocks < MAX_UNPUBLISHED_BLOCKS
            {
                // `message()` is cancel-safe: dropping it while pending loses no message.
                non_finalized_state_change.message().now_or_never()
            } else {
                None
            };
            let message = match ready {
                Some(message) => Ok(message),
                None => {
                    self.publish().await;
                    tokio::time::timeout(
                        STREAM_MESSAGE_TIMEOUT,
                        non_finalized_state_change.message(),
                    )
                    .await
                }
            };

            let message = match message {
                Ok(Ok(Some(block_and_hash))) => block_and_hash,
                Ok(Ok(None)) => {
                    tracing::warn!("non-finalized state change stream ended unexpectedly");
                    non_finalized_blocks_listener = None;
                    self.publish().await;
                    tokio::time::sleep(STREAM_RESTART_DELAY).await;
                    continue;
                }
                Ok(Err(err)) => {
                    tracing::warn!(?err, "error receiving non-finalized state change");
                    non_finalized_blocks_listener = None;
                    self.publish().await;
                    tokio::time::sleep(STREAM_RESTART_DELAY).await;
                    continue;
                }
                Err(_) => {
                    tracing::debug!("non-finalized state change stream timed out, re-subscribing");
                    non_finalized_blocks_listener = None;
                    continue;
                }
            };

            let Some((block, hash)) = message.decode() else {
                tracing::warn!("received malformed non-finalized state change message");
                non_finalized_blocks_listener = None;
                self.publish().await;
                tokio::time::sleep(STREAM_RESTART_DELAY).await;
                continue;
            };

            // We have a parseable block from the stream, so take over the finalized tip: stop
            // `update_finalized_chain_tip` so it no longer catches up the shared secondary db
            // concurrently with our commits below.
            if !signalled_started {
                self.started_sync_sender.send_replace(true);
                signalled_started = true;
            }

            if self.non_finalized_state.any_chain_contains(&hash) {
                // Expected and harmless: on a resumed or multi-chain stream the server can re-send a
                // block the syncer already has (e.g. a fork's shared ancestors), so this is logged
                // at debug rather than warn to avoid noise.
                tracing::debug!(
                    ?hash,
                    "non-finalized state already contains block, skipping"
                );
                continue;
            }

            // Skip blocks that are already finalized on the secondary. The server streams its
            // entire non-finalized chain on initial subscription, which can start below our
            // secondary's finalized tip when the secondary has caught up past the server's
            // non-finalized root. Trying to commit those blocks fails with NotReadyToBeCommitted
            // and triggers an endless re-subscribe loop.
            if let Some(height) = block.coinbase_height() {
                if self
                    .db
                    .finalized_tip_height()
                    .is_some_and(|tip| height <= tip)
                {
                    tracing::debug!(?height, "skipping block already finalized on secondary");
                    continue;
                }
            }

            // Stamp the receipt time so equal-work ties resolve like the source node: the
            // listener streams the best chain first, so arrival order mirrors its preference.
            let mut block = SemanticallyVerifiedBlock::with_hash(Arc::new(block), hash);
            block.received_time = Some(Instant::now());
            match self.try_commit(block.clone()).await {
                Ok(()) => {
                    last_failed_commit_hash = None;
                }
                Err(error) => {
                    // Only log on transitions to avoid saturating the logs when the same block
                    // persistently fails to commit (e.g. when the secondary finalized state hasn't
                    // caught up with the primary yet).
                    if last_failed_commit_hash != Some(hash) {
                        tracing::warn!(
                            ?error,
                            ?hash,
                            "failed to commit block to non-finalized state"
                        );
                        last_failed_commit_hash = Some(hash);
                    }

                    non_finalized_blocks_listener = None;
                    // Publish the blocks this batch committed before the failing one.
                    self.publish().await;

                    // Back off before re-subscribing so a persistently failing block doesn't turn
                    // re-subscription into a full-speed busy loop.
                    tokio::time::sleep(COMMIT_RETRY_DELAY).await;
                }
            };
        }
    }

    async fn try_commit(
        &mut self,
        block: SemanticallyVerifiedBlock,
    ) -> Result<(), ValidateContextError> {
        // Once per batch: the blocks of a batch are committed against one view of the finalized
        // state.
        if self.unpublished_blocks == 0 {
            self.try_catch_up_with_primary().await;
        }

        // When the incoming block's parent is neither the secondary's finalized tip nor in the
        // non-finalized state, the node has moved past blocks this syncer doesn't have: the
        // secondary's finalized state lags the primary's, so the streamed non-finalized blocks
        // start several blocks above ours, or (TCASH WR3-3) the node finalized and pruned blocks
        // above this syncer's tip while it lagged (a node syncing fast), so they are never
        // streamed. Bridge that gap by fetching the missing blocks from the node, so the incoming
        // block has a contiguous chain to commit onto. Upstream bridged only an empty
        // non-finalized state, so a syncer with blocks below such a gap failed every block with
        // `NotReadyToBeCommitted`, and stalled for good.
        let parent_hash = block.block.header.previous_block_hash;
        if self.db.finalized_tip_hash() != parent_hash
            && !self.non_finalized_state.any_chain_contains(&parent_hash)
        {
            self.fill_finalized_gap(block.height).await;
        }

        let result = self.commit(block);

        // TCASH WR3-3: a block that still has no parent here does not extend this syncer's chain
        // (it is not on the node's best chain, so the bridge fetched by height doesn't lead to it).
        // Start again from the finalized tip: the next subscription carries no tips, so the node
        // streams its whole non-finalized state, bridged from the finalized tip. Readers keep the
        // last published state until the new one is published.
        if matches!(
            result,
            Err(ValidateContextError::NotReadyToBeCommitted { .. })
        ) && self.non_finalized_state.best_chain().is_some()
        {
            tracing::warn!(
                "the non-finalized blocks this syncer has don't lead to the node's; \
                 syncing them again from the finalized tip"
            );
            self.non_finalized_state = NonFinalizedState::new(&self.db.network());
            self.unpublished_blocks = 0;
        }

        result
    }

    /// Commits `block` to the non-finalized state, starting a new chain if it builds on the
    /// finalized tip or extending an existing chain otherwise, and prunes newly-finalized blocks.
    ///
    /// [`Self::publish`] publishes the updated chain tip and non-finalized state once for each
    /// batch of blocks, including the bridge blocks committed by [`Self::fill_finalized_gap`].
    fn commit(&mut self, block: SemanticallyVerifiedBlock) -> Result<(), ValidateContextError> {
        if self.db.finalized_tip_hash() == block.block.header.previous_block_hash {
            self.prune_finalized();
            self.non_finalized_state.commit_new_chain(block, &self.db)?;
        } else {
            self.non_finalized_state.commit_block(block, &self.db)?;
            self.prune_finalized();
        }

        self.unpublished_blocks += 1;

        Ok(())
    }

    /// Publishes the chain tip and non-finalized state, if any block was committed since they were
    /// last published.
    async fn publish(&mut self) {
        if self.unpublished_blocks == 0 {
            return;
        }
        self.unpublished_blocks = 0;
        self.update_channels().await;
    }

    /// Fetches the blocks between the highest block this syncer has (its best non-finalized tip or
    /// the secondary's finalized tip) and `target_height` (exclusive) from the primary's best
    /// chain, and commits them to the non-finalized state.
    ///
    /// These blocks are finalized on the primary (and possibly pruned from its non-finalized state)
    /// but not yet on the lagging secondary. Committing them as non-finalized bridge blocks gives
    /// the block at `target_height` a contiguous chain to attach to; they are dropped again by
    /// [`Self::prune_finalized`] as the secondary catches up.
    ///
    /// This is best-effort: if a block can't be fetched or committed, it returns early and lets the
    /// caller's commit fail so the block is retried on the next subscription.
    async fn fill_finalized_gap(&mut self, target_height: Height) {
        loop {
            // Try to advance the secondary's finalized state first: if it catches up to the gap on
            // its own, we can stop fetching blocks. This also drops any bridge blocks the secondary
            // has since finalized, so the next height is recomputed from where we actually are.
            self.try_catch_up_with_primary().await;
            self.prune_finalized();

            // The next height to bridge is just above the highest block we already have: the
            // non-finalized tip if we've committed bridge blocks, otherwise the finalized tip.
            let Some(highest) = self
                .non_finalized_state
                .best_tip()
                .map(|(height, _hash)| height)
                .max(self.db.finalized_tip_height())
            else {
                return;
            };

            let Ok(next_height) = highest.next() else {
                return;
            };

            // Stop once the chain reaches the streamed block's parent, whether by the finalized
            // state catching up or by the bridge blocks we fetched.
            if next_height >= target_height {
                return;
            }

            let (block, hash) = match self.get_block(next_height.into()).await {
                Ok(block_and_hash) => block_and_hash,
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        ?next_height,
                        "failed to fetch a block while bridging the finalized gap; \
                         will retry on the next subscription"
                    );
                    return;
                }
            };

            let mut block = SemanticallyVerifiedBlock::with_hash(Arc::new(block), hash);
            block.received_time = Some(Instant::now());
            if let Err(error) = self.commit(block) {
                tracing::warn!(
                    ?error,
                    ?next_height,
                    "failed to commit a block while bridging the finalized gap; \
                     will retry on the next subscription"
                );
                return;
            }
        }
    }

    /// Fetches a single block from the primary by hash or height via the indexer gRPC.
    async fn get_block(
        &self,
        hash_or_height: HashOrHeight,
    ) -> Result<(Block, block::Hash), Status> {
        // Encode the request as a single `hash_or_height` byte string: a 32-byte hash in display
        // order, or a 4-byte big-endian height. The server tells them apart by length.
        let hash_or_height = match hash_or_height {
            HashOrHeight::Hash(hash) => hash.bytes_in_display_order().to_vec(),
            HashOrHeight::Height(height) => height.0.to_be_bytes().to_vec(),
        };
        let request = BlockRequest { hash_or_height };

        let response = tokio::time::timeout(
            GET_BLOCK_TIMEOUT,
            self.indexer_rpc_client.clone().get_block(request),
        )
        .await
        .map_err(|_| Status::deadline_exceeded("get_block request timed out"))??;

        response
            .into_inner()
            .decode()
            .ok_or_else(|| Status::internal("failed to decode block from get_block response"))
    }

    /// Calls the `non_finalized_state_change()` method on the indexer gRPC client to subscribe
    /// to non-finalized state changes, and returns the response stream.
    ///
    /// Passes the tip hashes of every chain currently in this syncer's non-finalized state so the
    /// server only streams blocks after the tips we already have, instead of re-sending the whole
    /// non-finalized state on every (re)subscription. When the non-finalized state is empty, the
    /// request carries no tips and the server streams every non-finalized block.
    async fn subscribe_to_non_finalized_state_change(
        &mut self,
    ) -> Result<Streaming<BlockAndHash>, Status> {
        let request = NonFinalizedStateChangeRequest {
            chain_tip_hashes: self
                .non_finalized_state
                .chain_iter()
                .map(|c| c.non_finalized_tip_hash().bytes_in_display_order().to_vec())
                .collect(),
        };

        tokio::time::timeout(
            SUBSCRIBE_TIMEOUT,
            self.indexer_rpc_client
                .clone()
                .non_finalized_state_change(request),
        )
        .await
        .map_err(|_| {
            Status::deadline_exceeded("non_finalized_state_change subscription timed out")
        })?
        .map(|a| a.into_inner())
    }

    /// Tries to catch up to the primary db instance for an up-to-date view of finalized blocks.
    async fn try_catch_up_with_primary(&self) {
        let _ = self.db.spawn_try_catch_up_with_primary().await;
    }

    /// Finalizes any non-finalized blocks that are at or below the finalized tip height.
    ///
    /// The secondary's finalized state follows the primary, so after catching up it may have
    /// advanced past the root of the non-finalized state. This drops those now-finalized blocks so
    /// the non-finalized state only tracks blocks above the finalized tip. Does nothing when the
    /// non-finalized state is empty.
    fn prune_finalized(&mut self) {
        let finalized_tip_height = self.db.finalized_tip_height().unwrap_or(Height::MIN);
        while self
            .non_finalized_state
            .root_height()
            .is_some_and(|root_height| root_height <= finalized_tip_height)
        {
            tracing::trace!("finalizing block past the reorg limit");
            self.non_finalized_state.finalize();
        }
    }

    /// Sends the new chain tip and non-finalized state to the latest chain channels.
    ///
    /// TCASH WR3-3: the non-finalized state can be empty here: when the node finalizes blocks
    /// faster than they are streamed (a node syncing fast), the secondary can catch up past the
    /// blocks just committed, and pruning drops them all. The best tip is then the secondary's
    /// finalized tip. Upstream panicked here ("unexpected empty non-finalized state"), which ended
    /// the sync task and froze every reader's view of the node.
    // TODO: Replace this with the `update_latest_chain_channels()` fn in `write.rs`.
    async fn update_channels(&mut self) {
        // If the final receiver was just dropped, ignore the error.
        let _ = self
            .non_finalized_state_sender
            .send(self.non_finalized_state.clone());

        let tip_block = match self
            .non_finalized_state
            .best_chain()
            .and_then(|chain| chain.tip_block())
        {
            Some(tip_block) => Some(ChainTipBlock::from(tip_block.clone())),
            // An incomplete finalized tip block is published with the next commit instead.
            None => finalized_chain_tip_block(&self.db).await.ok().flatten(),
        };

        if let Some(tip_block) = tip_block {
            self.chain_tip_sender
                .set_best_non_finalized_tip(Some(tip_block));
        }
    }
}

/// Accepts a [zebra-state configuration](zebra_state::Config), a [`Network`], and
/// the [`SocketAddr`] of a Zebra node's RPC server.
///
/// Initializes a [`ReadStateService`] and a [`TrustedChainSync`] to update the
/// non-finalized best chain and the latest chain tip.
///
/// Returns a [`ReadStateService`], [`LatestChainTip`], [`ChainTipChange`], and
/// a [`JoinHandle`] for the sync task.
pub fn init_read_state_with_syncer(
    config: zebra_state::Config,
    network: &Network,
    indexer_rpc_address: SocketAddr,
) -> tokio::task::JoinHandle<
    Result<
        (
            ReadStateService,
            LatestChainTip,
            ChainTipChange,
            tokio::task::JoinHandle<()>,
        ),
        BoxError,
    >,
> {
    let network = network.clone();
    tokio::spawn(async move {
        if config.ephemeral {
            return Err("standalone read state service cannot be used with ephemeral state".into());
        }

        // The outer `?` propagates a `JoinError` if the blocking task panicked or was
        // cancelled, and the inner `?` propagates a `StateInitError` (e.g. a missing
        // read-only database).
        let (read_state, db, non_finalized_state_sender) =
            spawn_init_read_only(config, &network).await??;
        let (latest_chain_tip, chain_tip_change, sync_task) =
            TrustedChainSync::spawn(indexer_rpc_address, db, non_finalized_state_sender).await?;
        Ok((read_state, latest_chain_tip, chain_tip_change, sync_task))
    })
}
