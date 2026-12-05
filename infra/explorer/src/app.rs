//! The HTTP server: HTML pages and a small read-only JSON API.
//!
//! Safe to expose publicly: GET only, fixed routes (no RPC passthrough), every path segment and
//! query bounded and classified before use, a per-request timeout and concurrency limits, and a cap
//! on open connections ([`ConnectionLimit`]).

use std::{sync::Arc, time::Duration};

use axum::{
    extract::{Path, Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::get,
    Json, Router,
};
use maud::Markup;
use rusqlite::OptionalExtension;
use serde::Deserialize;
use tower::limit::GlobalConcurrencyLimitLayer;
use tower_http::{set_header::SetResponseHeaderLayer, timeout::TimeoutLayer};

use crate::{
    db::{self, DbResult},
    explorer::{
        AddressKind, AddressView, BlockView, Explorer, ExplorerError, SearchTarget, Status,
        UtxoView, ADDRESS_PAGE_SIZE, MAX_UTXOS_SHOWN,
    },
    html,
    indexer::Shared,
    live::{self, LiveConfig},
    queries,
    query::MAX_INPUT_LEN,
    v2,
};

pub struct Limits {
    /// Covers the wait for a concurrency slot too: a request still waiting gets 503.
    pub request_timeout: Duration,
    pub max_concurrent_requests: usize,
    /// Requests at once to the v1 pages and `/api/v1`, which are built from zebrad's RPC (a
    /// smaller share of `max_concurrent_requests`, so index-backed v2 requests stay served).
    pub max_rpc_requests: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(20),
            max_concurrent_requests: 64,
            max_rpc_requests: 16,
        }
    }
}

type AppState = Arc<V1>;

/// v1's state: the explorer over zebrad's RPC and, with `--db`, the index, which adds when each
/// block was first seen (EXP2-7) to v1's pages and `/api/v1`.
pub struct V1 {
    explorer: Arc<Explorer>,
    index: Option<Arc<Shared>>,
}

impl std::ops::Deref for V1 {
    type Target = Explorer;

    fn deref(&self) -> &Explorer {
        &self.explorer
    }
}

impl V1 {
    /// When the index first saw each of `hashes`, where known.
    async fn first_seen(&self, hashes: Vec<String>) -> std::collections::HashMap<String, i64> {
        let Some(index) = &self.index else {
            return Default::default();
        };
        index
            .db
            .read(move |tx| {
                let mut stmt = tx.prepare_cached(
                    "SELECT first_seen FROM blocks WHERE hash = ?1 AND first_seen IS NOT NULL",
                )?;
                let mut seen = std::collections::HashMap::new();
                for hash in hashes {
                    if let Some(t) = stmt.query_row([&hash], |r| r.get::<_, i64>(0)).optional()? {
                        seen.insert(hash, t);
                    }
                }
                Ok(seen)
            })
            .await
            // The index is optional for v1: without it, pages use the header time.
            .unwrap_or_default()
    }

    /// [`Explorer::status`], with the latest blocks' first-seen times.
    pub async fn status(&self) -> Result<Status, ExplorerError> {
        let mut status = self.explorer.status().await?;
        let seen = self
            .first_seen(
                status
                    .latest_blocks
                    .iter()
                    .map(|b| b.hash.clone())
                    .collect(),
            )
            .await;
        for b in &mut status.latest_blocks {
            b.first_seen = seen.get(&b.hash).copied();
        }
        Ok(status)
    }

    /// [`Explorer::address`], from the index when it is at the node's tip (audit FC-25): zebrad's
    /// `getaddresstxids`/`getaddressutxos` return an address's whole history, which for a miner
    /// address is large, to show 50 rows. Otherwise (no index, behind, or an index error) from the
    /// RPC as before.
    pub async fn address(&self, input: &str, page: usize) -> Result<AddressView, ExplorerError> {
        if let Some((index, node_height)) = self.index.as_ref().and_then(|index| {
            let live = index.live();
            live.node_height
                .filter(|_| live.node_reachable)
                .map(|height| (index, height))
        }) {
            let (address, kind) = self.explorer.address_kind(input).await?;
            match index
                .db
                .read(move |tx| {
                    // Only a snapshot at the node's tip, as last seen by the indexer.
                    if db::tip(tx)?.map(|(height, _)| height) != Some(node_height) {
                        return Ok(None);
                    }
                    address_from_index(tx, address, kind, page).map(Some)
                })
                .await
            {
                Ok(Some(view)) => return Ok(view),
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "v1 address page from the index failed"),
            }
        }
        self.explorer.address(input, page).await
    }

    /// [`Explorer::block`], with the block's first-seen time.
    pub async fn block(&self, id: &str) -> Result<BlockView, ExplorerError> {
        let mut view = self.explorer.block(id).await?;
        view.first_seen = self
            .first_seen(vec![view.hash.clone()])
            .await
            .get(&view.hash)
            .copied();
        Ok(view)
    }
}

/// The v1 address page (the same values as zebrad's `getaddress*`) from one index snapshot.
fn address_from_index(
    tx: &rusqlite::Transaction,
    address: String,
    kind: AddressKind,
    page: usize,
) -> DbResult<AddressView> {
    let (balance_zat, received_zat, transaction_count): (i64, i64, usize) = tx
        .query_row(
            "SELECT balance_zat, received_zat, tx_count FROM addresses WHERE address = ?1",
            [&address],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize)),
        )
        .optional()?
        .unwrap_or((0, 0, 0));
    let utxo_count: usize = tx.query_row(
        "SELECT COUNT(*) FROM outputs WHERE address = ?1 AND spent_txid IS NULL",
        [&address],
        |r| r.get::<_, i64>(0),
    )? as usize;
    let pages = transaction_count.div_ceil(ADDRESS_PAGE_SIZE).max(1);
    let page = page.clamp(1, pages);
    let mut stmt = tx.prepare_cached(
        "SELECT txid FROM address_txs WHERE address = ?1
         ORDER BY height DESC, tx_idx DESC LIMIT ?2 OFFSET ?3",
    )?;
    let txids = stmt
        .query_map(
            rusqlite::params![
                &address,
                ADDRESS_PAGE_SIZE as i64,
                ((page - 1) * ADDRESS_PAGE_SIZE) as i64
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let utxos = queries::address_utxos(tx, &address, None, MAX_UTXOS_SHOWN as u32)?
        .into_iter()
        .map(|u| UtxoView {
            txid: u.txid,
            index: u.index,
            height: u.height,
            value_zat: u.value_zat,
        })
        .collect();
    Ok(AddressView {
        address,
        kind,
        balance_zat,
        received_zat,
        transaction_count,
        page,
        pages,
        txids,
        utxo_count,
        utxos,
    })
}

/// v1 only (no index).
pub fn router(explorer: Explorer, limits: Limits) -> Router {
    router_with_index(explorer, None, limits)
}

/// v1, and v2 when `index` is given (API.md), with the default live feed settings.
pub fn router_with_index(explorer: Explorer, index: Option<Arc<Shared>>, limits: Limits) -> Router {
    let (_, shutdown) = tokio::sync::watch::channel(false);
    router_with_live(explorer, index, limits, LiveConfig::default(), shutdown)
}

/// v1, and v2 with the live feed when `index` is given. Live sockets close when `shutdown`
/// becomes true.
pub fn router_with_live(
    explorer: Explorer,
    index: Option<Arc<Shared>>,
    limits: Limits,
    live_config: LiveConfig,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> Router {
    let explorer = Arc::new(explorer);
    let state: AppState = Arc::new(V1 {
        explorer: explorer.clone(),
        index: index.clone(),
    });
    let api_v2 = match index {
        Some(shared) => v2::routes(Arc::new(v2::V2::new(shared.clone(), explorer)))
            .merge(live::routes(shared, live_config, shutdown))
            .route("/api/v2/{*rest}", get(v2::not_found)),
        None => Router::new()
            .route("/api/v2", get(v2::disabled))
            .route("/api/v2/{*rest}", get(v2::disabled)),
    };
    let v1 = Router::new()
        .route("/", get(home))
        .route("/block/{id}", get(block))
        .route("/tx/{txid}", get(transaction))
        .route("/address/{address}", get(address))
        .route("/search", get(search))
        .route("/style.css", get(style))
        .route("/api", get(api_index))
        .route("/api/v1/status", get(api_status))
        .route("/api/v1/block/{id}", get(api_block))
        .route("/api/v1/tx/{txid}", get(api_transaction))
        .route("/api/v1/address/{address}", get(api_address))
        .fallback(not_found)
        .with_state(state)
        // RPC-backed: its own, smaller limit (audit FC-25).
        .layer(GlobalConcurrencyLimitLayer::new(
            limits.max_rpc_requests.max(1),
        ));
    v1.merge(api_v2)
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(GlobalConcurrencyLimitLayer::new(limits.max_concurrent_requests))
        // Outside the concurrency limits, so a request waiting for a slot is timed out (503)
        // instead of queueing without bound (audit FC-25).
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            limits.request_timeout,
        ))
        .layer(axum::middleware::from_fn(api_headers))
}

/// CORS for `/api/` (API.md §1 CORS): every response carries the headers, `OPTIONS` answers
/// `204`, and bodiless errors (a timeout's 503, a 405) get the JSON error format.
async fn api_headers(request: Request, next: Next) -> Response {
    let api = request.uri().path().starts_with("/api/");
    if !api {
        return next.run(request).await;
    }
    let mut response = if request.method() == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        let response = next.run(request).await;
        let json = response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
        match response.status() {
            StatusCode::SERVICE_UNAVAILABLE if !json => v2::error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "The server is busy or the request timed out. Try again shortly.",
            ),
            StatusCode::METHOD_NOT_ALLOWED => v2::error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Only GET, HEAD and OPTIONS are allowed.",
            ),
            _ => response,
        }
    };
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
    response
}

#[derive(Deserialize)]
struct PageQuery {
    page: Option<usize>,
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

fn bounded(input: &str) -> Result<&str, ExplorerError> {
    if input.len() > MAX_INPUT_LEN {
        Err(ExplorerError::Refused("That input is too long.".into()))
    } else {
        Ok(input)
    }
}

fn status_of(e: &ExplorerError) -> StatusCode {
    match e {
        ExplorerError::Refused(_) => StatusCode::BAD_REQUEST,
        ExplorerError::NotFound => StatusCode::NOT_FOUND,
        ExplorerError::Unavailable(_) => StatusCode::BAD_GATEWAY,
    }
}

fn log_unavailable(e: &ExplorerError) {
    if let ExplorerError::Unavailable(source) = e {
        tracing::warn!(error = %source, "node request failed");
    }
}

/// An error page. Node errors are logged, never shown.
fn html_error(state: &Explorer, e: ExplorerError, query: &str) -> Response {
    log_unavailable(&e);
    let (title, text) = match &e {
        ExplorerError::Refused(reason) => ("Not supported", reason.clone()),
        ExplorerError::NotFound => ("Not found", "Nothing matches that on this network.".into()),
        ExplorerError::Unavailable(_) => (
            "Node unavailable",
            "The explorer can't reach its node right now. Try again shortly.".into(),
        ),
    };
    (
        status_of(&e),
        html_page(html::message(state.network, title, &text, query)),
    )
        .into_response()
}

fn json_error(e: ExplorerError) -> Response {
    log_unavailable(&e);
    let message = match &e {
        ExplorerError::Refused(reason) => reason.clone(),
        ExplorerError::NotFound => "not found".into(),
        ExplorerError::Unavailable(_) => "node unavailable".into(),
    };
    (status_of(&e), Json(serde_json::json!({ "error": message }))).into_response()
}

fn html_page(markup: Markup) -> Response {
    (
        [(header::CACHE_CONTROL, "public, max-age=5")],
        axum::response::Html(markup.into_string()),
    )
        .into_response()
}

fn json_page<T: serde::Serialize>(value: T) -> Response {
    ([(header::CACHE_CONTROL, "public, max-age=5")], Json(value)).into_response()
}

async fn home(State(state): State<AppState>) -> Response {
    match state.status().await {
        Ok(status) => html_page(html::home(&status, crate::indexer::now())),
        Err(e) => html_error(&state, e, ""),
    }
}

async fn block(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let result = match bounded(&id) {
        Ok(id) => state.block(id).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(view) => html_page(html::block(state.network, &view, crate::indexer::now())),
        Err(e) => html_error(&state, e, ""),
    }
}

async fn transaction(State(state): State<AppState>, Path(txid): Path<String>) -> Response {
    let result = match bounded(&txid) {
        Ok(txid) => state.transaction(txid).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(view) => html_page(html::transaction(state.network, &view)),
        Err(e) => html_error(&state, e, ""),
    }
}

async fn address(
    State(state): State<AppState>,
    Path(address): Path<String>,
    Query(page): Query<PageQuery>,
) -> Response {
    let result = match bounded(&address) {
        Ok(address) => state.address(address, page.page.unwrap_or(1)).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(view) => html_page(html::address(state.network, &view)),
        Err(e) => {
            let shown: String = address.chars().take(MAX_INPUT_LEN).collect();
            html_error(&state, e, &shown)
        }
    }
}

async fn search(
    State(state): State<AppState>,
    Query(SearchQuery { q }): Query<SearchQuery>,
) -> Response {
    let shown: String = q.chars().take(MAX_INPUT_LEN).collect();
    let result = match bounded(&q) {
        Ok(q) => state.search(q).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(SearchTarget::Block(id)) => Redirect::to(&format!("/block/{id}")).into_response(),
        Ok(SearchTarget::Transaction(id)) => Redirect::to(&format!("/tx/{id}")).into_response(),
        Ok(SearchTarget::Address(a)) => Redirect::to(&format!("/address/{a}")).into_response(),
        Err(e) => html_error(&state, e, &shown),
    }
}

async fn style() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        html::STYLE,
    )
        .into_response()
}

async fn api_index(State(state): State<AppState>) -> Response {
    html_page(html::api_index(state.network))
}

async fn not_found(State(state): State<AppState>) -> Response {
    html_error(&state, ExplorerError::NotFound, "")
}

async fn api_status(State(state): State<AppState>) -> Response {
    match state.status().await {
        Ok(v) => json_page(v),
        Err(e) => json_error(e),
    }
}

async fn api_block(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match bounded(&id) {
        Ok(id) => match state.block(id).await {
            Ok(v) => json_page(v),
            Err(e) => json_error(e),
        },
        Err(e) => json_error(e),
    }
}

async fn api_transaction(State(state): State<AppState>, Path(txid): Path<String>) -> Response {
    match bounded(&txid) {
        Ok(txid) => match state.transaction(txid).await {
            Ok(v) => json_page(v),
            Err(e) => json_error(e),
        },
        Err(e) => json_error(e),
    }
}

async fn api_address(
    State(state): State<AppState>,
    Path(address): Path<String>,
    Query(page): Query<PageQuery>,
) -> Response {
    match bounded(&address) {
        Ok(address) => match state.address(address, page.page.unwrap_or(1)).await {
            Ok(v) => json_page(v),
            Err(e) => json_error(e),
        },
        Err(e) => json_error(e),
    }
}

/// A listener that holds at most `max` connections open at once (audit FC-25): when all are in
/// use, new connections wait in the kernel's backlog until one closes.
pub struct ConnectionLimit {
    listener: tokio::net::TcpListener,
    permits: Arc<tokio::sync::Semaphore>,
}

impl ConnectionLimit {
    pub fn new(listener: tokio::net::TcpListener, max: usize) -> Self {
        Self {
            listener,
            permits: Arc::new(tokio::sync::Semaphore::new(max.max(1))),
        }
    }
}

impl axum::serve::Listener for ConnectionLimit {
    type Io = LimitedConnection;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .expect("the semaphore is never closed");
        let (io, addr) = axum::serve::Listener::accept(&mut self.listener).await;
        (
            LimitedConnection {
                io,
                _permit: permit,
            },
            addr,
        )
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// A connection holding one of [`ConnectionLimit`]'s permits until it is dropped.
pub struct LimitedConnection {
    io: tokio::net::TcpStream,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl tokio::io::AsyncRead for LimitedConnection {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for LimitedConnection {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}
