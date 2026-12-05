use std::{net::SocketAddr, num::NonZeroUsize, path::PathBuf, time::Duration};

use clap::Parser;
use tcash_explorer::{
    app::{router_with_live, ConnectionLimit, Limits},
    client::{PeerAddr, TrustedProxies},
    db::Db,
    detect_network,
    explorer::Explorer,
    indexer::{Indexer, Shared},
    live::{stats_ticker, LiveConfig},
    read_password_file,
    rpc::{Auth, RpcClient},
};

/// A minimal, read-only TCASH block explorer over zebrad's JSON-RPC.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// Address to listen on. Keep it on loopback behind a TLS reverse proxy when public.
    #[arg(long, env = "EXPLORER_LISTEN", default_value = "127.0.0.1:8540")]
    listen: SocketAddr,
    /// zebrad's JSON-RPC URL (TCASH Testnet default port 18532, Mainnet 8532).
    #[arg(
        long,
        env = "EXPLORER_RPC_URL",
        default_value = "http://127.0.0.1:18532"
    )]
    rpc_url: String,
    /// zebrad's RPC cookie file (`[rpc] enable_cookie_auth = true`, the default).
    #[arg(long, env = "EXPLORER_RPC_COOKIE_FILE", conflicts_with = "rpc_user")]
    rpc_cookie_file: Option<PathBuf>,
    /// RPC user, when zebrad uses static credentials (`[rpc] rpc_user` and `rpc_password_file`).
    #[arg(long, env = "EXPLORER_RPC_USER")]
    rpc_user: Option<String>,
    /// File holding the RPC password (trailing newlines trimmed), as zebrad's `rpc_password_file`.
    /// It must not be accessible to other users (group access is fine). The password itself can
    /// instead be given in the environment variable `EXPLORER_RPC_PASSWORD`, never as an argument
    /// (arguments are visible in the process list).
    #[arg(long, env = "EXPLORER_RPC_PASSWORD_FILE", requires = "rpc_user")]
    rpc_password_file: Option<PathBuf>,
    /// Timeout of each RPC call, in seconds.
    #[arg(long, env = "EXPLORER_RPC_TIMEOUT", default_value_t = 10)]
    rpc_timeout_secs: u64,
    /// Largest RPC response accepted, in MiB.
    #[arg(long, env = "EXPLORER_MAX_RPC_RESPONSE_MIB", default_value_t = 64)]
    max_rpc_response_mib: usize,
    /// Cached RPC answers.
    #[arg(long, env = "EXPLORER_CACHE_ENTRIES", default_value = "4096")]
    cache_entries: NonZeroUsize,
    /// Bytes of cached RPC answers, in MiB (as received from zebrad).
    #[arg(long, env = "EXPLORER_CACHE_MIB", default_value_t = 32)]
    cache_mib: usize,
    /// RPC calls sent to zebrad at once by the v1 pages and API (the indexer has its own).
    #[arg(long, env = "EXPLORER_RPC_MAX_IN_FLIGHT", default_value_t = 8)]
    rpc_max_in_flight: usize,
    /// Timeout of each HTTP request, in seconds, including the wait for a free slot.
    #[arg(long, env = "EXPLORER_REQUEST_TIMEOUT", default_value_t = 20)]
    request_timeout_secs: u64,
    /// HTTP requests served at once.
    #[arg(long, env = "EXPLORER_MAX_CONCURRENT_REQUESTS", default_value_t = 64)]
    max_concurrent_requests: usize,
    /// HTTP requests served at once by the RPC-backed v1 pages and `/api/v1`.
    #[arg(long, env = "EXPLORER_MAX_RPC_REQUESTS", default_value_t = 16)]
    max_rpc_requests: usize,
    /// Open client connections (live feed sockets included); more wait in the backlog.
    #[arg(long, env = "EXPLORER_MAX_CONNECTIONS", default_value_t = 2048)]
    max_connections: usize,
    /// The SQLite index file (created if missing). Enables v2: the indexer, `/api/v2` and the live
    /// feed. Without it only v1 is served.
    #[arg(long, env = "EXPLORER_DB")]
    db: Option<PathBuf>,
    /// Read connections to the index.
    #[arg(long, env = "EXPLORER_DB_READERS", default_value_t = 4)]
    db_readers: usize,
    /// How often the indexer checks zebrad's tip, in milliseconds.
    #[arg(long, env = "EXPLORER_INDEX_POLL_MS", default_value_t = 1000)]
    index_poll_ms: u64,
    /// How often the indexer polls zebrad's mempool, in milliseconds.
    #[arg(long, env = "EXPLORER_MEMPOOL_POLL_MS", default_value_t = 2000)]
    mempool_poll_ms: u64,
    /// Live feed (WebSocket) connections at once; more are refused with 503.
    #[arg(long, env = "EXPLORER_WS_MAX_CONNECTIONS", default_value_t = 1000)]
    ws_max_connections: usize,
    /// An `Origin` allowed to open the live feed (repeatable; comma-separated in the env).
    /// Without any, every origin may connect.
    #[arg(long, env = "EXPLORER_WS_ALLOWED_ORIGIN", value_delimiter = ',')]
    ws_allowed_origin: Vec<String>,
    /// Live feed connections per client address (IPv4, or IPv6 /64); more are refused with 429.
    #[arg(long, env = "EXPLORER_WS_MAX_PER_CLIENT", default_value_t = 16)]
    ws_max_per_client: usize,
    /// A reverse proxy (address or network, repeatable; comma-separated in the env) whose
    /// `X-Forwarded-For` names the client, for the per-client limit.
    #[arg(
        long,
        env = "EXPLORER_TRUSTED_PROXY",
        value_delimiter = ',',
        default_value = "127.0.0.0/8,::1"
    )]
    trusted_proxy: Vec<String>,
    /// How often the live feed sends the stats when no block arrives, in seconds.
    #[arg(long, env = "EXPLORER_STATS_INTERVAL", default_value_t = 15)]
    stats_interval_secs: u64,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "tcash_explorer=info".into()),
        )
        .init();
    let args = Args::parse();
    let env_password = std::env::var("EXPLORER_RPC_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty());
    let password = match (args.rpc_password_file, env_password) {
        (Some(_), Some(_)) => {
            return Err("set either --rpc-password-file or EXPLORER_RPC_PASSWORD, not both".into())
        }
        (Some(path), None) => Some(read_password_file(&path)?),
        (None, password) => password,
    };
    if password.is_some() && args.rpc_user.is_none() {
        return Err("EXPLORER_RPC_PASSWORD needs --rpc-user".into());
    }
    let trusted_proxies = TrustedProxies::parse(args.trusted_proxy.iter().map(String::as_str))?;
    let auth = match (args.rpc_cookie_file, args.rpc_user, password) {
        (Some(path), _, _) => Auth::Cookie(path),
        (None, Some(user), Some(password)) => Auth::Basic { user, password },
        (None, Some(_), None) => {
            return Err("--rpc-user needs --rpc-password-file or EXPLORER_RPC_PASSWORD".into())
        }
        (None, None, _) => Auth::None,
    };
    let new_rpc = |cache_entries| {
        RpcClient::new(
            args.rpc_url.clone(),
            auth.clone(),
            Duration::from_secs(args.rpc_timeout_secs),
            args.max_rpc_response_mib * 1024 * 1024,
            cache_entries,
        )
    };
    let rpc = new_rpc(args.cache_entries)?
        .with_load_limits(args.cache_mib * 1024 * 1024, args.rpc_max_in_flight);

    // Wait for zebrad, then refuse anything but a TCASH chain.
    let network = loop {
        match detect_network(&rpc).await {
            Ok(network) => break network,
            Err(e) if e.contains("not a TCASH network") => return Err(e.into()),
            Err(e) => {
                tracing::warn!(error = %e, "waiting for zebrad");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    };
    tracing::info!(network = network.name(), listen = %args.listen, "serving the TCASH explorer");

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let mut indexer_task = None;
    let shared = match &args.db {
        Some(path) => {
            let db = Db::open(path, network, args.db_readers)?;
            let shared = Shared::new(db, network);
            // The indexer's own client: its answers are never cached.
            let indexer = Indexer::new(new_rpc(NonZeroUsize::MIN)?, shared.clone());
            indexer_task = Some(tokio::spawn(indexer.run(
                Duration::from_millis(args.index_poll_ms),
                Duration::from_millis(args.mempool_poll_ms),
                shutdown_rx.clone(),
            )));
            tokio::spawn(stats_ticker(
                shared.clone(),
                Duration::from_secs(args.stats_interval_secs.max(1)),
                shutdown_rx.clone(),
            ));
            tracing::info!(db = %path.display(), "indexing into SQLite");
            Some(shared)
        }
        None => None,
    };

    let live_config = LiveConfig {
        max_connections: args.ws_max_connections,
        max_per_client: args.ws_max_per_client,
        trusted_proxies,
        allowed_origins: args.ws_allowed_origin.clone(),
        ..LiveConfig::default()
    };
    let app = router_with_live(
        Explorer { rpc, network },
        shared,
        Limits {
            request_timeout: Duration::from_secs(args.request_timeout_secs),
            max_concurrent_requests: args.max_concurrent_requests,
            max_rpc_requests: args.max_rpc_requests,
        },
        live_config,
        shutdown_rx.clone(),
    );
    let listener = ConnectionLimit::new(
        tokio::net::TcpListener::bind(args.listen).await?,
        args.max_connections,
    );
    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<PeerAddr>(),
    )
    .with_graceful_shutdown({
        let shutdown_tx = shutdown_tx.clone();
        async move {
            shutdown_signal().await;
            // Close live sockets too, so the graceful shutdown can finish.
            let _ = shutdown_tx.send(true);
        }
    });
    // The indexer only returns on shutdown. If it ends any other way (a panic, a bug), the index
    // and the live feed stop following the chain while the HTTP side keeps answering: exit with
    // an error so systemd's `Restart=on-failure` restarts the whole service (audit FC-01).
    let indexer_ended = async {
        match indexer_task.as_mut() {
            Some(task) => task.await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        served = serve => served?,
        ended = indexer_ended => {
            tracing::error!(result = ?ended, "the indexer task ended; exiting so the service restarts");
            std::process::exit(1);
        }
    }
    let _ = shutdown_tx.send(true);
    if let Some(task) = indexer_task {
        let _ = task.await;
    }
    Ok(())
}

/// Ctrl-C or SIGTERM (systemd's stop).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
