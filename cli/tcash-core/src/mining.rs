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

use serde::Serialize;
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
    /// The node process.
    pub node: ProcessState,
    /// Pool mining (`backend: "pool"`), else `null`.
    pub pool: Option<PoolReport>,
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
    /// How long to wait for a new wallet to sync before its first address exists (`None`:
    /// [`wallet::ACCOUNT_SYNC_WAIT`]). A person at a terminal waits longer than an agent.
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

/// Asks the wallet for the address to mine to and remembers it.
fn wallet_address(
    home: &Home,
    config: &Config,
    sync_wait: Option<std::time::Duration>,
) -> Result<(String, AddressSource)> {
    // The account first: its errors (backup not confirmed, wallet still syncing) are final.
    wallet::ensure_account_within(home, config, sync_wait.unwrap_or(wallet::ACCOUNT_SYNC_WAIT))?;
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
pub fn start(
    home: &Home,
    config: &mut Config,
    o: StartOptions,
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

    let (address, source) = match configured_address(home, config)? {
        Some(x) => x,
        None => {
            // The wallet must run to hand out its address: start the node without mining first.
            apply(home, config, None)?;
            wallet_address(home, config, o.sync_wait)?
        }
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
    let cpu_threads = match (&pool, active) {
        (_, false) => 0,
        // What zebrad runs (it caps the setting at the machine's cores), once it has said so.
        (None, true) => solver_count(&z.log_file).unwrap_or_else(|| solo_threads(config)),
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
        blocks_mined_since_start: if solo_active {
            count_mined(&z.log_file)
        } else {
            0
        },
        mining_since: None,
        last_block_mined_at: None,
        last_block_mined_height: None,
        network_solps: None,
        node,
        pool,
    };
    if solo_active {
        let t = miner_times(&z.log_file);
        r.mining_since = t.since;
        (r.last_block_mined_at, r.last_block_mined_height) = (t.last_at, t.last_height);
    }
    if r.node.running
        && let Ok(info) = node::rpc(home, config).call("getmininginfo", json!([]))
    {
        r.blocks = info["blocks"].as_u64();
        r.network_solps = info["networksolps"].as_f64();
    }
    Ok(r)
}

/// Blocks mined since the node last started, from its log.
fn count_mined(log: &Path) -> u64 {
    let Ok(text) = std::fs::read_to_string(log) else {
        return 0;
    };
    let run = current_run(&text);
    let since = run.rfind(MINER_STARTED_LOG).unwrap_or(0);
    run[since..].matches(BLOCK_MINED_LOG).count() as u64
}

/// When zebrad's miner started and last mined a block, in the node's current run.
#[derive(Debug, Default, PartialEq)]
struct MinerTimes {
    since: Option<u64>,
    last_at: Option<u64>,
    last_height: Option<u64>,
}

/// [`MinerTimes`] from the node's log: zebrad starts each line with an RFC 3339 UTC time, and its
/// mined-block line has `height=Some(Height(N))`.
fn miner_times(log: &Path) -> MinerTimes {
    let Ok(text) = std::fs::read_to_string(log) else {
        return MinerTimes::default();
    };
    let run = current_run(&text);
    let Some(start) = run.rfind(MINER_STARTED_LOG) else {
        return MinerTimes::default();
    };
    let line_start = |i: usize| run[..i].rfind('\n').map_or(0, |n| n + 1);
    let time_at = |i: usize| parse_log_time(&run[line_start(i)..]);
    let mut t = MinerTimes {
        since: time_at(start),
        ..Default::default()
    };
    if let Some(i) = run[start..].rfind(BLOCK_MINED_LOG).map(|i| start + i) {
        t.last_at = time_at(i);
        let line = run[i..].lines().next().unwrap_or_default();
        t.last_height = line
            .split("height=Some(Height(")
            .nth(1)
            .and_then(|h| h.split(')').next())
            .and_then(|h| h.parse().ok());
    }
    t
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

/// The part of a log written since the process last started (tcash writes
/// [`crate::process::START_BANNER`] at each start).
fn current_run(text: &str) -> &str {
    let start = text.rfind(crate::process::START_BANNER).unwrap_or(0);
    &text[start..]
}

/// The solver threads zebrad's internal miner launched at its last start (its log's
/// `solver_count=N`), if it has started.
fn solver_count(log: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(log).ok()?;
    let run = current_run(&text);
    let line = &run[run.rfind(MINER_STARTED_LOG)?..];
    let line = line.lines().next()?;
    let n = line.split("solver_count=").nth(1)?;
    n.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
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

    #[test]
    fn mined_blocks_are_counted_since_the_last_start() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("z.log");
        std::fs::write(
            &log,
            format!("{MINER_STARTED_LOG}\n{BLOCK_MINED_LOG}\n{MINER_STARTED_LOG}\n{BLOCK_MINED_LOG}\nx\n{BLOCK_MINED_LOG}\n"),
        )
        .unwrap();
        assert_eq!(count_mined(&log), 2);
        assert_eq!(count_mined(&d.path().join("none")), 0);
        // Only since the node last started.
        let mut text = std::fs::read_to_string(&log).unwrap();
        text.push_str(&format!("{} zebrad at 1\n", crate::process::START_BANNER));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(count_mined(&log), 0);
        text.push_str(&format!("{MINER_STARTED_LOG}\n{BLOCK_MINED_LOG}\n"));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(count_mined(&log), 1);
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
        assert_eq!(miner_times(&log), MinerTimes::default());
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
            miner_times(&log),
            MinerTimes {
                since: Some(1_796_381_086),
                last_at: Some(1_796_381_133),
                last_height: Some(1171),
            }
        );
        // Started, nothing mined yet.
        std::fs::write(&log, lines.lines().next().unwrap()).unwrap();
        assert_eq!(
            miner_times(&log),
            MinerTimes {
                since: Some(1_796_381_086),
                ..Default::default()
            }
        );
    }

    #[test]
    fn solver_threads_are_read_from_the_log() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("z.log");
        assert_eq!(solver_count(&log), None);
        // zebrad's lines (TB19): the last start counts; it caps the setting at the cores.
        std::fs::write(
            &log,
            "2026-12-04T10:44:46.058988Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=2\n\
             2026-12-04T11:00:00.000000Z  INFO zebrad::components::miner: launching mining tasks with parallel solvers solver_count=8\n\
             2026-12-04T11:00:01.000000Z  INFO zebrad: other\n",
        )
        .unwrap();
        assert_eq!(solver_count(&log), Some(8));
        // A node started again whose miner hasn't launched yet: not the last run's count.
        let mut text = std::fs::read_to_string(&log).unwrap();
        text.push_str(&format!("{} zebrad at 1\n", crate::process::START_BANNER));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(solver_count(&log), None);
        std::fs::write(&log, format!("{MINER_STARTED_LOG} with parallel solvers\n")).unwrap();
        assert_eq!(solver_count(&log), None);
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
                }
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
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::Usage
        );
        assert_eq!(
            start(&home, &mut c, StartOptions::default())
                .unwrap_err()
                .code,
            ErrorCode::BinaryMissing
        );
        std::fs::create_dir_all(home.bin_dir()).unwrap();
        std::fs::write(home.bin("zebrad"), "a zebrad without the miner").unwrap();
        assert_eq!(
            start(&home, &mut c, StartOptions::default())
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert!(!c.mining.enabled, "nothing changed");
        let r = status(&home, &c).unwrap();
        assert!(!r.active && !r.enabled && r.cpu_threads == 0);
    }
}
