//! The indexer against a programmable mock zebrad (`tests/common`): backfill from genesis, the
//! values it stores, reorgs (to a longer and to a shorter chain), restarts, and the mempool.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use rusqlite::Connection;
use tcash_explorer::{
    db::{self, Db},
    indexer::{now, Event, Indexer, Shared},
    network::Network,
    v2::build_stats,
};

struct Setup {
    chain: Chain,
    shared: Arc<Shared>,
    indexer: Indexer,
    url: String,
    dir: TempDir,
}

async fn setup(chain: MockChain) -> Setup {
    let chain: Chain = Arc::new(Mutex::new(chain));
    let (url, _) = serve(chain.clone()).await;
    let dir = TempDir::new("indexer");
    let (shared, indexer) = open(&dir, "index.sqlite", &url);
    Setup {
        chain,
        shared,
        indexer,
        url,
        dir,
    }
}

fn open(dir: &TempDir, name: &str, url: &str) -> (Arc<Shared>, Indexer) {
    let db = Db::open(&dir.file(name), Network::Regtest, 2).unwrap();
    let shared = Shared::new(db, Network::Regtest);
    let indexer = Indexer::new(rpc(url), shared.clone());
    (shared, indexer)
}

async fn sync(indexer: &Indexer) {
    for _ in 0..100 {
        let progress = indexer.sync_once().await.unwrap();
        if progress.synced() && progress.applied == 0 {
            return;
        }
    }
    panic!("the indexer didn't sync");
}

/// Every table, in a stable order, so two indexes can be compared.
fn dump(path: &std::path::Path) -> String {
    let conn = Connection::open(path).unwrap();
    let mut out = String::new();
    for (table, order) in [
        ("blocks", "height"),
        ("txs", "txid"),
        ("outputs", "txid, n"),
        ("inputs", "txid, pq, idx"),
        ("address_txs", "address, height, tx_idx"),
        ("addresses", "address"),
    ] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
            .unwrap();
        // `first_seen` is the clock when a block was indexed live, so it differs between indexes.
        let columns: Vec<usize> = (0..stmt.column_count())
            .filter(|&i| stmt.column_name(i).unwrap() != "first_seen")
            .collect();
        let rows = stmt
            .query_map([], |r| {
                Ok(columns
                    .iter()
                    .map(|&i| format!("{:?}", r.get_ref(i).unwrap()))
                    .collect::<Vec<_>>()
                    .join("|"))
            })
            .unwrap();
        out.push_str(table);
        out.push('\n');
        for row in rows {
            out.push_str(&row.unwrap());
            out.push('\n');
        }
    }
    out
}

fn query_i64(path: &std::path::Path, sql: &str) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

/// Indexes `chain` into a fresh database and dumps it.
async fn fresh_dump(chain: &MockChain) -> String {
    let fresh = Arc::new(Mutex::new(clone_chain(chain)));
    let (url, _) = serve(fresh).await;
    let dir = TempDir::new("fresh");
    let (_, indexer) = open(&dir, "fresh.sqlite", &url);
    sync(&indexer).await;
    dump(&dir.file("fresh.sqlite"))
}

fn clone_chain(chain: &MockChain) -> MockChain {
    let mut c = MockChain::default();
    c.blocks = chain.blocks.clone();
    c.txs = chain.txs.clone();
    c
}

#[tokio::test]
async fn backfills_from_genesis_with_values_like_zebrad() {
    let s = setup(standard_chain()).await;
    let progress = s.indexer.sync_once().await.unwrap();
    assert_eq!(
        (
            progress.index_height,
            progress.node_height,
            progress.applied
        ),
        (Some(7), 7, 8)
    );
    assert!(progress.synced());
    let path = s.dir.file("index.sqlite");
    let chain = clone_chain(&s.chain.lock().unwrap());

    // Blocks: hashes, pools, supply, issuance.
    for h in 0..=7 {
        let hash = chain.hash(h);
        let stored: String = Connection::open(&path)
            .unwrap()
            .query_row("SELECT hash FROM blocks WHERE height = ?1", [h], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stored, hash);
        let supply = chain.blocks[h as usize]["chainSupply"]["chainValueZat"]
            .as_i64()
            .unwrap();
        assert_eq!(
            query_i64(
                &path,
                &format!("SELECT supply_zat FROM blocks WHERE height = {h}")
            ),
            supply
        );
    }
    // Block 6: fees 10,000 + 5,000 + 5,000; coinbase subsidy + 40% of fees; one fully shielded tx;
    // one PQ3 tx; 6 Ironwood actions.
    let b6 = s
        .shared
        .db
        .read(|tx| db::block_summary(tx, 6))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b6.fees_zat, 20_000);
    assert_eq!(b6.coinbase_zat, SUBSIDY + 8_000);
    assert_eq!(b6.tx_count, 4);
    assert_eq!(b6.shielded_tx_count, 1);
    assert_eq!(b6.pq3_tx_count, 1);
    assert_eq!(b6.ironwood_actions, 6);
    assert_eq!(b6.coinbase_to, "transparent");
    assert_eq!(b6.miner_address.as_deref(), Some(TM));
    // Issuance is the supply change: subsidy plus the miner's fees minus all fees burned... i.e.
    // supply change = subsidy - NSM share of fees.
    assert_eq!(b6.issuance_zat, Some(SUBSIDY - 12_000));
    let b3 = s
        .shared
        .db
        .read(|tx| db::block_summary(tx, 3))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (b3.coinbase_to.as_str(), b3.miner_address.as_deref()),
        ("pq3", Some(PQ))
    );
    let b5 = s
        .shared
        .db
        .read(|tx| db::block_summary(tx, 5))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (b5.coinbase_to.as_str(), b5.miner_address.as_deref()),
        ("ironwood", None)
    );
    let b0 = s
        .shared
        .db
        .read(|tx| db::block_summary(tx, 0))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (b0.coinbase_to.as_str(), b0.coinbase_zat, b0.issuance_zat),
        ("none", 0, Some(0))
    );

    // Transaction fees, spends.
    let spend = chain.txid(6, 1);
    assert_eq!(
        query_i64(
            &path,
            &format!("SELECT fee_zat FROM txs WHERE txid = '{spend}'")
        ),
        10_000
    );
    assert_eq!(
        query_i64(
            &path,
            &format!("SELECT public_input_zat FROM txs WHERE txid = '{spend}'")
        ),
        2 * SUBSIDY
    );
    let tm_1 = chain.txid(1, 0);
    assert_eq!(
        query_i64(
            &path,
            &format!("SELECT spent_height FROM outputs WHERE txid = '{tm_1}' AND n = 0")
        ),
        6
    );

    // Addresses: balances equal the unspent outputs.
    let balance = |a: &str| {
        query_i64(
            &path,
            &format!("SELECT balance_zat FROM addresses WHERE address = '{a}'"),
        )
    };
    let unspent = |a: &str| {
        query_i64(
            &path,
            &format!("SELECT COALESCE(SUM(value_zat), 0) FROM outputs WHERE address = '{a}' AND spent_txid IS NULL"),
        )
    };
    for a in [TM, TM2, PQ] {
        assert_eq!(balance(a), unspent(a), "{a}");
    }
    assert_eq!(balance(TM), 2 * SUBSIDY + 8_000);
    assert_eq!(balance(TM2), 300_000_000);
    assert_eq!(balance(PQ), SUBSIDY + 2 * SUBSIDY - 300_000_000 - 10_000);
    assert_eq!(
        query_i64(
            &path,
            &format!("SELECT tx_count FROM addresses WHERE address = '{TM}'")
        ),
        6
    );

    // PQ3 value: the PQ3 UTXO total.
    assert_eq!(
        query_i64(&path, "SELECT pq3_value_zat FROM blocks WHERE height = 7"),
        query_i64(
            &path,
            "SELECT SUM(value_zat) FROM outputs WHERE pq = 1 AND spent_txid IS NULL"
        )
    );
    // The transparent pool (incl. PQ3) equals the transparent UTXO total.
    let pools: String = Connection::open(&path)
        .unwrap()
        .query_row("SELECT pools FROM blocks WHERE height = 7", [], |r| {
            r.get(0)
        })
        .unwrap();
    let pools: Vec<db::PoolValue> = serde_json::from_str(&pools).unwrap();
    assert_eq!(
        pools
            .iter()
            .find(|p| p.id == "transparent")
            .unwrap()
            .value_zat,
        query_i64(
            &path,
            "SELECT SUM(value_zat) FROM outputs WHERE spent_txid IS NULL"
        )
    );
    // Hash rate: Regtest work 17 per block, 25 s apart, as zebrad's getnetworksolps.
    assert_eq!(
        query_i64(&path, "SELECT solps FROM blocks WHERE height = 7"),
        17 * 7 / (7 * 25)
    );
    assert_eq!(
        query_i64(&path, "SELECT solps FROM blocks WHERE height = 0"),
        0
    );
    // No shielded data is stored: the index has no column for it.
    assert!(!dump(&path).contains("secret"));
    let _ = s.url;
}

#[tokio::test]
async fn reorg_to_a_longer_chain_matches_a_fresh_index() {
    let s = setup(standard_chain()).await;
    sync(&s.indexer).await;
    let mut events = s.shared.events.subscribe();
    let old_6 = s.chain.lock().unwrap().hash(6);
    {
        // Replace blocks 5–7 with 4 different blocks: the spend now goes elsewhere.
        let mut c = s.chain.lock().unwrap();
        c.reorg_to(4);
        let tm_1 = c.txid(1, 0);
        c.mine(1, Coinbase::To(TM2.into()));
        c.mine_block(
            Some(Coinbase::Pq(PQ.into())),
            vec![TxSpec {
                inputs: vec![(tm_1, 0)],
                outputs: vec![(PQ.into(), SUBSIDY - 1_000)],
                ..Default::default()
            }],
            25,
        );
        c.mine(2, Coinbase::To(TM.into()));
    }
    let progress = s.indexer.sync_once().await.unwrap();
    assert_eq!(progress.rolled_back, 3);
    assert_eq!(progress.index_height, Some(8));
    let chain = clone_chain(&s.chain.lock().unwrap());
    assert_eq!(dump(&s.dir.file("index.sqlite")), fresh_dump(&chain).await);
    // The feed announced the reorg, then the new blocks.
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    match &*seen[0] {
        Event::Reorg {
            fork_height,
            removed,
            removed_truncated,
        } => {
            assert_eq!(*fork_height, 4);
            assert_eq!(
                removed.iter().map(|r| r.height).collect::<Vec<_>>(),
                [7, 6, 5]
            );
            assert_eq!(removed[1].hash, old_6);
            assert!(!removed_truncated);
        }
        other => panic!("expected a reorg first, got {other:?}"),
    }
    let heights: Vec<u32> = seen[1..]
        .iter()
        .map(|e| match &**e {
            Event::Block { block, .. } => block.height,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(heights, [5, 6, 7, 8]);
}

#[tokio::test]
async fn reorg_to_a_shorter_chain() {
    let s = setup(standard_chain()).await;
    sync(&s.indexer).await;
    {
        let mut c = s.chain.lock().unwrap();
        c.reorg_to(5);
        c.mine(1, Coinbase::To(TM2.into()));
    }
    sync(&s.indexer).await;
    let chain = clone_chain(&s.chain.lock().unwrap());
    assert_eq!(chain.height(), 6);
    assert_eq!(dump(&s.dir.file("index.sqlite")), fresh_dump(&chain).await);
}

#[tokio::test]
async fn restart_resumes_and_survives_a_reorg_while_down() {
    let s = setup(standard_chain()).await;
    sync(&s.indexer).await;
    let Setup {
        chain,
        shared,
        indexer,
        url,
        dir,
    } = s;
    drop(indexer);
    drop(shared);
    {
        // While the explorer is down: a reorg below its tip and new blocks.
        let mut c = chain.lock().unwrap();
        c.reorg_to(6);
        c.mine(3, Coinbase::Pq(PQ.into()));
    }
    let (_, indexer) = open(&dir, "index.sqlite", &url);
    let progress = indexer.sync_once().await.unwrap();
    assert_eq!(
        (
            progress.rolled_back,
            progress.applied,
            progress.index_height
        ),
        (1, 3, Some(9))
    );
    let chain = clone_chain(&chain.lock().unwrap());
    assert_eq!(dump(&dir.file("index.sqlite")), fresh_dump(&chain).await);
}

#[tokio::test]
async fn an_index_of_another_chain_is_refused() {
    let dir = TempDir::new("mismatch");
    drop(Db::open(&dir.file("i.sqlite"), Network::Regtest, 1).unwrap());
    let err = Db::open(&dir.file("i.sqlite"), Network::Testnet, 1)
        .err()
        .unwrap();
    assert!(err.to_string().contains("tcashregtest"), "{err}");
}

#[tokio::test]
async fn mempool_is_tracked_and_announced() {
    let s = setup(standard_chain()).await;
    sync(&s.indexer).await;
    let mut events = s.shared.events.subscribe();
    let (tm_7, first) = {
        let mut c = s.chain.lock().unwrap();
        let tm_7 = c.txid(7, 0);
        let first = c.add_to_mempool(
            &TxSpec {
                inputs: vec![(tm_7.clone(), 0)],
                outputs: vec![(TM2.into(), SUBSIDY - 3_000)],
                ..Default::default()
            },
            BASE_TIME + 1000,
        );
        (tm_7, first)
    };
    let _ = tm_7;
    s.indexer.poll_mempool().await.unwrap();
    let live = s.shared.live();
    assert_eq!((live.mempool.tx_count, live.mempool.fees_zat), (1, 3_000));
    assert_eq!(live.mempool.txs[0].txid, first);
    assert_eq!(live.mempool.txs[0].transparent_inputs, 1);
    match &*events.try_recv().unwrap() {
        Event::Mempool {
            added,
            removed,
            tx_count,
            ..
        } => {
            assert_eq!((added.len(), removed.len(), *tx_count), (1, 0, 1));
        }
        other => panic!("{other:?}"),
    }
    // Polling again without changes announces nothing.
    s.indexer.poll_mempool().await.unwrap();
    assert!(events.try_recv().is_err());
    // Mined: it leaves the mempool.
    {
        let mut c = s.chain.lock().unwrap();
        let tx = c.txs[&first].clone();
        let _ = tx;
        c.mempool.clear();
    }
    s.indexer.poll_mempool().await.unwrap();
    match &*events.try_recv().unwrap() {
        Event::Mempool {
            added,
            removed,
            tx_count,
            ..
        } => {
            assert_eq!(
                (added.len(), removed.as_slice(), *tx_count),
                (0, [first.clone()].as_slice(), 0)
            );
        }
        other => panic!("{other:?}"),
    }
    // A sample was recorded.
    assert!(
        query_i64(
            &s.dir.file("index.sqlite"),
            "SELECT COUNT(*) FROM mempool_samples"
        ) >= 1
    );
}

/// EXP2-7: blocks indexed while catching up have no first-seen time; a block indexed at the
/// node's tip gets the time the indexer saw it, which the API, the stats' `tip.seen` (also after a
/// restart) and the live `block` event carry, next to the unchanged header time.
#[tokio::test]
async fn first_seen_is_recorded_for_blocks_seen_live() {
    let s = setup(standard_chain()).await;
    let mut events = s.shared.events.subscribe();
    sync(&s.indexer).await;
    let path = s.dir.file("index.sqlite");
    // The backfill reached the node's tip at block 7: only that one was seen live.
    assert_eq!(
        query_i64(
            &path,
            "SELECT COUNT(*) FROM blocks WHERE first_seen IS NULL"
        ),
        7
    );
    assert_eq!(
        query_i64(
            &path,
            "SELECT MAX(height) FROM blocks WHERE first_seen IS NOT NULL"
        ),
        7
    );

    let before = now();
    s.chain.lock().unwrap().mine(1, Coinbase::To(TM.into()));
    sync(&s.indexer).await;
    let after = now();
    let seen = query_i64(&path, "SELECT first_seen FROM blocks WHERE height = 8");
    assert!(
        before <= seen && seen <= after,
        "{before} <= {seen} <= {after}"
    );

    let summary = s
        .shared
        .db
        .read(|tx| db::block_summary(tx, 8))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(summary.first_seen, Some(seen));
    assert_eq!(
        summary.time,
        s.chain.lock().unwrap().blocks[8]["time"].as_i64().unwrap(),
        "the header time is kept"
    );
    let mut announced = None;
    while let Ok(event) = events.try_recv() {
        if let Event::Block { block, .. } = &*event {
            announced = Some(block.clone());
        }
    }
    assert_eq!(announced.and_then(|b| b.first_seen), Some(seen));
    assert_eq!(
        build_stats(&s.shared, 10).await.unwrap().tip.seen,
        Some(seen)
    );

    // After a restart the live state is empty, but the index remembers.
    let Setup { dir, url, .. } = s;
    let (shared, _indexer) = open(&dir, "index.sqlite", &url);
    let stats = build_stats(&shared, 10).await.unwrap();
    assert_eq!(stats.tip.seen, Some(seen));
    assert_eq!(stats.latest_blocks[0].first_seen, Some(seen));
    assert_eq!(stats.latest_blocks[2].first_seen, None);
}

/// EXP2-7: an index made before `blocks.first_seen` existed gets the column when it is opened,
/// keeps its rows (with no first-seen time), and keeps indexing.
#[tokio::test]
async fn an_index_without_first_seen_gets_the_column() {
    let s = setup(standard_chain()).await;
    sync(&s.indexer).await;
    let Setup {
        chain, dir, url, ..
    } = s;
    let path = dir.file("index.sqlite");
    Connection::open(&path)
        .unwrap()
        .execute_batch("ALTER TABLE blocks DROP COLUMN first_seen")
        .unwrap();

    let (shared, indexer) = open(&dir, "index.sqlite", &url);
    assert_eq!(
        query_i64(
            &path,
            "SELECT COUNT(*) FROM blocks WHERE first_seen IS NULL"
        ),
        8
    );
    chain.lock().unwrap().mine(1, Coinbase::To(TM.into()));
    sync(&indexer).await;
    assert!(query_i64(&path, "SELECT first_seen FROM blocks WHERE height = 8") > 0);
    assert_eq!(
        query_i64(
            &path,
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'schema_version'"
        ),
        1,
        "the schema version is unchanged"
    );
    drop(shared);
}
