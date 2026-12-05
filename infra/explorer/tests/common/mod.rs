//! A programmable mock zebrad for the indexer and v2 API tests: a chain of synthetic blocks in
//! zebrad's `getblock <h> 2` shape, which a test can extend, cut back (a reorg) and give a
//! mempool. Value pools are computed like zebrad's (transparent includes PQ3).
#![allow(dead_code)]

use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use tcash_explorer::{
    app::{router_with_index, Limits},
    db::Db,
    explorer::Explorer,
    indexer::{Indexer, Shared},
    network::Network,
    rpc::{Auth, RpcClient},
};

pub const TM: &str = "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw";
pub const TM2: &str = "Tm9vQ6hTyfRszvS3U1L8hCnGQ7G5Bo5YiDx";
pub const PQ: &str = "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u";
/// Well-formed Regtest addresses the mock's validateaddress accepts (never on chain) or refuses.
pub const UNSEEN: &str = "TmUnseenAddressxxxxxxxxxxxxxxxxxxxx";
pub const BAD_CHECKSUM: &str = "TmBadChecksumxxxxxxxxxxxxxxxxxxxxxx";
pub const SUBSIDY: i64 = 208_333_333;
pub const BASE_TIME: i64 = 1_796_300_000;

/// What a mock transaction does. Inputs name outputs `(txid, n)`; outputs and PQ3 outputs share
/// one index space, transparent first.
#[derive(Clone, Debug, Default)]
pub struct TxSpec {
    pub inputs: Vec<(String, u32)>,
    pub pq_inputs: Vec<(String, u32)>,
    pub outputs: Vec<(String, i64)>,
    pub pq_outputs: Vec<(String, i64)>,
    pub ironwood: Option<(u64, i64)>,
}

/// Where a mock coinbase pays the subsidy.
#[derive(Clone, Debug)]
pub enum Coinbase {
    To(String),
    Pq(String),
    Ironwood,
}

#[derive(Default)]
pub struct MockChain {
    pub blocks: Vec<Value>,
    /// Every output ever created on any branch: (txid, n) → (address, value, pq).
    outputs: HashMap<(String, u32), (String, i64, bool)>,
    /// Transactions by txid (mined on the current chain, or in the mempool).
    pub txs: HashMap<String, Value>,
    pub mempool: Vec<(Value, i64, i64)>,
    /// Makes hashes and txids differ between branches.
    pub branch: u32,
    counter: u64,
}

fn hex(prefix: u32, n: u64) -> String {
    format!("{prefix:08x}{n:056x}")
}

impl MockChain {
    pub fn new() -> Self {
        let mut chain = Self::default();
        chain.mine_block(None, vec![], 0);
        chain
    }

    pub fn height(&self) -> u32 {
        self.blocks.len() as u32 - 1
    }

    pub fn hash(&self, height: u32) -> String {
        self.blocks[height as usize]["hash"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub fn txid(&self, height: u32, index: usize) -> String {
        self.blocks[height as usize]["tx"][index]["txid"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn next_txid(&mut self) -> String {
        self.counter += 1;
        hex(0x7700_0000 + self.branch, self.counter)
    }

    /// Builds a transaction; returns it and its fee.
    pub fn build_tx(&mut self, spec: &TxSpec, coinbase: Option<String>) -> (Value, i64) {
        let txid = self.next_txid();
        let mut public_in = 0;
        let vin: Vec<Value> = match &coinbase {
            Some(script) => vec![json!({"coinbase": script, "sequence": 4294967295u32})],
            None => spec
                .inputs
                .iter()
                .map(|(t, n)| {
                    public_in += self.outputs[&(t.clone(), *n)].1;
                    json!({"txid": t, "vout": n, "sequence": 4294967295u32})
                })
                .collect(),
        };
        let vpqin: Vec<Value> = spec
            .pq_inputs
            .iter()
            .map(|(t, n)| {
                public_in += self.outputs[&(t.clone(), *n)].1;
                json!({"txid": t, "vout": n, "alg": 1, "pubkey": "ab".repeat(32), "sighashtype": 1})
            })
            .collect();
        let mut n = 0u32;
        let mut public_out = 0;
        let vout: Vec<Value> = spec
            .outputs
            .iter()
            .map(|(a, v)| {
                let o = json!({"value": *v as f64 / 1e8, "valueZat": v, "n": n,
                    "scriptPubKey": {"asm": "", "hex": "", "type": "pubkeyhash", "addresses": [a]}});
                self.outputs.insert((txid.clone(), n), (a.clone(), *v, false));
                n += 1;
                public_out += v;
                o
            })
            .collect();
        let vpqout: Vec<Value> = spec
            .pq_outputs
            .iter()
            .map(|(a, v)| {
                let o = json!({"value": *v as f64 / 1e8, "valueZat": v, "n": n, "alg": 1,
                    "keyHash": "09".repeat(32), "address": a});
                self.outputs
                    .insert((txid.clone(), n), (a.clone(), *v, true));
                n += 1;
                public_out += v;
                o
            })
            .collect();
        let (actions, vb) = spec.ironwood.unwrap_or((0, 0));
        let mut tx = json!({
            "txid": txid, "version": 6, "size": 200 + 100 * n as u64 + 1000 * actions, "locktime": 0,
            "expiryheight": 0, "vin": vin, "vout": vout, "vShieldedSpend": [], "vShieldedOutput": [],
            "vjoinsplit": [], "orchard": {"actions": [], "valueBalance": 0.0, "valueBalanceZat": 0},
            "valueBalance": 0.0, "valueBalanceZat": 0
        });
        if !vpqin.is_empty() {
            tx["vpqin"] = json!(vpqin);
        }
        if !vpqout.is_empty() {
            tx["vpqout"] = json!(vpqout);
        }
        if spec.ironwood.is_some() {
            tx["ironwood"] = json!({"actions": vec![json!({"cmx": "secret"}); actions as usize],
                "valueBalance": vb as f64 / 1e8, "valueBalanceZat": vb});
        }
        let fee = if coinbase.is_some() {
            0
        } else {
            public_in + vb - public_out
        };
        (tx, fee)
    }

    /// Mines a block paying `coinbase` (None: genesis, no outputs) with `txs`; `time_step`
    /// seconds after the previous block. Returns the block's txids.
    pub fn mine_block(
        &mut self,
        coinbase: Option<Coinbase>,
        txs: Vec<TxSpec>,
        time_step: i64,
    ) -> Vec<String> {
        let height = self.blocks.len() as u32;
        let mut built = Vec::new();
        let mut fees = 0;
        for spec in &txs {
            let (tx, fee) = self.build_tx(spec, None);
            fees += fee;
            built.push(tx);
        }
        // The miner gets the subsidy and 40% of fees; 60% go to the NSM (ZIP 235).
        let nsm_fees = fees / 10 * 6 + fees % 10 * 6 / 10;
        let paid = SUBSIDY + fees - nsm_fees;
        let script = format!("{:02x}{:08x}{:08x}", 0x53, height, self.branch);
        let cb_spec = match &coinbase {
            None => TxSpec::default(),
            Some(Coinbase::To(a)) => TxSpec {
                outputs: vec![(a.clone(), paid)],
                ..Default::default()
            },
            Some(Coinbase::Pq(a)) => TxSpec {
                pq_outputs: vec![(a.clone(), paid)],
                ..Default::default()
            },
            Some(Coinbase::Ironwood) => TxSpec {
                ironwood: Some((1, -paid)),
                ..Default::default()
            },
        };
        let (cb, _) = self.build_tx(&cb_spec, Some(script));
        built.insert(0, cb);

        // Value pools like zebrad's.
        let prev = self.blocks.last();
        let pool = |id: &str| -> i64 {
            prev.and_then(|b| {
                b["valuePools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"] == id)
                    .map(|p| p["chainValueZat"].as_i64().unwrap())
            })
            .unwrap_or(0)
        };
        let prev_nsm = prev.map_or(0, |b| {
            b["nsmValueBalance"]["chainValueZat"].as_i64().unwrap()
        });
        let mut transparent_delta = 0;
        let mut ironwood_delta = 0;
        for tx in &built {
            for o in tx["vout"]
                .as_array()
                .unwrap()
                .iter()
                .chain(tx["vpqout"].as_array().into_iter().flatten())
            {
                transparent_delta += o["valueZat"].as_i64().unwrap();
            }
            for i in tx["vin"]
                .as_array()
                .unwrap()
                .iter()
                .chain(tx["vpqin"].as_array().into_iter().flatten())
            {
                if let Some(t) = i["txid"].as_str() {
                    transparent_delta -=
                        self.outputs[&(t.to_owned(), i["vout"].as_u64().unwrap() as u32)].1;
                }
            }
            ironwood_delta -= tx["ironwood"]["valueBalanceZat"].as_i64().unwrap_or(0);
        }
        let entry = |id: &str, value: i64, delta: i64| {
            json!({"id": id, "chainValue": value as f64 / 1e8, "chainValueZat": value, "monitored": true,
                   "valueDelta": delta as f64 / 1e8, "valueDeltaZat": delta})
        };
        let transparent = pool("transparent") + transparent_delta;
        let ironwood = pool("ironwood") + ironwood_delta;
        let nsm = prev_nsm + if coinbase.is_some() { nsm_fees } else { 0 };
        let mut pools = vec![entry("transparent", transparent, transparent_delta)];
        for id in ["sprout", "sapling", "orchard", "lockbox"] {
            pools.push(entry(id, 0, 0));
        }
        pools.push(entry("ironwood", ironwood, ironwood_delta));
        let prev_supply = prev.map_or(0, |b| b["chainSupply"]["chainValueZat"].as_i64().unwrap());
        let supply = transparent + ironwood;
        let prev_time = prev.map_or(BASE_TIME, |b| b["time"].as_i64().unwrap());
        let hash = hex(0xb1 << 24 | self.branch, u64::from(height));
        let txids: Vec<String> = built
            .iter()
            .map(|t| t["txid"].as_str().unwrap().to_owned())
            .collect();
        let mut block = json!({
            "hash": hash, "height": height, "size": 1000 + built.len() * 300, "version": 4,
            "merkleroot": "ab".repeat(32), "time": prev_time + time_step, "bits": "200f0f0f",
            "difficulty": 1.0, "nTx": built.len(), "tx": built,
            "chainSupply": {"chainValue": supply as f64 / 1e8, "chainValueZat": supply, "monitored": true,
                            "valueDelta": (supply - prev_supply) as f64 / 1e8, "valueDeltaZat": supply - prev_supply},
            "valuePools": pools,
            "nsmValueBalance": entry("nsm", nsm, nsm - prev_nsm),
        });
        if let Some(prev) = self.blocks.last_mut() {
            block["previousblockhash"] = prev["hash"].clone();
            prev["nextblockhash"] = json!(hash);
        }
        for tx in block["tx"].as_array().unwrap() {
            let mut tx = tx.clone();
            tx["height"] = json!(height);
            tx["blockhash"] = json!(hash);
            self.txs.insert(tx["txid"].as_str().unwrap().to_owned(), tx);
        }
        // Mined transactions leave the mempool.
        self.mempool
            .retain(|(t, _, _)| !txids.iter().any(|id| t["txid"] == json!(id)));
        self.blocks.push(block);
        txids
    }

    /// Mines `count` blocks paying `coinbase`, 25 s apart.
    pub fn mine(&mut self, count: u32, coinbase: Coinbase) {
        for _ in 0..count {
            self.mine_block(Some(coinbase.clone()), vec![], 25);
        }
    }

    /// Cuts the chain back to `height` and switches to a new branch (so new blocks differ).
    pub fn reorg_to(&mut self, height: u32) {
        for block in self.blocks.drain(height as usize + 1..) {
            for tx in block["tx"].as_array().unwrap() {
                self.txs.remove(tx["txid"].as_str().unwrap());
            }
        }
        if let Some(tip) = self.blocks.last_mut() {
            tip.as_object_mut().unwrap().remove("nextblockhash");
        }
        self.branch += 1;
    }

    /// Adds a mempool transaction; returns its txid.
    pub fn add_to_mempool(&mut self, spec: &TxSpec, time: i64) -> String {
        let (tx, fee) = self.build_tx(spec, None);
        let txid = tx["txid"].as_str().unwrap().to_owned();
        self.txs.insert(txid.clone(), tx.clone());
        self.mempool.push((tx, fee, time));
        txid
    }

    fn block_by(&self, id: &str) -> Option<&Value> {
        match id.parse::<usize>() {
            Ok(h) if id.len() < 64 => self.blocks.get(h),
            _ => self.blocks.iter().find(|b| b["hash"] == json!(id)),
        }
    }

    pub fn answer(&self, method: &str, params: &Value) -> Result<Value, (i64, &'static str)> {
        let not_found = (-8, "not found");
        Ok(match method {
            "getblockchaininfo" => {
                let tip = self.blocks.last().unwrap();
                json!({"chain": "tcashregtest", "blocks": self.height(), "bestblockhash": tip["hash"],
                       "difficulty": 1.0, "valuePools": tip["valuePools"], "chainSupply": tip["chainSupply"],
                       "nsmValueBalance": tip["nsmValueBalance"]})
            }
            "getbestblockhash" => json!(self.hash(self.height())),
            "getblockcount" => json!(self.height()),
            "getblockhash" => {
                let h = params[0].as_u64().ok_or(not_found)? as usize;
                self.blocks.get(h).ok_or(not_found)?["hash"].clone()
            }
            "getblock" => {
                let block = self
                    .block_by(params[0].as_str().ok_or(not_found)?)
                    .ok_or(not_found)?;
                if params[1] == json!(1) {
                    let mut b = block.clone();
                    b["tx"] = json!(block["tx"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|t| t["txid"].clone())
                        .collect::<Vec<_>>());
                    b
                } else {
                    block.clone()
                }
            }
            "getrawtransaction" => self
                .txs
                .get(params[0].as_str().ok_or(not_found)?)
                .ok_or((-5, "no such tx"))?
                .clone(),
            "getrawmempool" if params[0] != json!(true) => {
                json!(self
                    .mempool
                    .iter()
                    .map(|(t, _, _)| t["txid"].clone())
                    .collect::<Vec<_>>())
            }
            "getrawmempool" => {
                let mut map = serde_json::Map::new();
                for (tx, fee, time) in &self.mempool {
                    map.insert(tx["txid"].as_str().unwrap().to_owned(), json!({
                        "size": tx["size"], "fee": *fee as f64 / 1e8, "modifiedfee": *fee as f64 / 1e8,
                        "time": time, "height": self.height(), "descendantcount": 1,
                        "descendantsize": tx["size"], "descendantfees": fee, "depends": []}));
                }
                Value::Object(map)
            }
            "getblocksubsidy" => json!({"miner": SUBSIDY as f64 / 1e8, "founders": 0.0,
                                         "fundingstreamstotal": 0.0, "lockboxtotal": 0.0,
                                         "totalblocksubsidy": SUBSIDY as f64 / 1e8}),
            "validateaddress" => {
                let a = params[0].as_str().unwrap_or_default();
                json!({"isvalid": ([TM, TM2, PQ, UNSEEN].contains(&a))})
            }
            _ => return Err((-32601, "method not found")),
        })
    }
}

pub type Chain = Arc<Mutex<MockChain>>;

/// Starts a mock zebrad serving `chain`; returns its URL and the log of methods called.
pub async fn serve(chain: Chain) -> (String, Arc<Mutex<Vec<String>>>) {
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let calls = log.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            let chain = chain.clone();
            let calls = calls.clone();
            async move {
                let method = request["method"].as_str().unwrap_or_default().to_owned();
                calls.lock().unwrap().push(method.clone());
                let answer = chain.lock().unwrap().answer(&method, &request["params"]);
                Json(match answer {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": 1, "result": result}),
                    Err((code, message)) => json!({"jsonrpc": "2.0", "id": 1, "error": {"code": code, "message": message}}),
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, log)
}

pub fn rpc(url: &str) -> RpcClient {
    RpcClient::new(
        url.to_owned(),
        Auth::None,
        Duration::from_secs(5),
        64 << 20,
        NonZeroUsize::new(64).unwrap(),
    )
    .unwrap()
}

/// A fresh temporary directory, removed when dropped.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("tcash-explorer-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The standard test chain: 2 transparent coinbase blocks to TM, 2 PQ3 coinbase to PQ, 1 Ironwood
/// coinbase, then a block with a spend of TM:0 and PQ:0 (paying TM2 and PQ, 10,000 fee) and a
/// shielding transaction (5,000 fee) and a fully shielded one (5,000 fee), then one more transparent block. Tip: 7.
pub fn standard_chain() -> MockChain {
    let mut c = MockChain::new();
    c.mine(2, Coinbase::To(TM.into()));
    c.mine(2, Coinbase::Pq(PQ.into()));
    c.mine(1, Coinbase::Ironwood);
    let tm_1 = c.txid(1, 0);
    let pq_3 = c.txid(3, 0);
    let tm_2 = c.txid(2, 0);
    c.mine_block(
        Some(Coinbase::To(TM.into())),
        vec![
            TxSpec {
                inputs: vec![(tm_1, 0)],
                pq_inputs: vec![(pq_3, 0)],
                outputs: vec![(TM2.into(), 300_000_000)],
                pq_outputs: vec![(PQ.into(), 2 * SUBSIDY - 300_000_000 - 10_000)],
                ironwood: Some((2, 0)),
            },
            TxSpec {
                inputs: vec![(tm_2, 0)],
                ironwood: Some((2, -(SUBSIDY - 5_000))),
                ..Default::default()
            },
            TxSpec {
                ironwood: Some((2, 5_000)),
                ..Default::default()
            },
        ],
        25,
    );
    c.mine(1, Coinbase::To(TM.into()));
    c
}

/// An explorer with an index synced to `chain` (and its mempool polled).
pub struct App {
    pub router: Router,
    pub chain: Chain,
    pub shared: Arc<Shared>,
    pub indexer: Indexer,
    pub calls: Arc<Mutex<Vec<String>>>,
    pub url: String,
    pub dir: TempDir,
}

impl App {
    pub async fn new(chain: MockChain) -> Self {
        let chain: Chain = Arc::new(Mutex::new(chain));
        let (url, calls) = serve(chain.clone()).await;
        let dir = TempDir::new("app");
        let db = Db::open(&dir.file("index.sqlite"), Network::Regtest, 2).unwrap();
        let shared = Shared::new(db, Network::Regtest);
        let indexer = Indexer::new(rpc(&url), shared.clone());
        let app = Self {
            router: router_with_index(
                Explorer {
                    rpc: rpc(&url),
                    network: Network::Regtest,
                },
                Some(shared.clone()),
                Limits::default(),
            ),
            chain,
            shared,
            indexer,
            calls,
            url,
            dir,
        };
        app.sync().await;
        app
    }

    pub async fn sync(&self) {
        for _ in 0..100 {
            let progress = self.indexer.sync_once().await.unwrap();
            if progress.synced() && progress.applied == 0 {
                self.indexer.poll_mempool().await.unwrap();
                return;
            }
        }
        panic!("the indexer didn't sync");
    }

    pub async fn get(&self, uri: &str) -> Reply {
        request(&self.router, "GET", uri).await
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: axum::http::HeaderMap,
    pub body: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }
}

pub async fn request(router: &Router, method: &str, uri: &str) -> Reply {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let response = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

/// The examples in API.md, by marker name.
pub fn examples() -> BTreeMap<String, Value> {
    let doc = include_str!("../../API.md");
    let mut out = BTreeMap::new();
    let mut rest = doc;
    while let Some(start) = rest.find("<!-- example ") {
        rest = &rest[start + "<!-- example ".len()..];
        let end = rest.find(" -->").expect("marker end");
        let name = rest[..end].to_owned();
        if name == "..." {
            continue; // the intro's mention of the marker
        }
        let open = rest.find("```json\n").expect("json block after marker") + "```json\n".len();
        let close = rest[open..].find("\n```").expect("json block end") + open;
        let value: Value = serde_json::from_str(&rest[open..close])
            .unwrap_or_else(|e| panic!("API.md example {name:?} isn't JSON: {e}"));
        assert!(
            out.insert(name.clone(), value).is_none(),
            "duplicate example {name}"
        );
        rest = &rest[close..];
    }
    out
}

pub fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Differences between the documented shape `doc` and `actual`, at `path`.
pub fn diff(doc: &Value, actual: &Value, path: &str, out: &mut Vec<String>) {
    match (doc, actual) {
        (Value::Null, _) | (_, Value::Null) => {}
        (Value::Object(d), Value::Object(a)) => {
            for key in d.keys().filter(|k| !a.contains_key(*k)) {
                out.push(format!("{path}.{key}: documented but missing"));
            }
            for key in a.keys().filter(|k| !d.contains_key(*k)) {
                out.push(format!("{path}.{key}: returned but not documented"));
            }
            for (key, dv) in d {
                if let Some(av) = a.get(key) {
                    diff(dv, av, &format!("{path}.{key}"), out);
                }
            }
        }
        (Value::Array(d), Value::Array(a)) => {
            if let Some(d0) = d.first() {
                for (i, av) in a.iter().enumerate() {
                    diff(d0, av, &format!("{path}[{i}]"), out);
                }
            }
        }
        (d, a) if type_name(d) == type_name(a) => {}
        (d, a) => out.push(format!(
            "{path}: documented {}, returned {}",
            type_name(d),
            type_name(a)
        )),
    }
}
