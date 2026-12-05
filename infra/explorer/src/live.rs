//! The live feed: `GET /api/v2/live` (WebSocket, API.md §4).
//!
//! The indexer announces blocks, reorgs and mempool changes on a broadcast channel; a ticker adds
//! the stats after each block and every 15 s. Each socket has its own task reading that channel:
//! a client that falls more than the channel's capacity behind gets `resync` and is closed (1013),
//! and a write that blocks for 10 s closes it, so a slow client never slows the server or other
//! clients. Clients may only send `ping`. Sockets are limited in number, per client address (from
//! a trusted proxy's `X-Forwarded-For`, audit FC-30), and optionally by `Origin`.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{
        connect_info::ConnectInfo,
        rejection::QueryRejection,
        ws::{
            rejection::WebSocketUpgradeRejection, CloseFrame, Message, WebSocket, WebSocketUpgrade,
        },
        Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Extension, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast::error::RecvError, watch, OwnedSemaphorePermit, Semaphore};

use crate::{
    client::{limit_key, PeerAddr, TrustedProxies},
    db,
    indexer::{now, Event, Shared, MAX_LISTED},
    v2::{self, ApiError},
};

/// Blocks a resuming client can catch up on through the socket; more means `resync`.
pub const MAX_RESUME_BLOCKS: u32 = 100;
/// The largest message a client may send.
pub const MAX_CLIENT_MESSAGE: usize = 64;

/// Live feed settings.
#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub max_connections: usize,
    /// Sockets per client address (IPv4, or IPv6 /64). Applies when the router is served with
    /// [`PeerAddr`] connect info (the binary does).
    pub max_per_client: usize,
    /// Proxies whose `X-Forwarded-For` names the client.
    pub trusted_proxies: TrustedProxies,
    /// Allowed `Origin`s; empty allows any.
    pub allowed_origins: Vec<String>,
    pub write_timeout: Duration,
    pub ping_interval: Duration,
    pub pong_timeout: Duration,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            max_connections: 1000,
            max_per_client: 16,
            trusted_proxies: TrustedProxies::loopback(),
            allowed_origins: Vec::new(),
            write_timeout: Duration::from_secs(10),
            ping_interval: Duration::from_secs(30),
            pong_timeout: Duration::from_secs(90),
        }
    }
}

pub struct Live {
    shared: Arc<Shared>,
    config: LiveConfig,
    sockets: Arc<Semaphore>,
    per_client: Arc<Mutex<HashMap<IpAddr, usize>>>,
    shutdown: watch::Receiver<bool>,
}

/// One client address's socket, counted until dropped.
struct ClientSlot {
    key: IpAddr,
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

impl ClientSlot {
    fn take(live: &Live, key: IpAddr) -> Option<Self> {
        let mut counts = live
            .per_client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let count = counts.entry(key).or_default();
        if *count >= live.config.max_per_client {
            return None;
        }
        *count += 1;
        Some(Self {
            key,
            counts: live.per_client.clone(),
        })
    }
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        let mut counts = self
            .counts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = counts.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.key);
            }
        }
    }
}

pub fn routes(shared: Arc<Shared>, config: LiveConfig, shutdown: watch::Receiver<bool>) -> Router {
    let live = Live {
        shared,
        sockets: Arc::new(Semaphore::new(config.max_connections)),
        per_client: Arc::default(),
        config,
        shutdown,
    };
    Router::new()
        .route("/api/v2/live", get(upgrade))
        .with_state(Arc::new(live))
}

#[derive(Deserialize)]
struct ResumeQuery {
    from_height: Option<String>,
    from_hash: Option<String>,
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    v2::error_response(status, code, message)
}

async fn upgrade(
    State(live): State<Arc<Live>>,
    peer: Option<Extension<ConnectInfo<PeerAddr>>>,
    headers: HeaderMap,
    query: Result<Query<ResumeQuery>, QueryRejection>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if !live.config.allowed_origins.is_empty() {
        let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok());
        if !origin.is_some_and(|o| live.config.allowed_origins.iter().any(|a| a == o)) {
            return refuse(
                StatusCode::FORBIDDEN,
                "forbidden",
                "This origin may not use the live feed.",
            );
        }
    }
    let Ok(ws) = ws else {
        return refuse(
            StatusCode::UPGRADE_REQUIRED,
            "upgrade_required",
            "This endpoint is a WebSocket.",
        );
    };
    let resume = match query
        .map_err(ApiError::from)
        .and_then(|Query(q)| parse_resume(q))
    {
        Ok(resume) => resume,
        Err(e) => return e.into_response(),
    };
    let slot = match peer {
        Some(Extension(ConnectInfo(PeerAddr(peer)))) => {
            let client = live.config.trusted_proxies.client_ip(peer.ip(), &headers);
            match ClientSlot::take(&live, limit_key(client)) {
                Some(slot) => Some(slot),
                None => {
                    return refuse(
                        StatusCode::TOO_MANY_REQUESTS,
                        "rate_limited",
                        "Too many live connections from this address.",
                    )
                }
            }
        }
        None => None,
    };
    let Ok(permit) = live.sockets.clone().try_acquire_owned() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Too many live connections. Poll the API instead.",
        );
    };
    ws.max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            client(socket, live, resume, permit).await;
        })
        .into_response()
}

fn parse_resume(q: ResumeQuery) -> Result<Option<(u32, Option<String>)>, ApiError> {
    let bad = || ApiError::InvalidInput("Invalid from_height or from_hash.".into());
    let height = match q.from_height {
        None => {
            return match q.from_hash {
                None => Ok(None),
                Some(_) => Err(bad()),
            }
        }
        Some(h) if h.len() <= 10 && !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit()) => {
            h.parse::<u32>().map_err(|_| bad())?
        }
        Some(_) => return Err(bad()),
    };
    let hash = match q.from_hash {
        None => None,
        Some(h) if crate::query::is_hash(&h) => Some(h),
        Some(_) => return Err(bad()),
    };
    Ok(Some((height, hash)))
}

/// Why a socket ended.
enum End {
    Close(u16, &'static str),
    Gone,
}

struct Client {
    socket: WebSocket,
    write_timeout: Duration,
}

impl Client {
    async fn send(&mut self, message: Message) -> Result<(), End> {
        match tokio::time::timeout(self.write_timeout, self.socket.send(message)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::Gone),
            Err(_) => Err(End::Gone),
        }
    }

    async fn send_json(&mut self, value: &Value) -> Result<(), End> {
        self.send(Message::Text(value.to_string().into())).await
    }
}

async fn tip_json(shared: &Shared) -> Value {
    let tip = shared
        .db
        .read(|tx| {
            let Some((height, _)) = db::tip(tx)? else {
                return Ok(None);
            };
            db::block_summary(tx, height)
        })
        .await
        .ok()
        .flatten();
    match tip {
        Some(b) => {
            json!({"height": b.height, "hash": b.hash, "time": b.time, "first_seen": b.first_seen})
        }
        None => Value::Null,
    }
}

/// `block` messages for the blocks above `from`, oldest first.
async fn missed_blocks(shared: &Shared, from: u32, tip: u32) -> Vec<Value> {
    shared
        .db
        .read(move |tx| {
            let mut out = Vec::new();
            for height in from + 1..=tip {
                let Some(block) = db::block_summary(tx, height)? else { break };
                let mut stmt = tx.prepare_cached(
                    "SELECT txid FROM txs WHERE height = ?1 ORDER BY idx LIMIT ?2",
                )?;
                let txids = stmt
                    .query_map(rusqlite::params![height, MAX_LISTED as i64], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let truncated = block.tx_count as usize > txids.len();
                out.push(json!({"type": "block", "block": block, "txids": txids, "txids_truncated": truncated}));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn client(
    socket: WebSocket,
    live: Arc<Live>,
    resume: Option<(u32, Option<String>)>,
    _permit: OwnedSemaphorePermit,
) {
    let shared = live.shared.clone();
    // Subscribe first, so nothing between the hello and the live messages is lost.
    let mut events = shared.events.subscribe();
    let mut shutdown = live.shutdown.clone();
    let mut c = Client {
        socket,
        write_timeout: live.config.write_timeout,
    };
    let result = run(&mut c, &live, &shared, resume, &mut events, &mut shutdown).await;
    if let Err(End::Close(code, reason)) = result {
        let _ = c
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            })))
            .await;
    }
}

async fn run(
    c: &mut Client,
    live: &Live,
    shared: &Shared,
    resume: Option<(u32, Option<String>)>,
    events: &mut tokio::sync::broadcast::Receiver<Arc<Event>>,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), End> {
    let tip = tip_json(shared).await;
    let m = shared.live().mempool;
    c.send_json(&json!({
        "type": "hello", "v": 2, "network": v2::network_name(shared), "server_time": now(), "tip": tip,
        "mempool": {"tx_count": m.tx_count, "bytes": m.bytes, "fees_zat": m.fees_zat},
    }))
    .await?;

    // The height up to which this client has blocks (None: unknown, accept every block).
    let mut sent: Option<u32> = None;
    if let (Some((from, hash)), Some(tip_height)) =
        (resume, tip["height"].as_u64().map(|h| h as u32))
    {
        let from = from.min(tip_height);
        let ours = shared
            .db
            .read(move |tx| db::hash_at(tx, from))
            .await
            .ok()
            .flatten();
        let reason = if hash.is_some_and(|h| Some(h) != ours) {
            Some("unknown_hash")
        } else if tip_height - from > MAX_RESUME_BLOCKS {
            Some("too_far_behind")
        } else {
            None
        };
        match reason {
            Some(reason) => {
                c.send_json(&json!({"type": "resync", "reason": reason, "tip": tip}))
                    .await?
            }
            None => {
                for message in missed_blocks(shared, from, tip_height).await {
                    c.send_json(&message).await?;
                }
                sent = Some(tip_height);
            }
        }
    }

    let mut ping = tokio::time::interval(live.config.ping_interval);
    ping.tick().await;
    let mut last_pong = Instant::now();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => {
                    match &*event {
                        Event::Block { block, .. } => {
                            if sent.is_some_and(|h| block.height <= h) {
                                continue; // already sent while resuming
                            }
                            sent = Some(block.height);
                        }
                        Event::Reorg { fork_height, .. } => sent = sent.map(|h| h.min(*fork_height)),
                        _ => {}
                    }
                    let text = serde_json::to_string(&*event).expect("events serialize");
                    c.send(Message::Text(text.into())).await?;
                }
                Err(RecvError::Lagged(_)) => {
                    let tip = tip_json(shared).await;
                    c.send_json(&json!({"type": "resync", "reason": "lagged", "tip": tip})).await?;
                    return Err(End::Close(1013, "lagged"));
                }
                Err(RecvError::Closed) => return Err(End::Close(1001, "shutting down")),
            },
            message = c.socket.recv() => match message {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return Ok(()),
                Some(Ok(Message::Text(text))) if text.as_str() == "ping" => {
                    c.send(Message::Text("pong".into())).await?;
                }
                Some(Ok(Message::Pong(_))) => last_pong = Instant::now(),
                Some(Ok(Message::Ping(_))) => {} // answered by the WebSocket layer
                Some(Ok(_)) => return Err(End::Close(1008, "clients may only send ping")),
            },
            _ = ping.tick() => {
                if last_pong.elapsed() > live.config.pong_timeout {
                    return Err(End::Close(1001, "no pong"));
                }
                c.send(Message::Ping(Vec::new().into())).await?;
            }
            _ = shutting_down(shutdown) => return Err(End::Close(1001, "shutting down")),
        }
    }
}

/// Resolves when `shutdown` becomes true; never if its sender is gone without that.
pub async fn shutting_down(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow_and_update() {
            return;
        }
        if shutdown.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Sends the stats after each block (and reorg) and every `interval`, until `shutdown`.
pub async fn stats_ticker(
    shared: Arc<Shared>,
    interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut events = shared.events.subscribe();
    let mut tick = tokio::time::interval(interval);
    tick.tick().await; // the first tick is immediate
    loop {
        let send = tokio::select! {
            _ = tick.tick() => true,
            event = events.recv() => match event {
                Ok(event) => matches!(&*event, Event::Block { .. } | Event::Reorg { .. }),
                Err(RecvError::Lagged(_)) => true,
                Err(RecvError::Closed) => return,
            },
            _ = shutting_down(&mut shutdown) => return,
        };
        // Coalesce a burst of blocks (a backfill or reorg) into one stats message.
        if send && events.is_empty() && shared.events.receiver_count() > 1 {
            if let Ok(stats) = v2::build_stats(&shared, 0).await {
                let stats = serde_json::to_value(stats).expect("stats serialize");
                let _ = shared.events.send(Arc::new(Event::Stats { stats }));
            }
        }
    }
}
