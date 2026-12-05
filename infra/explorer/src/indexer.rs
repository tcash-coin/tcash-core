//! The indexer: follows zebrad's RPC into the SQLite index (`db`), block by block from genesis,
//! rolling back to the fork point on a reorg, and polls the mempool.
//!
//! Read-only towards the node: it calls only `getbestblockhash`, `getblockcount`,
//! `getblockhash`, `getblock <h> 2`, `getblocksubsidy`, `getrawmempool true` and
//! `getrawtransaction <txid> 1`. Memory is bounded: one block is held at a time, and the mempool
//! view keeps at most [`MAX_MEMPOOL_TRACKED`] transactions.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::json;
use tokio::sync::{broadcast, watch};

use crate::{
    db::{self, BlockSummary, Db, DbError},
    model,
    network::Network,
    rpc::{Method, RpcClient, RpcError},
};

/// Mempool transactions whose details the explorer keeps (newest first).
pub const MAX_MEMPOOL_TRACKED: usize = 5_000;
/// New mempool transactions fetched per poll; the rest are fetched on later polls.
pub const MAX_MEMPOOL_FETCH_PER_POLL: usize = 200;
/// Blocks applied per `sync_once` call before it returns (so callers can see progress).
pub const MAX_BLOCKS_PER_SYNC: u32 = 500;
/// Live `block` messages are sent only within this many blocks of the node's tip (not while
/// backfilling).
pub const LIVE_WINDOW: u32 = 100;
/// The most items listed in one live message.
pub const MAX_LISTED: usize = 100;
/// Mempool samples are kept this long (for the `mempool` chart).
pub const MEMPOOL_SAMPLE_KEEP_S: i64 = 90 * 86_400;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error(transparent)]
    Rpc(#[from] RpcError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("zebrad's chain doesn't match the index: {0}")]
    WrongChain(String),
}

/// A transaction in the mempool (API.md §2 "Mempool transaction").
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MempoolTx {
    pub txid: String,
    pub time: i64,
    pub size: u64,
    pub fee_zat: i64,
    pub transparent_inputs: u32,
    pub transparent_outputs: u32,
    pub pq3_inputs: u32,
    pub pq3_outputs: u32,
    pub ironwood_actions: u64,
    pub ironwood_value_balance_zat: i64,
    pub public_output_zat: i64,
    pub fully_shielded: bool,
    pub has_pq3: bool,
}

impl MempoolTx {
    pub fn new(tx: &model::Transaction, entry: &model::MempoolEntry) -> Self {
        let t_in = tx.vin.iter().filter(|i| i.coinbase.is_none()).count() as u32;
        let iw_actions = tx.ironwood.as_ref().map_or(0, |b| b.actions.count());
        let has_pq3 = !tx.vpqin.is_empty() || !tx.vpqout.is_empty();
        Self {
            txid: tx.txid.clone(),
            time: entry.time,
            size: entry.size,
            fee_zat: model::zat_from_coins(entry.fee),
            transparent_inputs: t_in,
            transparent_outputs: tx.vout.len() as u32,
            pq3_inputs: tx.vpqin.len() as u32,
            pq3_outputs: tx.vpqout.len() as u32,
            ironwood_actions: iw_actions,
            ironwood_value_balance_zat: tx.ironwood.as_ref().map_or(0, |b| b.value_balance_zat),
            public_output_zat: tx.vout.iter().map(|o| o.value_zat).sum::<i64>()
                + tx.vpqout.iter().map(|o| o.value_zat).sum::<i64>(),
            fully_shielded: t_in == 0 && tx.vout.is_empty() && !has_pq3 && iw_actions > 0,
            has_pq3,
        }
    }
}

/// The mempool as of the last poll.
#[derive(Clone, Debug, Default)]
pub struct MempoolView {
    pub updated: Option<i64>,
    pub tx_count: u64,
    pub bytes: u64,
    pub fees_zat: i64,
    /// Details of up to [`MAX_MEMPOOL_TRACKED`] transactions, newest first.
    pub txs: Vec<MempoolTx>,
    /// Every txid in the mempool at the last poll.
    pub txids: std::collections::HashSet<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HeightHash {
    pub height: u32,
    pub hash: String,
}

/// What the indexer announces (the WebSocket feed turns these into messages, API.md §4).
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Block {
        block: BlockSummary,
        txids: Vec<String>,
        txids_truncated: bool,
    },
    Reorg {
        fork_height: u32,
        removed: Vec<HeightHash>,
        removed_truncated: bool,
    },
    Mempool {
        tx_count: u64,
        bytes: u64,
        fees_zat: i64,
        added: Vec<MempoolTx>,
        removed: Vec<String>,
        truncated: bool,
    },
    /// The `GET /api/v2/stats` object (sent by the stats ticker).
    Stats { stats: serde_json::Value },
}

/// What the indexer knows beyond the database.
#[derive(Clone, Debug, Default)]
pub struct LiveState {
    pub node_height: Option<u32>,
    pub node_reachable: bool,
    /// The tip hash and when the explorer first saw it (only for blocks seen live).
    pub tip_seen: Option<(String, i64)>,
    /// The miner subsidy of the block after `height`: `(height, zat)`.
    pub reward: Option<(u32, i64)>,
    pub mempool: MempoolView,
}

/// State shared by the indexer, the API and the live feed.
pub struct Shared {
    pub db: Db,
    pub network: Network,
    pub live: RwLock<LiveState>,
    pub events: broadcast::Sender<Arc<Event>>,
    /// The index tip height, changed after each applied block or rollback.
    pub tip: watch::Sender<Option<u32>>,
}

impl Shared {
    pub fn new(db: Db, network: Network) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        let (tip, _) = watch::channel(None);
        Arc::new(Self {
            db,
            network,
            live: RwLock::new(LiveState::default()),
            events,
            tip,
        })
    }

    pub fn live(&self) -> LiveState {
        self.live.read().expect("live state").clone()
    }

    fn announce(&self, event: Event) {
        // No receivers is fine.
        let _ = self.events.send(Arc::new(event));
    }
}

/// How far a `sync_once` call got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub index_height: Option<u32>,
    pub node_height: u32,
    pub applied: u32,
    pub rolled_back: u32,
}

impl Progress {
    pub fn synced(&self) -> bool {
        self.index_height == Some(self.node_height)
    }
}

pub struct Indexer {
    rpc: RpcClient,
    shared: Arc<Shared>,
}

impl Indexer {
    pub fn new(rpc: RpcClient, shared: Arc<Shared>) -> Self {
        Self { rpc, shared }
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        params: serde_json::Value,
    ) -> Result<T, IndexError> {
        let result = self.rpc.call(method, params, Duration::ZERO).await;
        let reachable = !matches!(result, Err(RpcError::Transport(_)));
        self.shared.live.write().expect("live state").node_reachable = reachable;
        Ok(result?)
    }

    /// Brings the index towards the node's tip: applies up to [`MAX_BLOCKS_PER_SYNC`] blocks,
    /// rolling back first if the node's best chain no longer contains the index's tip.
    pub async fn sync_once(&self) -> Result<Progress, IndexError> {
        let db = &self.shared.db;
        let best: String = self.call(Method::GetBestBlockHash, json!([])).await?;
        let mut progress = Progress {
            index_height: None,
            node_height: 0,
            applied: 0,
            rolled_back: 0,
        };
        let mut tip = db.read(db::tip).await?;
        if let Some((height, hash)) = &tip {
            if *hash == best {
                progress.index_height = Some(*height);
                progress.node_height = *height;
                self.shared.live.write().expect("live state").node_height = Some(*height);
                self.refresh_reward(*height).await;
                return Ok(progress);
            }
        }
        let node_height: u32 = self.call(Method::GetBlockCount, json!([])).await?;
        progress.node_height = node_height;
        self.shared.live.write().expect("live state").node_height = Some(node_height);

        while progress.applied < MAX_BLOCKS_PER_SYNC {
            let next = tip.as_ref().map_or(0, |(h, _)| h + 1);
            if next <= node_height {
                let block: model::Block<model::Transaction> = match self
                    .call(Method::GetBlock, json!([next.to_string(), 2]))
                    .await
                {
                    Ok(block) => block,
                    // The node's chain got shorter since getblockcount: check for a reorg.
                    Err(IndexError::Rpc(e)) if e.is_not_found() => {
                        self.rollback_if_reorged(&mut tip, &mut progress).await?;
                        break;
                    }
                    Err(e) => return Err(e),
                };
                if block.height != next {
                    return Err(IndexError::WrongChain(format!(
                        "asked for block {next}, got {}",
                        block.height
                    )));
                }
                let extends = match &tip {
                    None => true,
                    Some((_, hash)) => block.previous_block_hash.as_deref() == Some(hash.as_str()),
                };
                if extends {
                    // A block at the node's tip is seen live: record when (EXP2-7). Blocks
                    // indexed while catching up have no first-seen time.
                    let first_seen = (next >= node_height).then(now);
                    let applied = db
                        .write(move |tx| db::apply_block(tx, &block, first_seen))
                        .await?;
                    let height = applied.summary.height;
                    tip = Some((height, applied.summary.hash.clone()));
                    progress.applied += 1;
                    let _ = self.shared.tip.send(Some(height));
                    if let Some(seen) = first_seen {
                        self.shared.live.write().expect("live state").tip_seen =
                            Some((applied.summary.hash.clone(), seen));
                    }
                    if height + LIVE_WINDOW >= node_height {
                        let truncated = applied.txids.len() > MAX_LISTED;
                        let mut txids = applied.txids;
                        txids.truncate(MAX_LISTED);
                        self.shared.announce(Event::Block {
                            block: applied.summary,
                            txids,
                            txids_truncated: truncated,
                        });
                    }
                    continue;
                }
            }
            // The next block doesn't extend the index (or the node is behind it): a reorg.
            if !self.rollback_if_reorged(&mut tip, &mut progress).await? {
                break;
            }
        }
        progress.index_height = tip.as_ref().map(|(h, _)| *h);
        if let Some(height) = progress.index_height {
            self.refresh_reward(height).await;
        }
        Ok(progress)
    }

    /// Finds the last block the index shares with the node's best chain and rolls back to it.
    /// Returns whether anything was rolled back.
    async fn rollback_if_reorged(
        &self,
        tip: &mut Option<(u32, String)>,
        progress: &mut Progress,
    ) -> Result<bool, IndexError> {
        let Some((index_height, _)) = tip.clone() else {
            return Ok(false);
        };
        let node_height: u32 = self.call(Method::GetBlockCount, json!([])).await?;
        let mut height = index_height.min(node_height);
        let fork = loop {
            let node_hash: String = self.call(Method::GetBlockHash, json!([height])).await?;
            let ours = self
                .shared
                .db
                .read(move |tx| db::hash_at(tx, height))
                .await?;
            if ours.as_deref() == Some(node_hash.as_str()) {
                break height;
            }
            if height == 0 {
                return Err(IndexError::WrongChain(
                    "the node's genesis block differs from the index's".into(),
                ));
            }
            height -= 1;
        };
        if fork == index_height {
            return Ok(false);
        }
        let removed = self
            .shared
            .db
            .write(move |tx| db::rollback_to(tx, fork))
            .await?;
        tracing::info!(
            fork,
            removed = removed.len(),
            "reorg: rolled the index back"
        );
        progress.rolled_back += removed.len() as u32;
        let fork_hash = self.shared.db.read(move |tx| db::hash_at(tx, fork)).await?;
        *tip = fork_hash.map(|hash| (fork, hash));
        let _ = self.shared.tip.send(Some(fork));
        let truncated = removed.len() > MAX_LISTED;
        self.shared.announce(Event::Reorg {
            fork_height: fork,
            removed: removed
                .into_iter()
                .take(MAX_LISTED)
                .map(|(height, hash)| HeightHash { height, hash })
                .collect(),
            removed_truncated: truncated,
        });
        Ok(true)
    }

    /// Fetches the next block's miner subsidy once per tip.
    async fn refresh_reward(&self, height: u32) {
        if self.shared.live().reward.is_some_and(|(h, _)| h == height) {
            return;
        }
        match self
            .call::<model::BlockSubsidy>(Method::GetBlockSubsidy, json!([height + 1]))
            .await
        {
            Ok(subsidy) => {
                self.shared.live.write().expect("live state").reward =
                    Some((height, model::zat_from_coins(subsidy.miner)));
            }
            Err(e) => tracing::warn!(error = %e, "getblocksubsidy failed"),
        }
    }

    /// Polls the mempool: totals from `getrawmempool true`, details of new transactions from
    /// `getrawtransaction` (bounded), and announces what changed.
    pub async fn poll_mempool(&self) -> Result<(), IndexError> {
        let entries: HashMap<String, model::MempoolEntry> =
            self.call(Method::GetRawMempool, json!([true])).await?;
        let previous = self.shared.live().mempool;
        let known: HashMap<&str, &MempoolTx> =
            previous.txs.iter().map(|t| (t.txid.as_str(), t)).collect();

        // Newest first; fetch details of the newest ones we don't have yet.
        let mut order: Vec<(&String, &model::MempoolEntry)> = entries.iter().collect();
        order.sort_by(|a, b| b.1.time.cmp(&a.1.time).then(a.0.cmp(b.0)));
        let mut txs = Vec::new();
        let mut added = Vec::new();
        let mut fetched = 0;
        for (txid, entry) in order.into_iter().take(MAX_MEMPOOL_TRACKED) {
            if let Some(tx) = known.get(txid.as_str()) {
                txs.push((*tx).clone());
                continue;
            }
            if fetched >= MAX_MEMPOOL_FETCH_PER_POLL || !crate::query::is_hash(txid) {
                continue;
            }
            fetched += 1;
            match self
                .call::<model::Transaction>(Method::GetRawTransaction, json!([txid, 1]))
                .await
            {
                Ok(tx) => {
                    let tx = MempoolTx::new(&tx, entry);
                    added.push(tx.clone());
                    txs.push(tx);
                }
                // Mined or evicted since the list was taken.
                Err(IndexError::Rpc(e)) if e.is_not_found() => {}
                Err(e) => return Err(e),
            }
        }
        let removed: Vec<String> = previous
            .txids
            .iter()
            .filter(|txid| !entries.contains_key(*txid))
            .cloned()
            .collect();
        let view = MempoolView {
            updated: Some(now()),
            tx_count: entries.len() as u64,
            bytes: entries.values().map(|e| e.size).sum(),
            fees_zat: entries.values().map(|e| model::zat_from_coins(e.fee)).sum(),
            txs,
            txids: entries.keys().cloned().collect(),
        };
        let changed = !added.is_empty() || !removed.is_empty();
        let event = changed.then(|| {
            let truncated = added.len() > 50 || removed.len() > 500;
            Event::Mempool {
                tx_count: view.tx_count,
                bytes: view.bytes,
                fees_zat: view.fees_zat,
                added: added.into_iter().take(50).collect(),
                removed: removed.into_iter().take(500).collect(),
                truncated,
            }
        });
        let sample = (view.tx_count, view.bytes, view.fees_zat);
        self.shared.live.write().expect("live state").mempool = view;
        if let Some(event) = event {
            self.shared.announce(event);
        }
        // One sample a minute.
        let minute = now() / 60 * 60;
        let last_minute = previous.updated.map(|t| t / 60 * 60);
        if last_minute != Some(minute) {
            self.shared
                .db
                .write(move |tx| {
                    db::add_mempool_sample(
                        tx,
                        minute,
                        sample.0,
                        sample.1,
                        sample.2,
                        MEMPOOL_SAMPLE_KEEP_S,
                    )
                })
                .await?;
        }
        Ok(())
    }

    /// Follows the node until `shutdown` changes: the chain every `poll` (sooner while catching
    /// up), the mempool every `mempool_poll`. Errors are logged and retried with a backoff.
    pub async fn run(
        self,
        poll: Duration,
        mempool_poll: Duration,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let mut backoff = poll;
        let mut next_mempool = tokio::time::Instant::now();
        loop {
            let round = tokio::select! {
                round = self.sync_once() => round,
                _ = shutdown.changed() => return,
            };
            let wait = match round {
                Ok(progress) => {
                    backoff = poll;
                    if progress.applied > 0 && !progress.synced() {
                        if progress.applied >= MAX_BLOCKS_PER_SYNC {
                            tracing::info!(
                                height = ?progress.index_height,
                                node = progress.node_height,
                                "backfilling"
                            );
                        }
                        Duration::ZERO
                    } else {
                        poll
                    }
                }
                Err(IndexError::WrongChain(e)) => {
                    tracing::error!(error = %e, "the index can't follow this node; fix the configuration");
                    Duration::from_secs(60)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "indexer round failed");
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    backoff
                }
            };
            if tokio::time::Instant::now() >= next_mempool {
                if let Err(e) = self.poll_mempool().await {
                    tracing::warn!(error = %e, "mempool poll failed");
                }
                next_mempool = tokio::time::Instant::now() + mempool_poll;
            }
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = shutdown.changed() => return,
            }
        }
    }
}
