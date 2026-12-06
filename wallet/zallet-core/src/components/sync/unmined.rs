//! Keeping the wallet's own unmined transactions alive, and noticing when one never can be
//! mined (TCASH WR1).
//!
//! A transaction the wallet sent can drop out of the node's mempool before it is mined: the
//! node restarted, re-verified its mempool after a chain reorganization at a bad moment, or
//! never passed it on. Upstream Zallet broadcasts once, so such a transaction stayed lost
//! until it expired. On each new chain tip the sync engine hands the wallet's own unmined,
//! unexpired transactions to the node again.
//!
//! A transaction whose input came from a transaction that can never be mined (a coinbase from
//! an orphaned block, or a transaction that left the best chain and expired) can never be mined
//! either. Upstream Zallet kept such a transaction pending, holding its other inputs and its
//! change, until its own expiry height. The sync engine now marks it failed as soon as that is
//! provable. A transaction whose source merely left the best chain stays pending: the source
//! can be mined again. A source counts as never mined only once the chain is
//! [`DEAD_SOURCE_MARGIN`] blocks past the last height at which it could be in the best chain, so
//! that only a deeper reorganization could bring it back.
//!
//! Limitation (documented, not fixed): the rebroadcast and the dead-transaction check read the
//! node's mempool directly at each new tip, while the wallet's own picture of the mempool comes
//! from the stream it follows between blocks. The two can briefly disagree (a transaction the
//! node has just accepted or evicted), so for a moment the wallet may show a transaction as
//! pending or not pending differently from what the check saw. The next tip reconciles them.
//!
//! These are wallet bug fixes and apply on every network.

use std::collections::{BTreeSet, HashMap, HashSet};

use jsonrpsee::tracing::{debug, info, warn};
use zcash_client_backend::data_api::{TransactionStatus, WalletRead as _};
use zcash_client_sqlite::error::SqliteClientError;
use zcash_primitives::transaction::Transaction;
use zcash_protocol::{
    TxId,
    consensus::{BlockHeight, BranchId},
};

use crate::components::{
    chain::{Chain, ChainBlock, ChainError, ChainView as _},
    database::DbConnection,
};
use crate::network::Network;

/// What the sync engine does for the wallet's unmined transactions on reaching the chain tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Upkeep {
    /// Hand them to the node again ([`rebroadcast_unmined`]).
    pub(super) rebroadcast: bool,
    /// Mark failed those that can never be mined ([`fail_dead_transactions`]).
    pub(super) dead_check: bool,
}

impl Upkeep {
    /// Both run once per new tip, and neither when the wallet is configured not to broadcast
    /// (`external.broadcast = false`). Such a wallet's transactions reach the network some other
    /// way, so the node's mempool says nothing about whether one is still pending.
    pub(super) fn on_tip(tip_changed: bool, broadcast: bool) -> Self {
        let run = tip_changed && broadcast;
        Upkeep {
            rebroadcast: run,
            dead_check: run,
        }
    }
}

/// The most transactions the wallet hands to the node again per new chain tip. Bounds the
/// work (one `sendrawtransaction` each) done between blocks. The cap applies to the
/// transactions missing from the node's mempool only; when more are missing, a different
/// window of them goes at each tip ([`rotating_window`]). Far above what a wallet normally has
/// in flight.
pub(super) const MAX_REBROADCAST_PER_TIP: usize = 20;

/// Up to `cap` of `items`: all of them if there are at most `cap`, otherwise `cap` consecutive
/// ones (wrapping around) starting `round * cap` places in.
///
/// TCASH audit S2: with `round` the chain tip height, consecutive tips take consecutive windows,
/// so every item is taken within a few tips while the list stays the same, instead of the first
/// `cap` at every tip. Successive starts are the multiples of `gcd(cap, len)`, which a window of
/// `cap` items always bridges, so no item is skipped for good whatever the length.
pub(super) fn rotating_window<T>(mut items: Vec<T>, cap: usize, round: u32) -> Vec<T> {
    let len = items.len();
    if len <= cap {
        return items;
    }
    // `len` and `cap` fit in a u64, and `len > 0` here.
    let start = (u64::from(round) * cap as u64 % len as u64) as usize;
    items.rotate_left(start);
    items.truncate(cap);
    items
}

/// What one rebroadcast round did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RebroadcastSummary {
    /// Transactions handed to the node, which accepted them.
    pub(super) sent: Vec<TxId>,
    /// Transactions already in the node's mempool, which were not sent.
    pub(super) in_mempool: Vec<TxId>,
    /// Transactions the node refused, or that could not be sent.
    pub(super) failed: Vec<TxId>,
}

/// Hands each of `transactions` (txid and stored bytes) that is not already in the node's
/// mempool to the node again, at most [`MAX_REBROADCAST_PER_TIP`] of them: those in the mempool
/// are set aside first, and of the rest a window that moves on at each `mempool_height` is sent
/// ([`rotating_window`]; TCASH audit S2: transactions the node keeps refusing cannot starve the
/// others). Never fails: problems are logged, and the next tip retries.
///
/// If the node's mempool cannot be read, every transaction is a candidate: a node answers a
/// transaction it already has with an error, which is logged and harmless.
pub(super) async fn rebroadcast<C: Chain>(
    chain: &C,
    params: &Network,
    mempool_height: BlockHeight,
    transactions: Vec<(TxId, Vec<u8>)>,
) -> RebroadcastSummary {
    let mut summary = RebroadcastSummary::default();
    if transactions.is_empty() {
        return summary;
    }
    let mempool = match chain.mempool_txids().await {
        Ok(mempool) => mempool,
        Err(e) => {
            warn!("Could not read the node's mempool before rebroadcasting: {e}");
            HashSet::new()
        }
    };
    let branch_id = BranchId::for_height(params, mempool_height);
    let (in_mempool, missing): (Vec<_>, Vec<_>) = transactions
        .into_iter()
        .partition(|(txid, _)| mempool.contains(txid));
    for (txid, _) in in_mempool {
        debug!("Unmined transaction {txid} is in the node's mempool");
        summary.in_mempool.push(txid);
    }
    let missing_count = missing.len();
    let missing = rotating_window(missing, MAX_REBROADCAST_PER_TIP, u32::from(mempool_height));
    if missing.len() < missing_count {
        info!(
            "{missing_count} unmined transactions are missing from the node's mempool; handing \
             {} of them to the node at this block, the others at the next",
            missing.len()
        );
    }
    for (txid, raw) in missing {
        let tx = match Transaction::read(&raw[..], branch_id) {
            Ok(tx) => tx,
            Err(e) => {
                warn!("Could not parse the wallet's stored transaction {txid}: {e}");
                summary.failed.push(txid);
                continue;
            }
        };
        match chain.broadcast_transaction(&tx).await {
            Ok(()) => {
                info!("Rebroadcast unmined transaction {txid}");
                summary.sent.push(txid);
            }
            Err(e) => {
                warn!("The node refused unmined transaction {txid} on rebroadcast: {e}");
                summary.failed.push(txid);
            }
        }
    }
    summary
}

/// Rebroadcasts up to [`MAX_REBROADCAST_PER_TIP`] of the wallet's own unmined, unexpired
/// transactions that are missing from the node's mempool (see [`rebroadcast`]). All of them are
/// read, so that those already in the mempool do not count against the cap (TCASH audit S2).
/// Database errors are logged, never returned: this must not stop the sync engine.
pub(super) async fn rebroadcast_unmined<C: Chain>(
    chain: &C,
    params: &Network,
    db_data: &DbConnection,
) -> RebroadcastSummary {
    let read = db_data.with(|db| {
        let tip = db.chain_height()?;
        let txs = db.unmined_own_transactions(usize::MAX)?;
        Ok::<_, SqliteClientError>((tip, txs))
    });
    match read {
        Ok((Some(tip), txs)) => {
            let txs = txs
                .into_iter()
                .map(|t| (t.txid(), t.raw().to_vec()))
                .collect();
            rebroadcast(chain, params, tip + 1, txs).await
        }
        Ok((None, _)) => RebroadcastSummary::default(),
        Err(e) => {
            warn!("Could not read the wallet's unmined transactions: {e}");
            RebroadcastSummary::default()
        }
    }
}

/// The most of the wallet's unmined transactions checked for unmineable inputs per new chain
/// tip. Each check costs a few node queries. Those in the node's mempool (alive) are set aside
/// first; when more remain, a different window of them is checked at each tip
/// ([`rotating_window`]; TCASH audit S2).
pub(super) const MAX_DEAD_CHECKS_PER_TIP: usize = 20;

/// How many blocks the chain must be past the last height at which an input's source could
/// be in the best chain before the source counts as never mined: a reorganization safety
/// margin.
///
/// A source that expires at height E can still be mined at E, and a coinbase from an orphaned
/// block at height H is back if that block's branch becomes the best chain again. Either can
/// return with a reorganization that replaces the blocks from that height on, after which a
/// spend the wallet marked failed is valid again: if the user paid again with the released
/// inputs, both payments could confirm. Requiring the tip to be this many blocks above E (or H)
/// means only a reorganization deeper than this margin could bring the source back.
pub(super) const DEAD_SOURCE_MARGIN: u32 = 10;

/// Why an input's source transaction can never be mined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NeverMined {
    /// It is a coinbase transaction that is not in the best chain: a coinbase is only valid in
    /// its own block, so a coinbase from an orphaned block can never be mined in a new one.
    OrphanedCoinbase,
    /// It is not in the best chain and its own expiry height is this height, far enough below
    /// the chain tip that no next block can include it.
    Expired(BlockHeight),
}

/// A transaction that can never be mined, and the reason: `source`, whose output it spends,
/// is neither in the best chain nor in the node's mempool, and can never be mined (`reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DeadTransaction {
    pub(super) txid: TxId,
    pub(super) source: TxId,
    pub(super) reason: NeverMined,
}

/// An unmined transaction whose output one of the wallet's unmined transactions spends, and
/// what the wallet knows about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) txid: TxId,
    /// Known to be a coinbase transaction.
    pub(super) is_coinbase: bool,
    /// Its own expiry height, if known and nonzero.
    pub(super) expiry_height: Option<BlockHeight>,
}

impl Source {
    /// Why this source, if it is not in the best chain, can never be mined in a block above
    /// `tip`; `None` if it still can be, or might return with a reorganization of at most
    /// [`DEAD_SOURCE_MARGIN`] blocks.
    ///
    /// An ordinary source counts once the tip is that margin above its expiry height. A coinbase
    /// counts once the tip is that margin above the block it was in, which is its expiry height:
    /// a coinbase's expiry height is its block's height (from NU5 on; before, it is zero, which
    /// proves nothing, or not below its height). Without a known expiry height nothing is proven.
    fn never_mined(&self, tip: BlockHeight) -> Option<NeverMined> {
        let height = self.expiry_height?;
        let safe = u32::from(tip)
            .checked_sub(DEAD_SOURCE_MARGIN)
            .is_some_and(|below| u32::from(height) <= below);
        match (safe, self.is_coinbase) {
            (false, _) => None,
            (true, true) => Some(NeverMined::OrphanedCoinbase),
            (true, false) => Some(NeverMined::Expired(height)),
        }
    }
}

/// Decides which of `candidates` (an unmined transaction and the unmined transactions whose
/// outputs it spends) can never be mined, from the node's view: `status` of each transaction
/// in the best chain, the node's `mempool`, and the chain `tip` height.
///
/// A transaction is dead only when provably so: it is itself neither mined nor in the mempool,
/// and one of its sources has a known status that is not mined, is not in the mempool, and can
/// never be mined: it is a coinbase (from an orphaned block), or it expired, in either case at
/// least [`DEAD_SOURCE_MARGIN`] blocks below `tip`. An unknown status (a failed query) never
/// proves anything.
///
/// Any other source that left the best chain, an ordinary transaction that has not expired,
/// can be mined again: its sender, or any node that holds it, may broadcast it again (a node
/// does not return an orphaned block's transactions to its mempool, and re-verifies its
/// mempool after a reorganization). A transaction spending it therefore stays pending until
/// its own expiry height, as upstream: releasing its inputs early would let the user pay again
/// while both payments can still be mined.
pub(super) fn dead_transactions(
    candidates: &[(TxId, Vec<Source>)],
    tip: BlockHeight,
    status: &HashMap<TxId, TransactionStatus>,
    mempool: &HashSet<TxId>,
) -> Vec<DeadTransaction> {
    let gone = |txid: &TxId| {
        !mempool.contains(txid)
            && matches!(
                status.get(txid),
                Some(TransactionStatus::TxidNotRecognized | TransactionStatus::NotInMainChain)
            )
    };
    candidates
        .iter()
        .filter(|(txid, _)| gone(txid))
        .filter_map(|(txid, sources)| {
            sources.iter().filter(|s| gone(&s.txid)).find_map(|s| {
                s.never_mined(tip).map(|reason| DeadTransaction {
                    txid: *txid,
                    source: s.txid,
                    reason,
                })
            })
        })
        .collect()
}

/// Decides which of `candidates` can never be mined (see [`dead_transactions`]), asking the
/// node about them while its best chain is at `synced_tip`, the block the wallet has just
/// synced to.
///
/// The node's mempool is read first, then the status of each transaction in the best chain
/// through a fresh view of the chain, then the chain tip once more. A block that arrives during
/// the check could mine a transaction after the mempool read but before it shows in a status
/// read from an older view, making it look gone from both; so if the tip is not `synced_tip`
/// at the start and at the end, nothing is decided (the next tip retries). Statuses are read
/// after the mempool, so a transaction moving from the mempool into a block is seen in one of
/// them.
pub(super) async fn find_dead_transactions<C: Chain>(
    chain: &C,
    synced_tip: ChainBlock,
    candidates: &[(TxId, Vec<Source>)],
) -> Vec<DeadTransaction> {
    if candidates.is_empty() {
        return vec![];
    }
    let mempool = match chain.mempool_txids().await {
        Ok(mempool) => mempool,
        Err(e) => {
            debug!("Could not read the node's mempool; not checking for dead transactions: {e}");
            return vec![];
        }
    };
    // A transaction in the mempool is alive: only the others are checked, at most
    // `MAX_DEAD_CHECKS_PER_TIP`, a window that moves on at each tip (TCASH audit S2).
    let candidates = rotating_window(
        candidates
            .iter()
            .filter(|(txid, _)| !mempool.contains(txid))
            .cloned()
            .collect(),
        MAX_DEAD_CHECKS_PER_TIP,
        u32::from(synced_tip.height()),
    );
    if candidates.is_empty() {
        return vec![];
    }
    let tip_is_synced = |view_tip: Result<ChainBlock, ChainError>| match view_tip {
        Ok(tip) if tip == synced_tip => true,
        Ok(tip) => {
            debug!(
                "The chain tip moved to {} {} during the dead-transaction check; retrying at the \
                 next tip",
                tip.height(),
                tip.hash()
            );
            false
        }
        Err(e) => {
            debug!("Could not read the chain tip; not checking for dead transactions: {e}");
            false
        }
    };
    let view = match chain.snapshot().await {
        Ok(view) => view,
        Err(e) => {
            debug!("Could not view the chain; not checking for dead transactions: {e}");
            return vec![];
        }
    };
    if !tip_is_synced(view.tip().await) {
        return vec![];
    }

    let mut status = HashMap::new();
    let txids = candidates
        .iter()
        .flat_map(|(txid, sources)| std::iter::once(*txid).chain(sources.iter().map(|s| s.txid)))
        .collect::<BTreeSet<_>>();
    for txid in txids {
        match view.get_transaction_status(txid).await {
            Ok(s) => {
                status.insert(txid, s);
            }
            Err(e) => debug!("Could not get the status of {txid}: {e}"),
        }
    }

    let after = match chain.snapshot().await {
        Ok(view) => view.tip().await,
        Err(e) => Err(e),
    };
    if !tip_is_synced(after) {
        return vec![];
    }
    dead_transactions(&candidates, synced_tip.height(), &status, &mempool)
}

/// Marks as failed each of the wallet's own unmined transactions that can never be mined
/// because an input's source can never be mined (see [`find_dead_transactions`]), releasing
/// its other inputs and its change at once instead of at its expiry height.
///
/// `synced_tip` must be the block the wallet has just synced to. Errors are logged, never
/// returned: this must not stop the sync engine, and the next tip retries.
pub(super) async fn fail_dead_transactions<C: Chain>(
    chain: &C,
    synced_tip: ChainBlock,
    db_data: &DbConnection,
) -> Vec<DeadTransaction> {
    let candidates = match db_data.with(|db| db.unmined_input_sources()) {
        Ok(c) => c,
        Err(e) => {
            warn!("Could not read the inputs of the wallet's unmined transactions: {e}");
            return vec![];
        }
    };
    let candidates = candidates
        .into_iter()
        .map(|c| {
            let sources: Vec<Source> = c
                .sources()
                .iter()
                .map(|s| Source {
                    txid: s.txid(),
                    is_coinbase: s.is_coinbase(),
                    expiry_height: s.expiry_height(),
                })
                .collect();
            (c.txid(), sources)
        })
        .collect::<Vec<_>>();

    let dead = find_dead_transactions(chain, synced_tip, &candidates).await;
    for d in &dead {
        match db_data.with_mut(|mut db| db.mark_transaction_failed(d.txid)) {
            Ok(true) => warn!(
                "Transaction {} can never be mined: it spends an output of {}, {}. Marked \
                 failed; its other inputs and its change are released",
                d.txid,
                d.source,
                match d.reason {
                    NeverMined::OrphanedCoinbase =>
                        "a coinbase transaction that is no longer in the best chain".to_string(),
                    NeverMined::Expired(expiry) =>
                        format!("which is not in the best chain and expired at height {expiry}"),
                }
            ),
            Ok(false) => {}
            Err(e) => warn!("Could not mark transaction {} failed: {e}", d.txid),
        }
    }
    dead
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, Mutex};

    use zcash_primitives::block::BlockHash;

    use zcash_client_backend::data_api::TransactionStatus::{
        Mined, NotInMainChain, TxidNotRecognized,
    };
    use zcash_primitives::transaction::{Authorized, TransactionData};
    use zcash_protocol::{
        TxId,
        consensus::{BlockHeight, BranchId, TcashNetwork},
    };

    use super::{
        DEAD_SOURCE_MARGIN, DeadTransaction, MAX_DEAD_CHECKS_PER_TIP, MAX_REBROADCAST_PER_TIP,
        NeverMined, RebroadcastSummary, Source, Upkeep, dead_transactions, find_dead_transactions,
        rebroadcast, rotating_window,
    };
    use crate::components::chain::ChainBlock;
    use crate::components::chain::{MockChain, MockNode};
    use crate::network::Network;

    /// The TCASH Regtest network.
    fn params() -> Network {
        Network::Tcash(TcashNetwork::Regtest)
    }

    /// A height after every TCASH upgrade.
    const HEIGHT: u32 = 10;

    /// A distinct (empty, unsigned) transaction for each `n`, with its bytes.
    fn tx(n: u32) -> (TxId, Vec<u8>) {
        let params = params();
        let branch = BranchId::for_height(&params, BlockHeight::from_u32(HEIGHT));
        let tx = TransactionData::<Authorized>::from_parts_tcash_v6(
            branch,
            n,
            BlockHeight::from_u32(HEIGHT + n),
            None,
            None,
            None,
            None,
            None,
        )
        .freeze()
        .unwrap();
        let mut raw = vec![];
        tx.write(&mut raw).unwrap();
        (tx.txid(), raw)
    }

    #[tokio::test]
    async fn rebroadcast_sends_what_the_mempool_lacks() {
        let params = params();
        let (in_pool, in_pool_raw) = tx(1);
        let (lost, lost_raw) = tx(2);
        let (refused, refused_raw) = tx(3);
        let node = Arc::new(MockNode {
            mempool: [in_pool].into(),
            rejected: [refused].into(),
            ..MockNode::default()
        });
        let chain = MockChain::reporting_on(params, vec![], HEIGHT).with_node(node.clone());

        let summary = rebroadcast(
            &chain,
            &params,
            BlockHeight::from_u32(HEIGHT + 1),
            vec![
                (in_pool, in_pool_raw),
                (lost, lost_raw),
                (refused, refused_raw),
                (lost, b"not a transaction".to_vec()),
            ],
        )
        .await;
        assert_eq!(
            summary,
            RebroadcastSummary {
                sent: vec![lost],
                in_mempool: vec![in_pool],
                failed: vec![refused, lost],
            }
        );
        // Only transactions missing from the mempool reached the node.
        assert_eq!(*node.broadcasts.lock().unwrap(), vec![lost, refused]);

        // Nothing to do: the mempool is not even read.
        let quiet = MockChain::reporting_on(params, vec![], HEIGHT);
        assert_eq!(
            rebroadcast(&quiet, &params, BlockHeight::from_u32(HEIGHT + 1), vec![]).await,
            RebroadcastSummary::default()
        );
    }

    #[tokio::test]
    async fn rebroadcast_without_a_readable_mempool_sends_everything() {
        let params = params();
        let (a, a_raw) = tx(1);
        // A node whose mempool cannot be read refuses broadcasts too (the plain mock).
        let chain = MockChain::reporting_on(params, vec![], HEIGHT);
        let summary = rebroadcast(
            &chain,
            &params,
            BlockHeight::from_u32(HEIGHT + 1),
            vec![(a, a_raw)],
        )
        .await;
        assert_eq!(summary.failed, vec![a]);
        assert!(summary.sent.is_empty() && summary.in_mempool.is_empty());
    }

    /// TCASH audit S2: a list longer than the cap is taken a window at a time, moving on each
    /// round, so that every item is taken within a few rounds whatever the length.
    #[test]
    fn rotating_windows_take_every_item_in_turn() {
        // At most the cap: all of them, in order, at every round.
        for round in [0, 1, 7, u32::MAX] {
            assert_eq!(rotating_window(vec![1, 2, 3], 3, round), vec![1, 2, 3]);
            assert!(rotating_window(Vec::<u8>::new(), 3, round).is_empty());
        }
        // 25 items, 20 at a time: two consecutive rounds take them all.
        let items = (0..25).collect::<Vec<u32>>();
        assert_eq!(
            rotating_window(items.clone(), 20, 0),
            (0..20).collect::<Vec<_>>()
        );
        assert_eq!(
            rotating_window(items.clone(), 20, 1),
            (20..25).chain(0..15).collect::<Vec<_>>()
        );
        // Any length and cap, from any round: every item within `len` consecutive rounds (in
        // fact within `len / gcd(cap, len)`), each round taking `cap` distinct items.
        for cap in 1..8usize {
            for len in cap + 1..30usize {
                for first in [0, 13, u32::MAX - 40] {
                    let mut seen = vec![false; len];
                    for round in first..first + len as u32 {
                        let window = rotating_window((0..len).collect(), cap, round);
                        assert_eq!(window.len(), cap);
                        let distinct = window.iter().collect::<HashSet<_>>();
                        assert_eq!(distinct.len(), cap);
                        for i in window {
                            seen[i] = true;
                        }
                    }
                    assert!(
                        seen.iter().all(|s| *s),
                        "cap {cap}, len {len}, from {first}"
                    );
                }
            }
        }
    }

    /// TCASH audit S2: transactions already in the node's mempool do not count against the
    /// rebroadcast cap, and when more than the cap are missing from it, the next tip sends the
    /// ones this tip did not, so the oldest cannot starve the newer ones.
    #[tokio::test]
    async fn rebroadcast_caps_only_what_the_mempool_lacks_and_rotates() {
        let params = params();
        // The 30 oldest are in the node's mempool; 5 newer ones are not.
        let txs = (1..=35).map(tx).collect::<Vec<_>>();
        let pooled = txs[..30].iter().map(|(t, _)| *t).collect::<HashSet<_>>();
        let lost = txs[30..].iter().map(|(t, _)| *t).collect::<Vec<_>>();
        let node = Arc::new(MockNode {
            mempool: pooled.clone(),
            ..MockNode::default()
        });
        let chain = MockChain::reporting_on(params, vec![], HEIGHT).with_node(node.clone());
        let summary = rebroadcast(
            &chain,
            &params,
            BlockHeight::from_u32(HEIGHT + 1),
            txs.clone(),
        )
        .await;
        assert_eq!(summary.sent, lost);
        assert_eq!(summary.in_mempool.len(), 30);
        assert_eq!(*node.broadcasts.lock().unwrap(), lost);

        // 25 missing from the mempool, which refuses them all (e.g. a conflict that is not
        // provably dead): 20 at one tip, and the next tip reaches the other 5.
        let missing = txs[..25].to_vec();
        let ids = missing.iter().map(|(t, _)| *t).collect::<Vec<_>>();
        let node = Arc::new(MockNode {
            mempool: HashSet::new(),
            rejected: ids.iter().copied().collect(),
            ..MockNode::default()
        });
        let chain = MockChain::reporting_on(params, vec![], HEIGHT).with_node(node.clone());
        let mut reached = HashSet::new();
        for mempool_height in [HEIGHT + 1, HEIGHT + 2] {
            let summary = rebroadcast(
                &chain,
                &params,
                BlockHeight::from_u32(mempool_height),
                missing.clone(),
            )
            .await;
            assert_eq!(summary.failed.len(), MAX_REBROADCAST_PER_TIP);
            reached.extend(summary.failed);
        }
        assert_eq!(reached, ids.into_iter().collect::<HashSet<_>>());
        assert_eq!(
            node.broadcasts.lock().unwrap().len(),
            2 * MAX_REBROADCAST_PER_TIP
        );
    }

    fn id(n: u8) -> TxId {
        TxId::from_bytes([n; 32])
    }

    /// TCASH audit S2: the dead-transaction check sets aside the transactions in the node's
    /// mempool before applying its cap, and checks a different window at each tip.
    #[tokio::test]
    async fn the_dead_check_skips_the_mempool_and_rotates() {
        let params = params();
        // 30 older transactions in the mempool, then 25 that are dead (orphaned coinbase).
        let alive = (1..=30)
            .map(|n| (id(n), vec![coinbase(100 + n)]))
            .collect::<Vec<_>>();
        let dead = (31..=55)
            .map(|n| (id(n), vec![coinbase(100 + n)]))
            .collect::<Vec<_>>();
        let candidates = alive.iter().chain(&dead).cloned().collect::<Vec<_>>();
        let mempool = alive.iter().map(|(t, _)| *t).collect::<HashSet<_>>();
        let chain_at = |tip: u32| {
            let node = Arc::new(MockNode {
                mempool: mempool.clone(),
                ..MockNode::default()
            });
            MockChain::reporting_on(params, vec![], tip).with_node(node)
        };

        let mut found = HashSet::new();
        for tip in [TIP, TIP + 1] {
            let synced = ChainBlock::new(BlockHeight::from_u32(tip), BlockHash([0; 32]));
            let round = find_dead_transactions(&chain_at(tip), synced, &candidates).await;
            assert_eq!(round.len(), MAX_DEAD_CHECKS_PER_TIP, "at {tip}");
            for d in round {
                assert!(!mempool.contains(&d.txid));
                found.insert(d.txid);
            }
        }
        assert_eq!(found, dead.iter().map(|(t, _)| *t).collect::<HashSet<_>>());
    }

    /// A source that left the best chain: an ordinary transaction expiring at `expiry`.
    fn ordinary(n: u8, expiry: u32) -> Source {
        Source {
            txid: id(n),
            is_coinbase: false,
            expiry_height: Some(BlockHeight::from_u32(expiry)),
        }
    }

    /// A coinbase source from an orphaned block at `height` (its expiry height).
    fn coinbase_at(n: u8, height: u32) -> Source {
        Source {
            txid: id(n),
            is_coinbase: true,
            expiry_height: Some(BlockHeight::from_u32(height)),
        }
    }

    /// A coinbase source from a block the reorganization safety margin below the tip.
    fn coinbase(n: u8) -> Source {
        coinbase_at(n, TIP - DEAD_SOURCE_MARGIN)
    }

    /// The chain tip in the dead-transaction tests.
    const TIP: u32 = HEIGHT + 2 * DEAD_SOURCE_MARGIN;

    #[test]
    fn only_provably_dead_transactions_are_dead() {
        let tip = BlockHeight::from_u32(TIP);
        let mined = Mined(BlockHeight::from_u32(HEIGHT));
        let candidates = vec![
            // 1: the source is an orphaned coinbase, unknown to the node: dead.
            (id(1), vec![coinbase(101)]),
            // 2: the source is an orphaned coinbase on a side chain: dead.
            (id(2), vec![coinbase(102)]),
            // 3: the source left the chain and expired the safety margin below the tip: dead.
            (id(3), vec![ordinary(103, TIP - DEAD_SOURCE_MARGIN)]),
            // 4: the source left the chain and expired, but within the safety margin (a short
            // reorganization could bring back a block that mined it): alive.
            (id(4), vec![ordinary(104, TIP - DEAD_SOURCE_MARGIN + 1)]),
            // 5: the source left the chain, with no expiry: alive.
            (
                id(5),
                vec![Source {
                    txid: id(105),
                    is_coinbase: false,
                    expiry_height: None,
                }],
            ),
            // 6: a coinbase source that is mined (the wallet has not seen it yet): alive.
            (id(6), vec![coinbase(106)]),
            // 7: the spender itself is in the mempool: alive.
            (id(7), vec![coinbase(107)]),
            // 8: the spender is mined: alive.
            (id(8), vec![coinbase(108)]),
            // 9: the source's status is unknown (a failed query): not proven.
            (id(9), vec![coinbase(109)]),
            // 10: the spender's status is unknown: not proven.
            (id(10), vec![coinbase(110)]),
            // 11: one source can be mined again, another is an orphaned coinbase: dead,
            // naming the coinbase.
            (id(11), vec![ordinary(111, TIP + 5), coinbase(112)]),
            // 12: an expired source that is mined: alive.
            (id(12), vec![ordinary(113, TIP - 2 * DEAD_SOURCE_MARGIN)]),
            // 13: an orphaned coinbase within the safety margin (its block may come back):
            // alive.
            (id(13), vec![coinbase_at(114, TIP - DEAD_SOURCE_MARGIN + 1)]),
            // 14: an orphaned coinbase of unknown height: not proven.
            (
                id(14),
                vec![Source {
                    txid: id(115),
                    is_coinbase: true,
                    expiry_height: None,
                }],
            ),
        ];
        let status = HashMap::from([
            (id(1), TxidNotRecognized),
            (id(101), TxidNotRecognized),
            (id(2), TxidNotRecognized),
            (id(102), NotInMainChain),
            (id(3), TxidNotRecognized),
            (id(103), TxidNotRecognized),
            (id(4), TxidNotRecognized),
            (id(104), TxidNotRecognized),
            (id(5), TxidNotRecognized),
            (id(105), TxidNotRecognized),
            (id(6), TxidNotRecognized),
            (id(106), mined),
            (id(7), NotInMainChain),
            (id(107), TxidNotRecognized),
            (id(8), mined),
            (id(108), TxidNotRecognized),
            (id(9), TxidNotRecognized),
            (id(110), TxidNotRecognized),
            (id(11), TxidNotRecognized),
            (id(111), TxidNotRecognized),
            (id(112), TxidNotRecognized),
            (id(12), TxidNotRecognized),
            (id(113), mined),
            (id(13), TxidNotRecognized),
            (id(114), TxidNotRecognized),
            (id(14), TxidNotRecognized),
            (id(115), TxidNotRecognized),
        ]);
        let mempool = HashSet::from([id(7)]);
        let dead = |txid, source, reason| DeadTransaction {
            txid: id(txid),
            source: id(source),
            reason,
        };
        assert_eq!(
            dead_transactions(&candidates, tip, &status, &mempool),
            vec![
                dead(1, 101, NeverMined::OrphanedCoinbase),
                dead(2, 102, NeverMined::OrphanedCoinbase),
                dead(
                    3,
                    103,
                    NeverMined::Expired(BlockHeight::from_u32(TIP - DEAD_SOURCE_MARGIN))
                ),
                dead(11, 112, NeverMined::OrphanedCoinbase),
            ]
        );
        // Nothing is dead while everything is in the mempool.
        let all = candidates
            .iter()
            .flat_map(|(t, s)| std::iter::once(*t).chain(s.iter().map(|s| s.txid)))
            .collect::<HashSet<_>>();
        assert!(dead_transactions(&candidates, tip, &status, &all).is_empty());
    }

    /// A reorganization drops the source of a spend, an ordinary unexpired transaction that
    /// is in neither the chain nor the mempool (the node does not return an orphaned block's
    /// transactions to its mempool): the spend stays pending, also once the source is mined
    /// again, and only becomes dead once the source has expired without being mined, the
    /// safety margin below the tip: pending at E + K - 1, dead at E + K.
    #[test]
    fn a_spend_of_a_dropped_payment_stays_pending_until_the_payment_expires() {
        let source_expiry = TIP + 3;
        let candidates = vec![(id(1), vec![ordinary(101, source_expiry)])];
        let none = HashSet::new();
        let mut status = HashMap::from([(id(1), TxidNotRecognized), (id(101), TxidNotRecognized)]);
        for tip in TIP..source_expiry + DEAD_SOURCE_MARGIN {
            let tip = BlockHeight::from_u32(tip);
            assert!(dead_transactions(&candidates, tip, &status, &none).is_empty());
        }
        let dead_at = BlockHeight::from_u32(source_expiry + DEAD_SOURCE_MARGIN);
        // The payment is mined again: still alive (and the spend can be mined after it).
        status.insert(id(101), Mined(BlockHeight::from_u32(TIP + 1)));
        assert!(dead_transactions(&candidates, dead_at + 10, &status, &none).is_empty());
        // Had it not been, the spend is dead the safety margin above its expiry height.
        status.insert(id(101), TxidNotRecognized);
        assert_eq!(
            dead_transactions(&candidates, dead_at, &status, &none),
            vec![DeadTransaction {
                txid: id(1),
                source: id(101),
                reason: NeverMined::Expired(BlockHeight::from_u32(source_expiry)),
            }]
        );
    }

    /// An orphaned coinbase source: the spend is pending until the tip is the safety margin
    /// above the coinbase's former block, then dead.
    #[test]
    fn a_spend_of_an_orphaned_coinbase_waits_for_the_safety_margin() {
        let block = TIP;
        let candidates = vec![(id(1), vec![coinbase_at(101, block)])];
        let none = HashSet::new();
        let status = HashMap::from([(id(1), TxidNotRecognized), (id(101), TxidNotRecognized)]);
        let at =
            |tip: u32| dead_transactions(&candidates, BlockHeight::from_u32(tip), &status, &none);
        for tip in block..block + DEAD_SOURCE_MARGIN {
            assert!(at(tip).is_empty());
        }
        assert_eq!(
            at(block + DEAD_SOURCE_MARGIN),
            vec![DeadTransaction {
                txid: id(1),
                source: id(101),
                reason: NeverMined::OrphanedCoinbase,
            }]
        );
    }

    /// The dead-transaction check against a node: decided only while the node's tip stays the
    /// block the wallet synced to, from the mempool and the statuses read after it.
    #[tokio::test]
    async fn the_check_decides_nothing_if_a_block_arrives_meanwhile() {
        let params = params();
        let synced = ChainBlock::new(BlockHeight::from_u32(TIP), BlockHash([0; 32]));
        let candidates = vec![(id(1), vec![coinbase(101)])];
        let dead = vec![DeadTransaction {
            txid: id(1),
            source: id(101),
            reason: NeverMined::OrphanedCoinbase,
        }];
        let check = |tips: Vec<u32>, mempool: HashSet<TxId>| {
            let node = Arc::new(MockNode {
                mempool,
                tips: Mutex::new(tips.into()),
                ..MockNode::default()
            });
            MockChain::reporting_on(params, vec![], TIP).with_node(node)
        };

        // The tip stays put: dead.
        let chain = check(vec![], HashSet::new());
        assert_eq!(
            find_dead_transactions(&chain, synced, &candidates).await,
            dead
        );
        // A block arrived before the check's view (e.g. right after the mempool read, mining
        // the spend): nothing is decided.
        let chain = check(vec![TIP + 1], HashSet::new());
        assert!(
            find_dead_transactions(&chain, synced, &candidates)
                .await
                .is_empty()
        );
        // A block arrived while the statuses were read: nothing is decided.
        let chain = check(vec![TIP, TIP + 1], HashSet::new());
        assert!(
            find_dead_transactions(&chain, synced, &candidates)
                .await
                .is_empty()
        );
        // The spender is in the mempool: alive.
        let chain = check(vec![], HashSet::from([id(1)]));
        assert!(
            find_dead_transactions(&chain, synced, &candidates)
                .await
                .is_empty()
        );
        // The spender is mined, as seen through the check's own view: alive.
        let node = Arc::new(MockNode {
            mempool: HashSet::new(),
            statuses: HashMap::from([(id(1), Mined(BlockHeight::from_u32(TIP)))]),
            ..MockNode::default()
        });
        let chain = MockChain::reporting_on(params, vec![], TIP).with_node(node);
        assert!(
            find_dead_transactions(&chain, synced, &candidates)
                .await
                .is_empty()
        );
        // An unreadable mempool proves nothing.
        let chain = MockChain::reporting_on(params, vec![], TIP);
        assert!(
            find_dead_transactions(&chain, synced, &candidates)
                .await
                .is_empty()
        );
    }

    #[test]
    fn upkeep_runs_on_a_new_tip_only_when_the_wallet_broadcasts() {
        let both = Upkeep {
            rebroadcast: true,
            dead_check: true,
        };
        let neither = Upkeep {
            rebroadcast: false,
            dead_check: false,
        };
        assert_eq!(Upkeep::on_tip(true, true), both);
        assert_eq!(Upkeep::on_tip(true, false), neither);
        assert_eq!(Upkeep::on_tip(false, true), neither);
        assert_eq!(Upkeep::on_tip(false, false), neither);
    }
}
