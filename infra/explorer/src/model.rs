//! The parts of zebrad's RPC responses the explorer reads. Every field the explorer doesn't need
//! is ignored, and optional fields default, so newer zebrad versions keep working.

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct BlockchainInfo {
    pub chain: String,
    pub blocks: u32,
    #[serde(rename = "bestblockhash")]
    pub best_block_hash: String,
    pub difficulty: f64,
    #[serde(rename = "valuePools", default)]
    pub value_pools: Vec<ValuePool>,
    #[serde(rename = "chainSupply")]
    pub chain_supply: Option<ValuePool>,
    #[serde(rename = "nsmValueBalance")]
    pub nsm_value_balance: Option<ValuePool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ValuePool {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "chainValueZat")]
    pub chain_value_zat: i64,
    /// The change made by one block (`getblock`; absent in `getblockchaininfo`).
    #[serde(rename = "valueDeltaZat", default)]
    pub value_delta_zat: Option<i64>,
}

/// `getblock <hash|height> 1` (`tx` holds txids) or `2` (`tx` holds transaction objects).
#[derive(Clone, Debug, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Block<T> {
    pub hash: String,
    pub height: u32,
    pub size: Option<u64>,
    pub version: Option<u32>,
    pub time: Option<i64>,
    pub difficulty: Option<f64>,
    pub bits: Option<String>,
    #[serde(rename = "merkleroot")]
    pub merkle_root: Option<String>,
    #[serde(rename = "previousblockhash")]
    pub previous_block_hash: Option<String>,
    #[serde(rename = "nextblockhash")]
    pub next_block_hash: Option<String>,
    #[serde(default)]
    pub tx: Vec<T>,
    /// The value pools after this block, with this block's change (`getblock`; absent if
    /// zebrad doesn't know them).
    #[serde(rename = "valuePools", default)]
    pub value_pools: Vec<ValuePool>,
    #[serde(rename = "chainSupply")]
    pub chain_supply: Option<ValuePool>,
    #[serde(rename = "nsmValueBalance")]
    pub nsm_value_balance: Option<ValuePool>,
}

/// A verbose transaction (`getrawtransaction <txid> 1`, or an entry of `getblock <id> 2`).
#[derive(Clone, Debug, Deserialize)]
pub struct Transaction {
    pub txid: String,
    pub version: Option<u32>,
    pub size: Option<u64>,
    pub height: Option<i64>,
    #[serde(rename = "blockhash")]
    pub block_hash: Option<String>,
    pub time: Option<i64>,
    #[serde(rename = "blocktime")]
    pub block_time: Option<i64>,
    #[serde(rename = "expiryheight")]
    pub expiry_height: Option<u32>,
    #[serde(rename = "locktime")]
    pub lock_time: Option<u32>,
    #[serde(default)]
    pub vin: Vec<Input>,
    #[serde(default)]
    pub vout: Vec<Output>,
    #[serde(default)]
    pub vpqin: Vec<PqInput>,
    #[serde(default)]
    pub vpqout: Vec<PqOutput>,
    #[serde(rename = "vShieldedSpend", default)]
    pub sapling_spends: Vec<serde::de::IgnoredAny>,
    #[serde(rename = "vShieldedOutput", default)]
    pub sapling_outputs: Vec<serde::de::IgnoredAny>,
    #[serde(rename = "vjoinsplit", default)]
    pub joinsplits: Vec<serde::de::IgnoredAny>,
    /// The Sapling value balance (always 0 on TCASH).
    #[serde(rename = "valueBalanceZat")]
    pub sapling_value_balance_zat: Option<i64>,
    pub ironwood: Option<ShieldedBundle>,
    pub orchard: Option<ShieldedBundle>,
}

/// A transparent input: coinbase, or a spend of a legacy transparent output.
#[derive(Clone, Debug, Deserialize)]
pub struct Input {
    pub coinbase: Option<String>,
    pub txid: Option<String>,
    pub vout: Option<u32>,
    #[serde(rename = "valueSat")]
    pub value_zat: Option<i64>,
    pub address: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Output {
    #[serde(rename = "valueZat")]
    pub value_zat: i64,
    pub n: u32,
    #[serde(rename = "scriptPubKey")]
    pub script_pub_key: ScriptPubKey,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ScriptPubKey {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub addresses: Vec<String>,
}

/// A PQ3 input (`vpqin`): spends the PQ3 output `txid:vout`.
#[derive(Clone, Debug, Deserialize)]
pub struct PqInput {
    pub txid: String,
    pub vout: u32,
    pub alg: u8,
}

/// A PQ3 output (`vpqout`).
#[derive(Clone, Debug, Deserialize)]
pub struct PqOutput {
    #[serde(rename = "valueZat")]
    pub value_zat: i64,
    pub n: u32,
    pub alg: u8,
    #[serde(rename = "keyHash")]
    pub key_hash: String,
    pub address: Option<String>,
}

/// An Orchard-shaped bundle (Ironwood or Orchard). zebrad reports the actions either as a list
/// or, for Ironwood in `getrawtransaction`, as a count.
#[derive(Clone, Debug, Deserialize)]
pub struct ShieldedBundle {
    #[serde(default)]
    pub actions: Actions,
    #[serde(rename = "valueBalanceZat", default)]
    pub value_balance_zat: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Actions {
    Count(u64),
    List(Vec<serde::de::IgnoredAny>),
}

impl Default for Actions {
    fn default() -> Self {
        Actions::Count(0)
    }
}

impl Actions {
    pub fn count(&self) -> u64 {
        match self {
            Actions::Count(n) => *n,
            Actions::List(list) => list.len() as u64,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AddressBalance {
    pub balance: i64,
    #[serde(default)]
    pub received: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AddressUtxo {
    pub txid: String,
    #[serde(rename = "outputIndex")]
    pub output_index: u32,
    pub satoshis: i64,
    pub height: u32,
}

/// One entry of `getrawmempool true`.
#[derive(Clone, Debug, Deserialize)]
pub struct MempoolEntry {
    pub size: u64,
    /// The fee in TCSH (at most 8 decimals).
    pub fee: f64,
    pub time: i64,
}

/// `getblocksubsidy`: amounts in TCSH (at most 8 decimals).
#[derive(Clone, Debug, Deserialize)]
pub struct BlockSubsidy {
    pub miner: f64,
}

/// Converts an RPC amount in TCSH (a float with at most 8 decimals) to zatoshi.
pub fn zat_from_coins(coins: f64) -> i64 {
    (coins * 100_000_000.0).round() as i64
}

#[derive(Clone, Debug, Deserialize)]
pub struct ValidateAddress {
    #[serde(rename = "isvalid")]
    pub is_valid: bool,
}
