//! Read queries on the index for the v2 API (API.md). Each runs inside one read transaction.

use rusqlite::{params, OptionalExtension, Transaction};
use serde::Serialize;
use serde_json::Value;

use crate::{
    db::{block_summary_row, BlockSummary, DbResult, PoolValue, BLOCK_SUMMARY_COLUMNS},
    explorer::alg_name,
};

/// The index's tip block, with what the stats need.
#[derive(Clone, Debug)]
pub struct TipRow {
    pub height: u32,
    pub hash: String,
    pub time: i64,
    pub difficulty: f64,
    pub solps: i64,
    pub supply_zat: Option<i64>,
    pub nsm_zat: Option<i64>,
    pub pools: Vec<PoolValue>,
    pub pq3_value_zat: i64,
    /// When the indexer first saw the tip at the node's tip (EXP2-7).
    pub first_seen: Option<i64>,
}

pub fn tip_row(tx: &Transaction) -> DbResult<Option<TipRow>> {
    let row = tx
        .query_row(
            "SELECT height, hash, time, difficulty, solps, supply_zat, nsm_zat, pools, pq3_value_zat,
                 first_seen
             FROM blocks ORDER BY height DESC LIMIT 1",
            [],
            |r| {
                Ok((
                    TipRow {
                        height: r.get(0)?,
                        hash: r.get(1)?,
                        time: r.get(2)?,
                        difficulty: r.get(3)?,
                        solps: r.get(4)?,
                        supply_zat: r.get(5)?,
                        nsm_zat: r.get(6)?,
                        pools: Vec::new(),
                        pq3_value_zat: r.get(8)?,
                        first_seen: r.get(9)?,
                    },
                    r.get::<_, String>(7)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(mut tip, pools)| {
        tip.pools = serde_json::from_str(&pools).unwrap_or_default();
        tip
    }))
}

pub fn genesis_hash(tx: &Transaction) -> DbResult<Option<String>> {
    Ok(tx
        .query_row("SELECT hash FROM blocks WHERE height = 0", [], |r| r.get(0))
        .optional()?)
}

/// Mean block interval over the last `window` intervals ending at `height`.
pub fn block_time_avg(tx: &Transaction, height: u32, window: u32) -> DbResult<Option<f64>> {
    let from = height.saturating_sub(window);
    if from == height {
        return Ok(None);
    }
    let times: Option<(i64, i64)> = tx
        .query_row(
            "SELECT (SELECT time FROM blocks WHERE height = ?1), (SELECT time FROM blocks WHERE height = ?2)",
            params![from, height],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(times.map(|(a, b)| (b - a) as f64 / f64::from(height - from)))
}

/// Blocks below `before` (exclusive), newest first.
pub fn blocks(tx: &Transaction, before: Option<u32>, limit: u32) -> DbResult<Vec<BlockSummary>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {BLOCK_SUMMARY_COLUMNS} FROM blocks WHERE height < ?1 ORDER BY height DESC LIMIT ?2"
    ))?;
    let before = before.map_or(i64::MAX, i64::from);
    let rows = stmt.query_map(params![before, limit], block_summary_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A transaction as listed (API.md §2 "Transaction summary").
#[derive(Clone, Debug, Serialize)]
pub struct TxSummary {
    pub txid: String,
    pub index: u32,
    pub coinbase: bool,
    pub size: u64,
    pub fee_zat: Option<i64>,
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

const TX_SUMMARY_COLUMNS: &str =
    "txid, idx, coinbase, size, fee_zat, t_in, t_out, pq_in, pq_out, iw_actions, iw_value_balance, public_output_zat";

fn tx_summary_row(r: &rusqlite::Row) -> rusqlite::Result<TxSummary> {
    let coinbase: bool = r.get(2)?;
    let (t_in, t_out, pq_in, pq_out): (u32, u32, u32, u32) =
        (r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?);
    let iw_actions: u64 = r.get(9)?;
    Ok(TxSummary {
        txid: r.get(0)?,
        index: r.get(1)?,
        coinbase,
        size: r.get(3)?,
        fee_zat: r.get(4)?,
        transparent_inputs: t_in,
        transparent_outputs: t_out,
        pq3_inputs: pq_in,
        pq3_outputs: pq_out,
        ironwood_actions: iw_actions,
        ironwood_value_balance_zat: r.get(10)?,
        public_output_zat: r.get(11)?,
        fully_shielded: !coinbase && t_in + t_out + pq_in + pq_out == 0 && iw_actions > 0,
        has_pq3: pq_in + pq_out > 0,
    })
}

/// Transactions of the block at `height` after position `after` (exclusive), in block order.
pub fn block_txs(
    tx: &Transaction,
    height: u32,
    after: Option<u32>,
    limit: u32,
) -> DbResult<Vec<TxSummary>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {TX_SUMMARY_COLUMNS} FROM txs WHERE height = ?1 AND idx > ?2 ORDER BY idx LIMIT ?3"
    ))?;
    let after = after.map_or(-1, i64::from);
    let rows = stmt.query_map(params![height, after, limit], tx_summary_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn height_of_hash(tx: &Transaction, hash: &str) -> DbResult<Option<u32>> {
    Ok(tx
        .query_row("SELECT height FROM blocks WHERE hash = ?1", [hash], |r| {
            r.get(0)
        })
        .optional()?)
}

/// What the block page adds to a summary.
#[derive(Clone, Debug)]
pub struct BlockExtra {
    pub version: u32,
    pub bits: String,
    pub merkle_root: String,
    pub previous_block_hash: Option<String>,
    pub next_block_hash: Option<String>,
    pub hashrate_sols: i64,
    pub supply_zat: Option<i64>,
    pub pools: Vec<PoolValue>,
    pub nsm_zat: Option<i64>,
    pub pq3_value_zat: i64,
}

pub fn block(tx: &Transaction, height: u32) -> DbResult<Option<(BlockSummary, BlockExtra)>> {
    let summary = crate::db::block_summary(tx, height)?;
    let Some(summary) = summary else {
        return Ok(None);
    };
    let extra = tx.query_row(
        "SELECT version, bits, merkle_root, prev_hash, solps, supply_zat, pools, nsm_zat, pq3_value_zat,
             (SELECT hash FROM blocks WHERE height = ?1 + 1)
         FROM blocks WHERE height = ?1",
        [height],
        |r| {
            Ok(BlockExtra {
                version: r.get(0)?,
                bits: r.get(1)?,
                merkle_root: r.get(2)?,
                previous_block_hash: r.get(3)?,
                hashrate_sols: r.get(4)?,
                supply_zat: r.get(5)?,
                pools: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                nsm_zat: r.get(7)?,
                pq3_value_zat: r.get(8)?,
                next_block_hash: r.get(9)?,
            })
        },
    )?;
    Ok(Some((summary, extra)))
}

#[derive(Clone, Debug, Serialize)]
pub struct SpentBy {
    pub txid: String,
    pub input_index: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct InputView {
    pub index: u32,
    pub coinbase: Option<String>,
    pub prev_txid: Option<String>,
    pub prev_index: Option<u32>,
    pub address: Option<String>,
    pub value_zat: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OutputView {
    pub index: u32,
    #[serde(rename = "type")]
    pub kind: String,
    pub address: Option<String>,
    pub value_zat: i64,
    pub spent_by: Option<SpentBy>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PqInputView {
    pub index: u32,
    pub prev_txid: String,
    pub prev_index: u32,
    pub alg: u8,
    pub alg_name: &'static str,
    pub key_hash: Option<String>,
    pub address: Option<String>,
    pub value_zat: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PqOutputView {
    pub index: u32,
    pub alg: u8,
    pub alg_name: &'static str,
    pub key_hash: String,
    pub address: Option<String>,
    pub value_zat: i64,
    pub spent_by: Option<SpentBy>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShieldedView {
    pub actions: u64,
    pub value_balance_zat: i64,
}

/// API.md `GET /api/v2/tx/{txid}`.
#[derive(Clone, Debug, Serialize)]
pub struct TxDetail {
    pub txid: String,
    pub status: &'static str,
    pub height: Option<u32>,
    pub block_hash: Option<String>,
    pub index: Option<u32>,
    pub confirmations: u32,
    pub time: Option<i64>,
    pub size: u64,
    pub version: Option<u32>,
    pub lock_time: Option<u32>,
    pub expiry_height: Option<u32>,
    pub coinbase: bool,
    pub fee_zat: Option<i64>,
    pub public_input_zat: Option<i64>,
    pub public_output_zat: i64,
    pub inputs: Vec<InputView>,
    pub outputs: Vec<OutputView>,
    pub pq3_inputs: Vec<PqInputView>,
    pub pq3_outputs: Vec<PqOutputView>,
    pub ironwood: ShieldedView,
    pub fully_shielded: bool,
    pub has_pq3: bool,
}

/// An output as stored: `(address, value, alg, key_hash, script_type)`.
pub type StoredOutput = (
    Option<String>,
    i64,
    Option<u8>,
    Option<String>,
    Option<String>,
);

pub fn output(tx: &Transaction, txid: &str, n: u32) -> DbResult<Option<StoredOutput>> {
    Ok(tx
        .query_row(
            "SELECT address, value_zat, alg, key_hash, script_type FROM outputs WHERE txid = ?1 AND n = ?2",
            params![txid, n],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?)
}

/// A mined transaction from the index, with confirmations relative to `tip`.
pub fn tx_detail(tx: &Transaction, txid: &str, tip: u32) -> DbResult<Option<TxDetail>> {
    #[allow(clippy::type_complexity)]
    let row: Option<(u32, u32, u64, Option<u32>, Option<u32>, Option<u32>, bool, Option<String>, Option<i64>, Option<i64>, i64, u64, i64, String, i64)> = tx
        .query_row(
            "SELECT t.height, t.idx, t.size, t.version, t.lock_time, t.expiry_height, t.coinbase,
                 t.coinbase_script, t.fee_zat, t.public_input_zat, t.public_output_zat, t.iw_actions,
                 t.iw_value_balance, b.hash, b.time
             FROM txs t JOIN blocks b ON b.height = t.height WHERE t.txid = ?1",
            [txid],
            |r| {
                Ok((
                    r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?,
                    r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?,
                ))
            },
        )
        .optional()?;
    let Some((
        height,
        idx,
        size,
        version,
        lock_time,
        expiry_height,
        coinbase,
        coinbase_script,
        fee,
        public_in,
        public_out,
        iw_actions,
        iw_vb,
        block_hash,
        time,
    )) = row
    else {
        return Ok(None);
    };

    let spent_by = |r: &rusqlite::Row, at: usize| -> rusqlite::Result<Option<SpentBy>> {
        Ok(match r.get::<_, Option<String>>(at)? {
            Some(txid) => Some(SpentBy {
                txid,
                input_index: r.get(at + 1)?,
                height: r.get(at + 2)?,
            }),
            None => None,
        })
    };
    let mut inputs = Vec::new();
    if coinbase {
        inputs.push(InputView {
            index: 0,
            coinbase: coinbase_script,
            prev_txid: None,
            prev_index: None,
            address: None,
            value_zat: None,
        });
    }
    let mut pq3_inputs = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT i.pq, i.idx, i.prev_txid, i.prev_n, i.alg, o.address, o.value_zat, o.key_hash
             FROM inputs i LEFT JOIN outputs o ON o.txid = i.prev_txid AND o.n = i.prev_n
             WHERE i.txid = ?1 ORDER BY i.pq, i.idx",
        )?;
        let mut rows = stmt.query([txid])?;
        while let Some(r) = rows.next()? {
            let pq: bool = r.get(0)?;
            if pq {
                let alg: u8 = r.get::<_, Option<u8>>(4)?.unwrap_or(0);
                pq3_inputs.push(PqInputView {
                    index: r.get(1)?,
                    prev_txid: r.get(2)?,
                    prev_index: r.get(3)?,
                    alg,
                    alg_name: alg_name(alg),
                    key_hash: r.get(7)?,
                    address: r.get(5)?,
                    value_zat: r.get(6)?,
                });
            } else {
                inputs.push(InputView {
                    index: r.get(1)?,
                    coinbase: None,
                    prev_txid: Some(r.get(2)?),
                    prev_index: Some(r.get(3)?),
                    address: r.get(5)?,
                    value_zat: r.get(6)?,
                });
            }
        }
    }
    let mut outputs = Vec::new();
    let mut pq3_outputs = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT n, pq, script_type, alg, key_hash, address, value_zat, spent_txid, spent_input, spent_height
             FROM outputs WHERE txid = ?1 ORDER BY n",
        )?;
        let mut rows = stmt.query([txid])?;
        while let Some(r) = rows.next()? {
            let pq: bool = r.get(1)?;
            if pq {
                let alg: u8 = r.get::<_, Option<u8>>(3)?.unwrap_or(0);
                pq3_outputs.push(PqOutputView {
                    index: r.get(0)?,
                    alg,
                    alg_name: alg_name(alg),
                    key_hash: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    address: r.get(5)?,
                    value_zat: r.get(6)?,
                    spent_by: spent_by(r, 7)?,
                });
            } else {
                outputs.push(OutputView {
                    index: r.get(0)?,
                    kind: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    address: r.get(5)?,
                    value_zat: r.get(6)?,
                    spent_by: spent_by(r, 7)?,
                });
            }
        }
    }
    let t_in = inputs.iter().filter(|i| i.coinbase.is_none()).count();
    let has_pq3 = !pq3_inputs.is_empty() || !pq3_outputs.is_empty();
    Ok(Some(TxDetail {
        txid: txid.to_owned(),
        status: "mined",
        height: Some(height),
        block_hash: Some(block_hash),
        index: Some(idx),
        confirmations: tip.checked_sub(height).map_or(0, |d| d + 1),
        time: Some(time),
        size,
        version,
        lock_time,
        expiry_height,
        coinbase,
        fee_zat: fee,
        public_input_zat: public_in,
        public_output_zat: public_out,
        fully_shielded: !coinbase && t_in == 0 && outputs.is_empty() && !has_pq3 && iw_actions > 0,
        has_pq3,
        inputs,
        outputs,
        pq3_inputs,
        pq3_outputs,
        ironwood: ShieldedView {
            actions: iw_actions,
            value_balance_zat: iw_vb,
        },
    }))
}

pub fn tx_exists(tx: &Transaction, txid: &str) -> DbResult<bool> {
    Ok(tx
        .query_row("SELECT 1 FROM txs WHERE txid = ?1", [txid], |_| Ok(()))
        .optional()?
        .is_some())
}

#[derive(Clone, Debug, Serialize)]
pub struct Seen {
    pub height: u32,
    pub time: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AddressSummary {
    pub address: String,
    pub kind: &'static str,
    pub balance_zat: i64,
    pub received_zat: i64,
    pub sent_zat: i64,
    pub tx_count: u64,
    pub utxo_count: u64,
    pub first_seen: Option<Seen>,
    pub last_seen: Option<Seen>,
}

/// Whether the index has seen `address`.
pub fn address_known(tx: &Transaction, address: &str) -> DbResult<bool> {
    Ok(tx
        .query_row(
            "SELECT 1 FROM addresses WHERE address = ?1",
            [address],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn address_summary(
    tx: &Transaction,
    address: &str,
    kind: &'static str,
) -> DbResult<AddressSummary> {
    let totals: Option<(i64, i64, i64, u64)> = tx
        .query_row(
            "SELECT balance_zat, received_zat, sent_zat, tx_count FROM addresses WHERE address = ?1",
            [address],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (balance, received, sent, tx_count) = totals.unwrap_or((0, 0, 0, 0));
    let utxo_count: u64 = tx.query_row(
        "SELECT COUNT(*) FROM outputs WHERE address = ?1 AND spent_txid IS NULL",
        [address],
        |r| r.get(0),
    )?;
    let seen = |order: &str| -> DbResult<Option<Seen>> {
        Ok(tx
            .query_row(
                &format!(
                    "SELECT a.height, b.time FROM address_txs a JOIN blocks b ON b.height = a.height
                     WHERE a.address = ?1 ORDER BY a.height {order}, a.tx_idx {order} LIMIT 1"
                ),
                [address],
                |r| {
                    Ok(Seen {
                        height: r.get(0)?,
                        time: r.get(1)?,
                    })
                },
            )
            .optional()?)
    };
    Ok(AddressSummary {
        address: address.to_owned(),
        kind,
        balance_zat: balance,
        received_zat: received,
        sent_zat: sent,
        tx_count,
        utxo_count,
        first_seen: seen("ASC")?,
        last_seen: seen("DESC")?,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct AddressTx {
    pub txid: String,
    pub height: u32,
    pub index: u32,
    pub time: i64,
    pub received_zat: i64,
    pub sent_zat: i64,
    pub delta_zat: i64,
    pub balance_zat: i64,
}

/// An address's transactions before `(height, index)` (exclusive), newest first, with the balance
/// after each.
pub fn address_txs(
    tx: &Transaction,
    address: &str,
    before: Option<(u32, u32)>,
    limit: u32,
) -> DbResult<Vec<AddressTx>> {
    let (bh, bi) = before.map_or((i64::MAX, i64::MAX), |(h, i)| (i64::from(h), i64::from(i)));
    let balance: i64 = tx
        .query_row(
            "SELECT balance_zat FROM addresses WHERE address = ?1",
            [address],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    // What the newer transactions (not on this page) changed.
    let newer: i64 = tx.query_row(
        "SELECT COALESCE(SUM(received_zat - sent_zat), 0) FROM address_txs
         WHERE address = ?1 AND (height > ?2 OR (height = ?2 AND tx_idx >= ?3))",
        params![address, bh, bi],
        |r| r.get(0),
    )?;
    let mut stmt = tx.prepare_cached(
        "SELECT a.txid, a.height, a.tx_idx, b.time, a.received_zat, a.sent_zat
         FROM address_txs a JOIN blocks b ON b.height = a.height
         WHERE a.address = ?1 AND (a.height < ?2 OR (a.height = ?2 AND a.tx_idx < ?3))
         ORDER BY a.height DESC, a.tx_idx DESC LIMIT ?4",
    )?;
    let mut after = balance - newer;
    let rows = stmt.query_map(params![address, bh, bi, limit], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, u32>(1)?,
            r.get::<_, u32>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (txid, height, index, time, received, sent) = row?;
        out.push(AddressTx {
            txid,
            height,
            index,
            time,
            received_zat: received,
            sent_zat: sent,
            delta_zat: received - sent,
            balance_zat: after,
        });
        after -= received - sent;
    }
    Ok(out)
}

#[derive(Clone, Debug, Serialize)]
pub struct Utxo {
    pub txid: String,
    pub index: u32,
    pub height: u32,
    pub value_zat: i64,
    #[serde(skip)]
    pub tx_idx: u32,
}

/// Unspent outputs of an address before `(height, tx_idx, n)` (exclusive), newest first.
pub fn address_utxos(
    tx: &Transaction,
    address: &str,
    before: Option<(u32, u32, u32)>,
    limit: u32,
) -> DbResult<Vec<Utxo>> {
    let (bh, bi, bn) = before.map_or((i64::MAX, 0, 0), |(h, i, n)| {
        (i64::from(h), i64::from(i), i64::from(n))
    });
    let mut stmt = tx.prepare_cached(
        "SELECT txid, n, height, value_zat, tx_idx FROM outputs
         WHERE address = ?1 AND spent_txid IS NULL
           AND (height < ?2 OR (height = ?2 AND (tx_idx < ?3 OR (tx_idx = ?3 AND n < ?4))))
         ORDER BY height DESC, tx_idx DESC, n DESC LIMIT ?5",
    )?;
    let rows = stmt.query_map(params![address, bh, bi, bn, limit], |r| {
        Ok(Utxo {
            txid: r.get(0)?,
            index: r.get(1)?,
            height: r.get(2)?,
            value_zat: r.get(3)?,
            tx_idx: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `[time, height, balance]` after each transaction of an address, oldest first, sampled down to
/// at most `max_points` (always keeping the last). Returns the points and whether it sampled.
/// `(time, height, balance)`.
pub type BalancePoint = (i64, u32, i64);

pub fn balance_history(
    tx: &Transaction,
    address: &str,
    max_points: usize,
) -> DbResult<(Vec<BalancePoint>, bool)> {
    let count: usize = tx
        .query_row(
            "SELECT tx_count FROM addresses WHERE address = ?1",
            [address],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0) as usize;
    let stride = count.div_ceil(max_points.max(1)).max(1);
    let mut stmt = tx.prepare_cached(
        "SELECT b.time, a.height, a.received_zat - a.sent_zat FROM address_txs a
         JOIN blocks b ON b.height = a.height WHERE a.address = ?1 ORDER BY a.height, a.tx_idx",
    )?;
    let mut rows = stmt.query([address])?;
    let mut balance = 0i64;
    let mut points = Vec::new();
    let mut i = 0usize;
    let mut last = None;
    while let Some(r) = rows.next()? {
        balance += r.get::<_, i64>(2)?;
        let point = (r.get::<_, i64>(0)?, r.get::<_, u32>(1)?, balance);
        // Keep every stride-th point counted from the end, so the last is always kept.
        if count.saturating_sub(1 + i) % stride == 0 {
            points.push(point);
            last = None;
        } else {
            last = Some(point);
        }
        i += 1;
    }
    if let Some(point) = last {
        points.push(point);
    }
    Ok((points, stride > 1))
}

/// How a chart series combines a bucket's blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggregate {
    Mean,
    Sum,
    Last,
}

impl Aggregate {
    pub fn name(self) -> &'static str {
        match self {
            Aggregate::Mean => "mean",
            Aggregate::Sum => "sum",
            Aggregate::Last => "last",
        }
    }
}

/// A chart series (API.md `GET /api/v2/charts`).
pub struct Series {
    pub id: &'static str,
    pub title: &'static str,
    pub unit: &'static str,
    pub aggregate: Aggregate,
    /// The SQL expression over `blocks` (or `mempool_samples` for the mempool).
    expr: &'static str,
}

pub const SERIES: &[Series] = &[
    Series {
        id: "block_time",
        title: "Block time",
        unit: "s",
        aggregate: Aggregate::Mean,
        expr: "",
    },
    Series {
        id: "difficulty",
        title: "Difficulty",
        unit: "difficulty",
        aggregate: Aggregate::Mean,
        expr: "difficulty",
    },
    Series {
        id: "hashrate",
        title: "Hash rate",
        unit: "sol/s",
        aggregate: Aggregate::Mean,
        expr: "solps",
    },
    Series {
        id: "transactions",
        title: "Transactions",
        unit: "tx",
        aggregate: Aggregate::Sum,
        expr: "tx_count",
    },
    Series {
        id: "fees",
        title: "Fees",
        unit: "zat",
        aggregate: Aggregate::Sum,
        expr: "fees_zat",
    },
    Series {
        id: "ironwood_pool",
        title: "Ironwood pool",
        unit: "zat",
        aggregate: Aggregate::Last,
        expr: "ironwood_zat",
    },
    Series {
        id: "shielded_share",
        title: "Fully shielded transactions",
        unit: "fraction",
        aggregate: Aggregate::Mean,
        expr: "",
    },
    Series {
        id: "shielded_transactions",
        title: "Fully shielded transactions",
        unit: "tx",
        aggregate: Aggregate::Sum,
        expr: "shielded_tx_count",
    },
    Series {
        id: "noncoinbase_transactions",
        title: "Non-coinbase transactions",
        unit: "tx",
        aggregate: Aggregate::Sum,
        expr: "noncoinbase_tx_count",
    },
    Series {
        id: "pq3_value",
        title: "Value in PQ3 outputs",
        unit: "zat",
        aggregate: Aggregate::Last,
        expr: "pq3_value_zat",
    },
    Series {
        id: "pq3_transactions",
        title: "PQ3 transactions",
        unit: "tx",
        aggregate: Aggregate::Sum,
        expr: "pq3_tx_count",
    },
    Series {
        id: "supply",
        title: "Supply",
        unit: "zat",
        aggregate: Aggregate::Last,
        expr: "supply_zat",
    },
    Series {
        id: "issuance",
        title: "Issuance",
        unit: "zat",
        aggregate: Aggregate::Sum,
        expr: "issuance_zat",
    },
    Series {
        id: "mempool",
        title: "Mempool",
        unit: "tx",
        aggregate: Aggregate::Last,
        expr: "",
    },
];

pub fn series(id: &str) -> Option<&'static Series> {
    SERIES.iter().find(|s| s.id == id)
}

/// The first and last block times (for choosing buckets).
pub fn time_span(tx: &Transaction) -> DbResult<Option<(i64, i64)>> {
    Ok(
        tx.query_row("SELECT MIN(time), MAX(time) FROM blocks", [], |r| {
            Ok(r.get::<_, Option<i64>>(0)?.zip(r.get::<_, Option<i64>>(1)?))
        })?,
    )
}

fn json_number(v: rusqlite::types::Value) -> Value {
    match v {
        rusqlite::types::Value::Integer(i) => Value::from(i),
        rusqlite::types::Value::Real(f) if f.is_finite() => Value::from(f),
        _ => Value::Null,
    }
}

/// The points of `series` from `start` (inclusive, block time) up to `end`, in buckets of
/// `bucket` seconds.
pub fn chart(
    tx: &Transaction,
    series: &Series,
    start: i64,
    end: i64,
    bucket: i64,
) -> DbResult<Vec<(i64, Value)>> {
    let sql = match (series.id, series.aggregate) {
        ("block_time", _) => "SELECT t, AVG(dt) FROM (
                SELECT (time / ?3) * ?3 AS t, time, time - LAG(time) OVER (ORDER BY height) AS dt FROM blocks
                WHERE height >= COALESCE((SELECT MIN(height) FROM blocks WHERE time >= ?1), 1) - 1)
             WHERE dt IS NOT NULL AND time >= ?1 AND time <= ?2 GROUP BY t ORDER BY t"
            .to_owned(),
        ("shielded_share", _) => "SELECT (time / ?3) * ?3 AS t,
                CASE WHEN SUM(noncoinbase_tx_count) = 0 THEN NULL
                     ELSE CAST(SUM(shielded_tx_count) AS REAL) / SUM(noncoinbase_tx_count) END
             FROM blocks WHERE time >= ?1 AND time <= ?2 GROUP BY t ORDER BY t"
            .to_owned(),
        ("mempool", _) => "SELECT t, tx_count FROM (
                SELECT (time / ?3) * ?3 AS t, tx_count, ROW_NUMBER() OVER (PARTITION BY time / ?3 ORDER BY time DESC) AS rn
                FROM mempool_samples WHERE time >= ?1 AND time <= ?2) WHERE rn = 1 ORDER BY t"
            .to_owned(),
        (_, Aggregate::Last) => format!(
            "SELECT t, v FROM (
                SELECT (time / ?3) * ?3 AS t, {e} AS v, ROW_NUMBER() OVER (PARTITION BY time / ?3 ORDER BY height DESC) AS rn
                FROM blocks WHERE time >= ?1 AND time <= ?2) WHERE rn = 1 ORDER BY t",
            e = series.expr
        ),
        (_, aggregate) => format!(
            "SELECT (time / ?3) * ?3 AS t, {f}({e}) FROM blocks WHERE time >= ?1 AND time <= ?2 GROUP BY t ORDER BY t",
            f = if aggregate == Aggregate::Sum { "SUM" } else { "AVG" },
            e = series.expr
        ),
    };
    let mut stmt = tx.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![start, end, bucket], |r| {
        Ok((r.get::<_, i64>(0)?, json_number(r.get(1)?)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The last block's `(solps, difficulty)` per bucket, for the website's history.
pub fn website_history(
    tx: &Transaction,
    start: i64,
    bucket: i64,
) -> DbResult<Vec<(i64, i64, f64)>> {
    let mut stmt = tx.prepare_cached(
        "SELECT t, solps, difficulty FROM (
            SELECT (time / ?2) * ?2 AS t, solps, difficulty,
                   ROW_NUMBER() OVER (PARTITION BY time / ?2 ORDER BY height DESC) AS rn
            FROM blocks WHERE time >= ?1) WHERE rn = 1 ORDER BY t",
    )?;
    let rows = stmt.query_map(params![start, bucket], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
