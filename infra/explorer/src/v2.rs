//! The v2 JSON API (API.md §3), served from the SQLite index.
//!
//! Every handler reads one snapshot of the index; only an address's checksum (`validateaddress`,
//! for addresses the index hasn't seen), a mempool transaction's details (`getrawtransaction`) and
//! the reward come from zebrad, through the fixed method list. Every input is classified and
//! bounded before use.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{rejection::QueryRejection, Path, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    chain::{Schedule, MAX_SUPPLY_ZAT, SOLUTION_RATE_WINDOW, TARGET_SPACING_S},
    db::{BlockSummary, DbError},
    explorer::{self, Explorer, ExplorerError},
    indexer::{now, MempoolTx, Shared},
    model,
    queries::{self, AddressSummary, AddressTx, TxDetail, TxSummary, Utxo},
    query::{classify, Query as Classified, MAX_INPUT_LEN},
    rpc::Method,
    units::{tcsh_number, utc},
};

/// Live data (API.md §1 Caching).
pub const LIVE_MAX_AGE: u32 = 5;
/// Charts and the supply schedule.
pub const CHART_MAX_AGE: u32 = 60;
/// Transactions listed in a block response.
pub const BLOCK_TXS_SHOWN: u32 = 50;
/// Latest blocks in the stats.
pub const LATEST_BLOCKS: u32 = 10;
/// Balance-history points.
pub const MAX_BALANCE_POINTS: usize = 500;
/// Previous transactions fetched for a mempool transaction's input values.
pub const MAX_MEMPOOL_PREVOUT_LOOKUPS: usize = 32;

/// An API error (API.md §1 Errors).
#[derive(Debug)]
pub enum ApiError {
    InvalidInput(String),
    Refused(String),
    NotFound,
    NodeUnavailable,
    Unavailable(String),
}

impl ApiError {
    pub fn parts(&self) -> (StatusCode, &'static str, String) {
        match self {
            ApiError::InvalidInput(m) => (StatusCode::BAD_REQUEST, "invalid_input", m.clone()),
            ApiError::Refused(m) => (StatusCode::BAD_REQUEST, "refused", m.clone()),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found", "Not found.".into()),
            ApiError::NodeUnavailable => (
                StatusCode::BAD_GATEWAY,
                "node_unavailable",
                "The explorer can't reach its node right now. Try again shortly.".into(),
            ),
            ApiError::Unavailable(m) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable", m.clone()),
        }
    }
}

/// The JSON error body with its headers.
pub fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.parts();
        error_response(status, code, &message)
    }
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        tracing::warn!(error = %e, "index read failed");
        ApiError::Unavailable("The index is unavailable right now. Try again shortly.".into())
    }
}

impl From<ExplorerError> for ApiError {
    fn from(e: ExplorerError) -> Self {
        match e {
            ExplorerError::Refused(m) => ApiError::Refused(m),
            ExplorerError::NotFound => ApiError::NotFound,
            ExplorerError::Unavailable(source) => {
                tracing::warn!(error = %source, "node request failed");
                ApiError::NodeUnavailable
            }
        }
    }
}

impl From<QueryRejection> for ApiError {
    fn from(_: QueryRejection) -> Self {
        ApiError::InvalidInput("Malformed query string.".into())
    }
}

type ApiResult = Result<Response, ApiError>;

fn json_ok<T: Serialize>(value: T, max_age: u32) -> ApiResult {
    Ok((
        [(
            header::CACHE_CONTROL,
            HeaderValue::from_str(&format!("public, max-age={max_age}")).expect("ascii"),
        )],
        Json(value),
    )
        .into_response())
}

/// A chart response with the tip height it was computed at and when.
type CachedChart = (u32, Instant, Value);

/// A spent output's `(address, value, key hash)`, keyed by `(txid, n)`.
type Prevouts = HashMap<(String, u32), (Option<String>, i64, Option<String>)>;

/// State of the v2 API.
pub struct V2 {
    pub shared: Arc<Shared>,
    pub explorer: Arc<Explorer>,
    /// `(series, range)` → `(tip height, when, response)`.
    charts: Mutex<HashMap<(String, String), CachedChart>>,
}

impl V2 {
    pub fn new(shared: Arc<Shared>, explorer: Arc<Explorer>) -> Self {
        Self {
            shared,
            explorer,
            charts: Mutex::default(),
        }
    }
}

type St = State<Arc<V2>>;

pub fn routes(v2: Arc<V2>) -> Router {
    Router::new()
        .route("/api/v2/stats", get(stats))
        .route("/api/v2/blocks", get(blocks))
        .route("/api/v2/block/{id}", get(block))
        .route("/api/v2/block/{id}/transactions", get(block_transactions))
        .route("/api/v2/tx/{txid}", get(transaction))
        .route("/api/v2/address/{address}", get(address))
        .route(
            "/api/v2/address/{address}/transactions",
            get(address_transactions),
        )
        .route("/api/v2/address/{address}/utxos", get(address_utxos))
        .route(
            "/api/v2/address/{address}/balance-history",
            get(balance_history),
        )
        .route("/api/v2/mempool", get(mempool))
        .route("/api/v2/charts", get(charts))
        .route("/api/v2/charts/{series}", get(chart))
        .route("/api/v2/supply", get(supply))
        .route("/api/v2/search", get(search))
        .route("/api/v2/health", get(health))
        .route("/api/v2/website/stats.json", get(website_stats))
        .with_state(v2)
}

/// `/api/v2/*` when the server runs without an index.
pub async fn disabled() -> Response {
    ApiError::Unavailable("The v2 API is not enabled on this server.".into()).into_response()
}

pub async fn not_found() -> Response {
    ApiError::NotFound.into_response()
}

#[derive(Deserialize)]
struct ListQuery {
    cursor: Option<String>,
    limit: Option<String>,
    range: Option<String>,
    q: Option<String>,
}

fn limit(q: &ListQuery, default: u32, max: u32) -> Result<u32, ApiError> {
    match &q.limit {
        None => Ok(default),
        Some(s) => match s.parse::<u32>() {
            Ok(n) if (1..=max).contains(&n) => Ok(n),
            _ => Err(ApiError::InvalidInput(format!(
                "limit must be from 1 to {max}."
            ))),
        },
    }
}

/// Parses a cursor of `N` dot-separated integers.
fn cursor<const N: usize>(q: &ListQuery) -> Result<Option<[u32; N]>, ApiError> {
    let Some(s) = &q.cursor else { return Ok(None) };
    let bad = || ApiError::InvalidInput("Invalid cursor.".into());
    if s.len() > 40 {
        return Err(bad());
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != N {
        return Err(bad());
    }
    let mut out = [0u32; N];
    for (slot, part) in out.iter_mut().zip(parts) {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        *slot = part.parse().map_err(|_| bad())?;
    }
    Ok(Some(out))
}

fn bounded(input: &str) -> Result<&str, ApiError> {
    if input.len() > MAX_INPUT_LEN {
        Err(ApiError::InvalidInput("That input is too long.".into()))
    } else {
        Ok(input)
    }
}

fn tcsh(zat: i64) -> String {
    tcsh_number(zat)
}

// ------------------------------------------------------------------------------------------------
// Stats

#[derive(Clone, Debug, Serialize)]
pub struct IndexView {
    pub height: u32,
    pub hash: String,
    pub node_height: Option<u32>,
    pub synced: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TipView {
    pub height: u32,
    pub hash: String,
    pub time: i64,
    pub seen: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MempoolTotals {
    pub tx_count: u64,
    pub bytes: u64,
    pub fees_zat: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Reward {
    pub current_zat: Option<i64>,
    pub current_tcsh: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Halving {
    pub index: u32,
    pub next_height: u64,
    pub blocks_remaining: u64,
    pub next_reward_zat: i64,
    pub target_spacing_s: i64,
    pub estimated_time: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SupplyView {
    pub circulating_zat: i64,
    pub circulating_tcsh: String,
    pub max_zat: i64,
    pub max_tcsh: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PoolView {
    pub id: String,
    pub name: String,
    pub status: explorer::PoolStatus,
    pub value_zat: i64,
    pub value_tcsh: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ValueView {
    pub value_zat: i64,
    pub value_tcsh: String,
}

impl ValueView {
    fn of(zat: i64) -> Self {
        Self {
            value_zat: zat,
            value_tcsh: tcsh(zat),
        }
    }
}

/// API.md `GET /api/v2/stats`.
#[derive(Clone, Debug, Serialize)]
pub struct Stats {
    pub network: String,
    pub chain: &'static str,
    pub ticker: &'static str,
    pub updated: i64,
    pub index: IndexView,
    pub tip: TipView,
    pub difficulty: f64,
    pub hashrate_sols: i64,
    pub block_time_avg_s: Option<f64>,
    pub mempool: MempoolTotals,
    pub reward: Reward,
    pub halving: Halving,
    pub supply: SupplyView,
    pub pools: Vec<PoolView>,
    pub pq3: ValueView,
    pub nsm: ValueView,
    pub shielded_share: Option<f64>,
    pub latest_blocks: Vec<BlockSummary>,
}

pub fn network_name(shared: &Shared) -> String {
    shared.network.name().to_ascii_lowercase()
}

fn no_blocks() -> ApiError {
    ApiError::Unavailable("The index has no blocks yet.".into())
}

/// Builds the stats object (also used by the live feed and the website stats).
pub async fn build_stats(shared: &Shared, latest: u32) -> Result<Stats, ApiError> {
    let (tip, latest_blocks, block_time) = shared
        .db
        .read(move |tx| {
            let Some(tip) = queries::tip_row(tx)? else {
                return Ok(None);
            };
            let latest = queries::blocks(tx, None, latest)?;
            let avg = queries::block_time_avg(tx, tip.height, SOLUTION_RATE_WINDOW as u32)?;
            Ok(Some((tip, latest, avg)))
        })
        .await?
        .ok_or_else(no_blocks)?;
    let live = shared.live();
    let schedule = Schedule::of(shared.network);
    let next = schedule.next_halving(tip.height);
    let remaining = next - u64::from(tip.height);
    let halving_index = schedule.halving_index(tip.height);
    let supply = tip.supply_zat.unwrap_or(0);
    let ironwood = tip
        .pools
        .iter()
        .find(|p| p.id == "ironwood")
        .map_or(0, |p| p.value_zat);
    let value_pools: Vec<model::ValuePool> = tip
        .pools
        .iter()
        .map(|p| model::ValuePool {
            id: p.id.clone(),
            chain_value_zat: p.value_zat,
            value_delta_zat: None,
        })
        .collect();
    let reward = live
        .reward
        .filter(|(h, _)| *h == tip.height)
        .map(|(_, zat)| zat);
    Ok(Stats {
        network: network_name(shared),
        chain: shared.network.chain(),
        ticker: "TCSH",
        updated: now(),
        index: IndexView {
            height: tip.height,
            hash: tip.hash.clone(),
            node_height: live.node_height,
            synced: live.node_height == Some(tip.height),
        },
        tip: TipView {
            height: tip.height,
            // The index keeps when it first saw the tip (EXP2-7), so `seen` survives a restart.
            seen: live
                .tip_seen
                .filter(|(hash, _)| *hash == tip.hash)
                .map(|(_, t)| t)
                .or(tip.first_seen),
            hash: tip.hash,
            time: tip.time,
        },
        difficulty: tip.difficulty,
        hashrate_sols: tip.solps,
        block_time_avg_s: block_time,
        mempool: MempoolTotals {
            tx_count: live.mempool.tx_count,
            bytes: live.mempool.bytes,
            fees_zat: live.mempool.fees_zat,
        },
        reward: Reward {
            current_zat: reward,
            current_tcsh: reward.map(tcsh),
        },
        halving: Halving {
            index: halving_index,
            next_height: next,
            blocks_remaining: remaining,
            next_reward_zat: schedule.era_subsidy(halving_index + 1),
            target_spacing_s: TARGET_SPACING_S,
            estimated_time: tip.time + remaining as i64 * TARGET_SPACING_S,
        },
        supply: SupplyView {
            circulating_zat: supply,
            circulating_tcsh: tcsh(supply),
            max_zat: MAX_SUPPLY_ZAT,
            max_tcsh: tcsh(MAX_SUPPLY_ZAT),
        },
        pools: explorer::pools(&value_pools)
            .into_iter()
            .map(|p| PoolView {
                value_tcsh: tcsh(p.value_zat),
                id: p.id,
                name: p.name,
                status: p.status,
                value_zat: p.value_zat,
            })
            .collect(),
        pq3: ValueView::of(tip.pq3_value_zat),
        nsm: ValueView::of(tip.nsm_zat.unwrap_or(0)),
        shielded_share: (supply > 0).then(|| ironwood as f64 / supply as f64),
        latest_blocks,
    })
}

async fn stats(State(v2): St) -> ApiResult {
    json_ok(build_stats(&v2.shared, LATEST_BLOCKS).await?, LIVE_MAX_AGE)
}

// ------------------------------------------------------------------------------------------------
// Blocks

async fn blocks(State(v2): St, q: Result<Query<ListQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let limit = limit(&q, 20, 100)?;
    let before = cursor::<1>(&q)?.map(|[h]| h);
    let list = v2
        .shared
        .db
        .read(move |tx| queries::blocks(tx, before, limit))
        .await?;
    let next_cursor = (list.len() == limit as usize)
        .then(|| list.last().map(|b| b.height))
        .flatten()
        .filter(|h| *h > 0)
        .map(|h| h.to_string());
    json_ok(
        json!({"blocks": list, "next_cursor": next_cursor}),
        LIVE_MAX_AGE,
    )
}

/// A height or hash on the index's best chain.
async fn resolve_block(v2: &V2, id: &str) -> Result<u32, ApiError> {
    match classify(bounded(id)?, v2.shared.network) {
        Classified::Height(height) => Ok(height),
        Classified::Hash(hash) => v2
            .shared
            .db
            .read(move |tx| queries::height_of_hash(tx, &hash))
            .await?
            .ok_or(ApiError::NotFound),
        _ => Err(ApiError::NotFound),
    }
}

#[derive(Serialize)]
struct PoolDelta {
    id: String,
    value_zat: i64,
    delta_zat: i64,
}

#[derive(Serialize)]
struct BlockDetail {
    #[serde(flatten)]
    summary: BlockSummary,
    confirmations: u32,
    version: u32,
    bits: String,
    merkle_root: String,
    previous_block_hash: Option<String>,
    next_block_hash: Option<String>,
    hashrate_sols: i64,
    supply_zat: Option<i64>,
    pools: Vec<PoolDelta>,
    nsm_zat: Option<i64>,
    pq3_value_zat: i64,
    transactions: Vec<TxSummary>,
    transactions_next_cursor: Option<String>,
}

fn txs_cursor(list: &[TxSummary], limit: u32, tx_count: u32) -> Option<String> {
    let last = list.last()?;
    (list.len() == limit as usize && last.index + 1 < tx_count).then(|| last.index.to_string())
}

async fn block(State(v2): St, Path(id): Path<String>) -> ApiResult {
    let height = resolve_block(&v2, &id).await?;
    let found = v2
        .shared
        .db
        .read(move |tx| {
            let Some((summary, extra)) = queries::block(tx, height)? else {
                return Ok(None);
            };
            let txs = queries::block_txs(tx, height, None, BLOCK_TXS_SHOWN)?;
            let tip = crate::db::tip(tx)?.map_or(height, |(h, _)| h);
            Ok(Some((summary, extra, txs, tip)))
        })
        .await?;
    let (summary, extra, transactions, tip) = found.ok_or(ApiError::NotFound)?;
    let transactions_next_cursor = txs_cursor(&transactions, BLOCK_TXS_SHOWN, summary.tx_count);
    json_ok(
        BlockDetail {
            confirmations: tip.saturating_sub(summary.height) + 1,
            summary,
            version: extra.version,
            bits: extra.bits,
            merkle_root: extra.merkle_root,
            previous_block_hash: extra.previous_block_hash,
            next_block_hash: extra.next_block_hash,
            hashrate_sols: extra.hashrate_sols,
            supply_zat: extra.supply_zat,
            pools: explorer::public_pools(
                extra
                    .pools
                    .into_iter()
                    .map(|p| (p.id, p.value_zat, p.delta_zat)),
            )
            .into_iter()
            .map(|(id, value_zat, delta_zat)| PoolDelta {
                id,
                value_zat,
                delta_zat,
            })
            .collect(),
            nsm_zat: extra.nsm_zat,
            pq3_value_zat: extra.pq3_value_zat,
            transactions,
            transactions_next_cursor,
        },
        LIVE_MAX_AGE,
    )
}

async fn block_transactions(
    State(v2): St,
    Path(id): Path<String>,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> ApiResult {
    let Query(q) = q?;
    let limit = limit(&q, 50, 100)?;
    let after = cursor::<1>(&q)?.map(|[i]| i);
    let height = resolve_block(&v2, &id).await?;
    let found = v2
        .shared
        .db
        .read(move |tx| {
            let Some(summary) = crate::db::block_summary(tx, height)? else {
                return Ok(None);
            };
            Ok(Some((
                summary.tx_count,
                queries::block_txs(tx, height, after, limit)?,
            )))
        })
        .await?;
    let (tx_count, list) = found.ok_or(ApiError::NotFound)?;
    let next_cursor = txs_cursor(&list, limit, tx_count);
    json_ok(
        json!({"transactions": list, "next_cursor": next_cursor}),
        LIVE_MAX_AGE,
    )
}

// ------------------------------------------------------------------------------------------------
// Transactions

async fn transaction(State(v2): St, Path(txid): Path<String>) -> ApiResult {
    let txid = match classify(bounded(&txid)?, v2.shared.network) {
        Classified::Hash(hash) => hash,
        Classified::Refused(r) => return Err(ExplorerError::from(r).into()),
        _ => return Err(ApiError::NotFound),
    };
    let id = txid.clone();
    let mined = v2
        .shared
        .db
        .read(move |tx| {
            let tip = crate::db::tip(tx)?.map_or(0, |(h, _)| h);
            queries::tx_detail(tx, &id, tip)
        })
        .await?;
    if let Some(detail) = mined {
        return json_ok(detail, LIVE_MAX_AGE);
    }
    json_ok(mempool_tx_detail(&v2, &txid).await?, LIVE_MAX_AGE)
}

/// A mempool transaction from zebrad, with input values from the index or from mempool parents.
async fn mempool_tx_detail(v2: &V2, txid: &str) -> Result<TxDetail, ApiError> {
    let rpc = &v2.explorer.rpc;
    let tx: model::Transaction = rpc
        .call(
            Method::GetRawTransaction,
            json!([txid, 1]),
            Duration::from_secs(2),
        )
        .await
        .map_err(ExplorerError::from)?;
    // Mined but not indexed yet (the index is catching up): not found until it is.
    if tx.height.is_some_and(|h| h >= 0) || tx.block_hash.is_some() {
        return Err(ApiError::NotFound);
    }
    let coinbase = tx.vin.iter().any(|i| i.coinbase.is_some());
    // Spent outputs: (txid, n) → (address, value, key_hash).
    let wanted: Vec<(String, u32)> = tx
        .vin
        .iter()
        .filter_map(|i| Some((i.txid.clone()?, i.vout?)))
        .chain(tx.vpqin.iter().map(|i| (i.txid.clone(), i.vout)))
        .collect();
    let lookup = wanted.clone();
    let mut known: Prevouts = v2
        .shared
        .db
        .read(move |db| {
            let mut out = HashMap::new();
            for (t, n) in lookup {
                if let Some((address, value, _, key_hash, _)) = queries::output(db, &t, n)? {
                    out.insert((t, n), (address, value, key_hash));
                }
            }
            Ok(out)
        })
        .await?;
    let mut parents: Vec<&String> = wanted
        .iter()
        .filter(|k| !known.contains_key(*k))
        .map(|(t, _)| t)
        .collect();
    parents.sort_unstable();
    parents.dedup();
    for parent in parents.into_iter().take(MAX_MEMPOOL_PREVOUT_LOOKUPS) {
        if !crate::query::is_hash(parent) {
            continue;
        }
        match rpc
            .call::<model::Transaction>(
                Method::GetRawTransaction,
                json!([parent, 1]),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(p) => {
                for o in &p.vout {
                    known.insert(
                        (p.txid.clone(), o.n),
                        (
                            o.script_pub_key.addresses.first().cloned(),
                            o.value_zat,
                            None,
                        ),
                    );
                }
                for o in &p.vpqout {
                    known.insert(
                        (p.txid.clone(), o.n),
                        (o.address.clone(), o.value_zat, Some(o.key_hash.clone())),
                    );
                }
            }
            Err(e) if e.is_not_found() => {}
            Err(e) => return Err(ExplorerError::from(e).into()),
        }
    }
    let inputs: Vec<queries::InputView> = tx
        .vin
        .iter()
        .enumerate()
        .map(|(i, input)| {
            let prev = input
                .txid
                .clone()
                .zip(input.vout)
                .and_then(|k| known.get(&k));
            queries::InputView {
                index: i as u32,
                coinbase: input.coinbase.clone(),
                prev_txid: input.txid.clone(),
                prev_index: input.vout,
                address: prev.and_then(|p| p.0.clone()),
                value_zat: prev.map(|p| p.1),
            }
        })
        .collect();
    let pq3_inputs: Vec<queries::PqInputView> = tx
        .vpqin
        .iter()
        .enumerate()
        .map(|(i, input)| {
            let prev = known.get(&(input.txid.clone(), input.vout));
            queries::PqInputView {
                index: i as u32,
                prev_txid: input.txid.clone(),
                prev_index: input.vout,
                alg: input.alg,
                alg_name: explorer::alg_name(input.alg),
                key_hash: prev.and_then(|p| p.2.clone()),
                address: prev.and_then(|p| p.0.clone()),
                value_zat: prev.map(|p| p.1),
            }
        })
        .collect();
    let outputs: Vec<queries::OutputView> = tx
        .vout
        .iter()
        .map(|o| queries::OutputView {
            index: o.n,
            kind: o.script_pub_key.kind.clone(),
            address: o.script_pub_key.addresses.first().cloned(),
            value_zat: o.value_zat,
            spent_by: None,
        })
        .collect();
    let pq3_outputs: Vec<queries::PqOutputView> = tx
        .vpqout
        .iter()
        .map(|o| queries::PqOutputView {
            index: o.n,
            alg: o.alg,
            alg_name: explorer::alg_name(o.alg),
            key_hash: o.key_hash.clone(),
            address: o.address.clone(),
            value_zat: o.value_zat,
            spent_by: None,
        })
        .collect();
    let public_output: i64 = outputs.iter().map(|o| o.value_zat).sum::<i64>()
        + pq3_outputs.iter().map(|o| o.value_zat).sum::<i64>();
    let public_input: Option<i64> = if coinbase {
        None
    } else {
        inputs
            .iter()
            .map(|i| i.value_zat)
            .chain(pq3_inputs.iter().map(|i| i.value_zat))
            .sum()
    };
    let iw = tx.ironwood.as_ref();
    let ironwood = queries::ShieldedView {
        actions: iw.map_or(0, |b| b.actions.count()),
        value_balance_zat: iw.map_or(0, |b| b.value_balance_zat),
    };
    // Inherited pools TCASH doesn't use still count in the fee (consensus keeps them at zero).
    let shielded_vb = ironwood.value_balance_zat
        + tx.orchard.as_ref().map_or(0, |b| b.value_balance_zat)
        + tx.sapling_value_balance_zat.unwrap_or(0);
    let live = v2.shared.live();
    let entry = live.mempool.txs.iter().find(|t| t.txid == txid);
    let has_pq3 = !pq3_inputs.is_empty() || !pq3_outputs.is_empty();
    let t_in = inputs.iter().filter(|i| i.coinbase.is_none()).count();
    Ok(TxDetail {
        txid: tx.txid.clone(),
        status: "mempool",
        height: None,
        block_hash: None,
        index: None,
        confirmations: 0,
        time: entry.map(|e| e.time).or(tx.time),
        size: tx.size.unwrap_or(0),
        version: tx.version,
        lock_time: tx.lock_time,
        expiry_height: tx.expiry_height,
        coinbase,
        fee_zat: entry
            .map(|e| e.fee_zat)
            .or_else(|| public_input.map(|i| i + shielded_vb - public_output)),
        public_input_zat: public_input,
        public_output_zat: public_output,
        fully_shielded: !coinbase
            && t_in == 0
            && outputs.is_empty()
            && !has_pq3
            && ironwood.actions > 0,
        has_pq3,
        inputs,
        outputs,
        pq3_inputs,
        pq3_outputs,
        ironwood,
    })
}

// ------------------------------------------------------------------------------------------------
// Addresses

/// Checks `input` is this network's transparent or PQ3 address: locally, then by the index (an
/// address it has seen is valid) or zebrad's `validateaddress`.
async fn checked_address(v2: &V2, input: &str) -> Result<(String, &'static str), ApiError> {
    let (address, kind) = match classify(bounded(input)?, v2.shared.network) {
        Classified::Transparent(a) => (a, "transparent"),
        Classified::Pq(a) => (a, "pq3"),
        Classified::Refused(r) => return Err(ExplorerError::from(r).into()),
        Classified::Height(_) | Classified::Hash(_) => return Err(ApiError::NotFound),
    };
    let lookup = address.clone();
    if v2
        .shared
        .db
        .read(move |tx| queries::address_known(tx, &lookup))
        .await?
    {
        return Ok((address, kind));
    }
    let valid: model::ValidateAddress = v2
        .explorer
        .rpc
        .call(
            Method::ValidateAddress,
            json!([address]),
            Duration::from_secs(60),
        )
        .await
        .map_err(ExplorerError::from)?;
    if !valid.is_valid {
        return Err(ApiError::Refused(format!(
            "{address} is not a valid TCASH {} address.",
            v2.shared.network.name()
        )));
    }
    Ok((address, kind))
}

async fn address(State(v2): St, Path(input): Path<String>) -> ApiResult {
    let (address, kind) = checked_address(&v2, &input).await?;
    let summary: AddressSummary = v2
        .shared
        .db
        .read(move |tx| queries::address_summary(tx, &address, kind))
        .await?;
    json_ok(summary, LIVE_MAX_AGE)
}

async fn address_transactions(
    State(v2): St,
    Path(input): Path<String>,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> ApiResult {
    let Query(q) = q?;
    let limit = limit(&q, 20, 100)?;
    let before = cursor::<2>(&q)?.map(|[h, i]| (h, i));
    let (address, _) = checked_address(&v2, &input).await?;
    let list: Vec<AddressTx> = v2
        .shared
        .db
        .read(move |tx| queries::address_txs(tx, &address, before, limit))
        .await?;
    let next_cursor = (list.len() == limit as usize)
        .then(|| list.last().map(|t| format!("{}.{}", t.height, t.index)))
        .flatten();
    json_ok(
        json!({"transactions": list, "next_cursor": next_cursor}),
        LIVE_MAX_AGE,
    )
}

async fn address_utxos(
    State(v2): St,
    Path(input): Path<String>,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> ApiResult {
    let Query(q) = q?;
    let limit = limit(&q, 20, 100)?;
    let before = cursor::<3>(&q)?.map(|[h, i, n]| (h, i, n));
    let (address, _) = checked_address(&v2, &input).await?;
    let list: Vec<Utxo> = v2
        .shared
        .db
        .read(move |tx| queries::address_utxos(tx, &address, before, limit))
        .await?;
    let next_cursor = (list.len() == limit as usize)
        .then(|| {
            list.last()
                .map(|u| format!("{}.{}.{}", u.height, u.tx_idx, u.index))
        })
        .flatten();
    json_ok(
        json!({"utxos": list, "next_cursor": next_cursor}),
        LIVE_MAX_AGE,
    )
}

async fn balance_history(State(v2): St, Path(input): Path<String>) -> ApiResult {
    let (address, _) = checked_address(&v2, &input).await?;
    let lookup = address.clone();
    let (points, sampled) = v2
        .shared
        .db
        .read(move |tx| queries::balance_history(tx, &lookup, MAX_BALANCE_POINTS))
        .await?;
    let points: Vec<Value> = points
        .into_iter()
        .map(|(t, h, b)| json!([t, h, b]))
        .collect();
    json_ok(
        json!({"address": address, "points": points, "sampled": sampled}),
        LIVE_MAX_AGE,
    )
}

// ------------------------------------------------------------------------------------------------
// Mempool, charts, supply, search, health

async fn mempool(State(v2): St, q: Result<Query<ListQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let limit = limit(&q, 50, 200)? as usize;
    let live = v2.shared.live();
    let m = live.mempool;
    let transactions: Vec<MempoolTx> = m.txs.iter().take(limit).cloned().collect();
    let truncated = (transactions.len() as u64) < m.tx_count;
    json_ok(
        json!({"tx_count": m.tx_count, "bytes": m.bytes, "fees_zat": m.fees_zat, "updated": m.updated,
               "transactions": transactions, "truncated": truncated}),
        LIVE_MAX_AGE,
    )
}

pub const RANGES: [(&str, i64, i64); 5] = [
    ("24h", 86_400, 300),
    ("7d", 7 * 86_400, 3_600),
    ("30d", 30 * 86_400, 21_600),
    ("90d", 90 * 86_400, 86_400),
    ("1y", 365 * 86_400, 86_400),
];
const ALL_BUCKETS: [i64; 6] = [60, 300, 3_600, 21_600, 86_400, 604_800];
pub const MAX_CHART_POINTS: i64 = 1_000;

async fn charts() -> ApiResult {
    let series: Vec<Value> = queries::SERIES
        .iter()
        .map(|s| json!({"id": s.id, "title": s.title, "unit": s.unit, "aggregate": s.aggregate.name()}))
        .collect();
    let mut ranges: Vec<&str> = RANGES.iter().map(|r| r.0).collect();
    ranges.push("all");
    json_ok(json!({"ranges": ranges, "series": series}), CHART_MAX_AGE)
}

async fn chart(
    State(v2): St,
    Path(id): Path<String>,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> ApiResult {
    let Query(q) = q?;
    let series =
        queries::series(&id).ok_or_else(|| ApiError::InvalidInput("Unknown chart.".into()))?;
    let range = q.range.clone().unwrap_or_else(|| "30d".into());
    let fixed = RANGES.iter().find(|r| r.0 == range);
    if fixed.is_none() && range != "all" {
        return Err(ApiError::InvalidInput(
            "range must be 24h, 7d, 30d, 90d, 1y or all.".into(),
        ));
    }
    let tip = v2
        .shared
        .db
        .read(crate::db::tip)
        .await?
        .ok_or_else(no_blocks)?
        .0;
    let key = (series.id.to_owned(), range.clone());
    if let Some((h, at, value)) = v2.charts.lock().expect("chart cache").get(&key) {
        if *h == tip && at.elapsed() < Duration::from_secs(u64::from(CHART_MAX_AGE)) {
            return json_ok(value.clone(), CHART_MAX_AGE);
        }
    }
    let fixed = fixed.map(|r| (r.1, r.2));
    let (bucket, points) = v2
        .shared
        .db
        .read(move |tx| {
            let Some((first, last)) = queries::time_span(tx)? else {
                return Ok((60, Vec::new()));
            };
            let (start, bucket) = match fixed {
                Some((span, bucket)) => (last - span, bucket),
                None => {
                    let span = (last - first).max(0);
                    let bucket = ALL_BUCKETS
                        .into_iter()
                        .find(|b| span / b < MAX_CHART_POINTS)
                        .unwrap_or(604_800);
                    (i64::MIN / 2, bucket)
                }
            };
            Ok((bucket, queries::chart(tx, series, start, last, bucket)?))
        })
        .await?;
    let points: Vec<Value> = points.into_iter().map(|(t, v)| json!([t, v])).collect();
    let value = json!({"id": series.id, "unit": series.unit, "aggregate": series.aggregate.name(),
                       "range": range, "bucket_s": bucket, "points": points});
    v2.charts
        .lock()
        .expect("chart cache")
        .insert(key, (tip, Instant::now(), value.clone()));
    json_ok(value, CHART_MAX_AGE)
}

async fn supply(State(v2): St) -> ApiResult {
    let tip = v2
        .shared
        .db
        .read(queries::tip_row)
        .await?
        .ok_or_else(no_blocks)?;
    let schedule = Schedule::of(v2.shared.network);
    let mut eras = Vec::new();
    let mut total = 0i64;
    for era in 0.. {
        let subsidy = schedule.era_subsidy(era);
        if subsidy == 0 {
            break;
        }
        let start = schedule.era_start(era);
        let end = schedule.era_start(era + 1) - 1;
        total += (end - start + 1) as i64 * subsidy;
        let estimated = (start > u64::from(tip.height))
            .then(|| tip.time + (start - u64::from(tip.height)) as i64 * TARGET_SPACING_S);
        eras.push(json!({"era": era, "start_height": start, "end_height": end, "block_subsidy_zat": subsidy,
                         "block_subsidy_tcsh": tcsh(subsidy), "supply_at_end_zat": total,
                         "estimated_start_time": estimated}));
    }
    let supply = tip.supply_zat.unwrap_or(0);
    let reward = v2
        .shared
        .live()
        .reward
        .filter(|(h, _)| *h == tip.height)
        .map(|(_, z)| z);
    json_ok(
        json!({"height": tip.height, "circulating_zat": supply, "circulating_tcsh": tcsh(supply),
               "max_zat": MAX_SUPPLY_ZAT, "max_tcsh": tcsh(MAX_SUPPLY_ZAT), "nsm_zat": tip.nsm_zat.unwrap_or(0),
               "reward_zat": reward, "target_spacing_s": TARGET_SPACING_S, "schedule": eras}),
        CHART_MAX_AGE,
    )
}

#[derive(Serialize)]
struct SearchResult {
    #[serde(rename = "type")]
    kind: &'static str,
    height: Option<u32>,
    hash: Option<String>,
    txid: Option<String>,
    address: Option<String>,
    status: Option<&'static str>,
}

async fn search(State(v2): St, q: Result<Query<ListQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let input = q.q.unwrap_or_default();
    let none = SearchResult {
        kind: "block",
        height: None,
        hash: None,
        txid: None,
        address: None,
        status: None,
    };
    match classify(bounded(&input)?, v2.shared.network) {
        Classified::Height(height) => {
            let hash = v2
                .shared
                .db
                .read(move |tx| crate::db::hash_at(tx, height))
                .await?
                .ok_or(ApiError::NotFound)?;
            json_ok(
                SearchResult {
                    height: Some(height),
                    hash: Some(hash),
                    ..none
                },
                LIVE_MAX_AGE,
            )
        }
        Classified::Hash(hash) => {
            let lookup = hash.clone();
            let (block, mined) = v2
                .shared
                .db
                .read(move |tx| {
                    Ok((
                        queries::height_of_hash(tx, &lookup)?,
                        queries::tx_exists(tx, &lookup)?,
                    ))
                })
                .await?;
            if let Some(height) = block {
                return json_ok(
                    SearchResult {
                        height: Some(height),
                        hash: Some(hash),
                        ..none
                    },
                    LIVE_MAX_AGE,
                );
            }
            let status = if mined {
                "mined"
            } else if v2.shared.live().mempool.txids.contains(&hash) {
                "mempool"
            } else {
                return Err(ApiError::NotFound);
            };
            json_ok(
                SearchResult {
                    kind: "transaction",
                    txid: Some(hash),
                    status: Some(status),
                    ..none
                },
                LIVE_MAX_AGE,
            )
        }
        Classified::Transparent(_) | Classified::Pq(_) => {
            let (address, _) = checked_address(&v2, &input).await?;
            json_ok(
                SearchResult {
                    kind: "address",
                    address: Some(address),
                    ..none
                },
                LIVE_MAX_AGE,
            )
        }
        Classified::Refused(r) => Err(ExplorerError::from(r).into()),
    }
}

async fn health(State(v2): St) -> ApiResult {
    let index_height = v2.shared.db.read(crate::db::tip).await?.map(|(h, _)| h);
    let live = v2.shared.live();
    let lag = live
        .node_height
        .zip(index_height)
        .map(|(n, i)| n.saturating_sub(i));
    let status = if !live.node_reachable {
        "node_unavailable"
    } else if lag == Some(0) {
        "ok"
    } else {
        "syncing"
    };
    json_ok(
        json!({"status": status, "index_height": index_height, "node_height": live.node_height,
               "lag_blocks": lag, "node_reachable": live.node_reachable, "mempool_updated": live.mempool.updated}),
        LIVE_MAX_AGE,
    )
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso8601(unix: i64) -> String {
    utc(unix).replacen(' ', "T", 1).replace(" UTC", "Z")
}

/// The website's `stats.json` (schema: `infra/stats/worker/src/validate.js`), from the index.
pub async fn build_website_stats(shared: &Shared) -> Result<Value, ApiError> {
    let stats = build_stats(shared, 0).await?;
    let reward = stats.reward.current_tcsh.clone().ok_or_else(|| {
        ApiError::Unavailable("The node hasn't reported the block reward yet.".into())
    })?;
    let start = stats.tip.time - 86_400;
    let (genesis, history) = shared
        .db
        .read(move |tx| {
            Ok((
                queries::genesis_hash(tx)?,
                queries::website_history(tx, start, 300)?,
            ))
        })
        .await?;
    let pool = |id: &str| {
        tcsh(
            stats
                .pools
                .iter()
                .find(|p| p.id == id)
                .map_or(0, |p| p.value_zat),
        )
    };
    let mut tip =
        json!({"height": stats.tip.height, "hash": stats.tip.hash, "time": stats.tip.time});
    if let Some(seen) = stats.tip.seen {
        tip["seen"] = json!(seen);
    }
    Ok(json!({
        "network": stats.network,
        "updated": iso8601(stats.updated),
        "tip": tip,
        "genesis": {"hash": genesis.unwrap_or_default(), "coins_created": 0},
        "supply": {"circulating": stats.supply.circulating_tcsh, "max": "21000000"},
        "pools": {"transparent": pool("transparent"), "ironwood": pool("ironwood"),
                  "nsm": stats.nsm.value_tcsh},
        "reward": {"current": reward},
        "halving": {"next_height": stats.halving.next_height},
        "params": {"target_spacing_s": TARGET_SPACING_S},
        "difficulty": (stats.difficulty * 1e6).round() / 1e6,
        "hashrate_sols": stats.hashrate_sols,
        "history": {
            "hashrate": history.iter().map(|(t, s, _)| json!([t, s])).collect::<Vec<_>>(),
            "difficulty": history.iter().map(|(t, _, d)| json!([t, d])).collect::<Vec<_>>(),
        },
    }))
}

async fn website_stats(State(v2): St) -> ApiResult {
    json_ok(build_website_stats(&v2.shared).await?, LIVE_MAX_AGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(cursor: Option<&str>, limit: Option<&str>) -> ListQuery {
        ListQuery {
            cursor: cursor.map(Into::into),
            limit: limit.map(Into::into),
            range: None,
            q: None,
        }
    }

    #[test]
    fn cursors_and_limits_are_strict() {
        assert_eq!(cursor::<2>(&q(Some("12.3"), None)).unwrap(), Some([12, 3]));
        assert_eq!(cursor::<1>(&q(None, None)).unwrap(), None);
        for bad in ["", "1.", ".1", "a", "1.2.3", "-1", "99999999999", "1 2"] {
            assert!(cursor::<2>(&q(Some(bad), None)).is_err(), "{bad}");
        }
        assert_eq!(limit(&q(None, None), 20, 100).unwrap(), 20);
        assert_eq!(limit(&q(None, Some("100")), 20, 100).unwrap(), 100);
        for bad in ["0", "101", "-1", "x", ""] {
            assert!(limit(&q(None, Some(bad)), 20, 100).is_err(), "{bad}");
        }
    }

    #[test]
    fn iso_times() {
        assert_eq!(iso8601(1_796_304_455), "2026-12-03T13:27:35Z");
    }
}
