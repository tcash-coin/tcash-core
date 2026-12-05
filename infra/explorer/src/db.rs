//! The explorer's SQLite index (PLAN-EXPLORER-V2 §4): blocks, transactions, transparent and PQ3
//! outputs and inputs, per-address history, value pools per block and mempool samples.
//!
//! One writer (the indexer) applies each block, or a rollback, in one transaction, so readers
//! (WAL mode) always see a whole block. Readers come from a small fixed pool and each request reads
//! one snapshot. Every block-dependent row carries its height, so a reorg deletes everything above
//! the fork point and undoes the address totals and spends it made.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{
    chain::{parse_bits, solution_rate, SOLUTION_RATE_WINDOW},
    model,
    network::Network,
};

/// Bumped when the schema changes; an index with another version is refused (rebuild it).
pub const SCHEMA_VERSION: &str = "1";

/// Pages of SQLite cache per connection (negative: KiB), bounding memory per connection.
const CACHE_KIB: i64 = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the index is inconsistent with the chain: {0}")]
    Inconsistent(String),
    #[error("the index belongs to another chain or version: {0}")]
    Mismatch(String),
    #[error("database task failed: {0}")]
    Task(String),
}

pub type DbResult<T> = Result<T, DbError>;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS blocks (
    height INTEGER PRIMARY KEY,
    hash TEXT NOT NULL UNIQUE,
    prev_hash TEXT,
    time INTEGER NOT NULL,
    size INTEGER NOT NULL,
    version INTEGER NOT NULL,
    bits TEXT NOT NULL,
    difficulty REAL NOT NULL,
    merkle_root TEXT NOT NULL,
    work INTEGER NOT NULL,
    solps INTEGER NOT NULL,
    tx_count INTEGER NOT NULL,
    noncoinbase_tx_count INTEGER NOT NULL,
    fees_zat INTEGER NOT NULL,
    coinbase_zat INTEGER NOT NULL,
    coinbase_to TEXT NOT NULL,
    miner_address TEXT,
    ironwood_actions INTEGER NOT NULL,
    shielded_tx_count INTEGER NOT NULL,
    pq3_tx_count INTEGER NOT NULL,
    supply_zat INTEGER,
    issuance_zat INTEGER,
    nsm_zat INTEGER,
    ironwood_zat INTEGER,
    pools TEXT NOT NULL,
    pq3_value_zat INTEGER NOT NULL,
    first_seen INTEGER
);
CREATE INDEX IF NOT EXISTS blocks_time ON blocks (time);
CREATE TABLE IF NOT EXISTS txs (
    txid TEXT PRIMARY KEY,
    height INTEGER NOT NULL,
    idx INTEGER NOT NULL,
    size INTEGER NOT NULL,
    version INTEGER,
    lock_time INTEGER,
    expiry_height INTEGER,
    coinbase INTEGER NOT NULL,
    coinbase_script TEXT,
    fee_zat INTEGER,
    public_input_zat INTEGER,
    public_output_zat INTEGER NOT NULL,
    t_in INTEGER NOT NULL,
    t_out INTEGER NOT NULL,
    pq_in INTEGER NOT NULL,
    pq_out INTEGER NOT NULL,
    iw_actions INTEGER NOT NULL,
    iw_value_balance INTEGER NOT NULL,
    orchard_actions INTEGER,
    orchard_value_balance INTEGER,
    UNIQUE (height, idx)
);
CREATE TABLE IF NOT EXISTS outputs (
    txid TEXT NOT NULL,
    n INTEGER NOT NULL,
    height INTEGER NOT NULL,
    tx_idx INTEGER NOT NULL,
    pq INTEGER NOT NULL,
    script_type TEXT,
    alg INTEGER,
    key_hash TEXT,
    address TEXT,
    value_zat INTEGER NOT NULL,
    spent_txid TEXT,
    spent_input INTEGER,
    spent_height INTEGER,
    PRIMARY KEY (txid, n)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS outputs_height ON outputs (height);
CREATE INDEX IF NOT EXISTS outputs_spent_height ON outputs (spent_height) WHERE spent_height IS NOT NULL;
CREATE INDEX IF NOT EXISTS outputs_unspent ON outputs (address, height, tx_idx, n)
    WHERE spent_txid IS NULL AND address IS NOT NULL;
CREATE TABLE IF NOT EXISTS inputs (
    txid TEXT NOT NULL,
    pq INTEGER NOT NULL,
    idx INTEGER NOT NULL,
    height INTEGER NOT NULL,
    prev_txid TEXT NOT NULL,
    prev_n INTEGER NOT NULL,
    alg INTEGER,
    PRIMARY KEY (txid, pq, idx)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS inputs_height ON inputs (height);
CREATE TABLE IF NOT EXISTS address_txs (
    address TEXT NOT NULL,
    height INTEGER NOT NULL,
    tx_idx INTEGER NOT NULL,
    txid TEXT NOT NULL,
    received_zat INTEGER NOT NULL,
    sent_zat INTEGER NOT NULL,
    PRIMARY KEY (address, height, tx_idx)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS address_txs_height ON address_txs (height);
CREATE TABLE IF NOT EXISTS addresses (
    address TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    balance_zat INTEGER NOT NULL,
    received_zat INTEGER NOT NULL,
    sent_zat INTEGER NOT NULL,
    tx_count INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS mempool_samples (
    time INTEGER PRIMARY KEY,
    tx_count INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    fees_zat INTEGER NOT NULL
);
";

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "cache_size", -CACHE_KIB)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "mmap_size", 0)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    Ok(())
}

/// Adds `blocks.first_seen` (EXP2-7) to an index made before it existed. The column is nullable
/// and only ever added, so this keeps [`SCHEMA_VERSION`]: existing rows get `NULL` (not seen
/// live), and an older explorer still reads and writes the index.
fn add_first_seen_column(conn: &Connection) -> rusqlite::Result<()> {
    let exists = conn
        .prepare("SELECT 1 FROM pragma_table_info('blocks') WHERE name = 'first_seen'")?
        .exists([])?;
    if !exists {
        conn.execute_batch("ALTER TABLE blocks ADD COLUMN first_seen INTEGER")?;
    }
    Ok(())
}

/// The index: one writer connection and a pool of read-only connections.
pub struct Db {
    path: PathBuf,
    writer: Arc<Mutex<Connection>>,
    readers: Arc<Mutex<Vec<Connection>>>,
    reader_permits: Arc<Semaphore>,
}

impl Db {
    /// Opens (or creates) the index at `path` for `network`, refusing an index made for another
    /// chain or with another schema version.
    pub fn open(path: &Path, network: Network, readers: usize) -> DbResult<Self> {
        let writer = Connection::open(path)?;
        writer.pragma_update(None, "journal_mode", "WAL")?;
        writer.pragma_update(None, "synchronous", "NORMAL")?;
        configure(&writer)?;
        writer.execute_batch(SCHEMA)?;
        add_first_seen_column(&writer)?;
        for (key, expected) in [
            ("schema_version", SCHEMA_VERSION),
            ("chain", network.chain()),
        ] {
            let found: Option<String> = writer
                .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
                .optional()?;
            match found {
                None => {
                    writer.execute(
                        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                        [key, expected],
                    )?;
                }
                Some(found) if found == expected => {}
                Some(found) => {
                    return Err(DbError::Mismatch(format!(
                        "{key} is {found:?}, expected {expected:?}: use a new --db file"
                    )))
                }
            }
        }
        let readers = readers.max(1);
        let mut pool = Vec::with_capacity(readers);
        for _ in 0..readers {
            let conn = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            configure(&conn)?;
            pool.push(conn);
        }
        Ok(Self {
            path: path.to_owned(),
            writer: Arc::new(Mutex::new(writer)),
            readers: Arc::new(Mutex::new(pool)),
            reader_permits: Arc::new(Semaphore::new(readers)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs `f` in one read transaction (a consistent snapshot) on a pooled connection.
    ///
    /// Cancellation-safe (audit FC-01): the permit and the connection travel together in a
    /// [`PooledReader`] that is moved into the blocking task, so if the caller's future is dropped
    /// while it waits (a client hanging up, the request timeout), the blocking task still finishes
    /// and returns the connection before it releases the permit. The pool's mutex is never held
    /// across an await and a poisoned one is recovered (it only guards a `Vec`); an empty pool is
    /// an error, not a panic.
    pub async fn read<T, F>(&self, f: F) -> DbResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction) -> DbResult<T> + Send + 'static,
    {
        let permit = self
            .reader_permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| DbError::Task(e.to_string()))?;
        let conn = lock(&self.readers)
            .pop()
            .ok_or_else(|| DbError::Task("no free reader connection".into()))?;
        let reader = PooledReader {
            conn: Some(conn),
            pool: self.readers.clone(),
            _permit: permit,
        };
        tokio::task::spawn_blocking(move || {
            let mut reader = reader; // the whole guard moves into the task
            let conn = reader.conn.as_mut().expect("set until dropped");
            let result = match conn.transaction() {
                Ok(tx) => f(&tx),
                Err(e) => Err(e.into()),
            };
            result
        })
        .await
        .map_err(|e| DbError::Task(e.to_string()))?
    }

    /// Runs `f` in one write transaction, committed if `f` succeeds.
    pub async fn write<T, F>(&self, f: F) -> DbResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction) -> DbResult<T> + Send + 'static,
    {
        let writer = self.writer.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = lock(&writer);
            let tx = conn.transaction()?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
        .await
        .map_err(|e| DbError::Task(e.to_string()))?
    }
}

/// A pooled read connection with its permit. Dropping it (also when a panic unwinds through the
/// blocking task) puts the connection back first, then releases the permit, so the pool always
/// holds at least as many connections as there are free permits.
struct PooledReader {
    conn: Option<Connection>,
    pool: Arc<Mutex<Vec<Connection>>>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for PooledReader {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            lock(&self.pool).push(conn);
        }
    }
}

/// Locks `mutex`, recovering it if a panic poisoned it: the data it guards (a connection pool, the
/// writer whose open transaction rolls back on unwind) stays valid.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `(height, hash)` of the index's tip.
pub fn tip(tx: &Transaction) -> DbResult<Option<(u32, String)>> {
    Ok(tx
        .query_row(
            "SELECT height, hash FROM blocks ORDER BY height DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub fn hash_at(tx: &Transaction, height: u32) -> DbResult<Option<String>> {
    Ok(tx
        .query_row("SELECT hash FROM blocks WHERE height = ?1", [height], |r| {
            r.get(0)
        })
        .optional()?)
}

/// A block as listed (API.md §2 "Block summary").
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BlockSummary {
    pub height: u32,
    pub hash: String,
    pub time: i64,
    pub size: u64,
    pub tx_count: u32,
    pub difficulty: f64,
    pub fees_zat: i64,
    pub coinbase_zat: i64,
    pub issuance_zat: Option<i64>,
    pub coinbase_to: String,
    pub miner_address: Option<String>,
    pub ironwood_actions: u64,
    pub shielded_tx_count: u32,
    pub pq3_tx_count: u32,
    /// When the indexer first saw this block at the node's tip (Unix s), or `None` for a block
    /// it indexed while catching up (or before EXP2-7). `time` is the miner's header time.
    pub first_seen: Option<i64>,
}

pub const BLOCK_SUMMARY_COLUMNS: &str =
    "height, hash, time, size, tx_count, difficulty, fees_zat, \
     coinbase_zat, issuance_zat, coinbase_to, miner_address, ironwood_actions, shielded_tx_count, \
     pq3_tx_count, first_seen";

pub fn block_summary_row(r: &rusqlite::Row) -> rusqlite::Result<BlockSummary> {
    Ok(BlockSummary {
        height: r.get(0)?,
        hash: r.get(1)?,
        time: r.get(2)?,
        size: r.get(3)?,
        tx_count: r.get(4)?,
        difficulty: r.get(5)?,
        fees_zat: r.get(6)?,
        coinbase_zat: r.get(7)?,
        issuance_zat: r.get(8)?,
        coinbase_to: r.get(9)?,
        miner_address: r.get(10)?,
        ironwood_actions: r.get(11)?,
        shielded_tx_count: r.get(12)?,
        pq3_tx_count: r.get(13)?,
        first_seen: r.get(14)?,
    })
}

pub fn block_summary(tx: &Transaction, height: u32) -> DbResult<Option<BlockSummary>> {
    Ok(tx
        .query_row(
            &format!("SELECT {BLOCK_SUMMARY_COLUMNS} FROM blocks WHERE height = ?1"),
            [height],
            block_summary_row,
        )
        .optional()?)
}

/// What applying a block produced, for the live feed.
#[derive(Clone, Debug)]
pub struct Applied {
    pub summary: BlockSummary,
    pub txids: Vec<String>,
}

/// A pool after a block, stored per block (API.md block `pools`).
#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq)]
pub struct PoolValue {
    pub id: String,
    pub value_zat: i64,
    pub delta_zat: i64,
}

struct Spent {
    address: Option<String>,
    value_zat: i64,
    pq: bool,
}

/// Marks the output `prev_txid:prev_n` spent by input `input` of `txid` and returns it.
fn spend(
    tx: &Transaction,
    prev_txid: &str,
    prev_n: u32,
    pq: bool,
    txid: &str,
    input: u32,
    height: u32,
) -> DbResult<Spent> {
    let found: Option<(Option<String>, i64, bool, Option<String>)> = tx
        .query_row(
            "SELECT address, value_zat, pq, spent_txid FROM outputs WHERE txid = ?1 AND n = ?2",
            params![prev_txid, prev_n],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (address, value_zat, out_pq, spent_txid) = found.ok_or_else(|| {
        DbError::Inconsistent(format!(
            "{txid} spends {prev_txid}:{prev_n}, which isn't in the index"
        ))
    })?;
    if out_pq != pq {
        return Err(DbError::Inconsistent(format!(
            "{txid} spends {prev_txid}:{prev_n} with the wrong kind of input"
        )));
    }
    if let Some(spent_txid) = spent_txid {
        return Err(DbError::Inconsistent(format!(
            "{prev_txid}:{prev_n} is spent twice ({spent_txid} and {txid})"
        )));
    }
    tx.execute(
        "UPDATE outputs SET spent_txid = ?1, spent_input = ?2, spent_height = ?3 WHERE txid = ?4 AND n = ?5",
        params![txid, input, height, prev_txid, prev_n],
    )?;
    Ok(Spent {
        address,
        value_zat,
        pq,
    })
}

/// Applies `block`, which must extend the index's tip (or be genesis on an empty index).
///
/// `first_seen` is when the indexer first saw the block at the node's tip (Unix s), or `None` if
/// it is catching up.
pub fn apply_block(
    tx: &Transaction,
    block: &model::Block<model::Transaction>,
    first_seen: Option<i64>,
) -> DbResult<Applied> {
    let height = block.height;
    let parent = tip(tx)?;
    match (&parent, height) {
        (None, 0) => {}
        (Some((h, hash)), _)
            if *h + 1 == height && block.previous_block_hash.as_deref() == Some(hash.as_str()) => {}
        _ => {
            return Err(DbError::Inconsistent(format!(
                "block {height} {} doesn't extend the index tip {parent:?}",
                block.hash
            )))
        }
    }
    let bits_hex = block.bits.clone().unwrap_or_default();
    let bits = parse_bits(&bits_hex)
        .ok_or_else(|| DbError::Inconsistent(format!("block {height} has bits {bits_hex:?}")))?;
    let work = crate::chain::work_from_bits(bits).ok_or_else(|| {
        DbError::Inconsistent(format!("block {height} has invalid bits {bits_hex}"))
    })?;

    let mut fees = 0i64;
    let mut coinbase_zat = 0i64;
    let mut coinbase_to = "none";
    let mut miner_address = None;
    let mut ironwood_actions = 0u64;
    let mut shielded = 0u32;
    let mut pq3_txs = 0u32;
    let mut noncoinbase = 0u32;
    let mut pq_delta = 0i64;
    let mut txids = Vec::with_capacity(block.tx.len());

    for (idx, t) in block.tx.iter().enumerate() {
        let idx = idx as u32;
        let txid = t.txid.as_str();
        txids.push(t.txid.clone());
        let coinbase = t.vin.iter().any(|i| i.coinbase.is_some());
        // Per-address (received, sent) in this transaction, in a stable order.
        let mut touched: BTreeMap<String, (i64, i64, &'static str)> = BTreeMap::new();

        for o in &t.vout {
            let address = o.script_pub_key.addresses.first().cloned();
            tx.execute(
                "INSERT INTO outputs (txid, n, height, tx_idx, pq, script_type, address, value_zat)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)",
                params![
                    txid,
                    o.n,
                    height,
                    idx,
                    o.script_pub_key.kind,
                    address,
                    o.value_zat
                ],
            )?;
            if let Some(a) = address {
                touched.entry(a).or_insert((0, 0, "transparent")).0 += o.value_zat;
            }
        }
        for o in &t.vpqout {
            tx.execute(
                "INSERT INTO outputs (txid, n, height, tx_idx, pq, alg, key_hash, address, value_zat)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8)",
                params![txid, o.n, height, idx, o.alg, o.key_hash, o.address, o.value_zat],
            )?;
            pq_delta += o.value_zat;
            if let Some(a) = &o.address {
                touched.entry(a.clone()).or_insert((0, 0, "pq3")).0 += o.value_zat;
            }
        }

        let mut public_in = 0i64;
        let mut coinbase_script = None;
        let mut t_in = 0u32;
        for (i, input) in t.vin.iter().enumerate() {
            if let Some(script) = &input.coinbase {
                coinbase_script = Some(script.clone());
                continue;
            }
            let (Some(prev_txid), Some(prev_n)) = (&input.txid, input.vout) else {
                return Err(DbError::Inconsistent(format!(
                    "{txid} has an input without a prevout"
                )));
            };
            t_in += 1;
            let spent = spend(tx, prev_txid, prev_n, false, txid, i as u32, height)?;
            tx.execute(
                "INSERT INTO inputs (txid, pq, idx, height, prev_txid, prev_n) VALUES (?1, 0, ?2, ?3, ?4, ?5)",
                params![txid, i as u32, height, prev_txid, prev_n],
            )?;
            public_in += spent.value_zat;
            if let Some(a) = spent.address {
                touched.entry(a).or_insert((0, 0, "transparent")).1 += spent.value_zat;
            }
        }
        for (i, input) in t.vpqin.iter().enumerate() {
            let spent = spend(tx, &input.txid, input.vout, true, txid, i as u32, height)?;
            tx.execute(
                "INSERT INTO inputs (txid, pq, idx, height, prev_txid, prev_n, alg) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6)",
                params![txid, i as u32, height, input.txid, input.vout, input.alg],
            )?;
            debug_assert!(spent.pq);
            public_in += spent.value_zat;
            pq_delta -= spent.value_zat;
            if let Some(a) = spent.address {
                touched.entry(a).or_insert((0, 0, "pq3")).1 += spent.value_zat;
            }
        }

        let public_out: i64 = t.vout.iter().map(|o| o.value_zat).sum::<i64>()
            + t.vpqout.iter().map(|o| o.value_zat).sum::<i64>();
        let iw = t.ironwood.as_ref();
        let iw_actions = iw.map_or(0, |b| b.actions.count());
        let iw_vb = iw.map_or(0, |b| b.value_balance_zat);
        let orchard = t
            .orchard
            .as_ref()
            .filter(|b| b.actions.count() > 0 || b.value_balance_zat != 0);
        let orchard_vb = orchard.map_or(0, |b| b.value_balance_zat);
        let sapling_vb = t.sapling_value_balance_zat.unwrap_or(0);
        let shielded_vb = iw_vb + orchard_vb + sapling_vb;
        let fee = (!coinbase).then(|| public_in + shielded_vb - public_out);
        let fully_shielded = !coinbase
            && t_in == 0
            && t.vout.is_empty()
            && t.vpqin.is_empty()
            && t.vpqout.is_empty()
            && iw_actions > 0;

        if coinbase {
            coinbase_zat += public_out - shielded_vb;
            let mut kinds = Vec::new();
            if !t.vout.is_empty() {
                kinds.push("transparent");
            }
            if !t.vpqout.is_empty() {
                kinds.push("pq3");
            }
            if iw_vb < 0 || iw_actions > 0 {
                kinds.push("ironwood");
            }
            coinbase_to = match kinds.as_slice() {
                [] => "none",
                [one] => one,
                _ => "mixed",
            };
            let addresses: Vec<&String> = touched.keys().collect();
            miner_address = match (addresses.as_slice(), iw_vb) {
                ([one], 0) => Some((*one).clone()),
                _ => None,
            };
        } else {
            noncoinbase += 1;
            fees += fee.unwrap_or(0);
        }
        ironwood_actions += iw_actions;
        shielded += u32::from(fully_shielded);
        pq3_txs += u32::from(!t.vpqin.is_empty() || !t.vpqout.is_empty());

        tx.execute(
            "INSERT INTO txs (txid, height, idx, size, version, lock_time, expiry_height, coinbase,
                 coinbase_script, fee_zat, public_input_zat, public_output_zat, t_in, t_out, pq_in,
                 pq_out, iw_actions, iw_value_balance, orchard_actions, orchard_value_balance)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                txid,
                height,
                idx,
                t.size.unwrap_or(0),
                t.version,
                t.lock_time,
                t.expiry_height,
                coinbase,
                coinbase_script,
                fee,
                (!coinbase).then_some(public_in),
                public_out,
                t_in,
                t.vout.len() as u32,
                t.vpqin.len() as u32,
                t.vpqout.len() as u32,
                iw_actions,
                iw_vb,
                orchard.map(|b| b.actions.count()),
                orchard.map(|b| b.value_balance_zat),
            ],
        )?;

        for (address, (received, sent, kind)) in touched {
            tx.execute(
                "INSERT INTO address_txs (address, height, tx_idx, txid, received_zat, sent_zat)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![address, height, idx, txid, received, sent],
            )?;
            tx.execute(
                "INSERT INTO addresses (address, kind, balance_zat, received_zat, sent_zat, tx_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1)
                 ON CONFLICT (address) DO UPDATE SET
                    balance_zat = balance_zat + excluded.balance_zat,
                    received_zat = received_zat + excluded.received_zat,
                    sent_zat = sent_zat + excluded.sent_zat,
                    tx_count = tx_count + 1",
                params![address, kind, received - sent, received, sent],
            )?;
        }
    }

    // zebrad's value pools after this block, with its changes.
    let pools: Vec<PoolValue> = block
        .value_pools
        .iter()
        .map(|p| PoolValue {
            id: p.id.clone(),
            value_zat: p.chain_value_zat,
            delta_zat: p.value_delta_zat.unwrap_or(0),
        })
        .collect();
    let ironwood_zat = block
        .value_pools
        .iter()
        .find(|p| p.id == "ironwood")
        .map(|p| p.chain_value_zat);
    let supply = block.chain_supply.as_ref().map(|p| p.chain_value_zat);
    let previous_supply: Option<i64> = match &parent {
        Some((h, _)) => tx.query_row(
            "SELECT supply_zat FROM blocks WHERE height = ?1",
            [h],
            |r| r.get(0),
        )?,
        None => Some(0),
    };
    let issuance = match (supply, previous_supply) {
        (Some(now), Some(before)) => Some(now - before),
        _ => None,
    };
    let previous_pq: i64 = match &parent {
        Some((h, _)) => tx.query_row(
            "SELECT pq3_value_zat FROM blocks WHERE height = ?1",
            [h],
            |r| r.get(0),
        )?,
        None => 0,
    };

    // zebrad's solution rate at this block: this block and up to 120 ancestors.
    let mut headers: Vec<(u128, i64)> = vec![(work, block.time.unwrap_or(0))];
    {
        let mut stmt = tx.prepare_cached(
            "SELECT work, time FROM blocks WHERE height < ?1 ORDER BY height DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![height, SOLUTION_RATE_WINDOW as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (w, t) = row?;
            headers.push((w as u128, t));
        }
    }
    let solps = solution_rate(&headers);

    let summary = BlockSummary {
        height,
        hash: block.hash.clone(),
        time: block.time.unwrap_or(0),
        size: block.size.unwrap_or(0),
        tx_count: block.tx.len() as u32,
        difficulty: block.difficulty.unwrap_or(0.0),
        fees_zat: fees,
        coinbase_zat,
        issuance_zat: issuance,
        coinbase_to: coinbase_to.to_owned(),
        miner_address,
        ironwood_actions,
        shielded_tx_count: shielded,
        pq3_tx_count: pq3_txs,
        first_seen,
    };
    tx.execute(
        "INSERT INTO blocks (height, hash, prev_hash, time, size, version, bits, difficulty,
             merkle_root, work, solps, tx_count, noncoinbase_tx_count, fees_zat, coinbase_zat,
             coinbase_to, miner_address, ironwood_actions, shielded_tx_count, pq3_tx_count,
             supply_zat, issuance_zat, nsm_zat, ironwood_zat, pools, pq3_value_zat, first_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
             ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27)",
        params![
            height,
            summary.hash,
            block.previous_block_hash,
            summary.time,
            summary.size,
            block.version.unwrap_or(0),
            bits_hex,
            summary.difficulty,
            block.merkle_root.clone().unwrap_or_default(),
            i64::try_from(work).unwrap_or(i64::MAX),
            i64::try_from(solps).unwrap_or(i64::MAX),
            summary.tx_count,
            noncoinbase,
            fees,
            coinbase_zat,
            summary.coinbase_to,
            summary.miner_address,
            ironwood_actions,
            shielded,
            pq3_txs,
            supply,
            issuance,
            block.nsm_value_balance.as_ref().map(|p| p.chain_value_zat),
            ironwood_zat,
            serde_json::to_string(&pools).expect("pools serialize"),
            previous_pq + pq_delta,
            first_seen,
        ],
    )?;
    Ok(Applied { summary, txids })
}

/// Removes every block above `fork_height` and undoes what they did. Returns the removed blocks,
/// newest first.
pub fn rollback_to(tx: &Transaction, fork_height: u32) -> DbResult<Vec<(u32, String)>> {
    let removed: Vec<(u32, String)> = {
        let mut stmt =
            tx.prepare("SELECT height, hash FROM blocks WHERE height > ?1 ORDER BY height DESC")?;
        let rows = stmt.query_map([fork_height], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    if removed.is_empty() {
        return Ok(removed);
    }
    // Undo the address totals.
    let changes: HashMap<String, (i64, i64, i64)> = {
        let mut stmt = tx.prepare(
            "SELECT address, SUM(received_zat), SUM(sent_zat), COUNT(*) FROM address_txs
             WHERE height > ?1 GROUP BY address",
        )?;
        let rows = stmt.query_map([fork_height], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (address, (received, sent, count)) in changes {
        tx.execute(
            "UPDATE addresses SET balance_zat = balance_zat - ?1, received_zat = received_zat - ?2,
                 sent_zat = sent_zat - ?3, tx_count = tx_count - ?4 WHERE address = ?5",
            params![received - sent, received, sent, count, address],
        )?;
    }
    tx.execute("DELETE FROM addresses WHERE tx_count <= 0", [])?;
    // Unspend what the removed blocks spent, then remove what they created.
    tx.execute(
        "UPDATE outputs SET spent_txid = NULL, spent_input = NULL, spent_height = NULL
         WHERE spent_height > ?1",
        [fork_height],
    )?;
    for table in ["outputs", "inputs", "address_txs", "txs", "blocks"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE height > ?1"),
            [fork_height],
        )?;
    }
    Ok(removed)
}

/// Records a mempool sample and drops samples older than `keep_s` seconds.
pub fn add_mempool_sample(
    tx: &Transaction,
    time: i64,
    tx_count: u64,
    bytes: u64,
    fees_zat: i64,
    keep_s: i64,
) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO mempool_samples (time, tx_count, bytes, fees_zat) VALUES (?1, ?2, ?3, ?4)",
        params![time, tx_count, bytes, fees_zat],
    )?;
    tx.execute(
        "DELETE FROM mempool_samples WHERE time < ?1",
        [time - keep_s],
    )?;
    Ok(())
}
