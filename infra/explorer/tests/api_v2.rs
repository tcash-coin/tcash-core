//! The v2 API (API.md §3) against an index of the mock chain (`tests/common`): values, pagination,
//! errors, CORS and caching headers.

mod common;

use common::*;
use serde_json::{json, Value};
use tcash_explorer::{
    app::{router, Limits},
    explorer::Explorer,
    network::Network,
};

async fn app_with_mempool() -> (App, String) {
    let mut chain = standard_chain();
    let tm_7 = chain.txid(7, 0);
    let pending = chain.add_to_mempool(
        &TxSpec {
            inputs: vec![(tm_7, 0)],
            outputs: vec![(TM2.into(), SUBSIDY - 3_000)],
            ..Default::default()
        },
        BASE_TIME + 500,
    );
    (App::new(chain).await, pending)
}

#[tokio::test]
async fn stats_match_the_chain() {
    let (app, _) = app_with_mempool().await;
    let r = app.get("/api/v2/stats").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("cache-control"), Some("public, max-age=5"));
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    let s = r.json();
    let chain = app.chain.lock().unwrap();
    let tip = &chain.blocks[7];
    let supply = tip["chainSupply"]["chainValueZat"].as_i64().unwrap();
    assert_eq!(s["network"], "regtest");
    assert_eq!(s["chain"], "tcashregtest");
    assert_eq!(s["tip"]["height"], 7);
    assert_eq!(s["tip"]["hash"], tip["hash"]);
    assert_eq!(
        s["index"],
        json!({"height": 7, "hash": tip["hash"], "node_height": 7, "synced": true})
    );
    assert_eq!(s["supply"]["circulating_zat"], supply);
    assert_eq!(s["supply"]["max_tcsh"], "21000000.00000000");
    assert_eq!(
        s["reward"],
        json!({"current_zat": SUBSIDY, "current_tcsh": "2.08333333"})
    );
    assert_eq!(s["halving"]["next_height"], 5_039_995);
    assert_eq!(s["halving"]["blocks_remaining"], 5_039_995 - 7);
    assert_eq!(s["halving"]["next_reward_zat"], 104_166_666);
    assert_eq!(s["pq3"]["value_zat"], 3 * SUBSIDY - 300_010_000);
    assert_eq!(
        s["mempool"],
        json!({"tx_count": 1, "bytes": 300, "fees_zat": 3_000})
    );
    assert_eq!(s["block_time_avg_s"], 25.0);
    let ids: Vec<&str> = s["pools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["transparent", "ironwood"]);
    let ironwood = tip["valuePools"][5]["chainValueZat"].as_i64().unwrap();
    assert_eq!(s["pools"][1]["value_zat"], ironwood);
    assert_eq!(s["shielded_share"], json!(ironwood as f64 / supply as f64));
    assert_eq!(s["latest_blocks"].as_array().unwrap().len(), 8);
    assert_eq!(s["latest_blocks"][0]["height"], 7);
}

#[tokio::test]
async fn blocks_are_paged_by_cursor() {
    let (app, _) = app_with_mempool().await;
    let first = app.get("/api/v2/blocks?limit=3").await.json();
    let heights = |v: &Value| {
        v["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["height"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(heights(&first), [7, 6, 5]);
    assert_eq!(first["next_cursor"], "5");
    let second = app.get("/api/v2/blocks?limit=3&cursor=5").await.json();
    assert_eq!(heights(&second), [4, 3, 2]);
    let last = app.get("/api/v2/blocks?limit=3&cursor=2").await.json();
    assert_eq!(heights(&last), [1, 0]);
    assert_eq!(last["next_cursor"], Value::Null);
    for bad in [
        "limit=0",
        "limit=101",
        "cursor=x",
        "cursor=1.2",
        "limit=1&cursor=-3",
    ] {
        let r = app.get(&format!("/api/v2/blocks?{bad}")).await;
        assert_eq!(r.status, 400, "{bad}");
        assert_eq!(r.json()["error"]["code"], "invalid_input");
        assert_eq!(r.header("cache-control"), Some("no-store"));
    }
}

#[tokio::test]
async fn block_by_height_and_hash() {
    let (app, _) = app_with_mempool().await;
    let chain_block = app.chain.lock().unwrap().blocks[6].clone();
    let by_height = app.get("/api/v2/block/6").await.json();
    let by_hash = app
        .get(&format!(
            "/api/v2/block/{}",
            chain_block["hash"].as_str().unwrap()
        ))
        .await
        .json();
    assert_eq!(by_height, by_hash);
    assert_eq!(by_height["confirmations"], 2);
    assert_eq!(by_height["tx_count"], 4);
    assert_eq!(by_height["fees_zat"], 20_000);
    assert_eq!(
        by_height["previous_block_hash"],
        chain_block["previousblockhash"]
    );
    assert_eq!(by_height["next_block_hash"], chain_block["nextblockhash"]);
    assert_eq!(
        by_height["supply_zat"],
        chain_block["chainSupply"]["chainValueZat"]
    );
    assert_eq!(by_height["nsm_zat"], 12_000);
    // Inherited pools TCASH doesn't use, lockbox included, are left out while empty (PLAN P53).
    let ids: Vec<&str> = by_height["pools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["transparent", "ironwood"]);
    let tx = &by_height["transactions"];
    assert_eq!(tx.as_array().unwrap().len(), 4);
    assert_eq!(tx[1]["fee_zat"], 10_000);
    assert_eq!(
        (tx[1]["has_pq3"].clone(), tx[3]["fully_shielded"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(by_height["transactions_next_cursor"], Value::Null);
    // Paging the transactions.
    let page = app.get("/api/v2/block/6/transactions?limit=3").await.json();
    assert_eq!(page["next_cursor"], "2");
    let rest = app
        .get("/api/v2/block/6/transactions?limit=3&cursor=2")
        .await
        .json();
    assert_eq!(rest["transactions"][0]["index"], 3);
    assert_eq!(rest["next_cursor"], Value::Null);
    // The tip has no next block; unknown blocks are 404 JSON.
    assert_eq!(
        app.get("/api/v2/block/7").await.json()["next_block_hash"],
        Value::Null
    );
    for missing in ["8", &"ab".repeat(32), "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw"] {
        let r = app.get(&format!("/api/v2/block/{missing}")).await;
        assert_eq!(
            (r.status, r.json()["error"]["code"].clone()),
            (404, json!("not_found")),
            "{missing}"
        );
    }
}

#[tokio::test]
async fn transactions_mined_and_in_the_mempool() {
    let (app, pending) = app_with_mempool().await;
    let (spend, tm_1, pq_3, tm_7) = {
        let c = app.chain.lock().unwrap();
        (c.txid(6, 1), c.txid(1, 0), c.txid(3, 0), c.txid(7, 0))
    };
    let t = app.get(&format!("/api/v2/tx/{spend}")).await.json();
    assert_eq!(t["status"], "mined");
    assert_eq!(
        (
            t["height"].clone(),
            t["index"].clone(),
            t["confirmations"].clone()
        ),
        (json!(6), json!(1), json!(2))
    );
    assert_eq!(t["fee_zat"], 10_000);
    assert_eq!(t["public_input_zat"], 2 * SUBSIDY);
    assert_eq!(
        t["inputs"],
        json!([{"index": 0, "coinbase": null, "prev_txid": tm_1, "prev_index": 0, "address": TM, "value_zat": SUBSIDY}])
    );
    assert_eq!(t["pq3_inputs"][0]["key_hash"], "09".repeat(32));
    assert_eq!(t["pq3_inputs"][0]["prev_txid"], pq_3);
    assert_eq!(t["pq3_inputs"][0]["value_zat"], SUBSIDY);
    assert_eq!(t["pq3_outputs"][0]["index"], 1);
    assert_eq!(t["pq3_outputs"][0]["alg_name"], "SLH-DSA-SHA2-128s");
    assert_eq!(t["ironwood"], json!({"actions": 2, "value_balance_zat": 0}));
    assert!(t.get("orchard").is_none());
    // The spent output names its spender.
    let cb = app.get(&format!("/api/v2/tx/{tm_1}")).await.json();
    assert_eq!(cb["coinbase"], true);
    assert_eq!(cb["inputs"][0]["coinbase"].as_str().unwrap().len(), 18);
    assert_eq!(
        cb["outputs"][0]["spent_by"],
        json!({"txid": spend, "input_index": 0, "height": 6})
    );
    assert_eq!(cb["fee_zat"], Value::Null);
    // A mempool transaction: details from the node, input values from the index.
    let m = app.get(&format!("/api/v2/tx/{pending}")).await.json();
    assert_eq!(m["status"], "mempool");
    assert_eq!(
        (m["height"].clone(), m["confirmations"].clone()),
        (Value::Null, json!(0))
    );
    assert_eq!(m["inputs"][0]["prev_txid"], tm_7);
    assert_eq!(m["inputs"][0]["value_zat"], SUBSIDY);
    assert_eq!(m["fee_zat"], 3_000);
    // Unknown.
    assert_eq!(
        app.get(&format!("/api/v2/tx/{}", "cd".repeat(32)))
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn addresses_history_utxos_and_balance_over_time() {
    let (app, _) = app_with_mempool().await;
    let a = app.get(&format!("/api/v2/address/{TM}")).await.json();
    assert_eq!(a["kind"], "transparent");
    assert_eq!(a["balance_zat"], 2 * SUBSIDY + 8_000);
    assert_eq!(
        a["received_zat"].as_i64().unwrap() - a["sent_zat"].as_i64().unwrap(),
        2 * SUBSIDY + 8_000
    );
    assert_eq!(a["tx_count"], 6);
    assert_eq!(a["utxo_count"], 2);
    assert_eq!(a["first_seen"]["height"], 1);
    assert_eq!(a["last_seen"]["height"], 7);
    let pq = app.get(&format!("/api/v2/address/{PQ}")).await.json();
    assert_eq!(
        (pq["kind"].clone(), pq["balance_zat"].clone()),
        (json!("pq3"), json!(3 * SUBSIDY - 300_010_000))
    );

    // History pages: newest first, balances after each, consistent across pages.
    let mut all = Vec::new();
    let mut uri = format!("/api/v2/address/{TM}/transactions?limit=4");
    loop {
        let page = app.get(&uri).await.json();
        all.extend(page["transactions"].as_array().unwrap().clone());
        match page["next_cursor"].as_str() {
            Some(c) => uri = format!("/api/v2/address/{TM}/transactions?limit=4&cursor={c}"),
            None => break,
        }
    }
    assert_eq!(all.len(), 6);
    assert_eq!(all[0]["balance_zat"], a["balance_zat"]);
    for pair in all.windows(2) {
        assert_eq!(
            pair[1]["balance_zat"].as_i64().unwrap(),
            pair[0]["balance_zat"].as_i64().unwrap() - pair[0]["delta_zat"].as_i64().unwrap()
        );
    }
    assert_eq!(all[5]["balance_zat"], all[5]["delta_zat"]);
    // UTXOs page by page.
    let first = app
        .get(&format!("/api/v2/address/{TM}/utxos?limit=1"))
        .await
        .json();
    assert_eq!(first["utxos"][0]["height"], 7);
    let next = first["next_cursor"].as_str().unwrap().to_owned();
    let second = app
        .get(&format!("/api/v2/address/{TM}/utxos?limit=1&cursor={next}"))
        .await
        .json();
    assert_eq!(second["utxos"][0]["height"], 6);
    // Balance over time ends at the balance.
    let h = app
        .get(&format!("/api/v2/address/{TM}/balance-history"))
        .await
        .json();
    let points = h["points"].as_array().unwrap();
    assert_eq!(points.len(), 6);
    assert_eq!(points.last().unwrap()[2], a["balance_zat"]);
    assert_eq!(h["sampled"], false);
    // An address never seen: zeros (zebrad confirms it's valid); a bad checksum is refused.
    let unseen = app.get(&format!("/api/v2/address/{UNSEEN}")).await.json();
    assert_eq!(
        (unseen["tx_count"].clone(), unseen["balance_zat"].clone()),
        (json!(0), json!(0))
    );
    assert_eq!(
        (unseen["first_seen"].clone(), unseen["utxo_count"].clone()),
        (Value::Null, json!(0))
    );
    let bad = app.get(&format!("/api/v2/address/{BAD_CHECKSUM}")).await;
    assert_eq!(
        (bad.status, bad.json()["error"]["code"].clone()),
        (400, json!("refused"))
    );
}

#[tokio::test]
async fn refusals_never_reach_the_node() {
    let (app, _) = app_with_mempool().await;
    let before = app.calls.lock().unwrap().len();
    for refused in [
        "tmAY8EgUDr45QEAq4QcE19fGCoqYSfBNXzh",
        "T18bWJVjVbDYBfp9QXsVee7e8tquzuGwvpo",
        "tcpqtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjpsw6xp",
        "tcuregtest12m8e5za8zwlnj7j6r5mpst7687dkkuqsx0e98ru9k7s57ks20q5lmsyvutar4pz5sdee6rhcacq86qxjxn000p06fxzg25a2rc3esrka",
    ] {
        for path in ["", "/transactions", "/utxos", "/balance-history"] {
            let r = app.get(&format!("/api/v2/address/{refused}{path}")).await;
            assert_eq!(r.status, 400, "{refused}{path}");
            assert_eq!(r.json()["error"]["code"], "refused");
        }
        assert_eq!(app.get(&format!("/api/v2/search?q={refused}")).await.status, 400);
    }
    assert_eq!(
        app.calls.lock().unwrap().len(),
        before,
        "a refused input reached the node"
    );
    let long = "1".repeat(600);
    assert_eq!(
        app.get(&format!("/api/v2/address/{long}")).await.json()["error"]["code"],
        "invalid_input"
    );
}

#[tokio::test]
async fn search_resolves_every_kind() {
    let (app, pending) = app_with_mempool().await;
    let (hash3, txid) = {
        let c = app.chain.lock().unwrap();
        (c.hash(3), c.txid(3, 0))
    };
    let s = app.get("/api/v2/search?q=3").await.json();
    assert_eq!(
        s,
        json!({"type": "block", "height": 3, "hash": hash3, "txid": null, "address": null, "status": null})
    );
    assert_eq!(
        app.get(&format!("/api/v2/search?q={hash3}")).await.json()["height"],
        3
    );
    assert_eq!(
        app.get(&format!("/api/v2/search?q={txid}")).await.json()["status"],
        "mined"
    );
    assert_eq!(
        app.get(&format!("/api/v2/search?q={pending}")).await.json()["status"],
        "mempool"
    );
    let a = app
        .get(&format!("/api/v2/search?q={}", PQ.to_uppercase()))
        .await
        .json();
    assert_eq!(
        (a["type"].clone(), a["address"].clone()),
        (json!("address"), json!(PQ))
    );
    assert_eq!(app.get("/api/v2/search?q=99").await.status, 404);
    assert_eq!(
        app.get(&format!("/api/v2/search?q={}", "cd".repeat(32)))
            .await
            .status,
        404
    );
    assert_eq!(app.get("/api/v2/search?q=").await.status, 400);
}

#[tokio::test]
async fn mempool_charts_supply_health() {
    let (app, pending) = app_with_mempool().await;
    let m = app.get("/api/v2/mempool").await.json();
    assert_eq!(
        (m["tx_count"].clone(), m["truncated"].clone()),
        (json!(1), json!(false))
    );
    assert_eq!(m["transactions"][0]["txid"], pending);
    assert_eq!(m["transactions"][0]["fee_zat"], 3_000);

    let list = app.get("/api/v2/charts").await;
    assert_eq!(list.header("cache-control"), Some("public, max-age=60"));
    let list = list.json();
    assert_eq!(list["series"].as_array().unwrap().len(), 14);
    for series in list["series"].as_array().unwrap() {
        let id = series["id"].as_str().unwrap();
        for range in ["24h", "7d", "30d", "90d", "1y", "all"] {
            let r = app.get(&format!("/api/v2/charts/{id}?range={range}")).await;
            assert_eq!(r.status, 200, "{id} {range}: {}", r.body);
            let c = r.json();
            if id != "mempool" {
                assert!(!c["points"].as_array().unwrap().is_empty(), "{id} {range}");
            }
        }
    }
    // Values: 24h buckets of 5 minutes over 8 blocks 25 s apart.
    let tx = app
        .get("/api/v2/charts/transactions?range=all")
        .await
        .json();
    assert_eq!(tx["bucket_s"], 60);
    let total: i64 = tx["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p[1].as_i64().unwrap())
        .sum();
    assert_eq!(total, 1 + 5 + 4 + 1);
    let fees = app.get("/api/v2/charts/fees?range=24h").await.json();
    let total: i64 = fees["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p[1].as_i64().unwrap())
        .sum();
    assert_eq!(total, 20_000);
    let bt = app.get("/api/v2/charts/block_time?range=all").await.json();
    assert!(
        bt["points"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p[1] == json!(25.0)),
        "{bt}"
    );
    let share = app
        .get("/api/v2/charts/shielded_share?range=all")
        .await
        .json();
    let values: Vec<&Value> = share["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p[1])
        .collect();
    assert!(values.contains(&&json!(1.0 / 3.0)), "{share}");
    // The counts behind `shielded_share`: per bucket, shielded ÷ non-coinbase is that bucket's share.
    let shielded = app
        .get("/api/v2/charts/shielded_transactions?range=all")
        .await
        .json();
    let noncoinbase = app
        .get("/api/v2/charts/noncoinbase_transactions?range=all")
        .await
        .json();
    let points = |v: &Value| -> Vec<(i64, i64)> {
        v["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_i64().unwrap(), p[1].as_i64().unwrap()))
            .collect()
    };
    let (sh, nc) = (points(&shielded), points(&noncoinbase));
    assert_eq!(sh.len(), nc.len(), "{shielded} {noncoinbase}");
    assert!(sh.iter().map(|p| p.1).sum::<i64>() > 0, "{shielded}");
    for (((t, s), (t2, n)), p) in sh.iter().zip(&nc).zip(share["points"].as_array().unwrap()) {
        assert_eq!((t, t), (t2, &p[0].as_i64().unwrap()));
        let expected = if *n == 0 {
            json!(null)
        } else {
            json!(*s as f64 / *n as f64)
        };
        assert_eq!(p[1], expected, "bucket {t}");
    }
    let pq = app.get("/api/v2/charts/pq3_value?range=all").await.json();
    assert_eq!(
        pq["points"].as_array().unwrap().last().unwrap()[1],
        3 * SUBSIDY - 300_010_000
    );
    assert_eq!(app.get("/api/v2/charts/nope").await.status, 400);
    assert_eq!(app.get("/api/v2/charts/fees?range=2d").await.status, 400);

    let supply = app.get("/api/v2/supply").await.json();
    let schedule = supply["schedule"].as_array().unwrap();
    assert_eq!(schedule[0]["start_height"], 1);
    assert_eq!(schedule[0]["end_height"], 5_039_994);
    assert_eq!(schedule[1]["start_height"], 5_039_995);
    assert_eq!(schedule[1]["block_subsidy_zat"], 104_166_666);
    let cap = schedule.last().unwrap()["supply_at_end_zat"]
        .as_i64()
        .unwrap();
    assert!(
        cap <= 2_100_000_000_000_000 && cap > 2_099_000_000_000_000,
        "{cap}"
    );

    let health = app.get("/api/v2/health").await.json();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["lag_blocks"], 0);
}

#[tokio::test]
async fn website_stats_have_the_collector_shape() {
    let (app, _) = app_with_mempool().await;
    let w = app.get("/api/v2/website/stats.json").await.json();
    let keys: Vec<&String> = w.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 12);
    assert_eq!(w["network"], "regtest");
    assert_eq!(w["supply"]["max"], "21000000");
    assert_eq!(w["reward"]["current"], "2.08333333");
    assert_eq!(w["halving"]["next_height"], 5_039_995);
    assert_eq!(w["params"]["target_spacing_s"], 25);
    assert_eq!(w["genesis"]["coins_created"], 0);
    let pools: Vec<&String> = w["pools"].as_object().unwrap().keys().collect();
    assert_eq!(pools, ["ironwood", "nsm", "transparent"]);
    assert!(w["updated"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        w["history"]["hashrate"].as_array().unwrap().len(),
        w["history"]["difficulty"].as_array().unwrap().len()
    );
}

#[tokio::test]
async fn cors_methods_and_unknown_routes() {
    let (app, _) = app_with_mempool().await;
    let r = request(&app.router, "OPTIONS", "/api/v2/stats").await;
    assert_eq!(r.status, 204);
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    assert_eq!(
        r.header("access-control-allow-methods"),
        Some("GET, HEAD, OPTIONS")
    );
    assert_eq!(r.header("access-control-max-age"), Some("86400"));
    let r = request(&app.router, "POST", "/api/v2/stats").await;
    assert_eq!(
        (r.status, r.json()["error"]["code"].clone()),
        (405, json!("method_not_allowed"))
    );
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    let r = request(&app.router, "HEAD", "/api/v2/stats").await;
    assert_eq!((r.status, r.body.as_str()), (200, ""));
    for path in [
        "/api/v2/rpc",
        "/api/v2/getblockchaininfo",
        "/api/v2/stats/x",
    ] {
        let r = app.get(path).await;
        assert_eq!(
            (r.status, r.json()["error"]["code"].clone()),
            (404, json!("not_found")),
            "{path}"
        );
    }
    // HTML pages carry no CORS headers; v1 is unchanged.
    let r = app.get("/").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("access-control-allow-origin"), None);
    assert_eq!(app.get("/api/v1/status").await.json()["tip_height"], 7);
}

#[tokio::test]
async fn v2_is_disabled_without_an_index() {
    let chain = std::sync::Arc::new(std::sync::Mutex::new(standard_chain()));
    let (url, _) = serve(chain).await;
    let app = router(
        Explorer {
            rpc: rpc(&url),
            network: Network::Regtest,
        },
        Limits::default(),
    );
    for path in ["/api/v2/stats", "/api/v2/block/1"] {
        let r = request(&app, "GET", path).await;
        assert_eq!(
            (r.status, r.json()["error"]["code"].clone()),
            (503, json!("unavailable")),
            "{path}"
        );
    }
}

#[tokio::test]
async fn reorg_is_reflected_in_the_api() {
    let (app, _) = app_with_mempool().await;
    let old = app.get("/api/v2/block/6").await.json();
    {
        let mut c = app.chain.lock().unwrap();
        c.reorg_to(5);
        c.mine(3, Coinbase::To(TM2.into()));
    }
    app.sync().await;
    let new = app.get("/api/v2/block/6").await.json();
    assert_ne!(old["hash"], new["hash"]);
    assert_eq!(
        app.get(&format!("/api/v2/block/{}", old["hash"].as_str().unwrap()))
            .await
            .status,
        404
    );
    // The spend in the old block 6 is gone: TM's coinbase output 1 is unspent again.
    let a = app.get(&format!("/api/v2/address/{TM}")).await.json();
    assert_eq!(a["balance_zat"], 2 * SUBSIDY);
    assert_eq!(app.get("/api/v2/stats").await.json()["tip"]["height"], 8);
}

/// EXP2-7: with an index, v1's pages show a block's age from when the explorer first saw it, or
/// from its header time (marked) when it didn't see it live, and keep the header time; `/api/v1`
/// carries `first_seen`.
#[tokio::test]
async fn v1_pages_use_first_seen_for_block_age() {
    let app = App::new(standard_chain()).await;
    let seen = app
        .shared
        .db
        .read(|tx| tcash_explorer::db::block_summary(tx, 7))
        .await
        .unwrap()
        .unwrap()
        .first_seen
        .expect("the tip was indexed at the node's tip");

    let status = app.get("/api/v1/status").await.json();
    assert_eq!(status["latest_blocks"][0]["height"], 7);
    assert_eq!(status["latest_blocks"][0]["first_seen"], seen);
    assert_eq!(status["latest_blocks"][1]["first_seen"], Value::Null);
    let block = app.get("/api/v1/block/7").await.json();
    assert_eq!(block["first_seen"], seen);
    assert!(block["time"].as_i64().unwrap() > 0);

    let home = app.get("/").await.body;
    assert!(home.contains("Header time"), "{home}");
    // Block 7, seen just now; block 6, from its (mock, past) header time.
    assert!(
        home.contains(" s ago<") || home.contains(" min ago<"),
        "{home}"
    );
    assert!(home.contains(" ago (header time)"), "{home}");

    let page = app.get("/block/7").await.body;
    assert!(page.contains("First seen"), "{page}");
    assert!(page.contains("Header time"), "{page}");
    let page = app.get("/block/6").await.body;
    assert!(!page.contains("First seen"), "{page}");
    assert!(page.contains("(header time)"), "{page}");

    // Without an index, v1 has no first-seen times.
    let plain = router(
        Explorer {
            rpc: rpc(&app.url),
            network: Network::Regtest,
        },
        Limits::default(),
    );
    let status = request(&plain, "GET", "/api/v1/status").await.json();
    assert_eq!(status["latest_blocks"][0]["first_seen"], Value::Null);
}

/// PLAN P53: no API response (v1 and v2, keys and values) or page names a Zcash legacy pool, or
/// Zcash's developer-fund mechanisms (lockbox, funding streams, founders' reward).
#[tokio::test]
async fn no_response_names_a_legacy_pool() {
    let (app, pending) = app_with_mempool().await;
    let (spend, tm_1, hash6) = {
        let c = app.chain.lock().unwrap();
        (c.txid(6, 1), c.txid(1, 0), c.hash(6))
    };
    let charts = app.get("/api/v2/charts").await.json();
    let mut paths: Vec<String> = charts["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| format!("/api/v2/charts/{}", c["id"].as_str().unwrap()))
        .collect();
    assert!(!paths.is_empty());
    for path in [
        "/api/v2/stats".to_owned(),
        "/api/v2/blocks".into(),
        "/api/v2/block/6".into(),
        format!("/api/v2/block/{hash6}"),
        "/api/v2/block/6/transactions".into(),
        format!("/api/v2/tx/{spend}"),
        format!("/api/v2/tx/{tm_1}"),
        format!("/api/v2/tx/{pending}"),
        format!("/api/v2/address/{TM}"),
        format!("/api/v2/address/{PQ}"),
        format!("/api/v2/address/{TM}/transactions"),
        format!("/api/v2/address/{TM}/utxos"),
        format!("/api/v2/address/{TM}/balance-history"),
        "/api/v2/address/tcsregtest1qqqqqqqqqqqq".into(),
        "/api/v2/search?q=tcsregtest1qqqqqqqqqqqq".into(),
        "/api/v2/mempool".into(),
        "/api/v2/charts".into(),
        "/api/v2/supply".into(),
        "/api/v2/health".into(),
        "/api/v2/website/stats.json".into(),
        "/api/v1/status".into(),
        "/api/v1/block/6".into(),
        format!("/api/v1/tx/{spend}"),
        format!("/api/v1/address/{TM}"),
        "/api/v1/address/tcsregtest1qqqqqqqqqqqq".into(),
        "/".into(),
        "/block/6".into(),
        format!("/tx/{spend}"),
        format!("/address/{TM}"),
        "/search?q=tcsregtest1qqqqqqqqqqqq".into(),
        "/api".into(),
    ] {
        paths.push(path);
    }
    for path in paths {
        let r = app.get(&path).await;
        assert!(r.status < 500, "{path}: {}", r.status);
        let body = r.body.to_lowercase();
        for word in [
            "sprout", "sapling", "orchard", "lockbox", "funding", "founder",
        ] {
            assert!(!body.contains(word), "{path} contains {word}: {}", r.body);
        }
    }
}
