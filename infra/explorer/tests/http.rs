//! The explorer's pages and API against a mock zebrad that replays answers recorded from a real
//! TCASH Regtest node (`tests/fixtures/regtest.json`, made by `tests/fixtures/capture.sh`), plus
//! one synthetic transaction with transparent and PQ3 inputs.
//!
//! Regtest chain in the fixture: heights 1–2 transparent coinbase to `TM`, 3–4 PQ3 coinbase to
//! the bare `PQ` address, 5–6 Ironwood coinbase.

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{body::Body, http::Request, routing::post, Json, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tcash_explorer::{
    app::{router, Limits},
    detect_network,
    explorer::Explorer,
    network::Network,
    rpc::{Auth, RpcClient},
};
use tower::ServiceExt;

const TM: &str = "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw";
const PQ: &str = "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u";
const TX_TM_1: &str = "bcc9daa133ca39194957aaa969df8df6a5044521da8571468dd61cd93c98cec1";
const TX_PQ_3: &str = "c470308666876542a2f10b19f56ee13b71157dc459ecb0cdd7b854be0afec608";
const UNKNOWN: &str = "00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff";
/// A synthetic mempool transaction spending TX_TM_1:0 (transparent) and TX_PQ_3:0 (PQ3).
const SPEND: &str = "1111111111111111111111111111111111111111111111111111111111111111";

type Calls = Arc<Mutex<Vec<String>>>;

fn fixture() -> Vec<Value> {
    serde_json::from_str(include_str!("fixtures/regtest.json")).expect("fixture")
}

/// The hash of block 1 in the fixture (block hashes depend on the capture time; txids don't).
fn block_1() -> String {
    fixture()
        .into_iter()
        .find(|e| e["method"] == "getblock" && e["params"] == json!(["1", 1]))
        .expect("block 1")["result"]["hash"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn spend_tx() -> Value {
    json!({
        "txid": SPEND, "version": 6, "size": 8200, "locktime": 0, "expiryheight": 40,
        "vin": [{"txid": TX_TM_1, "vout": 0, "scriptSig": {"asm": "", "hex": ""}, "sequence": 4294967295u32}],
        "vout": [{"value": 3.0, "valueZat": 300_000_000, "n": 0,
                  "scriptPubKey": {"asm": "", "hex": "", "type": "pubkeyhash", "addresses": [TM]}}],
        "vpqin": [{"txid": TX_PQ_3, "vout": 0, "sequence": 4294967295u32, "alg": 1,
                   "pubkey": "ab".repeat(32), "sighashtype": 1}],
        "vpqout": [{"value": 1.0, "valueZat": 100_000_000, "n": 1, "alg": 1,
                    "keyHash": "09".repeat(32), "address": PQ}],
        "vShieldedSpend": [], "vShieldedOutput": [], "vjoinsplit": [],
        "orchard": {"actions": [], "valueBalance": 0.0, "valueBalanceZat": 0},
        "ironwood": {"actions": [{}, {}], "valueBalance": 0.0, "valueBalanceZat": 0},
        "valueBalance": 0.0, "valueBalanceZat": 0
    })
}

/// Starts a mock zebrad; returns its URL and the log of calls it received.
async fn mock_zebrad() -> (String, Calls) {
    let mut answers: HashMap<String, Value> = fixture()
        .into_iter()
        .map(|entry| {
            let key = format!("{} {}", entry["method"].as_str().unwrap(), entry["params"]);
            (key, entry)
        })
        .collect();
    answers.insert(
        format!("getrawtransaction {}", json!([SPEND, 1])),
        json!({"result": spend_tx()}),
    );
    let answers = Arc::new(answers);
    let calls: Calls = Arc::default();
    let log = calls.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            let answers = answers.clone();
            let log = log.clone();
            async move {
                let key = format!(
                    "{} {}",
                    request["method"].as_str().unwrap(),
                    request["params"]
                );
                log.lock().unwrap().push(key.clone());
                let reply = match answers.get(&key) {
                    Some(entry) if entry.get("error").is_some() => {
                        json!({"jsonrpc": "2.0", "id": 1, "error": entry["error"]})
                    }
                    Some(entry) => json!({"jsonrpc": "2.0", "id": 1, "result": entry["result"]}),
                    None => panic!("the fixture has no answer for {key}"),
                };
                Json(reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, calls)
}

async fn explorer() -> (Router, Calls) {
    let (url, calls) = mock_zebrad().await;
    let rpc = RpcClient::new(
        url,
        Auth::None,
        Duration::from_secs(5),
        16 * 1024 * 1024,
        NonZeroUsize::new(256).unwrap(),
    )
    .unwrap();
    let network = detect_network(&rpc).await.unwrap();
    assert_eq!(network, Network::Regtest);
    (router(Explorer { rpc, network }, Limits::default()), calls)
}

struct Reply {
    status: u16,
    location: Option<String>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }
}

async fn get(app: &Router, uri: &str) -> Reply {
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get("location")
        .map(|v| v.to_str().unwrap().to_owned());
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        location,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

#[tokio::test]
async fn home_shows_tip_pools_and_latest_blocks() {
    let (app, _) = explorer().await;
    let status = get(&app, "/api/v1/status").await;
    assert_eq!(status.status, 200);
    let s = status.json();
    assert_eq!(s["network"], "Regtest");
    assert_eq!(s["chain"], "tcashregtest");
    assert_eq!(s["tip_height"], 6);
    assert_eq!(s["latest_blocks"].as_array().unwrap().len(), 7);
    assert_eq!(s["latest_blocks"][0]["height"], 6);
    let pools: Vec<(String, String, i64)> = s["pools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["id"].as_str().unwrap().into(),
                p["status"].as_str().unwrap().into(),
                p["value_zat"].as_i64().unwrap(),
            )
        })
        .collect();
    // 4 transparent/PQ3 subsidies and 2 Ironwood subsidies of 2.08333333 TCSH each.
    assert_eq!(
        pools,
        [
            ("transparent".into(), "active".into(), 4 * 208_333_333),
            ("ironwood".into(), "active".into(), 2 * 208_333_333),
        ]
    );

    let page = get(&app, "/").await;
    assert_eq!(page.status, 200);
    for text in [
        "TCASH Regtest",
        "Ironwood (shielded)",
        "8.33333332 TCSH",
        "4.16666666 TCSH",
        "href=\"/block/6\"",
    ] {
        assert!(page.body.contains(text), "home page lacks {text:?}");
    }
    assert!(!page.body.contains("ZEC"));
    assert!(!page.body.contains("<script"));
    // Only active pools are listed (PLAN P53).
    assert!(!page.body.contains("unsupported on TCASH"));
}

#[tokio::test]
async fn block_by_height_and_hash() {
    let (app, _) = explorer().await;
    let block_1 = block_1();
    let by_height = get(&app, "/api/v1/block/1").await.json();
    let by_hash = get(&app, &format!("/api/v1/block/{block_1}")).await.json();
    assert_eq!(by_height, by_hash);
    assert_eq!(by_height["hash"], block_1.as_str());
    assert_eq!(by_height["confirmations"], 6);
    assert_eq!(by_height["transactions"][0]["txid"], TX_TM_1);
    assert_eq!(by_height["transactions"][0]["coinbase"], true);
    assert_eq!(
        by_height["transactions"][0]["public_output_zat"],
        208_333_333
    );

    let pq_block = get(&app, "/api/v1/block/3").await.json();
    assert_eq!(pq_block["transactions"][0]["pq_outputs"], 1);
    assert_eq!(pq_block["transactions"][0]["transparent_outputs"], 0);
    let iw_block = get(&app, "/api/v1/block/5").await.json();
    assert_eq!(iw_block["transactions"][0]["ironwood_actions"], 1);
    assert_eq!(iw_block["transactions"][0]["public_output_zat"], 0);

    let page = get(&app, "/block/1").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Block 1"));
    assert!(page.body.contains(&format!("href=\"/tx/{TX_TM_1}\"")));

    assert_eq!(get(&app, "/block/7").await.status, 404);
    assert_eq!(get(&app, &format!("/block/{UNKNOWN}")).await.status, 404);
    assert_eq!(get(&app, "/api/v1/block/notablock").await.status, 404);
    assert_eq!(
        get(&app, &format!("/block/{}", "1".repeat(600)))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn pq3_coinbase_transaction() {
    let (app, _) = explorer().await;
    let tx = get(&app, &format!("/api/v1/tx/{TX_PQ_3}")).await.json();
    assert_eq!(tx["height"], 3);
    assert_eq!(tx["confirmations"], 4);
    assert_eq!(tx["coinbase"], true);
    assert_eq!(tx["outputs"], json!([]));
    assert_eq!(
        tx["pq_outputs"],
        json!([{"index": 0, "alg": 1, "alg_name": "SLH-DSA-SHA2-128s", "key_hash": "09".repeat(32),
                "address": PQ, "value_zat": 208_333_333}])
    );
    assert_eq!(tx["fee_zat"], Value::Null);

    let page = get(&app, &format!("/tx/{TX_PQ_3}")).await;
    assert_eq!(page.status, 200);
    for text in [
        "PQ3 outputs (1)",
        "SLH-DSA-SHA2-128s",
        PQ,
        "2.08333333 TCSH",
        "Coinbase",
    ] {
        assert!(page.body.contains(text), "tx page lacks {text:?}");
    }
    assert_eq!(get(&app, &format!("/tx/{UNKNOWN}")).await.status, 404);
}

#[tokio::test]
async fn ironwood_transaction_shows_only_count_and_value_balance() {
    let (app, _) = explorer().await;
    let block = get(&app, "/api/v1/block/5").await.json();
    let txid = block["transactions"][0]["txid"]
        .as_str()
        .unwrap()
        .to_owned();
    let tx = get(&app, &format!("/api/v1/tx/{txid}")).await.json();
    assert_eq!(
        tx["ironwood"],
        json!({"actions": 1, "value_balance_zat": -208_333_333})
    );
    assert!(tx.get("orchard").is_none());
    assert_eq!(tx["unsupported_pool_data"], false);
    let page = get(&app, &format!("/tx/{txid}")).await;
    assert!(page.body.contains("2.08333333 TCSH entering the pool"));
    // No shielded note data (commitments, ciphertexts) is ever rendered.
    assert!(!page.body.contains("encCiphertext") && !page.body.contains("cmx"));
}

#[tokio::test]
async fn spend_with_transparent_and_pq3_inputs() {
    let (app, _) = explorer().await;
    let tx = get(&app, &format!("/api/v1/tx/{SPEND}")).await.json();
    assert_eq!(tx["height"], Value::Null);
    assert_eq!(tx["confirmations"], 0);
    assert_eq!(tx["coinbase"], false);
    assert_eq!(
        tx["inputs"],
        json!([{"coinbase": null, "prev_txid": TX_TM_1, "prev_index": 0, "address": TM,
                "value_zat": 208_333_333}])
    );
    assert_eq!(
        tx["pq_inputs"],
        json!([{"prev_txid": TX_PQ_3, "prev_index": 0, "alg": 1, "alg_name": "SLH-DSA-SHA2-128s",
                "key_hash": "09".repeat(32), "address": PQ, "value_zat": 208_333_333}])
    );
    assert_eq!(tx["ironwood"]["actions"], 2);
    // 2 × 2.08333333 in, 3 + 1 out.
    assert_eq!(tx["fee_zat"], 16_666_666);
    let page = get(&app, &format!("/tx/{SPEND}")).await;
    assert!(page.body.contains("In the mempool"));
    assert!(page.body.contains("PQ3 inputs (1)"));
    assert!(page.body.contains("0.16666666 TCSH"));
}

#[tokio::test]
async fn transparent_and_pq3_address_pages() {
    let (app, _) = explorer().await;
    let t = get(&app, &format!("/api/v1/address/{TM}")).await.json();
    assert_eq!(t["kind"], "transparent");
    assert_eq!(t["balance_zat"], 2 * 208_333_333);
    assert_eq!(t["transaction_count"], 2);
    // Newest first.
    assert_eq!(t["txids"][1], TX_TM_1);
    assert_eq!(t["utxo_count"], 2);
    assert_eq!(t["utxos"][0]["height"], 2);

    let pq = get(&app, &format!("/api/v1/address/{PQ}")).await.json();
    assert_eq!(pq["kind"], "pq3");
    assert_eq!(pq["balance_zat"], 2 * 208_333_333);
    assert_eq!(pq["received_zat"], 2 * 208_333_333);
    assert_eq!(pq["txids"][1], TX_PQ_3);
    assert_eq!(pq["utxos"][0]["value_zat"], 208_333_333);

    let page = get(&app, &format!("/address/{PQ}")).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("PQ3 address"));
    assert!(page.body.contains("4.16666666 TCSH"));
    // Uppercase Bech32 is the same address.
    let upper = get(
        &app,
        &format!("/api/v1/address/{}", PQ.to_ascii_uppercase()),
    )
    .await;
    assert_eq!(upper.json()["address"], PQ);
}

#[tokio::test]
async fn other_networks_and_zcash_addresses_are_refused() {
    let (app, calls) = explorer().await;
    for (address, reason) in [
        ("tmAY8EgUDr45QEAq4QcE19fGCoqYSfBNXzh", "Zcash address"),
        ("t1JhNuqypTPZu5vdcjsvGHzbTCrTd9Xwtru", "Zcash address"),
        ("T18bWJVjVbDYBfp9QXsVee7e8tquzuGwvpo", "TCASH Mainnet address"),
        (
            "tcpqtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjpsw6xp",
            "TCASH Testnet address",
        ),
        ("utest1qqqqqqqqqqqqqqqq", "Zcash address"),
        ("tcstest1qqqqqqqqqqqq", "TCASH Testnet address"),
        ("tcsregtest1qqqqqqqqqqqq", "not a supported TCASH address"),
        (
            "tcuregtest12m8e5za8zwlnj7j6r5mpst7687dkkuqsx0e98ru9k7s57ks20q5lmsyvutar4pz5sdee6rhcacq86qxjxn000p06fxzg25a2rc3esrka",
            "no public balance",
        ),
    ] {
        let api = get(&app, &format!("/api/v1/address/{address}")).await;
        assert_eq!(api.status, 400, "{address}");
        assert!(api.json()["error"].as_str().unwrap().contains(reason), "{address}: {}", api.body);
        let search = get(&app, &format!("/search?q={address}")).await;
        assert_eq!(search.status, 400, "{address}");
        assert!(search.body.contains(reason), "{address}");
    }
    // A local refusal never reaches zebrad; only the startup and nothing else was called.
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        ["getblockchaininfo []".to_owned()]
    );
}

#[tokio::test]
async fn search_redirects() {
    let (app, _) = explorer().await;
    let block_1 = block_1();
    for (q, to) in [
        ("4".to_owned(), "/block/4".to_owned()),
        (format!(" {block_1} "), format!("/block/{block_1}")),
        (TX_TM_1.to_owned(), format!("/tx/{TX_TM_1}")),
        (TM.to_owned(), format!("/address/{TM}")),
        (PQ.to_owned(), format!("/address/{PQ}")),
    ] {
        let reply = get(&app, &format!("/search?q={}", q.replace(' ', "+"))).await;
        assert_eq!(reply.status, 303, "{q}");
        assert_eq!(reply.location.as_deref(), Some(to.as_str()), "{q}");
    }
    assert_eq!(get(&app, &format!("/search?q={UNKNOWN}")).await.status, 404);
    assert_eq!(get(&app, "/search?q=").await.status, 400);
    assert_eq!(
        get(&app, &format!("/search?q={}", "x".repeat(600)))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn input_is_escaped_and_nothing_is_passed_through() {
    let (app, calls) = explorer().await;
    let reply = get(&app, "/search?q=%3Cscript%3Ealert(1)%3C%2Fscript%3E").await;
    assert_eq!(reply.status, 404);
    assert!(reply.body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!reply.body.contains("<script>"));
    for path in [
        "/api/v1/rpc",
        "/api/v1/getblockchaininfo",
        "/rpc",
        "/api/v1/status/extra",
    ] {
        assert_eq!(get(&app, path).await.status, 404, "{path}");
    }
    assert_eq!(calls.lock().unwrap().len(), 1);

    let response = app
        .clone()
        .oneshot(Request::post("/").body(Body::from("{}")).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 405);

    let home = app
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let csp = home.headers()["content-security-policy"].to_str().unwrap();
    assert!(csp.starts_with("default-src 'none'"));
    assert_eq!(home.headers()["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn refuses_a_zcash_node() {
    let app = Router::new().route(
        "/",
        post(|| async { Json(json!({"jsonrpc": "2.0", "id": 1, "result": {"chain": "test", "blocks": 0, "bestblockhash": "00", "difficulty": 1.0}})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let rpc = RpcClient::new(
        url,
        Auth::None,
        Duration::from_secs(5),
        1 << 20,
        NonZeroUsize::new(4).unwrap(),
    )
    .unwrap();
    let error = detect_network(&rpc).await.unwrap_err();
    assert!(error.contains("not a TCASH network"), "{error}");
}

#[tokio::test]
async fn unreachable_node_is_a_502_without_details() {
    let rpc = RpcClient::new(
        "http://127.0.0.1:9/".into(),
        Auth::None,
        Duration::from_secs(2),
        1 << 20,
        NonZeroUsize::new(4).unwrap(),
    )
    .unwrap();
    let app = router(
        Explorer {
            rpc,
            network: Network::Testnet,
        },
        Limits::default(),
    );
    let page = get(&app, "/").await;
    assert_eq!(page.status, 502);
    assert!(page.body.contains("Node unavailable"));
    assert!(!page.body.contains("127.0.0.1"));
    let api = get(&app, "/api/v1/status").await;
    assert_eq!(api.status, 502);
    assert_eq!(api.json(), json!({"error": "node unavailable"}));
}
