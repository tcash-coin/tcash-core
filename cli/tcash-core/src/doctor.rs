//! `tcash doctor` (every check, with what to do about each) and `tcash status` (one summary).

use serde::Serialize;

use crate::config::{Config, MiningBackend};
use crate::error::{Error, ErrorCode, Result};
use crate::install;
use crate::mining;
use crate::names;
use crate::network::Network;
use crate::node;
use crate::paths::Home;
use crate::pool;
use crate::wallet::{self, WalletState};

/// Free space below which `doctor` fails.
pub const DISK_FAIL_BYTES: u64 = 2 << 30;
/// Free space below which `doctor` warns.
pub const DISK_WARN_BYTES: u64 = 10 << 30;
/// How far in the future the tip block's time may be before the clock is suspect (zebrad accepts
/// blocks up to two hours ahead; a synced tip that far ahead means this clock is behind).
pub const CLOCK_SKEW_LIMIT_SECS: u64 = 10 * 60;

/// A check's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// Fine.
    Ok,
    /// Works, but deserves attention.
    Warn,
    /// Broken: fix it.
    Fail,
    /// Not applicable now.
    Skip,
}

/// One check.
#[derive(Clone, Debug, Serialize)]
pub struct Check {
    /// A stable id, e.g. `binaries`.
    pub id: &'static str,
    /// The outcome.
    pub status: CheckStatus,
    /// What was found.
    pub message: String,
    /// What to do, if anything.
    pub fix: Option<String>,
}

fn check(
    id: &'static str,
    status: CheckStatus,
    message: impl Into<String>,
    fix: Option<&str>,
) -> Check {
    Check {
        id,
        status,
        message: message.into(),
        fix: fix.map(String::from),
    }
}

/// The `peers` check. Without peers the node can't sync, and its miner (solo mining) waits and
/// mines nothing: a node mining alone would mine a chain of its own (PLAN P61 (2), CHANGES
/// T10a), and `mine start` refuses (`no_peers`).
fn peers_check(n: Network, peers: u64, solo_mining: bool) -> Check {
    use CheckStatus::*;
    const FIX: &str = "check the internet connection and that outgoing port 18533 is allowed";
    match (n, peers, solo_mining) {
        (Network::Regtest, _, _) => check("peers", Skip, "Regtest has no peers", None),
        (Network::Testnet | Network::Mainnet, 0, false) => {
            check("peers", Warn, "no peers", Some(FIX))
        }
        (Network::Testnet | Network::Mainnet, 0, true) => check(
            "peers",
            Warn,
            "no peers: the miner waits for peers and mines nothing until the node has synced with the network (mining alone would mine a chain of its own)",
            Some(FIX),
        ),
        (Network::Testnet | Network::Mainnet, k, _) => {
            check("peers", Ok, format!("{k} peers"), None)
        }
    }
}

/// The `ports` check for the local ports another program holds (`busy`), when the node is
/// stopped. Its `fix` is a `config.toml` snippet moving them to free ports (CLI UX1-4).
fn ports_check(
    config: &Config,
    busy: &[(crate::config::PortSetting, u16)],
    config_file: &str,
) -> Check {
    if busy.is_empty() {
        return check("ports", CheckStatus::Ok, "the node's ports are free", None);
    }
    check(
        "ports",
        CheckStatus::Fail,
        format!(
            "in use by another program: {}",
            busy.iter()
                .map(|(s, port)| format!("{} {port}", s.label()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Some(&config.busy_ports_fix(busy, config_file)),
    )
}

/// Every check, in order. Never fails: a check that can't run is a failed check.
pub fn doctor(home: &Home, config: &Config) -> Vec<Check> {
    use CheckStatus::*;
    let n = config.network;
    let mut out = vec![check(
        "config",
        Ok,
        format!("{} ({})", home.config_file().display(), n.display_name()),
        None,
    )];

    // Binaries: present and identical to what was installed (and verified).
    match (
        install::verify_installed(home),
        install::read_manifest(home),
    ) {
        (Result::Ok(bins), Result::Ok(Some(m))) => {
            let bad: Vec<String> = bins
                .iter()
                .filter(|b| !b.ok)
                .map(|b| format!("{}: {}", b.name, b.problem.clone().unwrap_or_default()))
                .collect();
            if !bad.is_empty() {
                out.push(check(
                    "binaries",
                    Fail,
                    bad.join("; "),
                    Some(&install::install_hint()),
                ));
            } else if m.signature.is_none() {
                out.push(local_builds_check(
                    bins.len(),
                    install::release_key_known(config),
                ));
            } else {
                out.push(check(
                    "binaries",
                    Ok,
                    format!(
                        "{} {} binaries intact, signature verified",
                        m.release_version.unwrap_or_default(),
                        bins.len()
                    ),
                    None,
                ));
            }
        }
        (Result::Err(e), _) | (_, Result::Err(e)) => out.push(check(
            "binaries",
            Fail,
            e.message,
            Some(&install::install_hint()),
        )),
        (_, Result::Ok(None)) => out.push(check(
            "binaries",
            Fail,
            "nothing installed",
            Some(&install::install_hint()),
        )),
    }
    out.extend(release_keys_check(config));
    if config.mining.enabled && config.mining.backend == MiningBackend::Pool {
        let m = pool::process(home, n);
        out.push(match mining::pool_miner_ready(home, config) {
            Result::Err(e) => check("pool_miner", Fail, e.message, e.hint.as_deref()),
            Result::Ok(_) if m.running().is_some() => pool_miner_check(
                config.mining.pool_url.as_deref().unwrap_or("?"),
                &pool::stats(&m.log_file),
                &m.log_file,
            ),
            Result::Ok(_) => check(
                "pool_miner",
                Warn,
                "pool mining is on, but the pool miner is not running",
                Some(&run("mine start")),
            ),
        });
    } else if config.mining.enabled {
        out.push(match mining::node_has_internal_miner(home) {
            Result::Ok(true) => check("miner", Ok, "zebrad has the internal miner", None),
            Result::Ok(false) => check(
                "miner",
                Fail,
                "mining is on, but zebrad has no internal miner",
                Some(&install::install_hint()),
            ),
            Result::Err(e) => check("miner", Fail, e.message, Some(&install::install_hint())),
        });
    }

    out.push(gpu_check(
        home,
        config,
        crate::gpu::detect(),
        crate::gpu::cudart,
    ));

    // Disk.
    out.push(match free_space(home.root()) {
        Some(free) if free < DISK_FAIL_BYTES => check(
            "disk",
            Fail,
            format!("{} free", gib(free)),
            Some("free some disk space"),
        ),
        Some(free) if free < DISK_WARN_BYTES => check(
            "disk",
            Warn,
            format!("{} free", gib(free)),
            Some("the chain grows: keep 10 GiB free"),
        ),
        Some(free) => check("disk", Ok, format!("{} free", gib(free)), None),
        None => check("disk", Skip, "could not read free space", None),
    });

    // Node: process, ports, sync, peers, clock.
    let s = node::status(home, config);
    if !s.process.running {
        use crate::config::PortSetting;
        let busy = config.busy_ports(&[
            PortSetting::NodeRpc,
            PortSetting::NodeIndexer,
            PortSetting::NodeP2p,
            PortSetting::WalletRpc,
        ]);
        out.push(ports_check(
            config,
            &busy,
            &home.config_file().display().to_string(),
        ));
        out.push(check(
            "node",
            Warn,
            "the node is not running",
            Some(&run("node start")),
        ));
        for id in ["sync", "peers", "clock"] {
            out.push(check(id, Skip, "the node is not running", None));
        }
    } else if !s.rpc_ok {
        out.push(check("ports", Skip, "the node is running", None));
        out.push(check(
            "node",
            Fail,
            "the node runs but its RPC does not answer",
            Some(&run("node logs -n 50")),
        ));
        for id in ["sync", "peers", "clock"] {
            out.push(check(id, Skip, "no RPC", None));
        }
    } else {
        out.push(check("ports", Skip, "the node is running", None));
        let chain_ok = s.chain.as_deref() == Some(n.chain_name());
        out.push(if chain_ok {
            check(
                "node",
                Ok,
                format!("running, height {}", s.blocks.unwrap_or(0)),
                None,
            )
        } else {
            check(
                "node",
                Fail,
                format!("the node is on chain {:?}, not {}", s.chain, n.chain_name()),
                Some(&format!(
                    "run: {}, then check config.toml's network",
                    names::cmd("node stop")
                )),
            )
        });
        // The same test as `status`'s `sync` (one definition: [`sync_state`]).
        let sync = sync_of(home, config, &s);
        out.push(if sync.synced {
            check("sync", Ok, sync.describe(), None)
        } else {
            check(
                "sync",
                Warn,
                sync.describe(),
                Some(&format!(
                    "wait for it: run: {}",
                    names::cmd("status --wait synced --timeout 600")
                )),
            )
        });
        let solo_mining = config.mining.enabled && config.mining.backend == MiningBackend::Solo;
        out.push(peers_check(n, s.peers.unwrap_or(0), solo_mining));
        let now = crate::now();
        out.push(match s.tip_time {
            Some(t) if t > now + CLOCK_SKEW_LIMIT_SECS => check(
                "clock",
                Fail,
                format!(
                    "the newest block is {} min ahead of this computer's clock",
                    (t - now) / 60
                ),
                Some("set the clock automatically (NTP)"),
            ),
            Some(_) => check("clock", Ok, "no skew against the newest block", None),
            None => check("clock", Skip, "no tip time", None),
        });
    }

    // Wallet.
    if !wallet::exists(home, n) {
        out.push(check(
            "wallet",
            Fail,
            "no wallet",
            Some(&install::install_hint()),
        ));
        out.push(check("wallet_backup", Skip, "no wallet", None));
    } else {
        let running = wallet::process(home, n).running().is_some();
        out.push(if running {
            check("wallet", Ok, "running", None)
        } else {
            check(
                "wallet",
                Warn,
                "the wallet is not running",
                Some(&run("node start")),
            )
        });
        let state = WalletState::load(home, n).unwrap_or_default();
        out.push(
            match (state.backup_confirmed_at, wallet::requires_backup(n)) {
                (Some(_), _) => match state.phrase_files_left().as_slice() {
                    [] => check(
                        "wallet_backup",
                        Ok,
                        "the recovery phrase's backup is confirmed",
                        None,
                    ),
                    left => check(
                        "wallet_backup",
                        Warn,
                        format!(
                            "the recovery phrase's backup is confirmed, but the phrase is still in plain text in {}",
                            left.join(", ")
                        ),
                        Some(&format!(
                            "once it is written on paper, delete it: rm {}",
                            left.iter()
                                .map(|p| crate::fsutil::shell_quote(p))
                                .collect::<Vec<_>>()
                                .join(" ")
                        )),
                    ),
                },
                // PLAN P58: a reminder, never a gate (the wallet works without it).
                // CLI UX1-5: an exported phrase only needs its offline backup confirmed.
                (None, _) if !state.phrase_files.is_empty() => check(
                    "wallet_backup",
                    Warn,
                    state.backup_reminder().unwrap_or_default(),
                    Some(&wallet::backup_hint()),
                ),
                (None, _) => check(
                    "wallet_backup",
                    Warn,
                    "the recovery phrase is not backed up yet: view it any time on your own terminal and write it down",
                    Some(&wallet::backup_hint()),
                ),
            },
        );
    }
    out
}

/// The `gpu` check: the NVIDIA driver (`nvidia-smi`), its GPUs and CUDA version, and whether the
/// GPU miner can load the CUDA runtime (`cudart`: [`crate::gpu::cudart`], given the installed
/// miner). A failure only when GPU mining is on; otherwise it says whether GPU mining is available
/// here.
pub fn gpu_check(
    home: &Home,
    config: &Config,
    found: Result<Option<crate::gpu::Nvidia>>,
    cudart: impl FnOnce(Option<&std::path::Path>) -> crate::gpu::Cudart,
) -> Check {
    use CheckStatus::*;
    let on =
        config.mining.enabled && config.mining.backend == MiningBackend::Pool && config.mining.gpu;
    let bad = if on { Fail } else { Warn };
    let min = crate::gpu::MIN_CUDA;
    match found {
        Result::Err(e) => check("gpu", bad, e.message, e.hint.as_deref()),
        Result::Ok(None) if on => check(
            "gpu",
            Fail,
            "GPU mining is on, but there is no NVIDIA driver (nvidia-smi is not on the PATH)",
            Some("install the NVIDIA driver (CUDA 12.0 or newer)"),
        ),
        Result::Ok(None) => check("gpu", Skip, "no NVIDIA GPU found (no nvidia-smi)", None),
        Result::Ok(Some(n)) if n.gpus.is_empty() => check(
            "gpu",
            bad,
            "the NVIDIA driver lists no GPU",
            Some("check the GPU and its driver with nvidia-smi"),
        ),
        Result::Ok(Some(n)) if !n.cuda_ok() => check(
            "gpu",
            bad,
            format!(
                "{}: the GPU miner needs CUDA {}.{} or newer",
                n.summary(),
                min.0,
                min.1
            ),
            Some("update the NVIDIA driver"),
        ),
        Result::Ok(Some(n)) if n.usable().is_empty() => check(
            "gpu",
            bad,
            format!(
                "{}; none can be used: {}",
                n.summary(),
                n.unsupported_note().unwrap_or_default()
            ),
            Some(&gpu_alternatives(config)),
        ),
        Result::Ok(Some(n)) => {
            // Some GPUs may be unsupported: the miner leaves them out, and the message says so.
            let summary = match n.unsupported_note() {
                Some(note) => format!("{}; {note}", n.summary()),
                None => n.summary(),
            };
            let partial = n.unsupported_note().is_some();
            let miner = home.bin(names::GPU_MINER_BIN);
            let installed = miner.is_file();
            // GPU1 (PLAN P44): the miner loads the CUDA runtime from the user's CUDA installation.
            let runtime = cudart(installed.then_some(miner.as_path()));
            let runtime_note = match &runtime {
                crate::gpu::Cudart::Missing => Some(format!(
                    "the GPU miner can't load the CUDA runtime ({}, CUDA {} or newer)",
                    crate::gpu::CUDART,
                    crate::gpu::BUILD_CUDA
                )),
                crate::gpu::Cudart::NotFound => Some(format!(
                    "the CUDA runtime ({}, CUDA {} or newer), which the GPU miner needs, was not found",
                    crate::gpu::CUDART,
                    crate::gpu::BUILD_CUDA
                )),
                _ => None,
            };
            if !installed {
                let (status, message, fix) = match &runtime_note {
                    Some(note) => (
                        if on { Fail } else { Warn },
                        format!("{summary}; the GPU miner is not installed; {note}"),
                        format!("{}; and {}", run("install --gpu"), crate::gpu::CUDART_HINT),
                    ),
                    None => (
                        if on { Fail } else { Ok },
                        format!("{summary}; the GPU miner is not installed"),
                        run("install --gpu"),
                    ),
                };
                check("gpu", status, message, Some(&fix))
            } else if let Some(note) = runtime_note {
                check(
                    "gpu",
                    if on { Fail } else { Warn },
                    format!("{summary}; {note}"),
                    Some(crate::gpu::CUDART_HINT),
                )
            } else {
                let (summary, old) = match runtime {
                    crate::gpu::Cudart::Loadable(p) | crate::gpu::Cudart::Found(p) => {
                        match crate::gpu::cudart_version(std::path::Path::new(&p)) {
                            Some(v) if v < crate::gpu::build_cuda() => (
                                format!(
                                    "{summary}; CUDA runtime {p} is {}.{}, older than the {} the GPU miner is built with (untested)",
                                    v.0,
                                    v.1,
                                    crate::gpu::BUILD_CUDA
                                ),
                                true,
                            ),
                            _ => (format!("{summary}; CUDA runtime {p}"), false),
                        }
                    }
                    _ => (summary, false),
                };
                check(
                    "gpu",
                    if partial || old { Warn } else { Ok },
                    summary,
                    old.then_some(crate::gpu::CUDART_HINT),
                )
            }
        }
    }
}

/// What to mine with instead of GPUs the GPU miner can't use.
fn gpu_alternatives(config: &Config) -> String {
    match config
        .mining
        .pool_url
        .as_deref()
        .and_then(|u| crate::pool::parse_pool_url(u).ok())
    {
        Some(url) => crate::mining::gpu_alternatives(&url, config.mining.cpu_threads),
        None => format!(
            "mine on the CPU at a pool: run: {}; or solo: run: {}",
            names::cmd("mine start --pool <URL> --cpu N"),
            names::cmd("mine start --solo")
        ),
    }
}

/// A fix that is one command.
fn run(args: &str) -> String {
    format!("run: {}", names::cmd(args))
}

fn gib(b: u64) -> String {
    format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64)
}

/// Free space on the disk holding `path` (the deepest mount point containing it).
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    let path = std::fs::canonicalize(path).ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// `tcash status`: everything in one object. Never fails once initialized.
#[derive(Debug, Serialize)]
pub struct Status {
    /// The network.
    pub network: Network,
    /// The data directory.
    pub home: String,
    /// What is installed: `release` version, `local`, or `null`.
    pub installed: Option<String>,
    /// The node.
    pub node: node::NodeStatus,
    /// The wallet.
    pub wallet: WalletSummary,
    /// Mining.
    pub mining: Option<mining::MiningReport>,
    /// Whether the node and the wallet have caught up.
    pub sync: SyncState,
}

/// `release_keys`, only when `config.toml` lists extra release signing keys
/// (`release.trusted_public_keys`, audit T6): a warning, since someone (or an instructed agent)
/// added keys that a test build of `tcash` would trust for `install` and `update`. A release
/// build ignores them ([`install::CONFIG_KEYS_TRUSTED`]) and says so.
fn release_keys_check(config: &Config) -> Option<Check> {
    release_keys_check_with(config, install::CONFIG_KEYS_TRUSTED)
}

fn release_keys_check_with(config: &Config, trusted: bool) -> Option<Check> {
    let n = config.release.trusted_public_keys.len();
    if n == 0 {
        return None;
    }
    let keys = if n == 1 { "key" } else { "keys" };
    let message = if trusted {
        format!(
            "config.toml lists {n} extra release signing {keys} (release.trusted_public_keys), trusted by this test build for install and update: binaries signed with {} would be installed as verified",
            if n == 1 { "it" } else { "them" }
        )
    } else {
        format!(
            "config.toml lists {n} extra release signing {keys} (release.trusted_public_keys); this tcash ignores {} and trusts only its built-in release key, but nobody should have added {}",
            if n == 1 { "it" } else { "them" },
            if n == 1 { "it" } else { "them" }
        )
    };
    Some(check(
        "release_keys",
        CheckStatus::Warn,
        message,
        Some(
            "remove release.trusted_public_keys from ~/.tcash/config.toml, and find out who added it",
        ),
    ))
}

/// `binaries` for intact local builds (`install --from-dir`, not signature-verified). Until a
/// release key exists (PLAN P32) local builds are the only way to install, so they are `ok`
/// rather than a warning nobody can act on (agent trial 2); once a signed release can be
/// installed, they warn with the command that installs it.
/// Shares submitted before `pool_miner` judges the rates below: fewer say little.
pub const POOL_SHARES_TO_JUDGE: u64 = 10;
/// Above this share of rejected bad work (invalid solutions, low difficulty…), `pool_miner` warns.
pub const POOL_REJECTED_WARN: f64 = 0.05;
/// Above this share of stale shares (their job replaced by a new block), `pool_miner` warns with
/// its own hint. Some are normal, the more the faster blocks come.
pub const POOL_STALE_WARN: f64 = 0.25;

/// The running pool miner's check: only shares rejected as bad work count against it; stale and
/// duplicate shares are reported, and a high stale rate warns with its own hint.
pub fn pool_miner_check(url: &str, st: &pool::MinerStats, log: &std::path::Path) -> Check {
    let mut message = format!(
        "mining at {url}: {} Sol/s, {} shares accepted, {} rejected, {} stale, {} duplicate",
        st.hashrate_sols
            .map(|h| format!("{h:.1}"))
            .unwrap_or("?".into()),
        st.shares_accepted,
        st.shares_rejected,
        st.shares_stale,
        st.shares_duplicate,
    );
    let submitted = st.shares_submitted();
    let rate = |n: u64| n as f64 / submitted.max(1) as f64;
    if submitted >= POOL_SHARES_TO_JUDGE && rate(st.shares_rejected) > POOL_REJECTED_WARN {
        message.push_str(&format!(
            "; the pool rejected {:.0}% of the shares as bad work",
            100.0 * rate(st.shares_rejected)
        ));
        return check(
            "pool_miner",
            CheckStatus::Warn,
            message,
            Some(&format!(
                "see the pool's reasons in the miner's log ({}); check that the pool is a TCASH pool on this network",
                log.display()
            )),
        );
    }
    if submitted >= POOL_SHARES_TO_JUDGE && rate(st.shares_stale) > POOL_STALE_WARN {
        message.push_str(&format!(
            "; {:.0}% of the shares were stale (the pool had moved on to a new block)",
            100.0 * rate(st.shares_stale)
        ));
        return check(
            "pool_miner",
            CheckStatus::Warn,
            message,
            Some(
                "stale shares earn nothing: use a pool closer to this computer (lower latency), or check this computer's network connection",
            ),
        );
    }
    check("pool_miner", CheckStatus::Ok, message, None)
}

fn local_builds_check(count: usize, release_key_known: bool) -> Check {
    if release_key_known {
        check(
            "binaries",
            CheckStatus::Warn,
            format!("{count} binaries intact; local builds, not signature-verified"),
            Some(&format!(
                "to use the signed release instead, run: {}",
                names::cmd("install")
            )),
        )
    } else {
        check(
            "binaries",
            CheckStatus::Ok,
            format!(
                "{count} binaries intact; local builds (not signature-verified: no signed release exists yet)"
            ),
            None,
        )
    }
}

/// Whether the node has caught up with the network and the wallet with the node: `status`'s
/// `sync`, what `status --wait synced` waits for, `doctor`'s `sync` check and `wallet balance`'s
/// `synced`. One definition everywhere (cli/SCHEMA.md, "Synced").
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SyncState {
    /// Both: the node, and the wallet if there is one.
    pub synced: bool,
    /// The node: RPC answers, its tip is within [`SYNCED_WITHIN_BLOCKS`] of zebrad's estimate of
    /// the network's height (within [`LATE_BLOCK_WITHIN_BLOCKS`] once zebrad's mempool is
    /// active), (but on Regtest) it has peers, and its mempool isn't disabled, so it takes
    /// transactions. See [`node_synced`].
    pub node_synced: bool,
    /// Whether zebrad's mempool is active ([`node::mempool_active`]; `null` when the node didn't
    /// say). zebrad opens it about 30 s after the height rule says synced.
    pub mempool_active: Option<bool>,
    /// The node's height.
    pub node_height: Option<u64>,
    /// zebrad's estimate of the network's height (it grows while the node syncs).
    pub estimated_height: Option<u64>,
    /// The wallet: it has scanned up to the node's tip. `null` when there is no wallet.
    pub wallet_synced: Option<bool>,
    /// The wallet's scanned height.
    pub wallet_height: Option<u64>,
    /// Whether the wallet answers the account's balance (FR1: a wallet that has just started
    /// reports the tip a few seconds before its balance queries answer). `null` when there is no
    /// wallet or account yet, or it didn't say; `false` keeps `synced` false.
    pub balance_ready: Option<bool>,
    /// Whether the wallet is recovering a restored phrase's history (audit T1;
    /// [`wallet::WalletState::recovering`]): it scans the chain from its start, and `true` keeps
    /// `synced` false. `null` when there is no wallet or it didn't say.
    pub wallet_recovering: Option<bool>,
    /// Whether the wallet has its account yet (`tcash init` makes the wallet; `mine start` or
    /// `wallet address` makes the account once the node is synced). A wallet that answers but
    /// has no account has nothing to scan, so it doesn't keep `synced` false (CLI UX1-6).
    /// `null` when there is no wallet.
    pub wallet_has_account: Option<bool>,
    /// Whether the wallet answered `getwalletstatus` (internal; not in JSON).
    #[serde(skip)]
    pub wallet_answers: bool,
}

impl SyncState {
    /// With whether the wallet has its account ([`SyncState::wallet_has_account`]). A wallet that
    /// answers (it reports the node's tip) but has no account and no scanned height has nothing to
    /// scan: it counts as caught up, so `status --wait synced` works right after `tcash init`.
    /// A wallet that doesn't answer still keeps `synced` false.
    pub fn with_account(mut self, has_account: Option<bool>) -> Self {
        self.wallet_has_account = has_account;
        if has_account == Some(false)
            && self.wallet_synced == Some(false)
            && self.wallet_height.is_none()
            && self.wallet_answers
        {
            self.wallet_synced = Some(true);
            self.synced = self.node_synced && self.balance_ready != Some(false);
        }
        self
    }

    /// With whether the wallet is recovering ([`SyncState::wallet_recovering`]).
    pub fn with_recovering(mut self, recovering: Option<bool>) -> Self {
        self.wallet_recovering = recovering;
        if recovering == Some(true) {
            self.synced = false;
        }
        self
    }

    /// Whether the node has caught up and the wallet has scanned up to its tip and answers its
    /// balance: a recovering wallet that is so is caught up ([`wallet::observe_recovery`]).
    pub fn wallet_caught_up(&self) -> bool {
        self.node_synced && self.wallet_synced == Some(true) && self.balance_ready != Some(false)
    }

    /// In words: "node and wallet synced", or how far the node and wallet are.
    pub fn describe(&self) -> String {
        let h = |x: Option<u64>| x.map(|h| h.to_string()).unwrap_or("?".into());
        let behind = match (self.node_height, self.estimated_height) {
            (Some(b), Some(e)) => e.saturating_sub(b),
            _ => 0,
        };
        // Synced by the late-block rule (audit S14): say why the estimate is ahead.
        let late = if self.node_synced && behind > SYNCED_WITHIN_BLOCKS {
            format!(
                " (the network's next block is late: zebrad's estimate is {behind} blocks ahead)"
            )
        } else {
            String::new()
        };
        if self.synced {
            return match self.wallet_synced {
                Some(_) if self.wallet_has_account == Some(false) => format!(
                    "node synced at {}{late}; wallet ready, no account yet (`tcash mine start` or `tcash wallet address` creates it)",
                    h(self.node_height)
                ),
                Some(_) => format!("node and wallet synced at {}{late}", h(self.node_height)),
                None => format!("node synced at {}{late}", h(self.node_height)),
            };
        }
        let node = if self.node_synced {
            format!("node synced at {}{late}", h(self.node_height))
        } else if self.mempool_active == Some(false) && node_height_synced(self) {
            format!(
                "node at {}, finishing sync (not taking transactions yet)",
                h(self.node_height)
            )
        } else if self.mempool_active == Some(true) && behind > LATE_BLOCK_WITHIN_BLOCKS {
            // zebrad found its tip this run, and now has no block for a long time.
            format!(
                "node at {}, {behind} blocks below zebrad's estimate of about {}: no new block for a long time (catching up after a pause, cut off from the network, or the network has stalled)",
                h(self.node_height),
                h(self.estimated_height)
            )
        } else {
            format!(
                "node syncing: {} of about {}",
                h(self.node_height),
                h(self.estimated_height)
            )
        };
        if self.wallet_recovering == Some(true) {
            let scanned = match (self.wallet_synced, self.wallet_height) {
                (Some(true), _) if self.wallet_caught_up() => {
                    "caught up, checking for more post-quantum addresses".to_string()
                }
                (_, Some(w)) => format!("{w} of {}", h(self.node_height)),
                (_, None) => format!("scanning from the chain's start to {}", h(self.node_height)),
            };
            return format!("{node}; wallet recovering the restored wallet's history: {scanned}");
        }
        if self.wallet_has_account == Some(false) && self.wallet_synced == Some(true) {
            return format!(
                "{node}; wallet ready, no account yet (`tcash mine start` or `tcash wallet address` creates it)"
            );
        }
        match (self.wallet_synced, self.wallet_height) {
            (Some(true), _) if self.balance_ready == Some(false) => {
                format!("{node}; wallet loading its balance")
            }
            (None | Some(true), _) => node,
            (Some(false), None) if self.wallet_has_account == Some(true) => {
                format!("{node}; wallet starting its scan")
            }
            (Some(false), None) => format!("{node}; wallet not answering yet"),
            (Some(false), Some(_)) => format!(
                "{node}; wallet syncing: {} of {}",
                h(self.wallet_height),
                h(self.node_height)
            ),
        }
    }
}

/// One progress line for people while a command waits for sync (`mine start`, `status --wait
/// synced`; CLI UX1): how far the node and the wallet are ([`SyncState::describe`]: the node's
/// height against zebrad's estimate, the wallet's scanned height, a recovery) and the node's
/// peers (not on Regtest, which has none).
pub fn progress_line(n: Network, node: &node::NodeStatus, s: &SyncState) -> String {
    let peers = match (n, node.peers) {
        (Network::Regtest, _) => String::new(),
        (Network::Testnet | Network::Mainnet, Some(1)) => "; 1 peer".into(),
        (Network::Testnet | Network::Mainnet, Some(k)) => format!("; {k} peers"),
        (Network::Testnet | Network::Mainnet, None) => "; peers unknown".into(),
    };
    format!("{}{peers}", s.describe())
}

/// `status --wait synced`'s progress line for people (CLI UX1-3), after `waited` seconds:
/// [`progress_line`] (node height against the estimate, the wallet's scan or recovery, peers).
pub fn wait_line(waited: u64, n: Network, node: &node::NodeStatus, s: &SyncState) -> String {
    format!(
        "waiting for sync ({waited} s): {}",
        progress_line(n, node, s)
    )
}

/// How many blocks the node's tip may be below zebrad's estimate of the network's height while
/// the node still counts as synced. zebrad estimates the height from the tip's time and the
/// target spacing, so the estimate runs ahead whenever the next block is late: 10 blocks is
/// about 4 minutes at Testnet's 25 s spacing (a gap that long happens to about 1 in 20,000
/// blocks), while a node that is really behind is usually far more than 10 blocks behind.
pub const SYNCED_WITHIN_BLOCKS: u64 = 10;

/// How many blocks the tip may be below zebrad's estimate while the node still counts as synced
/// **once zebrad's mempool is active** (audit S14). zebrad (TCASH networks) opens its mempool
/// only when its own peer-based sync status says it is close to the network's tip, so an active
/// mempool with peers means zebrad found its tip from its peers this run, and an estimate that
/// is ahead means the next block is late, not that the node is behind. A chance gap of 10
/// blocks (250 s on the Testnet) comes about weekly and made `status --wait synced` fail; a gap
/// of 60 blocks (25 minutes at the Testnet's spacing) never comes by chance (e^-60), and at a
/// sixth of the expected hash rate only about once in 22,000 blocks (e^-10). The bound stays because
/// zebrad never closes an active mempool: a node woken after a long sleep, or cut off from the
/// network, keeps it active while it is behind. Neither `getpeerinfo` (no `startingheight` in
/// zebrad) nor any other RPC reports how far the peers are, which would be the better check.
pub const LATE_BLOCK_WITHIN_BLOCKS: u64 = 60;

/// Whether the node has caught up with the network: RPC answers, its tip is at most
/// [`SYNCED_WITHIN_BLOCKS`] below zebrad's estimate of the network's height (at most
/// [`LATE_BLOCK_WITHIN_BLOCKS`] when zebrad's mempool is active: a late block, audit S14), (but
/// on Regtest, which has no network and whose estimate means nothing) it has a peer (audit T10:
/// `status --wait synced` implies one), and its mempool isn't disabled (FR1): zebrad opens the
/// mempool only once its own sync heuristic says it reached the tip, up to about 30 s after the
/// height rule, and a payment sent before fails. A node that doesn't say whether its mempool is
/// active isn't held back by it, but gets only the 10-block rule.
pub fn node_synced(n: Network, node: &node::NodeStatus) -> bool {
    node.rpc_ok
        && node.mempool_active != Some(false)
        && match n {
            Network::Regtest => true,
            Network::Testnet | Network::Mainnet => {
                let within = if node.mempool_active == Some(true) {
                    LATE_BLOCK_WITHIN_BLOCKS
                } else {
                    SYNCED_WITHIN_BLOCKS
                };
                node.peers.unwrap_or(0) > 0
                    && match (node.blocks, node.estimated_height) {
                        (Some(b), Some(e)) => e.saturating_sub(b) <= within,
                        _ => false,
                    }
            }
        }
}

/// Whether a node that isn't synced is only waiting for its mempool: its height is within
/// [`SYNCED_WITHIN_BLOCKS`] of the estimate (for [`SyncState::describe`]).
fn node_height_synced(s: &SyncState) -> bool {
    match (s.node_height, s.estimated_height) {
        (Some(b), Some(e)) => e.saturating_sub(b) <= SYNCED_WITHIN_BLOCKS,
        _ => false,
    }
}

/// Whether the node and wallet have caught up, from the node's status and the wallet's heights
/// (`None`: no wallet; `Some(None)`: a wallet that doesn't answer). The wallet is synced when it
/// has scanned exactly up to the node's tip (as the wallet sees it): a balance read then
/// includes every block the node has.
pub fn sync_state(
    n: Network,
    node: &node::NodeStatus,
    wallet: Option<Option<(Option<u64>, Option<u64>)>>,
    balance_ready: Option<bool>,
) -> SyncState {
    let node_synced = node_synced(n, node);
    let (wallet_synced, wallet_height) = match wallet {
        None => (None, None),
        Some(None) => (Some(false), None),
        Some(Some((height, tip))) => (Some(height.is_some() && height == tip), height),
    };
    SyncState {
        synced: node_synced && wallet_synced != Some(false) && balance_ready != Some(false),
        node_synced,
        mempool_active: node.mempool_active,
        node_height: node.blocks,
        estimated_height: node.estimated_height,
        wallet_synced,
        wallet_height,
        balance_ready,
        wallet_recovering: None,
        wallet_has_account: None,
        wallet_answers: matches!(wallet, Some(Some(_))),
    }
}

/// The wallet's part of [`sync_state`]: its heights (`None`: no wallet; `Some(None)`: it doesn't
/// answer), and, once it has scanned to the tip, whether it answers the balance
/// ([`wallet::balance_ready`]; before, its balance is partial anyway).
#[allow(clippy::type_complexity)]
fn wallet_sync(
    home: &Home,
    config: &Config,
) -> (Option<Option<(Option<u64>, Option<u64>)>>, Option<bool>) {
    let wallet =
        wallet::exists(home, config.network).then(|| wallet::sync_heights(home, config).ok());
    let balance_ready = match wallet {
        Some(Some((Some(h), Some(t)))) if h == t => wallet::balance_ready(home, config),
        _ => None,
    };
    (wallet, balance_ready)
}

/// The sync state now (cheap: a few RPC calls to the node, at most two to the wallet).
pub fn sync_now(home: &Home, config: &Config) -> (node::NodeStatus, SyncState) {
    let s = node::status(home, config);
    let sync = sync_of(home, config, &s);
    (s, sync)
}

/// The sync state for the node's status `s`, with the wallet's ([`sync_state`]); a restored
/// wallet recovering its history (audit T1) is not synced until that is over.
fn sync_of(home: &Home, config: &Config, s: &node::NodeStatus) -> SyncState {
    let n = config.network;
    let (wallet, balance_ready) = wallet_sync(home, config);
    let has_wallet = wallet.is_some();
    let has_account = has_wallet
        .then(|| wallet::WalletState::load(home, n).is_ok_and(|w| w.account_uuid.is_some()));
    let sync = sync_state(n, s, wallet, balance_ready).with_account(has_account);
    let recovering = has_wallet.then(|| wallet::observe_recovery(home, n, sync.wallet_caught_up()));
    sync.with_recovering(recovering)
}

/// Waits until the node and wallet are synced ([`SyncState::synced`]), polling every `every`,
/// for at most `timeout`. Calls `progress` with each state that isn't synced yet. Returns the
/// final state and whether it is synced; fails at once with [`ErrorCode::NotRunning`] if the
/// node, or a wallet that exists, isn't running (waiting would never end).
pub fn wait_synced(
    home: &Home,
    config: &Config,
    timeout: std::time::Duration,
    every: std::time::Duration,
    mut progress: impl FnMut(&node::NodeStatus, &SyncState),
) -> Result<(SyncState, bool)> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if node::zebrad(home, config).running().is_none()
            || (wallet::exists(home, config.network)
                && wallet::process(home, config.network).running().is_none())
        {
            return Err(Error::new(
                ErrorCode::NotRunning,
                "the node or the wallet is not running: it would never sync",
            )
            .hint(format!("run: {}", names::cmd("node start"))));
        }
        let (ns, s) = sync_now(home, config);
        if s.synced {
            return Ok((s, true));
        }
        if std::time::Instant::now() >= deadline {
            return Ok((s, false));
        }
        progress(&ns, &s);
        std::thread::sleep(
            every.min(deadline.saturating_duration_since(std::time::Instant::now())),
        );
    }
}

/// The wallet in `status`.
#[derive(Debug, Serialize)]
pub struct WalletSummary {
    /// Whether it exists.
    pub exists: bool,
    /// Whether it runs.
    pub running: bool,
    /// Whether the phrase's backup is confirmed.
    pub backup_confirmed: bool,
    /// The files `wallet backup --to-file` exported the recovery phrase into that still exist
    /// (CLI UX1-5; absolute paths, empty when none): with `backup_confirmed` false, the phrase
    /// was exported and only its offline backup isn't confirmed yet.
    pub backup_exported_to: Vec<String>,
    /// Its balance, when it runs and can tell.
    pub balance: Option<wallet::Balance>,
}

/// The status.
pub fn status(home: &Home, config: &Config) -> Status {
    let n = config.network;
    let installed = install::read_manifest(home)
        .ok()
        .flatten()
        .map(|m| m.release_version.unwrap_or(m.source));
    let exists = wallet::exists(home, n);
    let running = exists && wallet::process(home, n).running().is_some();
    let state = WalletState::load(home, n).unwrap_or_default();
    let (node, sync) = sync_now(home, config);
    Status {
        network: n,
        home: home.root().display().to_string(),
        installed,
        node,
        sync,
        wallet: WalletSummary {
            exists,
            running,
            backup_confirmed: state.backup_confirmed_at.is_some(),
            backup_exported_to: state.phrase_files_left(),
            // Read-only: never creates the account or restarts the wallet (audit FC-31 (e)).
            balance: if running {
                wallet::balance_if_account(home, config).ok().flatten()
            } else {
                None
            },
        },
        mining: mining::status(home, config).ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Testnet node at height 1167 whose estimate of the network's height is `estimated`.
    fn node(rpc_ok: bool, estimated: u64, peers: u64) -> node::NodeStatus {
        node::NodeStatus {
            network: Network::Testnet,
            process: node::ProcessState {
                running: rpc_ok,
                pid: None,
                changed: false,
                log_file: String::new(),
            },
            rpc_ok,
            chain: None,
            blocks: Some(1167),
            estimated_height: Some(estimated),
            sync_progress: Some(1167.0 / estimated as f64),
            peers: Some(peers),
            tip_time: None,
            tip_hash: None,
            mempool_active: Some(true),
        }
    }

    /// Audit T1: a restored wallet recovering its history is not synced, even at the tip, and
    /// says so.
    #[test]
    fn a_recovering_wallet_is_not_synced() {
        let t = Network::Testnet;
        let scanning = sync_state(
            t,
            &node(true, 1167, 3),
            Some(Some((None, Some(1167)))),
            None,
        );
        let s = scanning.clone().with_recovering(Some(true));
        assert!(!s.synced && !s.wallet_caught_up());
        assert_eq!(
            s.describe(),
            "node synced at 1167; wallet recovering the restored wallet's history: scanning from the chain's start to 1167"
        );
        let s = sync_state(
            t,
            &node(true, 1167, 3),
            Some(Some((Some(900), Some(1167)))),
            None,
        )
        .with_recovering(Some(true));
        assert!(
            s.describe().ends_with("history: 900 of 1167"),
            "{}",
            s.describe()
        );
        let at_tip = sync_state(
            t,
            &node(true, 1167, 3),
            Some(Some((Some(1167), Some(1167)))),
            Some(true),
        );
        assert!(at_tip.synced && at_tip.wallet_caught_up());
        let s = at_tip.clone().with_recovering(Some(true));
        assert!(!s.synced && s.wallet_caught_up());
        assert!(
            s.describe()
                .ends_with("caught up, checking for more post-quantum addresses")
        );
        // Over (or never restored): as before.
        let s = at_tip.with_recovering(Some(false));
        assert!(s.synced && s.wallet_recovering == Some(false));
        assert!(!scanning.with_recovering(None).synced);
    }

    /// CLI UX1-6: right after `tcash init` the wallet has no account (`mine start` or `wallet
    /// address` makes it), answers with the node's tip and no scanned height. It has nothing to
    /// scan, so `status --wait synced` succeeds once the node is synced; "not answering" is only
    /// for a wallet that doesn't answer.
    #[test]
    fn a_wallet_without_an_account_does_not_hold_up_synced() {
        let t = Network::Testnet;
        let no_account = sync_state(
            t,
            &node(true, 1168, 3),
            Some(Some((None, Some(1167)))),
            None,
        )
        .with_account(Some(false));
        assert!(no_account.synced && no_account.wallet_synced == Some(true));
        assert_eq!(
            no_account.describe(),
            "node synced at 1167; wallet ready, no account yet (`tcash mine start` or `tcash wallet address` creates it)"
        );
        // Still needs the node.
        let syncing = sync_state(t, &node(true, 2000, 3), Some(Some((None, Some(900)))), None)
            .with_account(Some(false));
        assert!(!syncing.synced);
        assert!(syncing.describe().ends_with(
            "; wallet ready, no account yet (`tcash mine start` or `tcash wallet address` creates it)"
        ), "{}", syncing.describe());
        // A wallet that doesn't answer is still not synced, and says so.
        let silent =
            sync_state(t, &node(true, 1168, 3), Some(None), None).with_account(Some(false));
        assert!(!silent.synced);
        assert_eq!(
            silent.describe(),
            "node synced at 1167; wallet not answering yet"
        );
        // An account that hasn't scanned anything yet: starting its scan, not synced.
        let starting = sync_state(
            t,
            &node(true, 1168, 3),
            Some(Some((None, Some(1167)))),
            None,
        )
        .with_account(Some(true));
        assert!(!starting.synced);
        assert_eq!(
            starting.describe(),
            "node synced at 1167; wallet starting its scan"
        );
        // `wallet_answers` stays out of JSON.
        assert!(
            serde_json::to_value(&no_account)
                .unwrap()
                .get("wallet_answers")
                .is_none()
        );
    }

    #[test]
    fn synced_means_the_node_and_the_wallet() {
        let t = Network::Testnet;
        // The trial: the node synced at once, the wallet ~4 minutes later.
        let s = sync_state(
            t,
            &node(true, 1168, 3),
            Some(Some((Some(608), Some(1168)))),
            None,
        );
        assert!(s.node_synced && !s.synced);
        assert_eq!((s.wallet_synced, s.wallet_height), (Some(false), Some(608)));
        assert_eq!(
            (s.node_height, s.estimated_height),
            (Some(1167), Some(1168))
        );
        assert_eq!(
            s.describe(),
            "node synced at 1167; wallet syncing: 608 of 1167"
        );
        let s = sync_state(
            t,
            &node(true, 1167, 3),
            Some(Some((Some(1191), Some(1191)))),
            None,
        );
        assert!(s.synced && s.wallet_synced == Some(true));
        assert_eq!(s.describe(), "node and wallet synced at 1167");
        // A wallet that doesn't answer, or hasn't scanned anything, isn't synced.
        assert!(!sync_state(t, &node(true, 1167, 3), Some(None), None).synced);
        assert!(!sync_state(t, &node(true, 1167, 3), Some(Some((None, None))), None).synced);
        // No wallet: the node alone.
        let s = sync_state(t, &node(true, 1168, 3), None, None);
        assert!(s.synced && s.wallet_synced.is_none());
        assert_eq!(s.describe(), "node synced at 1167");
        // The node: syncing, without peers (but on Regtest), or not answering.
        assert!(!sync_state(t, &node(true, 2000, 3), None, None).node_synced);
        assert!(!sync_state(t, &node(true, 1167, 0), None, None).node_synced);
        assert!(sync_state(Network::Regtest, &node(true, 5000, 0), None, None).node_synced);
        assert!(!sync_state(t, &node(false, 1167, 3), None, None).node_synced);
        // A node still syncing has its mempool disabled.
        let syncing = node::NodeStatus {
            mempool_active: Some(false),
            ..node(true, 2000, 3)
        };
        assert_eq!(
            sync_state(t, &syncing, None, None).describe(),
            "node syncing: 1167 of about 2000"
        );
    }

    /// PLAN P61 (2): without peers, doctor says that the solo miner waits and why.
    #[test]
    fn no_peers_explains_that_the_miner_waits() {
        let c = peers_check(Network::Testnet, 0, true);
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(
            c.message.contains("the miner waits for peers"),
            "{}",
            c.message
        );
        assert!(c.fix.unwrap().contains("18533"));
        let c = peers_check(Network::Testnet, 0, false);
        assert_eq!(
            (c.status, c.message.as_str()),
            (CheckStatus::Warn, "no peers")
        );
        let c = peers_check(Network::Testnet, 3, true);
        assert_eq!((c.status, c.message.as_str()), (CheckStatus::Ok, "3 peers"));
        assert_eq!(
            peers_check(Network::Regtest, 0, true).status,
            CheckStatus::Skip
        );
    }

    /// Audit T6: extra release keys in `config.toml` warn, saying whether this build trusts
    /// them; none, no check.
    #[test]
    fn extra_release_keys_in_the_config_warn() {
        let mut c = Config::new(Network::Testnet);
        assert!(release_keys_check(&c).is_none());
        c.release.library_public_keys = vec!["RWQ…".into()];
        assert!(release_keys_check(&c).is_none());
        c.release.trusted_public_keys = vec!["RWQa".into(), "RWQb".into()];
        let ignored = release_keys_check_with(&c, false).unwrap();
        assert_eq!(
            (ignored.id, ignored.status),
            ("release_keys", CheckStatus::Warn)
        );
        assert_eq!(
            ignored.message,
            "config.toml lists 2 extra release signing keys (release.trusted_public_keys); this tcash ignores them and trusts only its built-in release key, but nobody should have added them"
        );
        assert_eq!(
            ignored.fix.as_deref(),
            Some(
                "remove release.trusted_public_keys from ~/.tcash/config.toml, and find out who added it"
            )
        );
        c.release.trusted_public_keys.pop();
        let trusted = release_keys_check_with(&c, true).unwrap();
        assert_eq!(trusted.status, CheckStatus::Warn);
        assert!(
            trusted
                .message
                .starts_with("config.toml lists 1 extra release signing key (")
                && trusted.message.contains("trusted by this test build"),
            "{}",
            trusted.message
        );
        // The real check matches this build.
        assert_eq!(
            release_keys_check(&c).unwrap().message,
            release_keys_check_with(&c, install::CONFIG_KEYS_TRUSTED)
                .unwrap()
                .message
        );
    }

    #[test]
    fn local_builds_are_ok_until_a_signed_release_exists() {
        let c = local_builds_check(4, false);
        assert_eq!((c.status, c.fix.as_deref()), (CheckStatus::Ok, None));
        assert!(
            c.message.contains("no signed release exists yet"),
            "{}",
            c.message
        );
        let c = local_builds_check(4, true);
        assert_eq!(c.status, CheckStatus::Warn);
        assert_eq!(
            c.fix.as_deref(),
            Some("to use the signed release instead, run: tcash install")
        );
    }

    #[test]
    fn the_node_is_synced_within_ten_blocks_of_the_estimate() {
        // Agent trial 2: `doctor` warned "syncing: 99.9%" (a block or two below zebrad's
        // estimate, which runs ahead while the next block is late) while `status` said synced.
        // Both now use `node_synced`: up to 10 blocks below the estimate is synced.
        let t = Network::Testnet;
        // A node that doesn't say whether its mempool is active: the 10-block rule alone.
        let quiet = |estimated: u64| node::NodeStatus {
            mempool_active: None,
            ..node(true, estimated, 3)
        };
        assert!(node_synced(t, &quiet(1167 + SYNCED_WITHIN_BLOCKS)));
        assert!(!node_synced(t, &quiet(1167 + SYNCED_WITHIN_BLOCKS + 1)));
        // An estimate below the tip (a clock behind) counts as synced.
        assert!(node_synced(t, &node(true, 1000, 3)));
        // No estimate: not synced.
        let mut n = node(true, 1167, 3);
        n.estimated_height = None;
        assert!(!node_synced(t, &n));
    }

    /// Audit S14: a late block (zebrad's clock-based estimate runs ahead of the tip) doesn't make
    /// a node with peers and an active mempool "not synced": a 250 s gap at 25 s spacing (11
    /// blocks, about weekly) used to fail `status --wait synced`. Peers stay required (audit
    /// T10), a node whose mempool isn't active gets only the 10-block rule, the gap is bounded,
    /// and a recovering wallet (audit T1) still keeps `synced` false.
    #[test]
    fn audit_s14_a_late_block_is_not_falling_behind() {
        let t = Network::Testnet;
        let gap = |blocks: u64| node(true, 1167 + blocks, 3);
        for blocks in [11, 20, LATE_BLOCK_WITHIN_BLOCKS] {
            assert!(node_synced(t, &gap(blocks)), "{blocks}");
        }
        assert!(!node_synced(t, &gap(LATE_BLOCK_WITHIN_BLOCKS + 1)));
        // Without a peer: never (T10), however recent the tip.
        for blocks in [0, 11] {
            let n = node::NodeStatus {
                peers: Some(0),
                ..gap(blocks)
            };
            assert!(!node_synced(t, &n));
            let n = node::NodeStatus { peers: None, ..n };
            assert!(!node_synced(t, &n));
        }
        // zebrad's mempool not active (still syncing this run) or not saying: 10 blocks.
        for mempool in [Some(false), None] {
            let n = node::NodeStatus {
                mempool_active: mempool,
                ..gap(11)
            };
            assert!(!node_synced(t, &n), "{mempool:?}");
        }
        // Mainnet alike; Regtest as before.
        assert!(node_synced(Network::Mainnet, &gap(30)));
        assert!(node_synced(Network::Regtest, &node(true, 5000, 0)));

        // `status`'s sync: synced, and it says why the estimate is ahead.
        let s = sync_state(t, &gap(11), Some(Some((Some(1167), Some(1167)))), None);
        assert!(s.synced && s.node_synced);
        assert_eq!(
            s.describe(),
            "node and wallet synced at 1167 (the network's next block is late: zebrad's estimate is 11 blocks ahead)"
        );
        // A restored wallet recovering its history: still not synced.
        let r = s.clone().with_recovering(Some(true));
        assert!(!r.synced && r.node_synced);
        assert!(
            r.describe().contains("wallet recovering"),
            "{}",
            r.describe()
        );
        // Too long without a block: not synced, and it says what that can mean.
        let s = sync_state(t, &gap(100), None, None);
        assert!(!s.synced);
        assert_eq!(
            s.describe(),
            "node at 1167, 100 blocks below zebrad's estimate of about 1267: no new block for a long time (catching up after a pause, cut off from the network, or the network has stalled)"
        );
    }

    /// FR1 (Linux first run): after a resync, `status --wait synced` said synced and `wallet
    /// send` 3 s later failed with zebrad's "mempool is disabled": synced now also needs the
    /// mempool.
    #[test]
    fn synced_needs_the_nodes_mempool() {
        let t = Network::Testnet;
        let mut n = node(true, 1168, 3);
        n.mempool_active = Some(false);
        for net in [t, Network::Regtest] {
            assert!(!node_synced(net, &n));
        }
        let s = sync_state(t, &n, Some(Some((Some(1167), Some(1167)))), None);
        assert!(!s.synced && !s.node_synced && s.wallet_synced == Some(true));
        assert_eq!(s.mempool_active, Some(false));
        assert_eq!(
            s.describe(),
            "node at 1167, finishing sync (not taking transactions yet)"
        );
        // Still behind: the height says so first.
        let mut behind = node(true, 2000, 3);
        behind.mempool_active = Some(false);
        assert_eq!(
            sync_state(t, &behind, None, None).describe(),
            "node syncing: 1167 of about 2000"
        );
        // A node that doesn't say isn't held back.
        n.mempool_active = None;
        assert!(node_synced(t, &n));
        n.mempool_active = Some(true);
        let s = sync_state(t, &n, None, None);
        assert!(s.synced && s.mempool_active == Some(true));
    }

    /// FR1: a wallet that has just started reports the tip a few seconds before it answers its
    /// balance: not synced until it does.
    #[test]
    fn synced_needs_the_wallets_balance() {
        let t = Network::Testnet;
        let n = node(true, 1167, 3);
        let w = Some(Some((Some(1167), Some(1167))));
        let s = sync_state(t, &n, w, Some(false));
        assert!(!s.synced && s.node_synced && s.wallet_synced == Some(true));
        assert_eq!(s.balance_ready, Some(false));
        assert_eq!(
            s.describe(),
            "node synced at 1167; wallet loading its balance"
        );
        assert!(sync_state(t, &n, w, Some(true)).synced);
        // Not known (no account yet): not held back.
        assert!(sync_state(t, &n, w, None).synced);
    }

    /// CLI UX1-3: `status --wait synced`'s progress line has the node's height against the
    /// estimate, the wallet's scan (or recovery) and the peers.
    #[test]
    fn ux1_the_wait_line_says_how_far_and_the_peers() {
        // A syncing zebrad has its mempool disabled.
        let mut n = node(true, 1500, 3);
        n.mempool_active = Some(false);
        let s = sync_state(
            Network::Testnet,
            &n,
            Some(Some((Some(1000), Some(1167)))),
            None,
        );
        assert_eq!(
            wait_line(20, Network::Testnet, &n, &s),
            "waiting for sync (20 s): node syncing: 1167 of about 1500; wallet syncing: 1000 of 1167; 3 peers"
        );
        let s = s.with_recovering(Some(true));
        assert_eq!(
            wait_line(30, Network::Testnet, &node(true, 1500, 1), &s),
            "waiting for sync (30 s): node syncing: 1167 of about 1500; wallet recovering the restored wallet's history: 1000 of 1167; 1 peer"
        );
        // Regtest has no peers to count; a node that doesn't say: unknown.
        let mut r = node(true, 1167, 0);
        let s = sync_state(Network::Regtest, &r, None, None);
        assert_eq!(
            wait_line(0, Network::Regtest, &r, &s),
            "waiting for sync (0 s): node synced at 1167"
        );
        r.peers = None;
        assert!(wait_line(0, Network::Testnet, &r, &s).ends_with("; peers unknown"));
    }

    #[test]
    fn waiting_for_a_stopped_node_fails_at_once() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let c = Config::new(Network::Regtest);
        let t0 = std::time::Instant::now();
        let e = wait_synced(
            &home,
            &c,
            std::time::Duration::from_secs(60),
            std::time::Duration::from_secs(1),
            |_, _| panic!("no progress without a node"),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::NotRunning);
        assert_eq!(e.hint.as_deref(), Some("run: tcash node start"));
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn a_phrase_file_left_behind_is_named_with_how_to_delete_it() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path().join("h"));
        let c = Config::new(Network::Testnet);
        let dir = home.wallet_dir(Network::Testnet);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(wallet::DB_FILE), "").unwrap();
        let phrase = d.path().join("my phrase.txt");
        std::fs::write(&phrase, "words").unwrap();
        let p = phrase.display().to_string();
        let mut state = WalletState {
            backup_confirmed_at: Some(1),
            phrase_files: vec![p.clone(), "/nonexistent/phrase.txt".into()],
            ..Default::default()
        };
        state.save(&home, Network::Testnet).unwrap();
        assert_eq!(state.phrase_files_left(), vec![p.clone()]);
        let get = || {
            doctor(&home, &c)
                .into_iter()
                .find(|c| c.id == "wallet_backup")
                .unwrap()
        };
        let w = get();
        assert_eq!(w.status, CheckStatus::Warn);
        assert_eq!(
            w.message,
            format!(
                "the recovery phrase's backup is confirmed, but the phrase is still in plain text in {p}"
            )
        );
        assert_eq!(
            w.fix.as_deref(),
            Some(format!("once it is written on paper, delete it: rm '{p}'").as_str())
        );
        std::fs::remove_file(&phrase).unwrap();
        assert!(state.phrase_files_left().is_empty());
        assert_eq!(get().status, CheckStatus::Ok);
        // Before the backup is confirmed: a reminder (PLAN P58: never a failure).
        state.backup_confirmed_at = None;
        state.save(&home, Network::Testnet).unwrap();
        assert_eq!(get().status, CheckStatus::Warn);
    }

    #[test]
    fn a_fresh_home_fails_the_right_checks() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let c = Config::new(Network::Regtest);
        let checks = doctor(&home, &c);
        let get = |id: &str| {
            checks
                .iter()
                .find(|c| c.id == id)
                .unwrap_or_else(|| panic!("{id}"))
                .clone()
        };
        assert_eq!(get("config").status, CheckStatus::Ok);
        assert_eq!(get("binaries").status, CheckStatus::Fail);
        assert!(get("binaries").fix.is_some());
        assert_eq!(get("node").status, CheckStatus::Warn);
        assert_eq!(get("sync").status, CheckStatus::Skip);
        assert_eq!(get("wallet").status, CheckStatus::Fail);
        assert!(matches!(
            get("disk").status,
            CheckStatus::Ok | CheckStatus::Warn | CheckStatus::Fail
        ));
        assert!(free_space(d.path()).is_some());
        // Ids are unique.
        let mut ids: Vec<_> = checks.iter().map(|c| c.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), checks.len());
    }

    #[test]
    fn gpu_check_fails_only_when_gpu_mining_is_on() {
        use crate::gpu::{Gpu, Nvidia};
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let mut c = Config::new(Network::Regtest);
        let ok_rt = |_: Option<&std::path::Path>| {
            crate::gpu::Cudart::Loadable("/usr/local/cuda/lib64/libcudart.so.12".into())
        };
        let nv = |cuda: &str| {
            Result::Ok(Some(Nvidia {
                gpus: vec![Gpu {
                    index: 0,
                    name: "NVIDIA GeForce GTX 1080".into(),
                    compute_cap: Some("6.1".into()),
                }],
                driver_version: Some("550.54.14".into()),
                cuda_version: Some(cuda.into()),
            }))
        };
        assert_eq!(
            gpu_check(&home, &c, Result::Ok(None), ok_rt).status,
            CheckStatus::Skip
        );
        let k = gpu_check(&home, &c, nv("12.4"), ok_rt);
        assert_eq!(k.status, CheckStatus::Ok);
        assert_eq!(k.fix.as_deref(), Some("run: tcash install --gpu"));
        assert!(k.message.contains("GTX 1080") && k.message.contains("CUDA 12.4"));
        assert_eq!(
            gpu_check(&home, &c, nv("11.8"), ok_rt).status,
            CheckStatus::Warn
        );
        c.mining.enabled = true;
        c.mining.backend = MiningBackend::Pool;
        c.mining.pool_url = Some("p:1".into());
        c.mining.gpu = true;
        assert_eq!(
            gpu_check(&home, &c, Result::Ok(None), ok_rt).status,
            CheckStatus::Fail
        );
        assert_eq!(
            gpu_check(&home, &c, nv("11.8"), ok_rt).status,
            CheckStatus::Fail
        );
        assert_eq!(
            gpu_check(&home, &c, nv("12.4"), ok_rt).status,
            CheckStatus::Fail,
            "not installed"
        );
        std::fs::create_dir_all(home.bin_dir()).unwrap();
        std::fs::write(home.bin(names::GPU_MINER_BIN), "").unwrap();
        assert_eq!(
            gpu_check(&home, &c, nv("12.4"), ok_rt).status,
            CheckStatus::Ok
        );

        let k = gpu_check(&home, &c, nv("12.4"), ok_rt);
        assert!(
            k.message
                .ends_with("; CUDA runtime /usr/local/cuda/lib64/libcudart.so.12"),
            "{}",
            k.message
        );
        // GPU1: a CUDA runtime older than the build's (from its file name) warns.
        #[cfg(unix)]
        {
            let real = d.path().join("libcudart.so.12.0.146");
            std::fs::write(&real, "").unwrap();
            let link = d.path().join(crate::gpu::CUDART);
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let k = gpu_check(&home, &c, nv("12.4"), |_| {
                crate::gpu::Cudart::Loadable(link.display().to_string())
            });
            assert_eq!(k.status, CheckStatus::Warn);
            assert!(
                k.message.ends_with(
                    "is 12.0, older than the 12.6 the GPU miner is built with (untested)"
                ),
                "{}",
                k.message
            );
            assert!(k.fix.unwrap().contains("cuda-cudart-12-6"));
        }
        // GPU1: the CUDA runtime is asked for the installed miner, and its absence fails GPU
        // mining (warns otherwise), with how to install it.
        let asked = std::cell::Cell::new(false);
        let missing = |p: Option<&std::path::Path>| {
            asked.set(p == Some(home.bin(names::GPU_MINER_BIN).as_path()));
            crate::gpu::Cudart::Missing
        };
        let k = gpu_check(&home, &c, nv("12.4"), missing);
        assert!(asked.get());
        assert_eq!(k.status, CheckStatus::Fail);
        assert!(
            k.message.ends_with(
                "; the GPU miner can't load the CUDA runtime (libcudart.so.12, CUDA 12.6 or newer)"
            ),
            "{}",
            k.message
        );
        assert!(k.fix.unwrap().contains("apt install cuda-cudart-12-6"));
        let not_found = |_: Option<&std::path::Path>| crate::gpu::Cudart::NotFound;
        assert_eq!(
            gpu_check(&home, &c, nv("12.4"), not_found).status,
            CheckStatus::Fail
        );
        let old_build = |_: Option<&std::path::Path>| crate::gpu::Cudart::NotUsed;
        assert_eq!(
            gpu_check(&home, &c, nv("12.4"), old_build).status,
            CheckStatus::Ok
        );
        c.mining.enabled = false;
        assert_eq!(
            gpu_check(&home, &c, nv("12.4"), not_found).status,
            CheckStatus::Warn
        );
        // Not installed yet: the runtime is looked for without a miner.
        std::fs::remove_file(home.bin(names::GPU_MINER_BIN)).unwrap();
        let k = gpu_check(&home, &c, nv("12.4"), |p| {
            assert_eq!(p, None);
            crate::gpu::Cudart::NotFound
        });
        assert_eq!(k.status, CheckStatus::Warn);
        assert!(
            k.message
                .contains("the GPU miner is not installed; the CUDA runtime (libcudart.so.12"),
            "{}",
            k.message
        );
        assert!(
            k.fix
                .unwrap()
                .starts_with("run: tcash install --gpu; and install the NVIDIA CUDA runtime")
        );
        c.mining.enabled = true;
        std::fs::write(home.bin(names::GPU_MINER_BIN), "").unwrap();

        // CLI2-12, GPU1: GPUs the miner doesn't support (older than Maxwell) are named, with what
        // to do.
        let with = |gpus: &[(&str, &str)]| {
            Result::Ok(Some(Nvidia {
                gpus: gpus
                    .iter()
                    .enumerate()
                    .map(|(i, (name, cap))| Gpu {
                        index: i as u32,
                        name: name.to_string(),
                        compute_cap: Some(cap.to_string()),
                    })
                    .collect(),
                driver_version: Some("550.54.14".into()),
                cuda_version: Some("12.4".into()),
            }))
        };
        let k = gpu_check(&home, &c, with(&[("Tesla K80", "3.7")]), ok_rt);
        assert_eq!(k.status, CheckStatus::Fail);
        assert!(
            k.message.contains(
                "; none can be used: not supported by the GPU miner: 0: Tesla K80 (compute 3.7)"
            ) && k.message.contains("compute capability 5.0 or newer"),
            "{}",
            k.message
        );
        assert_eq!(
            k.fix.as_deref(),
            Some(
                "mine on the CPU at the same pool: run: tcash mine start --pool stratum+tcp://p:1 --cpu 1; or solo: run: tcash mine start --solo"
            )
        );
        let k = gpu_check(
            &home,
            &c,
            with(&[("Tesla K80", "3.7"), ("NVIDIA GeForce RTX 3080", "8.6")]),
            ok_rt,
        );
        assert_eq!(k.status, CheckStatus::Warn);
        assert!(
            k.message
                .contains("not supported by the GPU miner: 0: Tesla K80")
                && !k.message.contains("supported by the GPU miner: 1")
        );
        c.mining.enabled = false;
        c.mining.pool_url = None;
        let k = gpu_check(&home, &c, with(&[("Tesla K40", "3.5")]), ok_rt);
        assert_eq!(k.status, CheckStatus::Warn);
        assert!(k.fix.unwrap().contains("--pool <URL> --cpu N"));
    }

    #[test]
    fn backup_check_is_a_reminder_on_every_network() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        // PLAN P58: no network gates the wallet on its backup; doctor reminds, never fails.
        for (n, want) in [
            (Network::Regtest, CheckStatus::Warn),
            (Network::Testnet, CheckStatus::Warn),
        ] {
            std::fs::create_dir_all(home.wallet_dir(n)).unwrap();
            std::fs::write(home.wallet_dir(n).join(wallet::DB_FILE), "").unwrap();
            let c = Config::new(n);
            let checks = doctor(&home, &c);
            assert_eq!(
                checks
                    .iter()
                    .find(|c| c.id == "wallet_backup")
                    .unwrap()
                    .status,
                want,
                "{n}"
            );
            WalletState {
                backup_confirmed_at: Some(1),
                ..Default::default()
            }
            .save(&home, n)
            .unwrap();
            let checks = doctor(&home, &c);
            assert_eq!(
                checks
                    .iter()
                    .find(|c| c.id == "wallet_backup")
                    .unwrap()
                    .status,
                CheckStatus::Ok
            );
        }
    }

    #[test]
    fn only_bad_work_counts_against_the_pool_miner() {
        let log = std::path::Path::new("/l/tcash-nheqminer-regtest.log");
        let stats = |accepted, rejected, stale, duplicate| pool::MinerStats {
            hashrate_sols: Some(25.0),
            iterations_per_sec: None,
            shares_accepted: accepted,
            shares_rejected: rejected,
            shares_stale: stale,
            shares_duplicate: duplicate,
        };
        // Some stale and duplicate shares are normal (the T25 run: 1 stale, 1 duplicate in ~670).
        let c = pool_miner_check("p:1", &stats(668, 0, 1, 1), log);
        assert_eq!(c.status, CheckStatus::Ok);
        assert_eq!(
            c.message,
            "mining at p:1: 25.0 Sol/s, 668 shares accepted, 0 rejected, 1 stale, 1 duplicate"
        );
        assert!(c.fix.is_none());
        // Too few shares to judge.
        assert_eq!(
            pool_miner_check("p:1", &stats(1, 1, 3, 0), log).status,
            CheckStatus::Ok
        );
        // Bad work warns, with where to see the pool's reasons.
        let c = pool_miner_check("p:1", &stats(18, 2, 0, 0), log);
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(
            c.message
                .ends_with("rejected 10% of the shares as bad work"),
            "{}",
            c.message
        );
        assert!(c.fix.unwrap().contains("/l/tcash-nheqminer-regtest.log"));
        assert_eq!(
            pool_miner_check("p:1", &stats(19, 1, 0, 0), log).status,
            CheckStatus::Ok
        );
        // A high stale rate warns with its own hint; up to 25% doesn't.
        let c = pool_miner_check("p:1", &stats(7, 0, 3, 0), log);
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(
            c.message.contains("30% of the shares were stale"),
            "{}",
            c.message
        );
        assert!(c.fix.unwrap().contains("closer"));
        assert_eq!(
            pool_miner_check("p:1", &stats(15, 0, 5, 0), log).status,
            CheckStatus::Ok
        );
        // Duplicates never warn.
        assert_eq!(
            pool_miner_check("p:1", &stats(5, 0, 0, 5), log).status,
            CheckStatus::Ok
        );
    }

    #[test]
    fn status_of_a_fresh_home() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let s = status(&home, &Config::new(Network::Regtest));
        assert!(s.installed.is_none() && !s.node.process.running && !s.wallet.exists);
        assert!(s.mining.is_some_and(|m| !m.enabled));
    }
}
