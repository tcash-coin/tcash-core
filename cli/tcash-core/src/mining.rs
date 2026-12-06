//! Mining, with two backends ([`MiningBackend`]), each with its arm in [`start`], [`stop`] and
//! [`status`]:
//!
//! - **solo**: zebrad's internal CPU miner (docs/tcash/mining.md): `mine start` turns it on in
//!   zebrad's generated config and restarts the node;
//! - **pool**: `tcash-nheqminer` (CPU) or `tcash-nheqminer-cuda` (NVIDIA GPUs) against a stratum
//!   pool, a background process of its own ([`crate::pool`]); the node isn't needed for it.
//!
//! Mined coins go to the wallet's private Ironwood address by default: zebrad pays a unified
//! address's Orchard (Ironwood) receiver first, so the coinbase is shielded from the start and
//! needs no shielding (PLAN P6). A `tcpq` or transparent `--to` address works too; its coins must
//! be shielded before any other use.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::{Config, MiningBackend, WalletReceiver};
use crate::error::{Error, ErrorCode, Result};
use crate::network::{AddressKind, AddressType};
use crate::node::{self, ProcessState};
use crate::paths::Home;
use crate::pool::{self, MinerRun, MinerStats};
use crate::wallet::{self, WalletState};

/// Threads zebrad's internal miner used before TB19 added `mining.internal_miner_threads`.
pub const INTERNAL_MINER_THREADS: u32 = 1;

/// **TB19 switch:** zebrad's internal miner has a `mining.internal_miner_threads` setting since
/// TB19 (TCASH main 4e494cfa2), so this is `true`: [`crate::node::zebrad_toml`] writes
/// `internal_miner_threads = N` from `mining.cpu_threads`, and [`solo_threads`] reports N. A
/// zebrad older than TB19 rejects that config key; `tcash install` installs a matching build.
pub const ZEBRAD_HAS_MINER_THREADS: bool = true;

/// The threads zebrad's internal miner runs for `config`.
pub fn solo_threads(config: &Config) -> u32 {
    if ZEBRAD_HAS_MINER_THREADS {
        config.mining.cpu_threads
    } else {
        INTERNAL_MINER_THREADS
    }
}

/// The log line zebrad writes when its internal miner starts.
const MINER_STARTED_LOG: &str = "launching mining tasks";
/// The log line zebrad writes for each block it mines.
const BLOCK_MINED_LOG: &str = "successfully mined a new block";
/// The log line zebrad writes each time its miner gets a new block template to solve (info,
/// `height=N`): from then on its solver threads hash on it, until the next one.
const TEMPLATE_LOG: &str = "mining with an updated block template";
/// The log line zebrad writes (warn) while its miner can't get a block template (the node is
/// syncing, or has no peers): its solvers don't hash meanwhile.
const TEMPLATE_WAIT_LOG: &str = "waiting for a valid block template";

/// Where the mining address came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressSource {
    /// `--to`, or `config.toml`'s `mining.address`.
    Config,
    /// The wallet's Ironwood address.
    WalletIronwood,
    /// The wallet's default unified address (Ironwood and PQ3 receivers on TCASH; zebrad pays its
    /// Ironwood receiver). Used before the wallet has seen a block.
    WalletUnified,
    /// The wallet's bare post-quantum `tcpq` address (`--to-pq3`).
    WalletPq3,
}

/// Where `mine start` should send mined coins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MineTo {
    /// This address (`--to`), remembered in `config.toml`.
    Address(String),
    /// The wallet's Ironwood address (`--to-ironwood`; the default).
    WalletIronwood,
    /// The wallet's `tcpq` address (`--to-pq3`).
    WalletPq3,
}

/// What `mine start`, `mine stop` and `mine status` report.
#[derive(Debug, Serialize)]
pub struct MiningReport {
    /// Whether mining is switched on in `config.toml`.
    pub enabled: bool,
    /// How blocks are mined.
    pub backend: MiningBackend,
    /// Whether the node is running with its miner on now.
    pub active: bool,
    /// The address coins go to.
    pub address: Option<String>,
    /// What it is: `unified`, `pq` or `transparent` (the vocabulary of `wallet address`).
    pub address_type: Option<AddressType>,
    /// The older name for `address_type`, kept for `tcash.cli/1`: `unified`, `pq_transparent`
    /// (= `pq`) or `transparent`.
    pub address_kind: Option<AddressKind>,
    /// Where it came from.
    pub address_source: Option<AddressSource>,
    /// CPU threads asked for.
    pub cpu_threads_requested: u32,
    /// CPU threads actually mining.
    pub cpu_threads: u32,
    /// Whether this command restarted the node (stopped and started it again: a new pid).
    pub node_restarted: bool,
    /// Why this command started or restarted the node, if it did (`node.changed`).
    pub node_restart_reason: Option<String>,
    /// The node's height.
    pub blocks: Option<u64>,
    /// Blocks this node has mined since it started (from its log).
    pub blocks_mined_since_start: u64,
    /// Solo: when zebrad's miner last started (Unix time, from its log), if it runs.
    pub mining_since: Option<u64>,
    /// Solo: when this node last mined a block since it started, and its height (from its log).
    pub last_block_mined_at: Option<u64>,
    /// See `last_block_mined_at`.
    pub last_block_mined_height: Option<u64>,
    /// The network's estimated solutions per second.
    pub network_solps: Option<f64>,
    /// The node's connected peers (`null` when it isn't running or didn't say).
    pub peers: Option<u64>,
    /// Solo, while active: the height of the block template zebrad's solvers hash on now, and
    /// when they got it (from its log; `null` before the first template). zebrad reports no local
    /// solution rate: a current template is what shows the machine is hashing.
    pub template_height: Option<u64>,
    /// See `template_height`.
    pub template_since: Option<u64>,
    /// Solo: block templates the miner has worked on since it started (each new block on the
    /// network, or new transactions, brings one).
    pub templates_since_start: u64,
    /// Solo, while active: zebrad's miner can't get a block template now (the node is syncing or
    /// has no peers), so it doesn't hash; `null` when not solo mining.
    pub waiting_for_template: Option<bool>,
    /// The node process.
    pub node: ProcessState,
    /// Pool mining (`backend: "pool"`), else `null`.
    pub pool: Option<PoolReport>,
}

impl MiningReport {
    /// One line for people (CLI UX1-2), e.g. "Solo CPU · 4 threads · 3 peers · mining" or "Pool
    /// GPU · 2 GPUs · stratum+tcp://pool.example:3333 · mining": the backend, what mines, and its
    /// state now.
    pub fn summary(&self, n: crate::Network) -> String {
        let plural =
            |k: u64, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
        let threads = if self.active {
            self.cpu_threads
        } else {
            self.cpu_threads_requested
        };
        if !self.enabled {
            return "Mining off".into();
        }
        let mut parts = vec![];
        match &self.pool {
            None => {
                parts.push("Solo CPU".to_string());
                parts.push(plural(threads.into(), "thread", "threads"));
                match (n, self.peers) {
                    (crate::Network::Regtest, _) | (_, None) => {}
                    (crate::Network::Testnet | crate::Network::Mainnet, Some(k)) => {
                        parts.push(plural(k, "peer", "peers"))
                    }
                }
                let no_peers = match n {
                    crate::Network::Regtest => false,
                    crate::Network::Testnet | crate::Network::Mainnet => self.peers == Some(0),
                };
                parts.push(
                    match (
                        self.active,
                        no_peers,
                        self.waiting_for_template,
                        self.template_since,
                    ) {
                        (false, _, _, _) => "node stopped",
                        (true, true, _, _) => "waiting for peers",
                        (true, _, Some(true), _) => "waiting for a block template",
                        (true, _, _, None) => "starting",
                        (true, _, _, Some(_)) => "mining",
                    }
                    .into(),
                );
            }
            Some(p) => {
                parts.push(format!("Pool {}", p.solver.to_uppercase()));
                parts.push(if p.solver == "gpu" {
                    plural(p.gpu_devices.len() as u64, "GPU", "GPUs")
                } else {
                    plural(threads.into(), "thread", "threads")
                });
                parts.push(p.url.clone());
                parts.push(
                    if self.active {
                        "mining"
                    } else {
                        "miner stopped"
                    }
                    .into(),
                );
            }
        }
        parts.join(" · ")
    }

    /// `mine status --wait block`'s progress line for people (CLI UX1-3), after `waited` seconds.
    pub fn wait_line(&self, waited: u64, n: crate::Network) -> String {
        format!(
            "waiting for a block ({waited} s): height {}, {} mined since the miner started; {}",
            self.blocks.map(|b| b.to_string()).unwrap_or("?".into()),
            self.blocks_mined_since_start,
            self.summary(n)
        )
    }

    /// Solo, while active: what shows the machine is hashing, for people (zebrad reports no local
    /// solution rate). `now` is the Unix time.
    pub fn hashing(&self, now: u64) -> Option<String> {
        if self.pool.is_some() || !self.active {
            return None;
        }
        let ago = |t: u64| {
            let s = now.saturating_sub(t);
            if s < 120 {
                format!("{s} s ago")
            } else {
                format!("{} min ago", s / 60)
            }
        };
        Some(match (self.waiting_for_template, self.template_since) {
            (Some(true), _) => format!(
                "Hashing: no, zebrad's miner is waiting for a valid block template (the node is syncing or has no peers: {})",
                crate::names::cmd("doctor")
            ),
            (_, None) => "Hashing: not yet, the miner waits for its first block template".into(),
            (_, Some(t)) => format!(
                "Hashing: {} solver thread{} on the block template for height {}, since {} ({} template{} since the miner started; zebrad reports no local solution rate)",
                self.cpu_threads,
                if self.cpu_threads == 1 { "" } else { "s" },
                self.template_height
                    .map(|h| h.to_string())
                    .unwrap_or("?".into()),
                ago(t),
                self.templates_since_start,
                if self.templates_since_start == 1 {
                    ""
                } else {
                    "s"
                },
            ),
        })
    }
}

/// Pool mining in [`MiningReport`].
#[derive(Debug, Serialize)]
pub struct PoolReport {
    /// The pool, as configured.
    pub url: String,
    /// The worker name.
    pub worker: String,
    /// The stratum user name, `<address>.<worker>`, if the address is known.
    pub user: Option<String>,
    /// `cpu` (tcash-nheqminer) or `gpu` (tcash-nheqminer-cuda).
    pub solver: &'static str,
    /// The CUDA devices mined on (GPU only).
    pub gpu_devices: Vec<u32>,
    /// The miner process.
    pub miner: ProcessState,
    /// Hash rate and shares since the miner started (from its log).
    pub stats: MinerStats,
}

/// What `mine start` was asked for.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// `--cpu N`.
    pub cpu: Option<u32>,
    /// Where coins go.
    pub to: Option<MineTo>,
    /// `--pool URL`: mine at this pool (with the CPU, or `gpu`).
    pub pool: Option<String>,
    /// `--solo`: back to zebrad's internal miner.
    pub solo: bool,
    /// `--worker NAME` at the pool.
    pub worker: Option<String>,
    /// `--gpu`: mine at the pool on the NVIDIA GPUs.
    pub gpu: bool,
    /// How long to wait for the node to sync with the network (solo) and a new wallet to scan
    /// before its first address exists, together (`None`: [`wallet::ACCOUNT_SYNC_WAIT`]). A
    /// person at a terminal waits longer than an agent.
    pub sync_wait: Option<std::time::Duration>,
}

/// The address zebrad's internal miner should mine to now: solo mining is on and its address is
/// known.
pub fn solo_address(home: &Home, config: &Config) -> Result<Option<(String, AddressSource)>> {
    match config.mining.backend {
        MiningBackend::Solo => configured_address(home, config),
        MiningBackend::Pool => Ok(None),
    }
}

/// The address mined coins go to now, if mining is on and an address is known (without
/// asking the wallet: this runs before the wallet starts).
pub fn configured_address(home: &Home, config: &Config) -> Result<Option<(String, AddressSource)>> {
    if !config.mining.enabled {
        return Ok(None);
    }
    known_address(home, config)
}

/// The address mining would pay, if known, whether or not mining is on.
fn known_address(home: &Home, config: &Config) -> Result<Option<(String, AddressSource)>> {
    if let Some(a) = &config.mining.address {
        return Ok(Some((a.clone(), AddressSource::Config)));
    }
    let s = WalletState::load(home, config.network)?;
    Ok(match config.mining.wallet_address {
        WalletReceiver::Ironwood => s.miner_address.map(|a| {
            let src = if Some(&a) == s.ironwood_address.as_ref() {
                AddressSource::WalletIronwood
            } else {
                AddressSource::WalletUnified
            };
            (a, src)
        }),
        WalletReceiver::Pq3 => s.pq3_address.map(|a| (a, AddressSource::WalletPq3)),
    })
}

/// Asks the wallet for the address to mine to and remembers it, waiting at most `sync_wait` for
/// a new wallet's first scan (saying so through `progress` every [`PROGRESS_EVERY`]).
fn wallet_address(
    home: &Home,
    config: &Config,
    sync_wait: std::time::Duration,
    progress: &mut dyn FnMut(&str),
) -> Result<(String, AddressSource)> {
    // The account first: its errors (backup not confirmed, wallet still syncing) are final.
    let t0 = std::time::Instant::now();
    let mut every = Every::new(PROGRESS_EVERY);
    wallet::ensure_account_waiting(home, config, sync_wait, &mut || {
        if every.due() {
            let (ns, s) = crate::doctor::sync_now(home, config);
            progress(&format!(
                "waiting for the wallet to scan up to the node's tip before its first address ({} s): {}",
                t0.elapsed().as_secs(),
                crate::doctor::progress_line(config.network, &ns, &s)
            ));
        }
    })?;
    if config.mining.wallet_address == WalletReceiver::Pq3 {
        // Remembered by the wallet module as its `tcpq` address.
        let r = wallet::address(home, config, wallet::AddressKind::Pq, false)?;
        return Ok((r.address, AddressSource::WalletPq3));
    }
    let (a, src) = match wallet::address(home, config, wallet::AddressKind::Ironwood, false) {
        Ok(r) => (r.address, AddressSource::WalletIronwood),
        // Before the wallet has seen a block (a new Regtest chain), only the default UA exists.
        Err(e) if e.code == ErrorCode::Timeout => (
            wallet::default_unified_address(home, config)?,
            AddressSource::WalletUnified,
        ),
        Err(e) => return Err(e),
    };
    let mut s = WalletState::load(home, config.network)?;
    s.miner_address = Some(a.clone());
    s.save(home, config.network)?;
    Ok((a, src))
}

/// Starts the node and wallet with `miner`, restarting a running node only if its generated
/// config (and so its mining setting) differs.
fn apply(home: &Home, config: &Config, miner: Option<&str>) -> Result<()> {
    let z = node::zebrad(home, config);
    let toml_path = home.node_dir(config.network).join("zebrad.toml");
    let running = z.running().is_some();
    let current = std::fs::read_to_string(&toml_path).unwrap_or_default();
    let wanted = node::zebrad_toml(home, config, miner);
    let restart = running && current != wanted;
    if restart {
        // Only zebrad restarts; a running wallet keeps running. It follows zebrad's state over
        // the indexer's gRPC stream, reconnects within seconds when zebrad is back, and stays
        // at its tip. A restarted wallet instead starts from zebrad's on-disk finalized tip, up
        // to 1,000 blocks below the chain's tip (zebrad keeps the newest blocks in memory), and
        // scans those blocks again: about four minutes on the Testnet (agent trial 2).
        node::stop_zebrad(home, config)?;
    }
    node::start_zebrad(home, config, miner)?;
    if wallet::exists(home, config.network) {
        wallet::start(home, config)?;
    }
    Ok(())
}

/// `mine start`: switches mining on and starts it (solo: the node's miner; pool: the pool
/// miner). Idempotent. Returns the report and warnings.
///
/// Solo mining first makes sure the node can mine on the network's chain ([`solo_ready`]: a
/// peer, then the node synced, then the wallet's address); `progress` hears what it waits for.
pub fn start(
    home: &Home,
    config: &mut Config,
    o: StartOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<(MiningReport, Vec<String>)> {
    let mut warnings = vec![];
    // Mining as it was, to restore if the pool miner fails to start.
    let before = config.clone();
    let pid_before = node_pid(home, config);
    if let Some(MineTo::Address(a)) = &o.to {
        config.network.classify_address(a)?;
    }
    if o.cpu == Some(0) {
        return Err(Error::new(ErrorCode::Usage, "--cpu must be at least 1"));
    }
    // The backend: `--pool` (re)specifies pool mining, `--solo` goes back; otherwise as configured.
    if let Some(url) = &o.pool {
        pool::parse_pool_url(url)?;
        config.mining.backend = MiningBackend::Pool;
        config.mining.pool_url = Some(url.clone());
        config.mining.gpu = o.gpu;
    } else if o.solo {
        config.mining.backend = MiningBackend::Solo;
        config.mining.gpu = false;
    } else if o.gpu {
        if config.mining.backend != MiningBackend::Pool {
            return Err(Error::new(
                ErrorCode::Usage,
                "GPU mining is pool mining: zebrad's own miner runs on the CPU only",
            )
            .hint(format!(
                "run: {}",
                crate::names::cmd("mine start --pool <URL> --gpu")
            )));
        }
        config.mining.gpu = true;
    }
    if let Some(w) = &o.worker {
        pool::check_worker(w)?;
        if config.mining.backend != MiningBackend::Pool {
            return Err(Error::new(
                ErrorCode::Usage,
                "--worker is for pool mining (--pool URL)",
            ));
        }
        config.mining.worker = Some(w.clone());
    }
    match config.mining.backend {
        MiningBackend::Solo => {
            if !node_has_internal_miner(home)? {
                return Err(Error::new(ErrorCode::Unsupported, "the installed zebrad was built without the internal miner")
                    .hint(format!(
                        "release builds include the miner; for local builds, {} builds zebrad with it: {}",
                        crate::install::BUILD_SCRIPT,
                        crate::install::install_hint()
                    )));
            }
        }
        MiningBackend::Pool => {
            // Fail before anything changes when the miner can't run here.
            let user = known_address(home, config)?
                .map(|(a, _)| a)
                .unwrap_or_else(|| "<ADDRESS>".into());
            check_pool_miner(
                home,
                config,
                &user,
                o.cpu.unwrap_or(config.mining.cpu_threads),
            )?;
        }
    }
    config.mining.enabled = true;
    if let Some(n) = o.cpu {
        config.mining.cpu_threads = n;
    }
    match o.to {
        Some(MineTo::Address(a)) => config.mining.address = Some(a),
        Some(MineTo::WalletIronwood) => {
            config.mining.address = None;
            config.mining.wallet_address = WalletReceiver::Ironwood;
        }
        Some(MineTo::WalletPq3) => {
            config.mining.address = None;
            config.mining.wallet_address = WalletReceiver::Pq3;
        }
        None => {}
    }
    config.validate()?;
    match config.mining.backend {
        MiningBackend::Solo if config.mining.cpu_threads > solo_threads(config) => {
            warnings.push(format!(
                "solo mining uses zebrad's internal miner, which runs {} thread; for more, mine at a pool: {}",
                solo_threads(config),
                crate::names::cmd("mine start --pool <URL> --cpu N")
            ));
        }
        MiningBackend::Pool if config.mining.gpu && o.cpu.is_some() => {
            warnings
                .push("--cpu is not used with --gpu: the GPU miner mines on the GPUs only".into());
        }
        MiningBackend::Solo | MiningBackend::Pool => {}
    }

    let sync_wait = o.sync_wait.unwrap_or(wallet::ACCOUNT_SYNC_WAIT);
    let (address, source) = match config.mining.backend {
        // Peers first, then the node's sync, then the address (CLI UX1-1): a new wallet's first
        // address waits for its scan, which can't finish without peers. Mining stays as it was
        // if any of them fails.
        MiningBackend::Solo => match solo_prepare(home, config, sync_wait, progress) {
            Ok(x) => x,
            Err(e) => {
                restore(home, &before);
                return Err(e);
            }
        },
        MiningBackend::Pool => match configured_address(home, config)? {
            Some(x) => x,
            None => {
                // The wallet must run to hand out its address: start the node without mining
                // first.
                apply(home, config, None)?;
                wallet_address(home, config, sync_wait, progress)?
            }
        },
    };
    let kind = config.network.classify_address(&address)?;
    if kind.is_transparent() {
        warnings.push("mining to a transparent address: amounts are public, and the coins must be shielded into Ironwood before any other use (PLAN P6)".into());
    }
    match config.mining.backend {
        MiningBackend::Solo => {
            // Saved only once there is an address: a failed start leaves mining as it was.
            config.save(home)?;
            stop_pool_miner(home, config)?;
            apply(home, config, Some(&address))?;
        }
        MiningBackend::Pool => {
            // The pool miner starts, and survives its startup check, before anything else
            // changes (CLI2-11): if it fails, config.toml and the node's own miner are as they
            // were, and a pool miner it replaced is started again.
            if let Err(e) = start_pool_miner(home, config, &address) {
                restore(home, &before);
                return Err(e);
            }
            config.save(home)?;
            if config.mining.gpu
                && let Ok(Some(n)) = crate::gpu::detect()
                && let Some(note) = n.unsupported_note()
            {
                warnings.push(format!("GPUs left unused: {note}"));
            }
            warnings.push(format!(
                "the pool, not this computer, finds the blocks and decides payouts: it credits your shares to {}; check the pool's payout rules",
                pool::stratum_user(&address, worker(config))
            ));
            // zebrad's own miner is off while mining at a pool.
            if node::zebrad(home, config).running().is_some() {
                apply(home, config, None)?;
            }
        }
    }
    let mut r = status(home, config)?;
    let why = match config.mining.backend {
        MiningBackend::Solo => "to switch its miner on with these settings",
        MiningBackend::Pool => "to switch its own miner off while mining at the pool",
    };
    report_node_change(&mut r, pid_before, why);
    r.address_source = Some(source);
    Ok((r, warnings))
}

/// How often solo `mine start` asks the node for its peers and its sync.
const PEER_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// How often `mine start` and `status --wait` tell a person what they wait for (stderr, never
/// in JSON; CLI UX1).
pub const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether something done at most once a `period` is due now: the first call is, then one per
/// `period` (progress lines while waiting).
#[derive(Debug)]
pub struct Every {
    period: std::time::Duration,
    last: Option<std::time::Instant>,
}

impl Every {
    /// Due at once, then once a `period`.
    pub fn new(period: std::time::Duration) -> Self {
        Every { period, last: None }
    }

    /// Whether it is due; if so, the next one is due a `period` from now.
    pub fn due(&mut self) -> bool {
        let now = std::time::Instant::now();
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < self.period)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// Solo `mine start`'s waits ([`solo_ready`]).
#[derive(Clone, Copy, Debug)]
struct SoloWaits {
    /// For the node's first peer ([`node::PEER_WAIT`]).
    peers: std::time::Duration,
    /// For the node's sync and then the wallet's first address, together.
    sync: std::time::Duration,
    /// How often to ask the node.
    every: std::time::Duration,
    /// How often to say what it waits for ([`PROGRESS_EVERY`]).
    report_every: std::time::Duration,
}

/// Solo mining's start before its miner is switched on: the node (without its miner) and the
/// wallet run, then [`solo_ready`]. On Regtest with a known address nothing is started here: it
/// has no peers and no network to sync with, and the node starts with its miner right after.
fn solo_prepare(
    home: &Home,
    config: &Config,
    sync_wait: std::time::Duration,
    progress: &mut dyn FnMut(&str),
) -> Result<(String, AddressSource)> {
    let known = configured_address(home, config)?.is_some();
    let start_now = match config.network {
        crate::Network::Regtest => !known,
        crate::Network::Testnet | crate::Network::Mainnet => true,
    };
    if start_now {
        if node::zebrad(home, config).running().is_none() {
            node::start_zebrad(home, config, None)?;
        }
        // The wallet scans while the node syncs, and `status --wait synced` (the timeout's hint)
        // needs it running.
        if wallet::exists(home, config.network) {
            wallet::start(home, config)?;
        }
    }
    let w = SoloWaits {
        peers: node::PEER_WAIT,
        sync: sync_wait,
        every: PEER_POLL,
        report_every: PROGRESS_EVERY,
    };
    solo_ready(
        config.network,
        &node::rpc(home, config),
        w,
        || crate::doctor::sync_now(home, config),
        progress,
        |left, progress| match configured_address(home, config)? {
            Some(x) => Ok(x),
            None => wallet_address(home, config, left, progress),
        },
    )
}

/// What solo mining needs before its miner is switched on, in this order (CLI UX1-1):
///
/// 1. **A peer** (PLAN P61 (2), audit T10): at most `w.peers`, else [`ErrorCode::NoPeers`] (exit
///    18). A node mining alone would mine a chain of its own; zebrad itself also waits for peers
///    before mining (CHANGES T10a), and this refusal says why instead of a miner that silently
///    finds nothing. First, because nothing after it can succeed without a peer: before UX1-1 a
///    new wallet's first address came first, and a peerless `mine start` failed after about
///    126 s with "the wallet is still syncing with the node" (exit 10) instead of `no_peers`.
/// 2. **The node synced** with the network ([`crate::doctor::node_synced`], read by `poll`; it
///    includes a peer), so the miner works on the network's tip. At most `w.sync`, else
///    [`ErrorCode::Timeout`] (exit 10, as every wait that runs out, [`sync_timeout_error`]).
/// 3. **The address**: `address` gets what is left of `w.sync` (a new wallet's first address
///    waits for its scan up to the node's tip).
///
/// Regtest skips 1 and 2: a local chain, no peers, nothing to sync with. `progress` hears what it
/// waits for, at most once a `w.report_every`.
fn solo_ready<T>(
    network: crate::Network,
    c: &crate::rpc::RpcClient,
    w: SoloWaits,
    mut poll: impl FnMut() -> (node::NodeStatus, crate::doctor::SyncState),
    progress: &mut dyn FnMut(&str),
    address: impl FnOnce(std::time::Duration, &mut dyn FnMut(&str)) -> Result<T>,
) -> Result<T> {
    let mut every = Every::new(w.report_every);
    solo_peers(network, c, w.peers, w.every, &mut |waited| {
        if every.due() {
            progress(&format!(
                "waiting for the node's first peer ({} s of at most {} s)",
                waited.as_secs(),
                w.peers.as_secs()
            ));
        }
    })?;
    let t0 = std::time::Instant::now();
    let deadline = t0 + w.sync;
    match network {
        crate::Network::Regtest => {}
        crate::Network::Testnet | crate::Network::Mainnet => {
            let mut every = Every::new(w.report_every);
            loop {
                let (ns, s) = poll();
                if s.node_synced {
                    break;
                }
                if !ns.process.running {
                    return Err(Error::new(
                        ErrorCode::NotRunning,
                        "the node stopped while it was syncing",
                    )
                    .hint(format!(
                        "see {}, then run: {}",
                        crate::names::cmd("node logs -n 50"),
                        crate::names::cmd("mine start")
                    )));
                }
                let line = crate::doctor::progress_line(network, &ns, &s);
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(sync_timeout_error(w.sync, &line));
                }
                if every.due() {
                    progress(&format!(
                        "waiting for the node to sync with the network before mining ({} s): {line}",
                        t0.elapsed().as_secs()
                    ));
                }
                std::thread::sleep(w.every.min(deadline - now));
            }
        }
    }
    address(
        deadline.saturating_duration_since(std::time::Instant::now()),
        progress,
    )
}

/// [`ErrorCode::Timeout`] (exit 10) for a solo `mine start` whose node didn't sync within
/// `waited`; `state` is where it got to ([`crate::doctor::progress_line`]).
pub fn sync_timeout_error(waited: std::time::Duration, state: &str) -> Error {
    Error::new(
        ErrorCode::Timeout,
        format!(
            "the node has not synced with the network within {} s ({state}): mining was left as it was, and the node keeps syncing",
            waited.as_secs()
        ),
    )
    .hint(format!(
        "if its height grows, wait for it, run: {} then: {}. If it doesn't, see {} (its peers and sync checks), check that outgoing port 18533 is allowed, and watch {}",
        crate::names::cmd("status --wait synced --timeout 1800"),
        crate::names::cmd("mine start"),
        crate::names::cmd("doctor"),
        crate::names::cmd("status")
    ))
}

/// Step 1 of [`solo_ready`] for a running node's RPC client `c`: waits for its first peer
/// (`waiting` hears the time waited after each answer of none).
fn solo_peers(
    network: crate::Network,
    c: &crate::rpc::RpcClient,
    timeout: std::time::Duration,
    every: std::time::Duration,
    waiting: &mut dyn FnMut(std::time::Duration),
) -> Result<()> {
    match network {
        // Regtest is a local chain: no peers, and its node mines alone by design.
        crate::Network::Regtest => Ok(()),
        crate::Network::Testnet | crate::Network::Mainnet => {
            match node::wait_for_peers(c, timeout, every, waiting)? {
                0 => Err(no_peers_error(timeout)),
                _ => Ok(()),
            }
        }
    }
}

/// [`ErrorCode::NoPeers`]: what `mine start` says when the node found no peer in `waited`.
pub fn no_peers_error(waited: std::time::Duration) -> Error {
    Error::new(
        ErrorCode::NoPeers,
        format!(
            "the node found no peers in {} s: mining alone would mine a chain of its own, with coins that don't exist on the network, so mining was left as it was",
            waited.as_secs()
        ),
    )
    .hint(format!(
        "check the internet connection and that outgoing port 18533 is allowed, see {}, then run: {}",
        crate::names::cmd("doctor"),
        crate::names::cmd("mine start")
    ))
}

/// After a failed pool miner start: mining as `before` describes it, as far as it can be
/// (best effort; the start's own error is what gets reported). The pool miner that failed has
/// exited; a pool miner it replaced is started again, and a running node that a wallet address
/// lookup restarted without its miner gets it back.
fn restore(home: &Home, before: &Config) {
    if !before.mining.enabled {
        return;
    }
    match before.mining.backend {
        MiningBackend::Pool => {
            let _ = resume(home, before);
        }
        MiningBackend::Solo => {
            if node::zebrad(home, before).running().is_some()
                && let Ok(Some((address, _))) = configured_address(home, before)
            {
                let _ = apply(home, before, Some(&address));
            }
        }
    }
}

fn worker(config: &Config) -> &str {
    config
        .mining
        .worker
        .as_deref()
        .unwrap_or(crate::names::DEFAULT_WORKER)
}

/// The pool, the miner and, for the GPU, its devices: or why pool mining can't run here.
fn check_pool_miner(
    home: &Home,
    config: &Config,
    address: &str,
    threads: u32,
) -> Result<(pool::PoolUrl, std::path::PathBuf, Option<Vec<u32>>)> {
    let url = pool::parse_pool_url(config.mining.pool_url.as_deref().unwrap_or_default())?;
    let user = pool::stratum_user(address, worker(config));
    let exe = pool::find_miner(
        home,
        config.mining.gpu,
        &pool::docker_alternative(&url, &user, threads),
    )?;
    let devices = if config.mining.gpu {
        Some(gpu_devices(&url, config.mining.cpu_threads, &exe)?)
    } else {
        None
    };
    Ok((url, exe, devices))
}

/// Whether the configured pool miner can run here (binary, and for the GPU its driver): `doctor`.
pub fn pool_miner_ready(home: &Home, config: &Config) -> Result<()> {
    let address = known_address(home, config)?
        .map(|(a, _)| a)
        .unwrap_or_else(|| "<ADDRESS>".into());
    check_pool_miner(home, config, &address, config.mining.cpu_threads).map(|_| ())
}

/// The NVIDIA GPUs to mine on: those the driver lists that the GPU miner supports
/// ([`crate::gpu::SUPPORTED_COMPUTE`]). Refused if the dynamic loader can't find the CUDA
/// runtime for the GPU miner `exe` (GPU1).
fn gpu_devices(url: &pool::PoolUrl, cpu_threads: u32, exe: &std::path::Path) -> Result<Vec<u32>> {
    let n = crate::gpu::detect()?.ok_or_else(|| {
        Error::new(
            ErrorCode::Unsupported,
            "no NVIDIA driver found (nvidia-smi is not on the PATH): GPU mining needs an NVIDIA GPU and its driver",
        )
        .hint(format!(
            "install the NVIDIA driver, then check with: {}",
            crate::names::cmd("doctor")
        ))
    })?;
    if n.gpus.is_empty() {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "the NVIDIA driver lists no GPU",
        ));
    }
    if !n.cuda_ok() {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "the NVIDIA driver supports CUDA {}, the GPU miner needs {}.{} or newer",
                n.cuda_version.as_deref().unwrap_or("?"),
                crate::gpu::MIN_CUDA.0,
                crate::gpu::MIN_CUDA.1
            ),
        )
        .hint("update the NVIDIA driver"));
    }
    let usable: Vec<u32> = n.usable().iter().map(|g| g.index).collect();
    if usable.is_empty() {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "no NVIDIA GPU here can be used: {}",
                n.unsupported_note().unwrap_or_default()
            ),
        )
        .hint(gpu_alternatives(url, cpu_threads)));
    }
    // Only when `ldd` says so: a runtime merely not found in the usual places may still load (the
    // miner's own startup check then tells).
    if crate::gpu::cudart(Some(exe)) == crate::gpu::Cudart::Missing {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "the GPU miner can't load the NVIDIA CUDA runtime ({}, CUDA {} or newer): it comes from your CUDA installation, not with the miner",
                crate::gpu::CUDART,
                crate::gpu::BUILD_CUDA
            ),
        )
        .hint(crate::gpu::CUDART_HINT));
    }
    Ok(usable)
}

/// What to do instead when the GPU miner can't use this computer's GPUs.
pub fn gpu_alternatives(url: &pool::PoolUrl, cpu_threads: u32) -> String {
    format!(
        "mine on the CPU at the same pool: run: {}; or solo: run: {}",
        crate::names::cmd(&format!(
            "mine start --pool stratum+tcp://{} --cpu {}",
            url.location(),
            cpu_threads.max(1)
        )),
        crate::names::cmd("mine start --solo")
    )
}

/// Starts (or keeps) the pool miner for `address`; restarts it if its settings changed.
fn start_pool_miner(home: &Home, config: &Config, address: &str) -> Result<()> {
    let threads = if config.mining.gpu {
        0
    } else {
        config.mining.cpu_threads
    };
    let (url, exe, devices) = check_pool_miner(home, config, address, threads)?;
    let args = pool::miner_args(
        &url,
        &pool::stratum_user(address, worker(config)),
        threads,
        devices.as_deref(),
    );
    let run = MinerRun { exe, args };
    let m = pool::process(home, config.network);
    if m.running().is_some() {
        if MinerRun::load(home, config.network).as_ref() == Some(&run) {
            return Ok(());
        }
        m.stop(POOL_MINER_STOP_GRACE)?;
    }
    let dir = pool::miner_dir(home, config.network);
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
    let (rec, _) = m.start(&run.exe, &run.args, &dir)?;
    run.save(home, config.network)?;
    // A miner that can't parse its arguments or reach the pool exits at once: report it.
    match crate::process::wait_ready(&m, &rec, pool::STARTUP_CHECK, || false) {
        Err(e) if e.code == ErrorCode::Timeout => Ok(()),
        Err(e) => Err(e),
        Ok(()) => Ok(()),
    }
}

/// How long the pool miner gets to exit before it is killed.
const POOL_MINER_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

fn stop_pool_miner(home: &Home, config: &Config) -> Result<crate::process::StopOutcome> {
    pool::process(home, config.network).stop(POOL_MINER_STOP_GRACE)
}

/// After `node start`: starts the pool miner again if pool mining is on (it was stopped, or the
/// computer restarted). Returns its state, or `None` when pool mining is off or has no address.
pub fn resume(home: &Home, config: &Config) -> Result<Option<ProcessState>> {
    if !config.mining.enabled || config.mining.backend != MiningBackend::Pool {
        return Ok(None);
    }
    let Some((address, _)) = configured_address(home, config)? else {
        return Ok(None);
    };
    start_pool_miner(home, config, &address)?;
    Ok(Some(ProcessState::of(
        &pool::process(home, config.network),
        false,
    )))
}

/// Whether the pool miner runs (for `node stop`'s note).
pub fn pool_miner_running(home: &Home, config: &Config) -> bool {
    pool::process(home, config.network).running().is_some()
}

/// `mine stop`: switches mining off, stops the pool miner and restarts a running node without
/// its miner. Idempotent.
pub fn stop(home: &Home, config: &mut Config) -> Result<MiningReport> {
    if config.mining.enabled {
        config.mining.enabled = false;
        config.save(home)?;
    }
    // Both, whatever the backend: a switch between them may have been interrupted.
    stop_pool_miner(home, config)?;
    let pid_before = node_pid(home, config);
    if pid_before.is_some() {
        apply(home, config, None)?;
    }
    let mut r = status(home, config)?;
    report_node_change(&mut r, pid_before, "to switch its miner off");
    Ok(r)
}

fn node_pid(home: &Home, config: &Config) -> Option<u32> {
    node::zebrad(home, config).running().map(|r| r.pid)
}

/// Fills in whether the command started or restarted the node (its pid changed since
/// `pid_before`), and why. zebrad reads its miner settings only when it starts, so switching its
/// miner on, off or to other settings restarts a running node (the wallet keeps running).
fn report_node_change(r: &mut MiningReport, pid_before: Option<u32>, why: &str) {
    let changed = r.node.pid != pid_before && r.node.running;
    r.node.changed = changed;
    r.node_restarted = changed && pid_before.is_some();
    r.node_restart_reason = match (changed, pid_before) {
        (false, _) => None,
        (true, Some(_)) => Some(format!(
            "zebrad reads its miner settings only when it starts: the node was restarted {why} (the wallet kept running)"
        )),
        (true, None) => Some("the node was not running: started".into()),
    };
}

/// Whether solo mining has found a block since `before` (a report taken when the wait
/// began): `blocks_mined_since_start` grew, or the miner was restarted since (`mining_since`
/// changed) and has found one.
pub fn found_block_since(before: &MiningReport, now: &MiningReport) -> bool {
    if now.mining_since != before.mining_since {
        now.blocks_mined_since_start > 0
    } else {
        now.blocks_mined_since_start > before.blocks_mined_since_start
    }
}

/// `mine status --wait block`: waits, polling every `every` for at most `timeout`, until
/// this node's miner finds a new block (the first one, or one more). Returns the report when
/// the wait began and the last one, and whether a block was found. Fails at once with
/// [`ErrorCode::NotRunning`] when solo mining is off or its node is stopped (no block would
/// come), and with [`ErrorCode::Unsupported`] for pool mining (the pool finds the blocks).
pub fn wait_block(
    home: &Home,
    config: &Config,
    timeout: std::time::Duration,
    every: std::time::Duration,
    mut progress: impl FnMut(&MiningReport),
) -> Result<(MiningReport, MiningReport, bool)> {
    let deadline = std::time::Instant::now() + timeout;
    let before = status(home, config)?;
    loop {
        let now = status(home, config)?;
        if now.backend == MiningBackend::Pool {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "with pool mining the pool finds the blocks: there is no block of this node's to wait for",
            )
            .hint(format!(
                "the pool's shares show progress: run: {}",
                crate::names::cmd("mine status")
            )));
        }
        if !now.enabled {
            return Err(
                Error::new(ErrorCode::NotRunning, "mining is off: no block will come")
                    .hint(format!("run: {}", crate::names::cmd("mine start"))),
            );
        }
        if !now.active {
            return Err(Error::new(
                ErrorCode::NotRunning,
                "the node is not running: its miner can't find a block",
            )
            .hint(format!("run: {}", crate::names::cmd("node start"))));
        }
        if found_block_since(&before, &now) {
            return Ok((before, now, true));
        }
        if std::time::Instant::now() >= deadline {
            return Ok((before, now, false));
        }
        progress(&now);
        std::thread::sleep(
            every.min(deadline.saturating_duration_since(std::time::Instant::now())),
        );
    }
}

/// `mine status`.
pub fn status(home: &Home, config: &Config) -> Result<MiningReport> {
    let z = node::zebrad(home, config);
    let node = ProcessState::of(&z, false);
    let toml = std::fs::read_to_string(home.node_dir(config.network).join("zebrad.toml"))
        .unwrap_or_default();
    let solo_active = node.running && toml.contains("internal_miner = true");
    let configured = configured_address(home, config)?;
    let address = configured.as_ref().map(|(a, _)| a.clone());
    let pool = match config.mining.backend {
        MiningBackend::Solo => None,
        MiningBackend::Pool => {
            let m = pool::process(home, config.network);
            let miner = ProcessState::of(&m, false);
            let run = MinerRun::load(home, config.network).unwrap_or_default();
            let gpu_devices = run
                .args
                .iter()
                .skip_while(|a| *a != "-cd")
                .skip(1)
                .filter_map(|a| a.parse().ok())
                .collect();
            Some(PoolReport {
                url: config.mining.pool_url.clone().unwrap_or_default(),
                worker: worker(config).to_string(),
                user: address
                    .as_deref()
                    .map(|a| pool::stratum_user(a, worker(config))),
                solver: if config.mining.gpu { "gpu" } else { "cpu" },
                gpu_devices,
                stats: if miner.running {
                    pool::stats(&m.log_file)
                } else {
                    MinerStats::default()
                },
                miner,
            })
        }
    };
    let active = match &pool {
        None => solo_active,
        Some(p) => p.miner.running,
    };
    // Read only while solo mining (the node's log tells nothing about pool mining).
    let log = if solo_active {
        miner_log(&z.log_file)
    } else {
        MinerLog::default()
    };
    let cpu_threads = match (&pool, active) {
        (_, false) => 0,
        // What zebrad runs (it caps the setting at the machine's cores), once it has said so.
        (None, true) => log.solver_count.unwrap_or_else(|| solo_threads(config)),
        (Some(p), true) if p.solver == "gpu" => 0,
        (Some(_), true) => config.mining.cpu_threads,
    };
    let mut r = MiningReport {
        enabled: config.mining.enabled,
        backend: config.mining.backend,
        active,
        address_type: address
            .as_deref()
            .and_then(|a| config.network.classify_address(a).ok())
            .map(AddressType::from),
        address_kind: address
            .as_deref()
            .and_then(|a| config.network.classify_address(a).ok()),
        address,
        address_source: configured.map(|(_, s)| s),
        cpu_threads_requested: config.mining.cpu_threads,
        cpu_threads,
        node_restarted: false,
        node_restart_reason: None,
        blocks: None,
        blocks_mined_since_start: log.mined,
        mining_since: log.since,
        last_block_mined_at: log.last_at,
        last_block_mined_height: log.last_height,
        network_solps: None,
        peers: None,
        template_height: log.template_height,
        template_since: log.template_at,
        templates_since_start: log.templates,
        waiting_for_template: solo_active.then_some(log.waiting),
        node,
        pool,
    };
    if r.node.running {
        let c = node::rpc(home, config);
        if let Ok(info) = c.call("getmininginfo", json!([])) {
            r.blocks = info["blocks"].as_u64();
            r.network_solps = info["networksolps"].as_f64();
        }
        r.peers = node::peer_count(&c).ok();
    }
    Ok(r)
}

/// What `mine status` reads from zebrad's log, about the node's current run (since tcash's last
/// [`crate::process::START_BANNER`]) and its internal miner's last start. zebrad starts each line
/// with an RFC 3339 UTC time; its miner's start line has `solver_count=N`, and its mined-block
/// line `height=Some(Height(N))`.
///
/// Kept up to date incrementally in `<log>.scan` ([`crate::logscan`], audit S17): each `mine
/// status` reads only the lines the log gained, and the counts survive the log's rotation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct MinerLog {
    /// Whether the miner has started in this run.
    started: bool,
    /// When it started.
    since: Option<u64>,
    /// The solver threads it launched (zebrad caps the setting at the machine's cores).
    solver_count: Option<u32>,
    /// Blocks mined since the miner (or, if its start isn't in the log, the node) started.
    mined: u64,
    /// When the miner last mined a block, and its height (only after its start).
    last_at: Option<u64>,
    last_height: Option<u64>,
    /// Block templates since the miner started ([`TEMPLATE_LOG`]; CLI UX1-2).
    templates: u64,
    /// When the current template came, and its height.
    template_at: Option<u64>,
    template_height: Option<u64>,
    /// Whether zebrad said it waits for a valid template ([`TEMPLATE_WAIT_LOG`]) after the last
    /// template it got.
    waiting: bool,
}

/// The height in a zebrad log field `height=N`, `height=Height(N)` or `height=Some(Height(N))`.
fn log_height(line: &str) -> Option<u64> {
    let v = line.split("height=").nth(1)?;
    let v = v.strip_prefix("Some(").unwrap_or(v);
    let v = v.strip_prefix("Height(").unwrap_or(v);
    v.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

impl crate::logscan::LogState for MinerLog {
    fn line(&mut self, line: &str) {
        if line.contains(crate::process::START_BANNER) {
            *self = MinerLog::default();
        } else if line.contains(MINER_STARTED_LOG) {
            let solver_count = line
                .split("solver_count=")
                .nth(1)
                .and_then(|n| n.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|n| n.parse().ok());
            *self = MinerLog {
                started: true,
                since: parse_log_time(line),
                solver_count,
                ..Default::default()
            };
        } else if line.contains(BLOCK_MINED_LOG) {
            self.mined += 1;
            if self.started {
                self.last_at = parse_log_time(line);
                self.last_height = line
                    .split("height=Some(Height(")
                    .nth(1)
                    .and_then(|h| h.split(')').next())
                    .and_then(|h| h.parse().ok());
            }
        } else if self.started && line.contains(TEMPLATE_LOG) {
            self.templates += 1;
            self.template_at = parse_log_time(line);
            self.template_height = log_height(line);
            self.waiting = false;
        } else if self.started && line.contains(TEMPLATE_WAIT_LOG) {
            self.waiting = true;
        }
    }
}

/// [`MinerLog`] of the node's log now.
fn miner_log(log: &Path) -> MinerLog {
    crate::logscan::scan(log)
}

/// The Unix time of a log line that starts with `YYYY-MM-DDTHH:MM:SS[.fraction]Z`.
fn parse_log_time(line: &str) -> Option<u64> {
    let b = line.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| line.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let rest = &line[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if !rest.starts_with('Z') || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from 1970-01-01 to y-m-d (proleptic Gregorian; H. Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

/// Whether the installed zebrad has the internal miner: its `--help` for `start` doesn't say, so
/// this looks for the miner's code in the binary (a release build always has it, P32).
pub fn node_has_internal_miner(home: &Home) -> Result<bool> {
    let exe = crate::install::require_binary(home, crate::names::NODE_BIN)?;
    let bytes = std::fs::read(&exe).map_err(|e| Error::io(exe.display(), e))?;
    let needle = MINER_STARTED_LOG.as_bytes();
    Ok(bytes.windows(needle.len()).any(|w| w == needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Network;

    /// PLAN P61 (2): solo mining on the Testnet (and Mainnet) waits for the node's first peer and
    /// refuses with `no_peers` (exit 18) without one; Regtest never asks.
    #[test]
    fn solo_mining_needs_a_peer_but_on_regtest() {
        use std::time::Duration;
        let d = tempfile::tempdir().unwrap();
        let peers = |k: u64| json!({"result": {"connections": k}, "error": null, "id": 1});
        let (none, asked) = crate::rpc::mock_endpoint(d.path(), vec![peers(0)]);
        for n in [Network::Testnet, Network::Mainnet] {
            let e = solo_peers(
                n,
                &none,
                Duration::from_millis(300),
                Duration::from_millis(50),
                &mut |_| {},
            )
            .unwrap_err();
            assert_eq!((e.code, e.code.exit_code()), (ErrorCode::NoPeers, 18));
            assert!(
                e.message.contains("mining was left as it was"),
                "{}",
                e.message
            );
            assert!(e.hint.unwrap().contains("18533"));
        }
        assert!(asked.lock().unwrap().iter().all(|m| m == "getnetworkinfo"));
        assert!(
            asked.lock().unwrap().len() >= 4,
            "it asks again until the deadline"
        );

        // A peer that arrives while it waits.
        let d2 = tempfile::tempdir().unwrap();
        let (later, asked) =
            crate::rpc::mock_endpoint(d2.path(), vec![peers(0), peers(0), peers(2)]);
        solo_peers(
            Network::Testnet,
            &later,
            Duration::from_secs(30),
            Duration::from_millis(10),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(asked.lock().unwrap().len(), 3);

        // Regtest: no question asked.
        let d3 = tempfile::tempdir().unwrap();
        let (regtest, asked) = crate::rpc::mock_endpoint(d3.path(), vec![peers(0)]);
        solo_peers(
            Network::Regtest,
            &regtest,
            Duration::from_secs(1),
            Duration::from_millis(10),
            &mut |_| {},
        )
        .unwrap();
        assert!(asked.lock().unwrap().is_empty());

        // A node that doesn't answer is not running, not "no peers".
        let d4 = tempfile::tempdir().unwrap();
        let down = crate::rpc::RpcClient::new("zebrad", 1, d4.path().join(".cookie"));
        let e = solo_peers(
            Network::Testnet,
            &down,
            Duration::from_secs(1),
            Duration::from_millis(10),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::NotRunning);
    }

    /// CLI UX1-1: solo `mine start` checks for a peer first (exit 18, before any wallet call),
    /// then waits for the node to sync (exit 10 with how to diagnose, saying what it waits for),
    /// and only then asks for the address, with the time left.
    #[test]
    fn ux1_solo_start_needs_peers_then_sync_then_the_address() {
        use crate::doctor::{SyncState, sync_state};
        use std::time::Duration;
        let peers = |k: u64| json!({"result": {"connections": k}, "error": null, "id": 1});
        // A Testnet node at 100 whose estimate is `est`, with 3 peers and its mempool as given.
        let at = |running: bool, est: u64, mempool: Option<bool>| {
            let ns = node::NodeStatus {
                network: Network::Testnet,
                process: ProcessState {
                    running,
                    pid: None,
                    changed: false,
                    log_file: String::new(),
                },
                rpc_ok: running,
                chain: None,
                blocks: Some(100),
                estimated_height: Some(est),
                sync_progress: None,
                peers: Some(3),
                tip_time: None,
                tip_hash: None,
                mempool_active: mempool,
            };
            let s: SyncState = sync_state(
                Network::Testnet,
                &ns,
                Some(Some((Some(90), Some(100)))),
                None,
            );
            (ns, s)
        };
        let w = SoloWaits {
            peers: Duration::from_millis(200),
            sync: Duration::from_millis(400),
            every: Duration::from_millis(20),
            report_every: Duration::from_secs(3600),
        };
        let no_address = |_: Duration, _: &mut dyn FnMut(&str)| -> Result<()> {
            panic!("no address before the checks pass")
        };

        // No peers: exit 18, without asking the node's sync or the wallet (the bug: the wallet's
        // first address came first and failed with exit 10 after 126 s).
        let d = tempfile::tempdir().unwrap();
        let (none, _) = crate::rpc::mock_endpoint(d.path(), vec![peers(0)]);
        let mut said = vec![];
        let e = solo_ready(
            Network::Testnet,
            &none,
            w,
            || panic!("no sync check without a peer"),
            &mut |m: &str| said.push(m.to_string()),
            no_address,
        )
        .unwrap_err();
        assert_eq!((e.code, e.code.exit_code()), (ErrorCode::NoPeers, 18));
        assert_eq!(said.len(), 1, "one progress line per period: {said:?}");
        assert!(
            said[0].starts_with("waiting for the node's first peer ("),
            "{said:?}"
        );

        // Peers, but the node stays 3,400 blocks behind: exit 10 with the diagnosis.
        let d = tempfile::tempdir().unwrap();
        let (some, _) = crate::rpc::mock_endpoint(d.path(), vec![peers(3)]);
        let mut said = vec![];
        let mut polls = 0;
        let e = solo_ready(
            Network::Testnet,
            &some,
            w,
            || {
                polls += 1;
                at(true, 3500, Some(false))
            },
            &mut |m: &str| said.push(m.to_string()),
            no_address,
        )
        .unwrap_err();
        assert_eq!((e.code, e.code.exit_code()), (ErrorCode::Timeout, 10));
        assert!(polls >= 3, "it polls until the deadline: {polls}");
        assert!(
            e.message
                .contains("has not synced with the network within 0 s")
                && e.message.contains("node syncing: 100 of about 3500")
                && e.message.contains("3 peers")
                && e.message.contains("mining was left as it was"),
            "{}",
            e.message
        );
        let hint = e.hint.unwrap();
        for part in [
            "run: tcash status --wait synced --timeout 1800",
            "tcash mine start",
            "tcash doctor",
            "18533",
            "watch tcash status",
        ] {
            assert!(hint.contains(part), "{part}: {hint}");
        }
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].starts_with("waiting for the node to sync with the network before mining (0 s): node syncing: 100 of about 3500; wallet syncing: 90 of 100; 3 peers"),
            "{said:?}"
        );

        // A node that syncs while it waits: then the address, with the time left.
        let mut states = vec![at(true, 100, Some(true)), at(true, 3500, Some(false))];
        let got = solo_ready(
            Network::Testnet,
            &some,
            SoloWaits {
                sync: Duration::from_secs(30),
                ..w
            },
            || states.pop().unwrap(),
            &mut |_| {},
            |left, _| {
                assert!(left > Duration::from_secs(25) && left <= Duration::from_secs(30));
                Ok("address")
            },
        )
        .unwrap();
        assert_eq!(got, "address");
        assert!(states.is_empty(), "polled until synced");

        // A node that stopped: not running, at once.
        let e = solo_ready(
            Network::Testnet,
            &some,
            w,
            || at(false, 3500, None),
            &mut |_| {},
            no_address,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::NotRunning);

        // Regtest: neither peers nor sync; straight to the address.
        let d = tempfile::tempdir().unwrap();
        let (regtest, asked) = crate::rpc::mock_endpoint(d.path(), vec![peers(0)]);
        let got = solo_ready(
            Network::Regtest,
            &regtest,
            w,
            || panic!("Regtest has nothing to sync with"),
            &mut |_| panic!("no wait on Regtest"),
            |_, _| Ok(7),
        )
        .unwrap();
        assert_eq!(got, 7);
        assert!(asked.lock().unwrap().is_empty());
    }

    /// CLI UX1-2: the current block template, and whether zebrad waits for one, come from its log
    /// (zebrad reports no local solution rate); `mine status` leads with a summary line.
    #[test]
    fn ux1_status_shows_the_template_hashed_on_and_a_summary() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("z.log");
        let read = |text: &str| {
            std::fs::write(&log, text).unwrap();
            let _ = std::fs::remove_file(crate::logscan::state_file(&log));
            miner_log(&log)
        };
        // zebrad's lines: a template before the miner's start doesn't count.
        let start = "2026-12-04T10:44:46.058988Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=4\n";
        let wait = "2026-12-04T10:44:47.000000Z  WARN zebrad::components::miner: waiting for a valid block template BLOCK_TEMPLATE_WAIT_TIME=20s template=Err(ErrorObject { code: ServerError(-10), message: \"Zebra has not synced to the chain tip\" })\n";
        let t1 = "2026-12-04T10:45:00.000000Z  INFO zebrad::components::miner: mining with an updated block template height=1234 transactions=0\n";
        let t2 = "2026-12-04T10:45:30.000000Z  INFO zebrad::components::miner: mining with an updated block template height=Height(1235) transactions=2\n";
        let l = read(&format!("{t1}{start}"));
        assert_eq!((l.templates, l.template_at, l.waiting), (0, None, false));
        let l = read(&format!("{start}{wait}"));
        assert_eq!((l.templates, l.template_height, l.waiting), (0, None, true));
        let l = read(&format!("{start}{wait}{t1}{t2}"));
        assert_eq!(
            (l.templates, l.template_at, l.template_height, l.waiting),
            (2, Some(1_796_381_130), Some(1235), false)
        );
        let l = read(&format!("{start}{t1}{wait}"));
        assert_eq!(
            (l.templates, l.template_height, l.waiting),
            (1, Some(1234), true)
        );
        // A state saved before UX1-2 (without the new fields) still reads.
        let old: MinerLog = serde_json::from_value(json!({"started": true, "since": 1,
            "solver_count": 2, "mined": 3, "last_at": null, "last_height": null}))
        .unwrap();
        assert_eq!((old.mined, old.templates), (3, 0));

        // The summary and hashing lines.
        let mut r = MiningReport {
            enabled: true,
            backend: MiningBackend::Solo,
            active: true,
            address: None,
            address_type: None,
            address_kind: None,
            address_source: None,
            cpu_threads_requested: 4,
            cpu_threads: 4,
            node_restarted: false,
            node_restart_reason: None,
            blocks: Some(1234),
            blocks_mined_since_start: 0,
            mining_since: Some(1_796_381_086),
            last_block_mined_at: None,
            last_block_mined_height: None,
            network_solps: None,
            peers: Some(3),
            template_height: Some(1235),
            template_since: Some(1_796_381_130),
            templates_since_start: 2,
            waiting_for_template: Some(false),
            node: ProcessState {
                running: true,
                pid: None,
                changed: false,
                log_file: String::new(),
            },
            pool: None,
        };
        assert_eq!(
            r.summary(Network::Testnet),
            "Solo CPU · 4 threads · 3 peers · mining"
        );
        assert_eq!(
            r.hashing(1_796_381_130 + 45).unwrap(),
            "Hashing: 4 solver threads on the block template for height 1235, since 45 s ago (2 templates since the miner started; zebrad reports no local solution rate)"
        );
        assert_eq!(r.summary(Network::Regtest), "Solo CPU · 4 threads · mining");
        // UX1-3: `mine status --wait block`'s progress line.
        assert_eq!(
            r.wait_line(40, Network::Testnet),
            "waiting for a block (40 s): height 1234, 0 mined since the miner started; Solo CPU · 4 threads · 3 peers · mining"
        );
        r.waiting_for_template = Some(true);
        assert!(
            r.summary(Network::Testnet)
                .ends_with("· waiting for a block template")
        );
        assert!(r.hashing(0).unwrap().starts_with("Hashing: no, "));
        r.peers = Some(0);
        assert_eq!(
            r.summary(Network::Testnet),
            "Solo CPU · 4 threads · 0 peers · waiting for peers"
        );
        r.peers = Some(1);
        r.waiting_for_template = Some(false);
        r.template_since = None;
        assert_eq!(
            r.summary(Network::Testnet),
            "Solo CPU · 4 threads · 1 peer · starting"
        );
        r.active = false;
        r.cpu_threads = 0;
        assert_eq!(
            r.summary(Network::Testnet),
            "Solo CPU · 4 threads · 1 peer · node stopped"
        );
        assert_eq!(r.hashing(0), None);
        r.pool = Some(PoolReport {
            url: "stratum+tcp://pool.example:3333".into(),
            worker: "tcash".into(),
            user: None,
            solver: "gpu",
            gpu_devices: vec![0, 1],
            miner: ProcessState {
                running: true,
                pid: None,
                changed: false,
                log_file: String::new(),
            },
            stats: MinerStats::default(),
        });
        r.active = true;
        assert_eq!(
            r.summary(Network::Testnet),
            "Pool GPU · 2 GPUs · stratum+tcp://pool.example:3333 · mining"
        );
        assert_eq!(r.hashing(0), None, "the pool miner reports its own rate");
        r.enabled = false;
        assert_eq!(r.summary(Network::Testnet), "Mining off");
    }

    #[test]
    fn every_is_due_at_once_then_once_a_period() {
        let mut e = Every::new(std::time::Duration::from_secs(3600));
        assert!(e.due());
        assert!(!e.due());
        let mut e = Every::new(std::time::Duration::ZERO);
        assert!(e.due() && e.due());
    }

    #[test]
    fn mined_blocks_are_counted_since_the_last_start() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("z.log");
        std::fs::write(
            &log,
            format!("{MINER_STARTED_LOG}\n{BLOCK_MINED_LOG}\n{MINER_STARTED_LOG}\n{BLOCK_MINED_LOG}\nx\n{BLOCK_MINED_LOG}\n"),
        )
        .unwrap();
        assert_eq!(miner_log(&log).mined, 2);
        assert_eq!(miner_log(&d.path().join("none")).mined, 0);
        // Only since the node last started.
        let mut text = std::fs::read_to_string(&log).unwrap();
        text.push_str(&format!("{} zebrad at 1\n", crate::process::START_BANNER));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(miner_log(&log).mined, 0);
        text.push_str(&format!("{MINER_STARTED_LOG}\n{BLOCK_MINED_LOG}\n"));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(miner_log(&log).mined, 1);
    }

    /// Audit S17: `mine status` reads only what the node's log gained since its last reading,
    /// and its counts don't go back when the log rotates under a running node.
    #[cfg(unix)]
    #[test]
    fn audit_s17_a_large_log_is_read_once_and_counts_survive_rotation() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("zebrad-testnet.log");
        let mined = |h: u64| {
            format!(
                "2026-12-04T10:45:23.578145Z  INFO run_mining_solver{{solver_id=1}}: zebrad::components::miner: successfully mined a new block height=Some(Height({h})) hash=block::Hash(\"00a6\") solver_id=1 success=Accepted\n"
            )
        };
        let filler = "2026-12-04T10:45:24.000000Z  INFO zebrad::components::sync::progress: estimated progress to chain tip sync_percent=100.000% current_height=Height(1170) network_upgrade=Nu6 remaining_sync_blocks=0 time_since_last_state_block=10s\n";
        // About 70 MiB: a node that ran for a long time, 1000 blocks mined among the noise.
        {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&log).unwrap());
            writeln!(f, "{} zebrad at 1", crate::process::START_BANNER).unwrap();
            writeln!(f, "2026-12-04T10:44:46.058988Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=4").unwrap();
            for h in 1..=1000u64 {
                for _ in 0..300 {
                    f.write_all(filler.as_bytes()).unwrap();
                }
                f.write_all(mined(h).as_bytes()).unwrap();
            }
        }
        let size = std::fs::metadata(&log).unwrap().len();
        assert!(size > 64 << 20, "{size}");
        let first = miner_log(&log);
        assert_eq!(
            (first.mined, first.solver_count, first.last_height),
            (1000, Some(4), Some(1000))
        );
        // The next reading reads only the new lines: a log whose old part became unreadable
        // (here: overwritten with zeros, same length and head) still counts right.
        let append = |s: &str| {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&log)
                .unwrap()
                .write_all(s.as_bytes())
                .unwrap()
        };
        {
            let f = std::fs::OpenOptions::new().write(true).open(&log).unwrap();
            use std::os::unix::fs::FileExt;
            f.write_all_at(&vec![0u8; 1 << 20], 4096).unwrap();
        }
        append(&mined(1001));
        let t = std::time::Instant::now();
        assert_eq!(miner_log(&log).mined, 1001);
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
        // The log rotates under the running node (copy, then truncate): nothing goes back.
        append(&mined(1002));
        crate::process::rotate_logs_over(d.path(), 64 << 20);
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 0);
        append(&mined(1003));
        let after = miner_log(&log);
        assert_eq!(
            (after.mined, after.last_height, after.since),
            (1003, Some(1003), first.since)
        );
        // The node restarts: a new run.
        append(&format!("{} zebrad at 2\n", crate::process::START_BANNER));
        assert_eq!(miner_log(&log), MinerLog::default());
    }

    #[test]
    fn a_new_node_pid_is_reported_as_a_change_with_its_reason() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let c = Config::new(Network::Regtest);
        let mut r = status(&home, &c).unwrap();
        let with_pid = |r: &mut MiningReport, pid: Option<u32>| {
            r.node.running = pid.is_some();
            r.node.pid = pid;
        };
        // Restarted (the trial's `mine start`: pid 11814 -> 12529).
        with_pid(&mut r, Some(12529));
        report_node_change(&mut r, Some(11814), "to switch its miner off");
        assert!(r.node.changed && r.node_restarted);
        assert_eq!(
            r.node_restart_reason.as_deref(),
            Some(
                "zebrad reads its miner settings only when it starts: the node was restarted to switch its miner off (the wallet kept running)"
            )
        );
        // Started from stopped.
        report_node_change(&mut r, None, "x");
        assert!(r.node.changed && !r.node_restarted);
        assert_eq!(
            r.node_restart_reason.as_deref(),
            Some("the node was not running: started")
        );
        // Kept.
        report_node_change(&mut r, Some(12529), "x");
        assert!(!r.node.changed && !r.node_restarted && r.node_restart_reason.is_none());
        // Not running, before or after.
        with_pid(&mut r, None);
        report_node_change(&mut r, None, "x");
        assert!(!r.node.changed && !r.node_restarted && r.node_restart_reason.is_none());
    }

    #[test]
    fn a_new_block_is_one_more_since_the_wait_began() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let c = Config::new(Network::Regtest);
        let at = |since: Option<u64>, mined: u64| {
            let mut r = status(&home, &c).unwrap();
            r.mining_since = since;
            r.blocks_mined_since_start = mined;
            r
        };
        // The trial: 35 s after `mine start`, the first block.
        assert!(found_block_since(&at(Some(100), 0), &at(Some(100), 1)));
        assert!(!found_block_since(&at(Some(100), 0), &at(Some(100), 0)));
        // One more.
        assert!(found_block_since(&at(Some(100), 4), &at(Some(100), 5)));
        assert!(!found_block_since(&at(Some(100), 4), &at(Some(100), 4)));
        // The miner restarted meanwhile (its count starts again): any block since.
        assert!(!found_block_since(&at(Some(100), 4), &at(Some(200), 0)));
        assert!(found_block_since(&at(Some(100), 4), &at(Some(200), 1)));
    }

    #[test]
    fn waiting_for_a_block_without_mining_fails_at_once() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let mut c = Config::new(Network::Regtest);
        let t0 = std::time::Instant::now();
        let wait = |c: &Config| {
            wait_block(
                &home,
                c,
                std::time::Duration::from_secs(60),
                std::time::Duration::from_secs(1),
                |_| panic!("no progress without mining"),
            )
            .unwrap_err()
        };
        let e = wait(&c);
        assert_eq!(e.code, ErrorCode::NotRunning);
        assert_eq!(e.hint.as_deref(), Some("run: tcash mine start"));
        // On, but the node is stopped.
        c.mining.enabled = true;
        let e = wait(&c);
        assert_eq!(e.code, ErrorCode::NotRunning);
        assert_eq!(e.hint.as_deref(), Some("run: tcash node start"));
        // Pool mining: the pool finds the blocks.
        c.mining.backend = MiningBackend::Pool;
        assert_eq!(wait(&c).code, ErrorCode::Unsupported);
        assert!(t0.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn mining_times_are_read_from_the_log() {
        assert_eq!(parse_log_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_log_time("2026-12-04T10:44:46.058988Z  INFO x"),
            Some(1_796_381_086)
        );
        assert_eq!(parse_log_time("2000-02-29T23:59:59Z"), Some(951_868_799));
        assert_eq!(parse_log_time("Thank you for running"), None);
        assert_eq!(parse_log_time("2026-13-04T10:44:46Z"), None);
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("z.log");
        let times = |log: &Path| {
            // A log rewritten from scratch: read it whole.
            let _ = std::fs::remove_file(crate::logscan::state_file(log));
            let l = miner_log(log);
            (l.since, l.last_at, l.last_height)
        };
        assert_eq!(times(&log), (None, None, None));
        // The trial's lines.
        let lines = "2026-12-04T10:44:46.058988Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=2\n\
            2026-12-04T10:45:23.578145Z  INFO run_mining_solver{solver_id=1}: zebrad::components::miner: successfully mined a new block height=Some(Height(1170)) hash=block::Hash(\"00a6\") solver_id=1 success=Accepted\n\
            2026-12-04T10:45:33.822849Z  INFO run_mining_solver{solver_id=1}: zebrad::components::miner: successfully mined a new block height=Some(Height(1171)) hash=block::Hash(\"008e\") solver_id=1 success=Accepted\n\
            2026-12-04T10:45:40.000000Z  INFO zebrad: other\n";
        std::fs::write(
            &log,
            format!(
                "{} zebrad at 1\nThank you\n{lines}",
                crate::process::START_BANNER
            ),
        )
        .unwrap();
        assert_eq!(
            times(&log),
            (Some(1_796_381_086), Some(1_796_381_133), Some(1171))
        );
        // Started, nothing mined yet.
        std::fs::write(&log, format!("{}\n", lines.lines().next().unwrap())).unwrap();
        assert_eq!(times(&log), (Some(1_796_381_086), None, None));
    }

    #[test]
    fn solver_threads_are_read_from_the_log() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("z.log");
        assert_eq!(miner_log(&log).solver_count, None);
        // zebrad's lines (TB19): the last start counts; it caps the setting at the cores.
        std::fs::write(
            &log,
            "2026-12-04T10:44:46.058988Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=2\n\
             2026-12-04T11:00:00.000000Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=8\n\
             2026-12-04T11:00:01.000000Z  INFO zebrad: other\n",
        )
        .unwrap();
        assert_eq!(miner_log(&log).solver_count, Some(8));
        // A node started again whose miner hasn't launched yet: not the last run's count.
        let mut text = std::fs::read_to_string(&log).unwrap();
        text.push_str(&format!("{} zebrad at 1\n", crate::process::START_BANNER));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(miner_log(&log).solver_count, None);
        std::fs::write(&log, format!("{MINER_STARTED_LOG} with parallel solvers\n")).unwrap();
        assert_eq!(miner_log(&log).solver_count, None);
    }

    #[test]
    fn address_resolution_order() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let mut c = Config::new(Network::Regtest);
        assert_eq!(configured_address(&home, &c).unwrap(), None, "mining off");
        c.mining.enabled = true;
        assert_eq!(
            configured_address(&home, &c).unwrap(),
            None,
            "nothing known yet"
        );
        std::fs::create_dir_all(home.wallet_dir(Network::Regtest)).unwrap();
        let ua = format!("tcuregtest1{}", "q".repeat(60));
        let s = WalletState {
            miner_address: Some(ua.clone()),
            ..Default::default()
        };
        s.save(&home, Network::Regtest).unwrap();
        assert_eq!(
            configured_address(&home, &c).unwrap(),
            Some((ua.clone(), AddressSource::WalletUnified))
        );
        let s = WalletState {
            miner_address: Some(ua.clone()),
            ironwood_address: Some(ua.clone()),
            ..Default::default()
        };
        s.save(&home, Network::Regtest).unwrap();
        assert_eq!(
            configured_address(&home, &c).unwrap().unwrap().1,
            AddressSource::WalletIronwood
        );
        // --to-pq3: the wallet's tcpq address, once known.
        c.mining.wallet_address = WalletReceiver::Pq3;
        assert_eq!(configured_address(&home, &c).unwrap(), None);
        let wpq = format!("tcpqregtest1{}", "w".repeat(60));
        WalletState {
            pq3_address: Some(wpq.clone()),
            ..s.clone()
        }
        .save(&home, Network::Regtest)
        .unwrap();
        assert_eq!(
            configured_address(&home, &c).unwrap(),
            Some((wpq, AddressSource::WalletPq3))
        );
        let pq = format!("tcpqregtest1{}", "q".repeat(60));
        c.mining.address = Some(pq.clone());
        assert_eq!(
            configured_address(&home, &c).unwrap(),
            Some((pq, AddressSource::Config))
        );
    }

    #[test]
    fn start_refuses_bad_input_and_missing_miner() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let mut c = Config::new(Network::Regtest);
        assert_eq!(
            start(
                &home,
                &mut c,
                StartOptions {
                    to: Some(MineTo::Address("t1abc".into())),
                    ..Default::default()
                },
                &mut |_| {}
            )
            .unwrap_err()
            .code,
            ErrorCode::Usage
        );
        assert_eq!(
            start(
                &home,
                &mut c,
                StartOptions {
                    cpu: Some(0),
                    ..Default::default()
                },
                &mut |_| {}
            )
            .unwrap_err()
            .code,
            ErrorCode::Usage
        );
        assert_eq!(
            start(&home, &mut c, StartOptions::default(), &mut |_| {})
                .unwrap_err()
                .code,
            ErrorCode::BinaryMissing
        );
        std::fs::create_dir_all(home.bin_dir()).unwrap();
        std::fs::write(home.bin("zebrad"), "a zebrad without the miner").unwrap();
        assert_eq!(
            start(&home, &mut c, StartOptions::default(), &mut |_| {})
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert!(!c.mining.enabled, "nothing changed");
        let r = status(&home, &c).unwrap();
        assert!(!r.active && !r.enabled && r.cpu_threads == 0);
    }
}
