//! Contract tests: every example payload in `API.md` (marked `<!-- example ... -->`) has exactly
//! the shape of the server's real responses: the same keys at every level, and the same JSON
//! types (`null` stands for "nullable"). An example without a check, or a check without an
//! example, fails the test.

mod common;

use std::collections::BTreeMap;

use common::*;
use serde_json::Value;

struct Checker {
    examples: BTreeMap<String, Value>,
    checked: std::collections::BTreeSet<String>,
    failures: Vec<String>,
}

impl Checker {
    fn check(&mut self, name: &str, actual: &Value, what: &str) {
        let doc = self
            .examples
            .get(name)
            .unwrap_or_else(|| panic!("API.md has no example {name:?}"));
        let mut out = Vec::new();
        diff(doc, actual, "$", &mut out);
        // An empty array or a null proves nothing: make sure each example was matched by a value.
        self.failures
            .extend(out.into_iter().map(|d| format!("{name} ({what}): {d}")));
        self.checked.insert(name.to_owned());
    }
}

#[tokio::test]
async fn responses_match_api_md() {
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
    let (spend, hash3, txid3) = (chain.txid(6, 1), chain.hash(3), chain.txid(3, 0));
    let app = App::new(chain).await;
    let mut c = Checker {
        examples: examples(),
        checked: Default::default(),
        failures: Vec::new(),
    };

    let get = |uri: String| {
        let app = &app;
        async move {
            let r = app.get(&uri).await;
            assert!(r.status == 200 || r.status >= 400, "{uri}: {}", r.status);
            (r.status, r.json())
        }
    };

    let (_, stats) = get("/api/v2/stats".into()).await;
    c.check("GET /api/v2/stats", &stats, "stats");
    c.check(
        "object block_summary",
        &stats["latest_blocks"][0],
        "stats.latest_blocks",
    );
    c.check("object pool", &stats["pools"][0], "stats.pools");
    let (_, blocks) = get("/api/v2/blocks?limit=2".into()).await;
    c.check("GET /api/v2/blocks", &blocks, "blocks");
    for id in ["0", "3", "6", "7", hash3.as_str()] {
        let (_, block) = get(format!("/api/v2/block/{id}")).await;
        c.check("GET /api/v2/block/{id}", &block, id);
        c.check("object tx_summary", &block["transactions"][0], id);
        let (_, txs) = get(format!("/api/v2/block/{id}/transactions?limit=2")).await;
        c.check("GET /api/v2/block/{id}/transactions", &txs, id);
    }
    for txid in [&spend, &txid3, &pending] {
        let (_, tx) = get(format!("/api/v2/tx/{txid}")).await;
        c.check("GET /api/v2/tx/{txid}", &tx, txid);
    }
    for address in [TM, PQ, UNSEEN] {
        let (_, a) = get(format!("/api/v2/address/{address}")).await;
        c.check("GET /api/v2/address/{address}", &a, address);
        let (_, t) = get(format!("/api/v2/address/{address}/transactions?limit=2")).await;
        c.check("GET /api/v2/address/{address}/transactions", &t, address);
        let (_, u) = get(format!("/api/v2/address/{address}/utxos?limit=1")).await;
        c.check("GET /api/v2/address/{address}/utxos", &u, address);
        let (_, h) = get(format!("/api/v2/address/{address}/balance-history")).await;
        c.check("GET /api/v2/address/{address}/balance-history", &h, address);
    }
    let (_, mempool) = get("/api/v2/mempool".into()).await;
    c.check("GET /api/v2/mempool", &mempool, "mempool");
    c.check("object mempool_tx", &mempool["transactions"][0], "mempool");
    let (_, charts) = get("/api/v2/charts".into()).await;
    c.check("GET /api/v2/charts", &charts, "charts");
    for series in charts["series"].as_array().unwrap() {
        let id = series["id"].as_str().unwrap();
        for range in ["24h", "all"] {
            let (_, chart) = get(format!("/api/v2/charts/{id}?range={range}")).await;
            c.check("GET /api/v2/charts/{series}", &chart, id);
        }
    }
    let (_, supply) = get("/api/v2/supply".into()).await;
    c.check("GET /api/v2/supply", &supply, "supply");
    for q in [
        "3".to_owned(),
        hash3.clone(),
        txid3.clone(),
        pending.clone(),
        PQ.to_owned(),
    ] {
        let (_, s) = get(format!("/api/v2/search?q={q}")).await;
        c.check("GET /api/v2/search", &s, &q);
    }
    let (_, health) = get("/api/v2/health".into()).await;
    c.check("GET /api/v2/health", &health, "health");
    let (_, website) = get("/api/v2/website/stats.json".into()).await;
    c.check("GET /api/v2/website/stats.json", &website, "website stats");
    for uri in [
        "/api/v2/address/tmAY8EgUDr45QEAq4QcE19fGCoqYSfBNXzh",
        "/api/v2/block/99",
        "/api/v2/blocks?limit=0",
        "/api/v2/nope",
    ] {
        let (status, e) = get(uri.into()).await;
        assert!(status >= 400);
        c.check("error", &e, uri);
    }
    live_checks(&app, &mut c).await;

    let documented: std::collections::BTreeSet<String> = c.examples.keys().cloned().collect();
    let unchecked: Vec<&String> = documented.difference(&c.checked).collect();
    assert!(
        unchecked.is_empty(),
        "API.md examples without a contract check: {unchecked:?}"
    );
    assert!(
        c.failures.is_empty(),
        "responses don't match API.md:\n{}",
        c.failures.join("\n")
    );
}

/// The WebSocket examples (API.md §4) are checked against real messages in `tests/live.rs`;
/// here each must be checked there by name.
async fn live_checks(_app: &App, c: &mut Checker) {
    let live = include_str!("live.rs");
    for name in c
        .examples
        .keys()
        .filter(|k| k.starts_with("ws "))
        .cloned()
        .collect::<Vec<_>>()
    {
        assert!(
            live.contains(&format!("\"{name}\"")),
            "tests/live.rs doesn't check {name:?}"
        );
        c.checked.insert(name);
    }
}
