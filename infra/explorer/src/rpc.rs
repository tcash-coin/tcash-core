//! A small JSON-RPC client for zebrad, with timeouts, a response size limit and a TTL'd LRU cache.
//!
//! Load on the node is bounded (audit FC-25): concurrent cached calls for the same method and
//! parameters make one node call (single flight), at most `max_in_flight` calls are sent to the
//! node at once, and the cache is bounded by the size of the answers it holds, not only by entries.
//!
//! Only the fixed methods in [`Method`] can be called: the explorer never forwards a method name
//! or raw parameters from a request.

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, Instant},
};

use tokio::sync::Semaphore;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

/// The zebrad RPC methods the explorer uses. Nothing else can be called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    GetBlockchainInfo,
    GetBlockCount,
    GetBestBlockHash,
    GetBlockHash,
    GetBlock,
    GetRawTransaction,
    GetRawMempool,
    GetBlockSubsidy,
    GetAddressBalance,
    GetAddressTxids,
    GetAddressUtxos,
    ValidateAddress,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::GetBlockchainInfo => "getblockchaininfo",
            Method::GetBlockCount => "getblockcount",
            Method::GetBestBlockHash => "getbestblockhash",
            Method::GetBlockHash => "getblockhash",
            Method::GetBlock => "getblock",
            Method::GetRawTransaction => "getrawtransaction",
            Method::GetRawMempool => "getrawmempool",
            Method::GetBlockSubsidy => "getblocksubsidy",
            Method::GetAddressBalance => "getaddressbalance",
            Method::GetAddressTxids => "getaddresstxids",
            Method::GetAddressUtxos => "getaddressutxos",
            Method::ValidateAddress => "validateaddress",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("zebrad is unreachable: {0}")]
    Transport(String),
    #[error("zebrad's response is larger than {0} bytes")]
    TooLarge(usize),
    #[error("zebrad returned error {code}: {message}")]
    Node { code: i64, message: String },
    #[error("unexpected response from zebrad: {0}")]
    Decode(String),
}

impl RpcError {
    /// zebrad's "not found" answers: -5 (invalid address or key / tx not found), -8 (invalid
    /// parameter, e.g. a block height above the tip or an unknown hash).
    pub fn is_not_found(&self) -> bool {
        matches!(self, RpcError::Node { code: -5 | -8, .. })
    }
}

/// How to authenticate to zebrad.
#[derive(Clone, Debug)]
pub enum Auth {
    None,
    /// zebrad's cookie file (`<cache_dir>/.cookie`, `__cookie__:<password>`), re-read on each
    /// call because zebrad writes a new one at every start.
    Cookie(PathBuf),
    Basic {
        user: String,
        password: String,
    },
}

/// Default bound on the bytes of cached answers (their size as received from zebrad).
pub const DEFAULT_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// Default number of calls sent to zebrad at once.
pub const DEFAULT_MAX_IN_FLIGHT: usize = 16;

/// The answers cache: an LRU bounded by entries and by the bytes of the answers it holds.
struct Cache {
    entries: lru::LruCache<String, CacheEntry>,
    bytes: usize,
    max_bytes: usize,
}

struct CacheEntry {
    at: Instant,
    value: Value,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, key: &str, ttl: Duration) -> Option<Value> {
        match self.entries.get(key) {
            Some(entry) if entry.at.elapsed() < ttl => Some(entry.value.clone()),
            _ => None,
        }
    }

    fn put(&mut self, key: String, value: Value, bytes: usize) {
        if let Some(old) = self.entries.pop(&key) {
            self.bytes -= old.bytes;
        }
        // An answer larger than a quarter of the budget would evict most of the cache: not kept.
        if bytes > self.max_bytes / 4 {
            return;
        }
        while self.bytes + bytes > self.max_bytes {
            match self.entries.pop_lru() {
                Some((_, old)) => self.bytes -= old.bytes,
                None => break,
            }
        }
        let entry = CacheEntry {
            at: Instant::now(),
            value,
            bytes,
        };
        if let Some((_, evicted)) = self.entries.push(key, entry) {
            self.bytes -= evicted.bytes;
        }
        self.bytes += bytes;
    }
}

pub struct RpcClient {
    http: reqwest::Client,
    url: String,
    auth: Auth,
    max_response_bytes: usize,
    cache: Mutex<Cache>,
    /// One async lock per cache key being fetched: concurrent callers for the same key wait for
    /// the first one, then find its answer in the cache.
    in_flight: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    /// Calls sent to zebrad at once.
    node_permits: Semaphore,
}

impl RpcClient {
    pub fn new(
        url: String,
        auth: Auth,
        timeout: Duration,
        max_response_bytes: usize,
        cache_entries: NonZeroUsize,
    ) -> Result<Self, RpcError> {
        // No redirects and no proxy from the environment (`HTTP_PROXY`, ...): the credentials go
        // to the configured URL only (audit FC-30).
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|e| RpcError::Transport(e.to_string()))?;
        Ok(Self {
            http,
            url,
            auth,
            max_response_bytes,
            cache: Mutex::new(Cache {
                entries: lru::LruCache::new(cache_entries),
                bytes: 0,
                max_bytes: DEFAULT_CACHE_BYTES,
            }),
            in_flight: Mutex::new(HashMap::new()),
            node_permits: Semaphore::new(DEFAULT_MAX_IN_FLIGHT),
        })
    }

    /// Sets the cache's byte budget and how many calls go to zebrad at once.
    pub fn with_load_limits(self, cache_bytes: usize, max_in_flight: usize) -> Self {
        lock(&self.cache).max_bytes = cache_bytes;
        Self {
            node_permits: Semaphore::new(max_in_flight.max(1)),
            ..self
        }
    }

    /// Calls `method`, answering from the cache if an entry younger than `ttl` exists.
    /// Only successful results are cached. With a non-zero `ttl`, concurrent calls with the same
    /// method and parameters make one node call; a zero `ttl` (the indexer, start-up) always asks
    /// the node.
    pub async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        params: Value,
        ttl: Duration,
    ) -> Result<T, RpcError> {
        let value = if ttl.is_zero() {
            self.call_uncached(method, &params).await?.0
        } else {
            let key = format!("{} {}", method.name(), params);
            // Not in the match: the guard must be dropped before any await.
            let cached = lock(&self.cache).get(&key, ttl);
            match cached {
                Some(value) => value,
                None => {
                    let flight = self.flight(&key);
                    let _leader = flight.lock().await;
                    // A caller that held the lock before us may have fetched it.
                    let cached = lock(&self.cache).get(&key, ttl);
                    match cached {
                        Some(value) => value,
                        None => {
                            let (value, bytes) = self.call_uncached(method, &params).await?;
                            lock(&self.cache).put(key, value.clone(), bytes);
                            value
                        }
                    }
                }
            }
        };
        serde_json::from_value(value)
            .map_err(|e| RpcError::Decode(format!("{}: {e}", method.name())))
    }

    /// The single-flight lock for `key`, shared by everyone fetching it now.
    fn flight(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut in_flight = lock(&self.in_flight);
        if let Some(flight) = in_flight.get(key).and_then(Weak::upgrade) {
            return flight;
        }
        if in_flight.len() >= 1024 {
            in_flight.retain(|_, flight| flight.strong_count() > 0);
        }
        let flight = Arc::new(tokio::sync::Mutex::new(()));
        in_flight.insert(key.to_owned(), Arc::downgrade(&flight));
        flight
    }

    /// One node call: the answer and its size in bytes.
    async fn call_uncached(
        &self,
        method: Method,
        params: &Value,
    ) -> Result<(Value, usize), RpcError> {
        let _permit = self
            .node_permits
            .acquire()
            .await
            .map_err(|e| RpcError::Transport(e.to_string()))?;
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method.name(), "params": params});
        let mut request = self.http.post(&self.url).json(&body);
        match &self.auth {
            Auth::None => {}
            Auth::Basic { user, password } => request = request.basic_auth(user, Some(password)),
            Auth::Cookie(path) => {
                crate::check_credential_file(path)
                    .map_err(|e| RpcError::Transport(format!("cookie file: {e}")))?;
                let cookie = tokio::fs::read_to_string(path)
                    .await
                    .map_err(|e| RpcError::Transport(format!("can't read the cookie file: {e}")))?;
                let (user, password) = cookie
                    .trim()
                    .split_once(':')
                    .ok_or_else(|| RpcError::Transport("malformed cookie file".into()))?;
                request = request.basic_auth(user, Some(password));
            }
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| RpcError::Transport(e.without_url().to_string()))?;
        if response
            .content_length()
            .is_some_and(|len| len > self.max_response_bytes as u64)
        {
            return Err(RpcError::TooLarge(self.max_response_bytes));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| RpcError::Transport(e.without_url().to_string()))?
        {
            if bytes.len() + chunk.len() > self.max_response_bytes {
                return Err(RpcError::TooLarge(self.max_response_bytes));
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut reply: Value = serde_json::from_slice(&bytes)
            .map_err(|e| RpcError::Decode(format!("{}: {e}", method.name())))?;
        if let Some(error) = reply.get("error").filter(|e| !e.is_null()) {
            return Err(RpcError::Node {
                code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .chars()
                    .take(200)
                    .collect(),
            });
        }
        Ok((
            reply
                .get_mut("result")
                .map(Value::take)
                .unwrap_or(Value::Null),
            bytes.len(),
        ))
    }
}

/// Locks `mutex`, recovering it if a panic poisoned it (the cache and the flight map stay valid).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_is_bounded_by_bytes() {
        let mut cache = Cache {
            entries: lru::LruCache::new(NonZeroUsize::new(100).unwrap()),
            bytes: 0,
            max_bytes: 1000,
        };
        let ttl = Duration::from_secs(60);
        for i in 0..10 {
            cache.put(format!("k{i}"), json!(i), 200);
            assert!(cache.bytes <= 1000, "{} bytes cached", cache.bytes);
        }
        // The newest five fit; the oldest were evicted.
        assert_eq!(cache.entries.len(), 5);
        assert!(cache.get("k9", ttl).is_some());
        assert!(cache.get("k0", ttl).is_none());
        // Too large for the budget: not cached, nothing evicted.
        cache.put("big".into(), json!("x"), 251);
        assert!(cache.get("big", ttl).is_none());
        assert_eq!(cache.entries.len(), 5);
        // Replacing a key frees its old size.
        cache.put("k9".into(), json!(9), 10);
        assert_eq!(cache.bytes, 810);
    }
}
