//! Builds the explorer's views from zebrad's RPC. The same views are rendered as HTML and
//! serialized as the JSON API, so both always agree. Nothing here shows a shielded amount: only
//! the public value balance of each shielded bundle and its action count.

use std::{collections::HashMap, time::Duration};

use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    model,
    network::Network,
    query::{classify, Query, Refusal},
    rpc::{Method, RpcClient, RpcError},
};

/// How long answers are reused. Blocks and transactions are fetched by hash and rarely change
/// (only on a reorg, or when a mempool transaction is mined); the tip changes every block.
const TIP_TTL: Duration = Duration::from_secs(3);
const BY_HASH_TTL: Duration = Duration::from_secs(60);
const ADDRESS_TTL: Duration = Duration::from_secs(10);

/// Blocks on the home page.
pub const LATEST_BLOCKS: u32 = 10;
/// Transaction ids per address page.
pub const ADDRESS_PAGE_SIZE: usize = 50;
/// Unspent outputs listed on an address page (the balance always counts all of them).
pub const MAX_UTXOS_SHOWN: usize = 100;
/// Distinct previous transactions fetched to show input values on a transaction page.
pub const MAX_PREVOUT_LOOKUPS: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum ExplorerError {
    #[error("{0}")]
    Refused(String),
    #[error("not found")]
    NotFound,
    #[error("the node is unavailable")]
    Unavailable(#[source] RpcError),
}

impl From<RpcError> for ExplorerError {
    fn from(e: RpcError) -> Self {
        if e.is_not_found() {
            ExplorerError::NotFound
        } else {
            ExplorerError::Unavailable(e)
        }
    }
}

impl From<Refusal> for ExplorerError {
    fn from(r: Refusal) -> Self {
        if r.is_not_found() {
            ExplorerError::NotFound
        } else {
            ExplorerError::Refused(r.message())
        }
    }
}

pub type Result<T> = std::result::Result<T, ExplorerError>;

pub struct Explorer {
    pub rpc: RpcClient,
    pub network: Network,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PoolStatus {
    /// In use on TCASH.
    Active,
    /// Not part of TCASH: listed only if it ever holds value, so that can't go unnoticed.
    Unsupported,
}

#[derive(Clone, Debug, Serialize)]
pub struct Pool {
    pub id: String,
    pub name: String,
    pub status: PoolStatus,
    pub value_zat: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlockSummary {
    pub height: u32,
    pub hash: String,
    pub time: Option<i64>,
    pub transactions: usize,
    pub size: Option<u64>,
    /// When the explorer's index first saw the block at the node's tip (Unix s; EXP2-7), if it
    /// has an index and saw the block live.
    pub first_seen: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub network: Network,
    pub chain: String,
    pub tip_height: u32,
    pub tip_hash: String,
    pub difficulty: f64,
    pub supply_zat: Option<i64>,
    pub nsm_zat: Option<i64>,
    pub pools: Vec<Pool>,
    pub mempool_transactions: usize,
    pub latest_blocks: Vec<BlockSummary>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TxSummary {
    pub txid: String,
    pub coinbase: bool,
    pub transparent_inputs: usize,
    pub transparent_outputs: usize,
    pub pq_inputs: usize,
    pub pq_outputs: usize,
    pub ironwood_actions: u64,
    /// The total of the transparent and PQ3 outputs (the public outputs).
    pub public_output_zat: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlockView {
    pub height: u32,
    pub hash: String,
    pub confirmations: u32,
    pub time: Option<i64>,
    pub size: Option<u64>,
    pub version: Option<u32>,
    pub difficulty: Option<f64>,
    pub bits: Option<String>,
    pub merkle_root: Option<String>,
    pub previous_block_hash: Option<String>,
    pub next_block_hash: Option<String>,
    pub transactions: Vec<TxSummary>,
    /// When the explorer's index first saw the block at the node's tip (EXP2-7).
    pub first_seen: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TxInput {
    /// Coinbase data (hex) for a coinbase input.
    pub coinbase: Option<String>,
    pub prev_txid: Option<String>,
    pub prev_index: Option<u32>,
    pub address: Option<String>,
    pub value_zat: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TxOutput {
    pub index: u32,
    pub kind: String,
    pub address: Option<String>,
    pub value_zat: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PqInputView {
    pub prev_txid: String,
    pub prev_index: u32,
    pub alg: u8,
    pub alg_name: &'static str,
    /// From the spent output, when it could be looked up.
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
}

/// A shielded bundle: only its action count and its public value balance (positive: value
/// leaving the pool; negative: value entering it). Note values are never public.
#[derive(Clone, Debug, Serialize)]
pub struct ShieldedView {
    pub actions: u64,
    pub value_balance_zat: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TxView {
    pub txid: String,
    /// `None` while the transaction is in the mempool.
    pub height: Option<u32>,
    pub block_hash: Option<String>,
    pub confirmations: u32,
    pub time: Option<i64>,
    pub version: Option<u32>,
    pub size: Option<u64>,
    pub lock_time: Option<u32>,
    pub expiry_height: Option<u32>,
    pub coinbase: bool,
    pub inputs: Vec<TxInput>,
    pub outputs: Vec<TxOutput>,
    pub pq_inputs: Vec<PqInputView>,
    pub pq_outputs: Vec<PqOutputView>,
    pub ironwood: ShieldedView,
    /// True only if zebrad reports data of an inherited Zcash pool TCASH doesn't use (never on
    /// TCASH: consensus refuses it).
    pub unsupported_pool_data: bool,
    /// Inputs minus outputs, when every input value is known (not for coinbase).
    pub fee_zat: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AddressKind {
    Transparent,
    Pq3,
}

#[derive(Clone, Debug, Serialize)]
pub struct UtxoView {
    pub txid: String,
    pub index: u32,
    pub height: u32,
    pub value_zat: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AddressView {
    pub address: String,
    pub kind: AddressKind,
    pub balance_zat: i64,
    pub received_zat: i64,
    pub transaction_count: usize,
    pub page: usize,
    pub pages: usize,
    /// Newest first.
    pub txids: Vec<String>,
    pub utxo_count: usize,
    /// Newest first, at most [`MAX_UTXOS_SHOWN`].
    pub utxos: Vec<UtxoView>,
}

/// Where a search goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchTarget {
    Block(String),
    Transaction(String),
    Address(String),
}

pub fn alg_name(alg: u8) -> &'static str {
    match alg {
        1 => "SLH-DSA-SHA2-128s",
        _ => "unknown",
    }
}

/// zebrad's ids of the value pools inherited from Zcash that TCASH doesn't use (consensus keeps them
/// empty). The explorer never names them (PLAN P53): they are left out while empty, and any value in
/// them (a bug) is summed into one entry with the id [`LEGACY_POOL_ID`], so it can't go unnoticed.
pub const INHERITED_POOL_IDS: [&str; 4] = ["sprout", "sapling", "orchard", "lockbox"];
pub const LEGACY_POOL_ID: &str = "legacy";

/// zebrad's value pools `(id, value_zat, delta_zat)` as the API shows them: the inherited pools
/// folded into one [`LEGACY_POOL_ID`] entry after the others, present only if one of them holds
/// value or changed.
pub fn public_pools(
    pools: impl IntoIterator<Item = (String, i64, i64)>,
) -> Vec<(String, i64, i64)> {
    let mut shown = Vec::new();
    let mut legacy: Option<(i64, i64)> = None;
    for (id, value_zat, delta_zat) in pools {
        if !INHERITED_POOL_IDS.contains(&id.as_str()) {
            shown.push((id, value_zat, delta_zat));
        } else if value_zat != 0 || delta_zat != 0 {
            let (value, delta) = legacy.get_or_insert((0, 0));
            *value = value.saturating_add(value_zat);
            *delta = delta.saturating_add(delta_zat);
        }
    }
    if let Some((value_zat, delta_zat)) = legacy {
        shown.push((LEGACY_POOL_ID.to_owned(), value_zat, delta_zat));
    }
    shown
}

/// How TCASH names and treats each value pool the API shows.
fn pool(id: String, value_zat: i64) -> Pool {
    let (name, status) = match id.as_str() {
        "transparent" => ("Transparent (incl. PQ3)".to_owned(), PoolStatus::Active),
        "ironwood" => ("Ironwood (shielded)".to_owned(), PoolStatus::Active),
        LEGACY_POOL_ID => ("Legacy (unsupported)".to_owned(), PoolStatus::Unsupported),
        other => (other.to_owned(), PoolStatus::Active),
    };
    Pool {
        id,
        name,
        status,
        value_zat,
    }
}

pub fn pools(value_pools: &[model::ValuePool]) -> Vec<Pool> {
    let order = |p: &Pool| match p.status {
        PoolStatus::Active => 0,
        PoolStatus::Unsupported => 1,
    };
    let mut pools: Vec<Pool> = public_pools(
        value_pools
            .iter()
            .map(|p| (p.id.clone(), p.chain_value_zat, 0)),
    )
    .into_iter()
    .map(|(id, value_zat, _)| pool(id, value_zat))
    .collect();
    pools.sort_by_key(order);
    pools
}

fn tx_summary(tx: &model::Transaction) -> TxSummary {
    let coinbase = tx.vin.iter().any(|i| i.coinbase.is_some());
    TxSummary {
        txid: tx.txid.clone(),
        coinbase,
        transparent_inputs: if coinbase { 0 } else { tx.vin.len() },
        transparent_outputs: tx.vout.len(),
        pq_inputs: tx.vpqin.len(),
        pq_outputs: tx.vpqout.len(),
        ironwood_actions: tx.ironwood.as_ref().map_or(0, |b| b.actions.count()),
        public_output_zat: tx.vout.iter().map(|o| o.value_zat).sum::<i64>()
            + tx.vpqout.iter().map(|o| o.value_zat).sum::<i64>(),
    }
}

fn confirmations(tip: u32, height: u32) -> u32 {
    tip.checked_sub(height).map_or(0, |d| d + 1)
}

impl Explorer {
    async fn tip_height(&self) -> Result<u32> {
        Ok(self
            .rpc
            .call(Method::GetBlockCount, json!([]), TIP_TTL)
            .await?)
    }

    pub async fn status(&self) -> Result<Status> {
        let info: model::BlockchainInfo = self
            .rpc
            .call(Method::GetBlockchainInfo, json!([]), TIP_TTL)
            .await?;
        if Network::from_chain(&info.chain) != Ok(self.network) {
            return Err(ExplorerError::Unavailable(RpcError::Decode(format!(
                "zebrad switched to chain {:?}",
                info.chain
            ))));
        }
        let mempool: Vec<String> = self
            .rpc
            .call(Method::GetRawMempool, json!([]), TIP_TTL)
            .await?;
        let mut latest_blocks = Vec::new();
        for height in (0..=info.blocks).rev().take(LATEST_BLOCKS as usize) {
            let block: model::Block<String> = self
                .rpc
                .call(Method::GetBlock, json!([height.to_string(), 1]), TIP_TTL)
                .await?;
            latest_blocks.push(BlockSummary {
                height: block.height,
                hash: block.hash,
                time: block.time,
                transactions: block.tx.len(),
                size: block.size,
                first_seen: None,
            });
        }
        Ok(Status {
            network: self.network,
            chain: info.chain,
            tip_height: info.blocks,
            tip_hash: info.best_block_hash,
            difficulty: info.difficulty,
            supply_zat: info.chain_supply.map(|p| p.chain_value_zat),
            nsm_zat: info.nsm_value_balance.map(|p| p.chain_value_zat),
            pools: pools(&info.value_pools),
            mempool_transactions: mempool.len(),
            latest_blocks,
        })
    }

    /// A block by height or hash.
    pub async fn block(&self, id: &str) -> Result<BlockView> {
        let param = match classify(id, self.network) {
            Query::Height(height) => height.to_string(),
            Query::Hash(hash) => hash,
            Query::Refused(refusal) => return Err(refusal.into()),
            Query::Transparent(_) | Query::Pq(_) => return Err(ExplorerError::NotFound),
        };
        // A height's block can change with a reorg; a hash's can't.
        let ttl = if param.len() == 64 {
            BY_HASH_TTL
        } else {
            TIP_TTL
        };
        let block: model::Block<model::Transaction> = self
            .rpc
            .call(Method::GetBlock, json!([param, 2]), ttl)
            .await?;
        let tip = self.tip_height().await?;
        Ok(BlockView {
            height: block.height,
            confirmations: confirmations(tip, block.height),
            transactions: block.tx.iter().map(tx_summary).collect(),
            hash: block.hash,
            time: block.time,
            size: block.size,
            version: block.version,
            difficulty: block.difficulty,
            bits: block.bits,
            merkle_root: block.merkle_root,
            previous_block_hash: block.previous_block_hash,
            next_block_hash: block.next_block_hash,
            first_seen: None,
        })
    }

    async fn raw_transaction(&self, txid: &str) -> Result<model::Transaction> {
        Ok(self
            .rpc
            .call(Method::GetRawTransaction, json!([txid, 1]), BY_HASH_TTL)
            .await?)
    }

    pub async fn transaction(&self, id: &str) -> Result<TxView> {
        let txid = match classify(id, self.network) {
            Query::Hash(hash) => hash,
            Query::Refused(refusal) => return Err(refusal.into()),
            _ => return Err(ExplorerError::NotFound),
        };
        let tx = self.raw_transaction(&txid).await?;
        let coinbase = tx.vin.iter().any(|i| i.coinbase.is_some());

        // Values and addresses of spent outputs that zebrad didn't include, from the previous
        // transactions (bounded).
        let mut wanted: Vec<&str> = tx
            .vin
            .iter()
            .filter(|i| i.value_zat.is_none())
            .filter_map(|i| i.txid.as_deref())
            .chain(tx.vpqin.iter().map(|i| i.txid.as_str()))
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        let mut previous: HashMap<String, model::Transaction> = HashMap::new();
        for prev in wanted.into_iter().take(MAX_PREVOUT_LOOKUPS) {
            if let Query::Hash(prev) = classify(prev, self.network) {
                match self.raw_transaction(&prev).await {
                    Ok(prev_tx) => {
                        previous.insert(prev, prev_tx);
                    }
                    Err(ExplorerError::NotFound) => {}
                    Err(e) => return Err(e),
                }
            }
        }

        let inputs: Vec<TxInput> = tx
            .vin
            .iter()
            .map(|i| {
                let prev_out = i
                    .txid
                    .as_ref()
                    .and_then(|t| previous.get(t))
                    .and_then(|p| p.vout.iter().find(|o| Some(o.n) == i.vout));
                TxInput {
                    coinbase: i.coinbase.clone(),
                    prev_txid: i.txid.clone(),
                    prev_index: i.vout,
                    address: i.address.clone().or_else(|| {
                        prev_out.and_then(|o| o.script_pub_key.addresses.first().cloned())
                    }),
                    value_zat: i.value_zat.or(prev_out.map(|o| o.value_zat)),
                }
            })
            .collect();
        let pq_inputs: Vec<PqInputView> = tx
            .vpqin
            .iter()
            .map(|i| {
                let prev_out = previous
                    .get(&i.txid)
                    .and_then(|p| p.vpqout.iter().find(|o| o.n == i.vout));
                PqInputView {
                    prev_txid: i.txid.clone(),
                    prev_index: i.vout,
                    alg: i.alg,
                    alg_name: alg_name(i.alg),
                    key_hash: prev_out.map(|o| o.key_hash.clone()),
                    address: prev_out.and_then(|o| o.address.clone()),
                    value_zat: prev_out.map(|o| o.value_zat),
                }
            })
            .collect();
        let outputs: Vec<TxOutput> = tx
            .vout
            .iter()
            .map(|o| TxOutput {
                index: o.n,
                kind: o.script_pub_key.kind.clone(),
                address: o.script_pub_key.addresses.first().cloned(),
                value_zat: o.value_zat,
            })
            .collect();
        let pq_outputs: Vec<PqOutputView> = tx
            .vpqout
            .iter()
            .map(|o| PqOutputView {
                index: o.n,
                alg: o.alg,
                alg_name: alg_name(o.alg),
                key_hash: o.key_hash.clone(),
                address: o.address.clone(),
                value_zat: o.value_zat,
            })
            .collect();
        let ironwood = tx.ironwood.as_ref().map_or(
            ShieldedView {
                actions: 0,
                value_balance_zat: 0,
            },
            |b| ShieldedView {
                actions: b.actions.count(),
                value_balance_zat: b.value_balance_zat,
            },
        );
        let orchard_data = tx
            .orchard
            .as_ref()
            .is_some_and(|b| b.actions.count() > 0 || b.value_balance_zat != 0);
        let sapling_balance = tx.sapling_value_balance_zat.unwrap_or(0);
        let unsupported_pool_data = !tx.sapling_spends.is_empty()
            || !tx.sapling_outputs.is_empty()
            || !tx.joinsplits.is_empty()
            || sapling_balance != 0
            || orchard_data;

        let fee_zat = if coinbase || unsupported_pool_data {
            None
        } else {
            let known_inputs: Option<i64> = inputs
                .iter()
                .map(|i| i.value_zat)
                .chain(pq_inputs.iter().map(|i| i.value_zat))
                .sum();
            known_inputs.map(|inputs_zat| {
                inputs_zat + ironwood.value_balance_zat
                    - outputs.iter().map(|o| o.value_zat).sum::<i64>()
                    - pq_outputs.iter().map(|o| o.value_zat).sum::<i64>()
            })
        };

        let height = tx.height.and_then(|h| u32::try_from(h).ok());
        let confirmations = match height {
            Some(height) => confirmations(self.tip_height().await?, height),
            None => 0,
        };
        Ok(TxView {
            txid: tx.txid,
            height,
            block_hash: tx.block_hash,
            confirmations,
            time: tx.block_time.or(tx.time),
            version: tx.version,
            size: tx.size,
            lock_time: tx.lock_time,
            expiry_height: tx.expiry_height,
            coinbase,
            inputs,
            outputs,
            pq_inputs,
            pq_outputs,
            ironwood,
            unsupported_pool_data,
            fee_zat,
        })
    }

    /// Checks `input` is this network's transparent or PQ3 address, locally and with zebrad.
    pub(crate) async fn address_kind(&self, input: &str) -> Result<(String, AddressKind)> {
        let (address, kind) = match classify(input, self.network) {
            Query::Transparent(a) => (a, AddressKind::Transparent),
            Query::Pq(a) => (a, AddressKind::Pq3),
            Query::Refused(refusal) => return Err(refusal.into()),
            Query::Height(_) | Query::Hash(_) => return Err(ExplorerError::NotFound),
        };
        let valid: model::ValidateAddress = self
            .rpc
            .call(Method::ValidateAddress, json!([address]), BY_HASH_TTL)
            .await?;
        if !valid.is_valid {
            return Err(ExplorerError::Refused(format!(
                "{address} is not a valid TCASH {} address.",
                self.network.name()
            )));
        }
        Ok((address, kind))
    }

    pub async fn address(&self, input: &str, page: usize) -> Result<AddressView> {
        let (address, kind) = self.address_kind(input).await?;
        let addresses = json!([{ "addresses": [address] }]);
        let balance: model::AddressBalance = self
            .rpc
            .call(Method::GetAddressBalance, addresses.clone(), ADDRESS_TTL)
            .await?;
        let mut txids: Vec<String> = self
            .rpc
            .call(Method::GetAddressTxids, addresses.clone(), ADDRESS_TTL)
            .await?;
        txids.reverse();
        let mut utxos: Vec<model::AddressUtxo> = self
            .rpc
            .call(Method::GetAddressUtxos, addresses, ADDRESS_TTL)
            .await?;
        utxos.sort_by(|a, b| {
            (b.height, &b.txid, b.output_index).cmp(&(a.height, &a.txid, a.output_index))
        });

        let transaction_count = txids.len();
        let pages = transaction_count.div_ceil(ADDRESS_PAGE_SIZE).max(1);
        let page = page.clamp(1, pages);
        let txids = txids
            .into_iter()
            .skip((page - 1) * ADDRESS_PAGE_SIZE)
            .take(ADDRESS_PAGE_SIZE)
            .collect();
        Ok(AddressView {
            address,
            kind,
            balance_zat: balance.balance,
            received_zat: balance.received,
            transaction_count,
            page,
            pages,
            txids,
            utxo_count: utxos.len(),
            utxos: utxos
                .into_iter()
                .take(MAX_UTXOS_SHOWN)
                .map(|u| UtxoView {
                    txid: u.txid,
                    index: u.output_index,
                    height: u.height,
                    value_zat: u.satoshis,
                })
                .collect(),
        })
    }

    /// Resolves a search: a height or block hash goes to the block, another hash to the
    /// transaction, an address to its page.
    pub async fn search(&self, input: &str) -> Result<SearchTarget> {
        match classify(input, self.network) {
            Query::Height(height) => Ok(SearchTarget::Block(height.to_string())),
            Query::Hash(hash) => {
                match self
                    .rpc
                    .call::<Value>(Method::GetBlock, json!([hash, 1]), BY_HASH_TTL)
                    .await
                {
                    Ok(_) => return Ok(SearchTarget::Block(hash)),
                    Err(e) if e.is_not_found() => {}
                    Err(e) => return Err(e.into()),
                }
                self.raw_transaction(&hash).await?;
                Ok(SearchTarget::Transaction(hash))
            }
            Query::Transparent(_) | Query::Pq(_) => {
                let (address, _) = self.address_kind(input).await?;
                Ok(SearchTarget::Address(address))
            }
            Query::Refused(refusal) => Err(refusal.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(id: &str, zat: i64) -> model::ValuePool {
        model::ValuePool {
            id: id.into(),
            chain_value_zat: zat,
            value_delta_zat: None,
        }
    }

    #[test]
    fn pools_list_only_active_pools() {
        let shown = pools(&[
            vp("transparent", 5),
            vp("sprout", 0),
            vp("sapling", 0),
            vp("orchard", 0),
            vp("lockbox", 0),
            vp("ironwood", 7),
        ]);
        let summary: Vec<(&str, PoolStatus, i64)> = shown
            .iter()
            .map(|p| (p.id.as_str(), p.status, p.value_zat))
            .collect();
        assert_eq!(
            summary,
            [
                ("transparent", PoolStatus::Active, 5),
                ("ironwood", PoolStatus::Active, 7),
            ]
        );
        for p in &shown {
            assert!(!p.name.to_lowercase().contains("orchard"));
        }
        // Value in an inherited pool (a bug) is never hidden, and never named.
        let shown = pools(&[vp("orchard", 3)]);
        assert_eq!(
            (shown[0].id.as_str(), shown[0].status, shown[0].value_zat),
            (LEGACY_POOL_ID, PoolStatus::Unsupported, 3)
        );
        // Inherited pools that hold value are folded into one `legacy` entry, never named.
        let shown = pools(&[vp("lockbox", 1), vp("transparent", 5), vp("sapling", 2)]);
        let summary: Vec<(&str, PoolStatus, i64)> = shown
            .iter()
            .map(|p| (p.id.as_str(), p.status, p.value_zat))
            .collect();
        assert_eq!(
            summary,
            [
                ("transparent", PoolStatus::Active, 5),
                (LEGACY_POOL_ID, PoolStatus::Unsupported, 3),
            ]
        );
        for p in &shown {
            let name = p.name.to_lowercase();
            assert!(
                !name.contains("lockbox") && !name.contains("sapling"),
                "{name}"
            );
        }
    }

    #[test]
    fn block_pools_fold_inherited_pools_into_legacy() {
        let p = |id: &str, v, d| (id.to_owned(), v, d);
        // Empty inherited pools are left out, lockbox included.
        assert_eq!(
            public_pools([
                p("transparent", 5, 1),
                p("lockbox", 0, 0),
                p("orchard", 0, 0),
                p("ironwood", 7, 0)
            ]),
            [p("transparent", 5, 1), p("ironwood", 7, 0)]
        );
        // A change that leaves an inherited pool empty is still shown; values and deltas are summed.
        assert_eq!(
            public_pools([
                p("lockbox", 4, 4),
                p("transparent", 5, 0),
                p("sprout", 0, -2)
            ]),
            [p("transparent", 5, 0), p(LEGACY_POOL_ID, 4, 2)]
        );
    }

    #[test]
    fn confirmations_from_tip() {
        assert_eq!(confirmations(10, 10), 1);
        assert_eq!(confirmations(10, 1), 10);
        assert_eq!(confirmations(9, 10), 0);
    }

    #[test]
    fn alg_names() {
        assert_eq!(alg_name(1), "SLH-DSA-SHA2-128s");
        assert_eq!(alg_name(0), "unknown");
    }
}
