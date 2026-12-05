//! The live feed (`/api/v2/live`, API.md §4) over a real socket: message shapes against API.md's
//! examples, order (reorg before the new chain's blocks), resuming, keepalive, limits and
//! shutdown.

mod common;

use std::time::Duration;

use common::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tcash_explorer::{
    app::{router_with_live, Limits},
    explorer::Explorer,
    live::{stats_ticker, LiveConfig},
    network::Network,
};
use tokio::{net::TcpStream, sync::watch};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{self, client::IntoClientRequest, protocol::frame::coding::CloseCode, Message},
    MaybeTlsStream, WebSocketStream,
};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Server {
    base: String,
    shutdown: watch::Sender<bool>,
}

async fn live_server(app: &App, config: LiveConfig) -> Server {
    let (shutdown, rx) = watch::channel(false);
    let router = router_with_live(
        Explorer {
            rpc: rpc(&app.url),
            network: Network::Regtest,
        },
        Some(app.shared.clone()),
        Limits::default(),
        config,
        rx.clone(),
    );
    tokio::spawn(stats_ticker(
        app.shared.clone(),
        Duration::from_secs(3600),
        rx,
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("ws://{}/api/v2/live", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Server { base, shutdown }
}

async fn connect(url: &str) -> Ws {
    connect_async(url)
        .await
        .unwrap_or_else(|e| panic!("{url}: {e}"))
        .0
}

/// The next text message as JSON (pings are skipped).
async fn next(ws: &mut Ws) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a message within 5 s")
            .expect("the socket is open")
            .unwrap();
        match message {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// Messages until one of `kind` arrives (returned last).
async fn until(ws: &mut Ws, kind: &str) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let m = next(ws).await;
        let done = m["type"] == kind;
        seen.push(m);
        if done {
            return seen;
        }
    }
}

fn check(name: &str, actual: &Value) {
    let examples = examples();
    let mut out = Vec::new();
    diff(&examples[name], actual, "$", &mut out);
    assert!(
        out.is_empty(),
        "{name} doesn't match API.md: {out:?}\n{actual}"
    );
}

#[tokio::test]
async fn messages_match_api_md_in_order() {
    let app = App::new(standard_chain()).await;
    let server = live_server(&app, LiveConfig::default()).await;
    let mut ws = connect(&server.base).await;
    let hello = next(&mut ws).await;
    check("ws hello", &hello);
    assert_eq!(hello["tip"]["height"], 7);
    assert_eq!(hello["network"], "regtest");

    // A new block: `block`, then `stats`.
    app.chain.lock().unwrap().mine(1, Coinbase::To(TM.into()));
    app.sync().await;
    let block = until(&mut ws, "block").await.pop().unwrap();
    check("ws block", &block);
    assert_eq!(block["type"], "block");
    assert_eq!(block["block"]["height"], 8);
    assert_eq!(block["txids"].as_array().unwrap().len(), 1);
    let stats = until(&mut ws, "stats").await.pop().unwrap();
    check("ws stats", &stats);
    assert_eq!(stats["stats"]["tip"]["height"], 8);
    assert_eq!(stats["stats"]["latest_blocks"], json!([]));

    // The mempool.
    let txid = {
        let mut c = app.chain.lock().unwrap();
        let tm_8 = c.txid(8, 0);
        c.add_to_mempool(
            &TxSpec {
                inputs: vec![(tm_8, 0)],
                outputs: vec![(TM2.into(), SUBSIDY - 1_000)],
                ..Default::default()
            },
            BASE_TIME + 900,
        )
    };
    app.indexer.poll_mempool().await.unwrap();
    let mempool = until(&mut ws, "mempool").await.pop().unwrap();
    check("ws mempool", &mempool);
    assert_eq!(mempool["added"][0]["txid"], txid);
    assert_eq!(mempool["tx_count"], 1);

    // A reorg: `reorg` first, then the new chain's blocks.
    let old_8 = app.chain.lock().unwrap().hash(8);
    {
        let mut c = app.chain.lock().unwrap();
        c.reorg_to(6);
        c.mine(3, Coinbase::Pq(PQ.into()));
    }
    app.sync().await;
    let seen = until(&mut ws, "reorg").await;
    let reorg = seen.last().unwrap();
    check("ws reorg", reorg);
    assert_eq!(reorg["fork_height"], 6);
    assert_eq!(reorg["removed"][0], json!({"height": 8, "hash": old_8}));
    let mut heights = Vec::new();
    while heights.len() < 3 {
        let m = next(&mut ws).await;
        if m["type"] == "block" {
            heights.push(m["block"]["height"].as_u64().unwrap());
        }
    }
    assert_eq!(heights, [7, 8, 9]);

    // Resuming from a hash that was reorged away: `resync`.
    let mut stale = connect(&format!("{}?from_height=8&from_hash={old_8}", server.base)).await;
    assert_eq!(next(&mut stale).await["type"], "hello");
    let resync = next(&mut stale).await;
    check("ws resync", &resync);
    assert_eq!(resync["reason"], "unknown_hash");
    assert_eq!(resync["tip"]["height"], 9);
}

#[tokio::test]
async fn resume_sends_missed_blocks_once() {
    let app = App::new(standard_chain()).await;
    let server = live_server(&app, LiveConfig::default()).await;
    let hash5 = app.chain.lock().unwrap().hash(5);
    let mut ws = connect(&format!("{}?from_height=5&from_hash={hash5}", server.base)).await;
    assert_eq!(next(&mut ws).await["type"], "hello");
    let b6 = next(&mut ws).await;
    let b7 = next(&mut ws).await;
    assert_eq!(
        (b6["block"]["height"].clone(), b7["block"]["height"].clone()),
        (json!(6), json!(7))
    );
    assert_eq!(b6["txids"].as_array().unwrap().len(), 4);
    app.chain.lock().unwrap().mine(1, Coinbase::To(TM.into()));
    app.sync().await;
    let b8 = until(&mut ws, "block").await.pop().unwrap();
    assert_eq!(b8["block"]["height"], 8);
    // Height only, and a height above the tip.
    let mut ws = connect(&format!("{}?from_height=99", server.base)).await;
    assert_eq!(next(&mut ws).await["tip"]["height"], 8);
    // Too far behind.
    app.chain.lock().unwrap().mine(110, Coinbase::To(TM.into()));
    app.sync().await;
    let mut ws = connect(&format!("{}?from_height=1", server.base)).await;
    assert_eq!(next(&mut ws).await["type"], "hello");
    let resync = next(&mut ws).await;
    assert_eq!(resync["reason"], "too_far_behind");
}

#[tokio::test]
async fn ping_pong_and_nothing_else() {
    let app = App::new(standard_chain()).await;
    let server = live_server(&app, LiveConfig::default()).await;
    let mut ws = connect(&server.base).await;
    next(&mut ws).await;
    ws.send(Message::Text("ping".into())).await.unwrap();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match m {
            Message::Text(t) if t.as_str() == "pong" => break,
            Message::Text(t) if t.as_str().starts_with("{\"type\":\"stats\"") => continue,
            other => panic!("expected pong, got {other:?}"),
        }
    }
    ws.send(Message::Text("subscribe".into())).await.unwrap();
    let close = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match close {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Policy),
        other => panic!("expected a 1008 close, got {other:?}"),
    }
    // An oversized message ends the socket too.
    let mut ws = connect(&server.base).await;
    next(&mut ws).await;
    let _ = ws.send(Message::Text("x".repeat(1000).into())).await;
    let end = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap();
    assert!(!matches!(end, Some(Ok(Message::Text(_)))), "{end:?}");
}

fn status_of(e: tungstenite::Error) -> u16 {
    match e {
        tungstenite::Error::Http(response) => response.status().as_u16(),
        other => panic!("expected an HTTP refusal, got {other}"),
    }
}

#[tokio::test]
async fn limits_origin_and_plain_requests() {
    let app = App::new(standard_chain()).await;
    let config = LiveConfig {
        max_connections: 1,
        allowed_origins: vec!["https://explorer.example".into()],
        ..LiveConfig::default()
    };
    let server = live_server(&app, config).await;
    // No or another Origin: 403.
    assert_eq!(
        status_of(connect_async(&server.base).await.unwrap_err()),
        403
    );
    let mut evil = server.base.as_str().into_client_request().unwrap();
    evil.headers_mut()
        .insert("origin", "https://evil.example".parse().unwrap());
    assert_eq!(status_of(connect_async(evil).await.unwrap_err()), 403);
    let allowed = || {
        let mut allowed = server.base.as_str().into_client_request().unwrap();
        allowed
            .headers_mut()
            .insert("origin", "https://explorer.example".parse().unwrap());
        allowed
    };
    let mut first = connect_async(allowed()).await.unwrap().0;
    next(&mut first).await;
    // Beyond the limit: 503.
    assert_eq!(status_of(connect_async(allowed()).await.unwrap_err()), 503);
    drop(first);
    // The slot frees once the socket is gone.
    let mut again = None;
    for _ in 0..50 {
        if let Ok((ws, _)) = connect_async(allowed()).await {
            again = Some(ws);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(again.is_some(), "the connection slot was never freed");
    // A bad resume parameter.
    drop(again);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut bad = server
        .base
        .replace("/live", "/live?from_height=x")
        .into_client_request()
        .unwrap();
    bad.headers_mut()
        .insert("origin", "https://explorer.example".parse().unwrap());
    assert_eq!(status_of(connect_async(bad).await.unwrap_err()), 400);
    // Without the upgrade: 426.
    let r = request(&app.router, "GET", "/api/v2/live").await;
    assert_eq!(
        (r.status, r.json()["error"]["code"].clone()),
        (426, json!("upgrade_required"))
    );
}

#[tokio::test]
async fn shutdown_closes_sockets() {
    let app = App::new(standard_chain()).await;
    let server = live_server(&app, LiveConfig::default()).await;
    let mut ws = connect(&server.base).await;
    next(&mut ws).await;
    server.shutdown.send(true).unwrap();
    let close = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match close {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Away),
        other => panic!("expected a 1001 close, got {other:?}"),
    }
}
