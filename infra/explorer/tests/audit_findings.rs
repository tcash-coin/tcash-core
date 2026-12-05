//! Regression tests for the 2026-12-04 audit's explorer findings (ported from the audit branch
//! `audit/2026-12-04-full`, where they failed on purpose).

mod common;

use std::time::Duration;

use common::*;
use tcash_explorer::{db::Db, network::Network};
use tokio::io::AsyncWriteExt;

/// FC-01: `Db::read` used to pop a pooled connection, then await `spawn_blocking`. If the
/// caller's future was dropped while it waited (a request timeout, or the HTTP client hanging up),
/// the permit came back but the connection did not, and the next reader panicked while holding
/// the pool's mutex, poisoning it for every later reader.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn db_read_cancelled_reader_is_returned_to_the_pool() {
    let dir = TempDir::new("audit-db-cancel");
    let db = std::sync::Arc::new(Db::open(&dir.file("index.sqlite"), Network::Regtest, 2).unwrap());
    // Cancel as many reads as there are readers while each is inside its blocking closure.
    for _ in 0..2 {
        let cancelled = tokio::time::timeout(
            Duration::from_millis(20),
            db.read(|_| {
                std::thread::sleep(Duration::from_millis(200));
                Ok(())
            }),
        )
        .await;
        assert!(cancelled.is_err(), "the read should have been cancelled");
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    // Every later read must still work, more of them at once than there are readers.
    let mut reads = Vec::new();
    for _ in 0..8 {
        let db = db.clone();
        reads.push(tokio::spawn(async move { db.read(|_| Ok(1)).await }));
    }
    for (attempt, read) in reads.into_iter().enumerate() {
        match read.await {
            Ok(Ok(1)) => {}
            Ok(other) => panic!("read {attempt} after cancellations returned {other:?}"),
            Err(e) => panic!("read {attempt} after cancellations panicked: {e}"),
        }
    }
}

/// FC-01: a panic inside a read returns its connection too, and doesn't poison the pool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn db_read_that_panics_keeps_the_pool_usable() {
    let dir = TempDir::new("audit-db-panic");
    let db = Db::open(&dir.file("index.sqlite"), Network::Regtest, 1).unwrap();
    for _ in 0..3 {
        let failed = db
            .read(|_| -> tcash_explorer::db::DbResult<()> { panic!("boom") })
            .await;
        assert!(failed.is_err());
    }
    assert_eq!(db.read(|_| Ok(7)).await.unwrap(), 7);
}

/// FC-01: the same bug reached from the network without credentials: a client that sends a v2
/// request and hangs up makes hyper drop the handler's future mid-read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_hanging_up_do_not_break_the_index() {
    let app = App::new(standard_chain()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    // Balance history of the busiest address: the largest read on this small chain.
    let hangup =
        format!("GET /api/v2/address/{TM}/balance-history HTTP/1.1\r\nHost: explorer\r\n\r\n");
    for _ in 0..300 {
        let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        socket.write_all(hangup.as_bytes()).await.unwrap();
        drop(socket); // hang up without reading the answer
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let router = app.router.clone();
    let health =
        tokio::spawn(async move { request(&router, "GET", "/api/v2/health").await.status });
    match health.await {
        Ok(200) => {}
        Ok(status) => panic!("/api/v2/health answered {status} after clients hung up"),
        Err(e) => panic!("/api/v2/health panicked after clients hung up: {e}"),
    }
    // The indexer shares the reader pool.
    let App { indexer, .. } = app;
    let sync = tokio::spawn(async move { indexer.sync_once().await.map(|p| p.synced()) });
    match sync.await {
        Ok(Ok(true)) => {}
        Ok(other) => panic!("the indexer round returned {other:?}"),
        Err(e) => panic!("the indexer panicked after clients hung up: {e}"),
    }
    server.abort();
}

/// FC-25: concurrent requests for the same uncached v1 page make one node call (single flight),
/// not one each (here `getblock <h> 2`; the same holds for every cached call).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_for_one_block_call_the_node_once() {
    let app = App::new(standard_chain()).await;
    app.calls.lock().unwrap().clear();
    let mut tasks = Vec::new();
    for _ in 0..32 {
        let router = app.router.clone();
        tasks.push(tokio::spawn(async move {
            request(&router, "GET", "/api/v1/block/6").await.status
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), 200);
    }
    let calls = app.calls.lock().unwrap();
    let getblock = calls.iter().filter(|m| *m == "getblock").count();
    assert!(
        getblock <= 1,
        "32 concurrent requests for one block made {getblock} getblock calls ({} RPC calls in all)",
        calls.len()
    );
}

/// FC-25: with an index at the node's tip, v1 address pages come from the index (equal to the
/// RPC-built page) instead of zebrad's whole-history `getaddresstxids`/`getaddressutxos`.
#[tokio::test]
async fn v1_address_page_comes_from_the_index() {
    let app = App::new(standard_chain()).await;
    for address in [TM, TM2] {
        app.calls.lock().unwrap().clear();
        let v1 = app.get(&format!("/api/v1/address/{address}")).await;
        assert_eq!(v1.status, 200, "{}", v1.body);
        let calls = app.calls.lock().unwrap().clone();
        assert!(
            !calls.iter().any(|m| m.starts_with("getaddress")),
            "{address}: called {calls:?}"
        );
        // The same values as v2's (which the E2E checks against zebrad's getaddress*).
        let v1: serde_json::Value = serde_json::from_str(&v1.body).unwrap();
        let summary = app.get(&format!("/api/v2/address/{address}")).await;
        let summary: serde_json::Value = serde_json::from_str(&summary.body).unwrap();
        let txs = app
            .get(&format!("/api/v2/address/{address}/transactions?limit=50"))
            .await;
        let txs: serde_json::Value = serde_json::from_str(&txs.body).unwrap();
        let utxos = app
            .get(&format!("/api/v2/address/{address}/utxos?limit=100"))
            .await;
        let utxos: serde_json::Value = serde_json::from_str(&utxos.body).unwrap();
        assert_eq!(v1["balance_zat"], summary["balance_zat"]);
        assert_eq!(v1["received_zat"], summary["received_zat"]);
        assert_eq!(v1["transaction_count"], summary["tx_count"]);
        assert_eq!(v1["utxo_count"], summary["utxo_count"]);
        let txids: Vec<_> = txs["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["txid"].clone())
            .collect();
        assert_eq!(v1["txids"].as_array().unwrap(), &txids, "{address}");
        let utxos: Vec<_> = utxos["utxos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                (
                    u["txid"].clone(),
                    u["index"].clone(),
                    u["value_zat"].clone(),
                )
            })
            .collect();
        let v1_utxos: Vec<_> = v1["utxos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                (
                    u["txid"].clone(),
                    u["index"].clone(),
                    u["value_zat"].clone(),
                )
            })
            .collect();
        assert_eq!(v1_utxos, utxos, "{address}");
        assert!(!txids.is_empty());
        let page = app.get(&format!("/address/{address}")).await;
        assert_eq!(page.status, 200);
    }
}

/// A zebrad stand-in that answers every call after `delay` (with an error).
async fn slow_node(delay: Duration) -> String {
    use axum::{routing::post, Json};
    let app = axum::Router::new().route(
        "/",
        post(move || async move {
            tokio::time::sleep(delay).await;
            Json(serde_json::json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "slow"}}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// FC-25: RPC-backed v1 requests have their own limit, so a slow node can't take every slot from
/// the index-backed v2 API; and the request timeout covers the wait for a slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_rpc_requests_neither_block_v2_nor_queue_without_bound() {
    let app = App::new(standard_chain()).await;
    let url = slow_node(Duration::from_secs(30)).await;
    let timeout = Duration::from_millis(1000);
    let router = tcash_explorer::app::router_with_index(
        tcash_explorer::explorer::Explorer {
            rpc: rpc(&url),
            network: Network::Regtest,
        },
        Some(app.shared.clone()),
        tcash_explorer::app::Limits {
            request_timeout: timeout,
            max_concurrent_requests: 8,
            max_rpc_requests: 1,
        },
    );
    let started = std::time::Instant::now();
    let mut v1 = Vec::new();
    for _ in 0..3 {
        let router = router.clone();
        v1.push(tokio::spawn(async move {
            request(&router, "GET", "/api/v1/status").await.status
        }));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    // v1's one slot is taken by a request waiting on the node; v2 is still served.
    let health = request(&router, "GET", "/api/v2/health").await;
    assert_eq!(health.status, 200, "{}", health.body);
    assert!(started.elapsed() < timeout, "v2 waited for v1");
    // The queued v1 requests time out with their first, not one timeout after another.
    for task in v1 {
        assert_eq!(task.await.unwrap(), 503);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < timeout * 2,
        "queued requests answered after {elapsed:?}"
    );
}

/// FC-25: the listener holds at most `max` connections; another is served once one closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_are_capped() {
    use tokio::io::AsyncReadExt;
    let app = App::new(standard_chain()).await;
    let listener = tcash_explorer::app::ConnectionLimit::new(
        tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(),
        2,
    );
    let addr = axum::serve::Listener::local_addr(&listener).unwrap();
    let router = app.router.clone();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let idle: Vec<_> = vec![
        tokio::net::TcpStream::connect(addr).await.unwrap(),
        tokio::net::TcpStream::connect(addr).await.unwrap(),
    ];
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut third = tokio::net::TcpStream::connect(addr).await.unwrap();
    third
        .write_all(b"GET /api/v2/health HTTP/1.1\r\nHost: explorer\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut buf = [0u8; 12];
    let early = tokio::time::timeout(Duration::from_millis(300), third.read(&mut buf)).await;
    assert!(
        early.is_err(),
        "a third connection was served while two were open"
    );
    drop(idle);
    let n = tokio::time::timeout(Duration::from_secs(5), third.read_exact(&mut buf))
        .await
        .expect("served once a connection closed")
        .unwrap();
    assert_eq!(&buf[..n], b"HTTP/1.1 200");
    server.abort();
}

/// FC-30: the live feed limits sockets per client address, taken from a trusted proxy's
/// `X-Forwarded-For` (all lines, right-most untrusted entry), so one host can't hold every socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_feed_limits_sockets_per_client() {
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{self, client::IntoClientRequest},
    };
    let app = App::new(standard_chain()).await;
    let (_shutdown, rx) = tokio::sync::watch::channel(false);
    let router = tcash_explorer::app::router_with_live(
        tcash_explorer::explorer::Explorer {
            rpc: rpc(&app.url),
            network: Network::Regtest,
        },
        Some(app.shared.clone()),
        tcash_explorer::app::Limits::default(),
        tcash_explorer::live::LiveConfig {
            max_per_client: 2,
            ..tcash_explorer::live::LiveConfig::default()
        },
        rx,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("ws://{}/api/v2/live", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<tcash_explorer::client::PeerAddr>(),
        )
        .await
        .unwrap()
    });
    // `forged` is the client's own line; the trusted (loopback) proxy appended `real`.
    let from = |forged: &str, real: &str| {
        let mut request = base.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .append("x-forwarded-for", forged.parse().unwrap());
        request
            .headers_mut()
            .append("x-forwarded-for", real.parse().unwrap());
        request
    };
    let status = |e: tungstenite::Error| match e {
        tungstenite::Error::Http(response) => response.status().as_u16(),
        other => panic!("expected an HTTP refusal, got {other}"),
    };
    let a1 = connect_async(from("198.51.100.1", "203.0.113.5"))
        .await
        .unwrap();
    let a2 = connect_async(from("198.51.100.2", "203.0.113.5"))
        .await
        .unwrap();
    assert_eq!(
        status(
            connect_async(from("198.51.100.3", "203.0.113.5"))
                .await
                .unwrap_err()
        ),
        429,
        "a third socket from one client"
    );
    // Another client is not affected.
    let b = connect_async(from("203.0.113.5", "203.0.113.6"))
        .await
        .unwrap();
    drop((a1, a2, b));
    // The slots free once the sockets are gone.
    let mut again = None;
    for _ in 0..50 {
        if let Ok(ws) = connect_async(from("x", "203.0.113.5")).await {
            again = Some(ws);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(again.is_some(), "the client's slot was never freed");
    server.abort();
}

/// FC-30: the RPC client sends the credentials to the configured URL only: it doesn't follow a
/// redirect (nor use a proxy from the environment).
#[tokio::test]
async fn rpc_client_does_not_follow_redirects() {
    use axum::{http::StatusCode, routing::post};
    use std::sync::{Arc, Mutex};
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let elsewhere = axum::Router::new().route(
        "/",
        post(move |headers: axum::http::HeaderMap| {
            let log = log.clone();
            async move {
                log.lock()
                    .unwrap()
                    .push(format!("{:?}", headers.get("authorization")));
                "{}"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, elsewhere).await.unwrap() });
    let redirect = axum::Router::new().route(
        "/",
        post(move || {
            let target = target.clone();
            async move { (StatusCode::TEMPORARY_REDIRECT, [("location", target)]) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, redirect).await.unwrap() });
    let client = tcash_explorer::rpc::RpcClient::new(
        url,
        tcash_explorer::rpc::Auth::Basic {
            user: "u".into(),
            password: "secret".into(),
        },
        Duration::from_secs(5),
        1 << 20,
        std::num::NonZeroUsize::MIN,
    )
    .unwrap();
    let answer: Result<serde_json::Value, _> = client
        .call(
            tcash_explorer::rpc::Method::GetBlockCount,
            serde_json::json!([]),
            Duration::ZERO,
        )
        .await;
    assert!(answer.is_err());
    assert_eq!(
        *seen.lock().unwrap(),
        Vec::<String>::new(),
        "the redirect was followed"
    );
}

/// FC-30: a cookie file other users can read is refused.
#[cfg(unix)]
#[tokio::test]
async fn world_readable_cookie_file_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let app = App::new(standard_chain()).await;
    let cookie = app.dir.file(".cookie");
    std::fs::write(&cookie, "__cookie__:secret").unwrap();
    std::fs::set_permissions(&cookie, std::fs::Permissions::from_mode(0o644)).unwrap();
    let client = tcash_explorer::rpc::RpcClient::new(
        app.url.clone(),
        tcash_explorer::rpc::Auth::Cookie(cookie.clone()),
        Duration::from_secs(5),
        1 << 20,
        std::num::NonZeroUsize::MIN,
    )
    .unwrap();
    let call = || {
        client.call::<serde_json::Value>(
            tcash_explorer::rpc::Method::GetBlockCount,
            serde_json::json!([]),
            Duration::ZERO,
        )
    };
    let refused = call().await.unwrap_err().to_string();
    assert!(refused.contains("other users"), "{refused}");
    std::fs::set_permissions(&cookie, std::fs::Permissions::from_mode(0o600)).unwrap();
    call().await.unwrap();
}
