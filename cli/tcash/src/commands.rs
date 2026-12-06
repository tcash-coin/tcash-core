//! Command handlers: run the core, and turn its reports into output.

use std::io::IsTerminal;
use std::path::PathBuf;

use serde_json::json;
use tcash_core::config::Config;
use tcash_core::doctor::{self, CheckStatus};
use tcash_core::fsutil::{self, DirLock};
use tcash_core::install::{self, Source};
use tcash_core::mining;
use tcash_core::node::{self, Component};
use tcash_core::process::StopOutcome;
use tcash_core::setup::{self, WalletInitState, WalletPlan};
use tcash_core::wallet::{self, AddressKind, SeedSource};
use tcash_core::{Error, ErrorCode, Home, Network, names};
use zeroize::Zeroizing;

use crate::output::{Done, Ui, coins};
use crate::{AddressKindArg, LogComponent, MineCmd, MineWaitFor, NodeCmd, WalletCmd};

fn backup_instructions() -> String {
    // PLAN P58: no network gates the wallet on the backup; it is a reminder until confirmed.
    format!(
        "Your recovery phrase (24 words) is the only way to recover your coins: write it down on \
         paper and keep it safe and private.\nView your recovery phrase any time: {} (on your own \
         terminal only)\nOnce it is written down: {} (without a terminal: --backup-confirmed)",
        names::cmd("wallet backup --show"),
        names::cmd("wallet backup --confirm")
    )
}

/// Whether the wallet's recovery phrase backup is confirmed: `None` without a wallet.
fn backup_confirmed(home: &Home, n: Network) -> Option<bool> {
    wallet::exists(home, n).then(|| {
        wallet::WalletState::load(home, n)
            .map(|s| s.backup_confirmed_at.is_some())
            .unwrap_or(false)
    })
}

/// The reminder `status` and `mine start` keep showing until the backup is confirmed (PLAN P58:
/// a reminder, not a gate; [`wallet::WalletState::backup_reminder`]). `None` without a wallet or
/// once confirmed.
fn backup_reminder(home: &Home, n: Network) -> Option<String> {
    if !wallet::exists(home, n) {
        return None;
    }
    wallet::WalletState::load(home, n)
        .unwrap_or_default()
        .backup_reminder()
}

/// Whether `wallet backup --to-file` exported the recovery phrase.
fn phrase_exported(home: &Home, n: Network) -> bool {
    wallet::WalletState::load(home, n).is_ok_and(|s| !s.phrase_files.is_empty())
}

/// After `node reset`, what to do about a wallet that may have scanned a chain of the node's own
/// (PLAN P61 (2)). `node reset` keeps the wallet as it is: a wallet that only ever scanned the
/// network's chain resumes by itself once the node has synced again.
fn reset_wallet_warning(home: &Home, n: Network) -> String {
    format!(
        "the wallet was kept as it is. If this node mined or synced a chain of its own (it had no peers, or the balance isn't on the explorer), the wallet scanned that chain and its balance isn't real: once the node has synced the network's chain, the wallet can stop (its log, {}, says its chain history diverges from the best chain). Then rebuild it from its recovery phrase, with the same addresses: view the phrase on your own terminal ({}) and write it down, run {}, move {} aside (keep it), then run {}. A wallet that only scanned the network's chain needs nothing",
        names::cmd("node logs --component wallet"),
        names::cmd("wallet backup --show"),
        names::cmd("node stop"),
        home.wallet_dir(n).display(),
        names::cmd(&format!(
            "init --restore --phrase-file <FILE> --network {}",
            n.as_str()
        ))
    )
}

/// Until the release key exists, a note that `install` takes local builds.
fn no_release_note() -> String {
    if names::RELEASE_PUBLIC_KEYS.is_empty() {
        format!(
            " No release is signed yet: build the binaries with {} (in the source tree), then run '{}'.",
            install::BUILD_SCRIPT,
            names::cmd("install --from-dir <DIR>")
        )
    } else {
        String::new()
    }
}

fn wallet_text(network: Network, w: &WalletInitState) -> String {
    match w {
        WalletInitState::PendingInit => format!(
            "Next, '{}' creates your wallet ({}).",
            names::cmd("init"),
            network.display_name()
        ),
        WalletInitState::PendingInstall => format!(
            "The wallet will be created by '{}'.{}",
            names::cmd("install"),
            no_release_note()
        ),
        WalletInitState::PendingRestore => format!(
            "Install the binaries first ('{}'), then run '{}' again.",
            names::cmd("install"),
            names::cmd("init --restore")
        ),
        WalletInitState::Existing => "The existing wallet was kept.".into(),
        WalletInitState::Created(c) if c.restored => {
            format!("Wallet restored in {}.", c.wallet_dir)
        }
        WalletInitState::Created(c) => {
            format!(
                "Wallet created in {}: ready to receive and mine.\n\n{}",
                c.wallet_dir,
                backup_instructions()
            )
        }
    }
}

pub fn init(
    ui: &Ui,
    home: &Home,
    network: Network,
    restore: bool,
    file: Option<PathBuf>,
) -> Result<Done, Error> {
    let plan = if !restore {
        WalletPlan::Generate
    } else if let Some(path) = file {
        // One pre-sized zeroizing buffer for the text, one for the words: no copy left behind.
        let text = if path.as_os_str() == "-" {
            wallet::read_phrase_text(std::io::stdin().lock())
        } else {
            std::fs::File::open(&path).and_then(wallet::read_phrase_text)
        }
        .map_err(|e| Error::io(path.display(), e))?;
        // Lines starting with '#' are comments (as `wallet backup --to-file` writes them).
        let phrase = wallet::phrase_words(&text);
        drop(text);
        wallet::check_phrase(&phrase)?;
        WalletPlan::Restore(SeedSource::Restore(phrase))
    } else if ui.interactive {
        WalletPlan::Restore(SeedSource::RestoreOnTerminal)
    } else {
        return Err(Error::new(
            ErrorCode::Usage,
            "--restore without a terminal needs the phrase in a file",
        )
        .hint(format!(
            "write the phrase into a new private file, then run: {}",
            names::cmd("init --restore --phrase-file <FILE>")
        )));
    };
    let r = setup::init(home, network, plan)?;
    let text = format!(
        "Initialized {} for {}.\n{}\n\nNext:\n  {}",
        r.home,
        network.display_name(),
        wallet_text(network, &r.wallet),
        r.next_steps.join("\n  ")
    );
    Ok(Done::new(r, text))
}

/// `config.toml`, or before `tcash init` (`install` first, as the one-line installer does, PLAN
/// P57) the default network's config, unsaved; the flag says whether the data directory is
/// initialized.
fn config_or_default(home: &Home) -> Result<(Config, bool), Error> {
    match Config::load(home) {
        Ok(c) => Ok((c, true)),
        Err(e) if e.code == ErrorCode::NotInitialized && !home.config_file().exists() => {
            Ok((Config::new(Network::DEFAULT), false))
        }
        Err(e) => Err(e),
    }
}

pub fn release_source(
    home: &Home,
    url: Option<String>,
    version: Option<String>,
    allow_downgrade: bool,
) -> Result<Source, Error> {
    let (config, _) = config_or_default(home)?;
    let url =
        url.or(config.release.url)
            .unwrap_or_else(|| match &version {
                Some(v) => names::DEFAULT_RELEASE_URL
                    .replace("latest/download/", &format!("download/{v}/")),
                None => names::DEFAULT_RELEASE_URL.to_string(),
            });
    install::check_release_url(&url)?;
    Ok(Source::Release {
        url,
        version,
        allow_downgrade,
    })
}

/// macOS (PLAN P48): says that the verified binaries were freed of the quarantine attribute, or
/// warns about local builds that still carry it.
fn quarantine_text(
    home: &Home,
    q: Option<&install::QuarantineReport>,
    text: &mut String,
    warnings: &mut Vec<String>,
) {
    let Some(q) = q else { return };
    if q.cleared {
        text.push_str(&format!(
            "\nmacOS: removed the quarantine attribute ({}) from the binaries verified against the signed SHA256SUMS{}, so macOS runs them although they aren't signed by an Apple developer ID.",
            names::MACOS_QUARANTINE_ATTR,
            if q.removed_from.is_empty() {
                " (none had it)".to_string()
            } else {
                format!(": {}", q.removed_from.join(", "))
            }
        ));
    }
    for name in &q.left_on {
        warnings.push(format!(
            "{name} is a local build with the macOS quarantine attribute, so macOS won't run it: it isn't signature-verified, so {} left it; once you trust it, run: xattr -d {} {}",
            names::CLI,
            names::MACOS_QUARANTINE_ATTR,
            home.bin(name).display()
        ));
    }
}

pub fn install(ui: &Ui, home: &Home, source: Source, gpu: bool) -> Result<Done, Error> {
    let (config, initialized) = config_or_default(home)?;
    let _lock = DirLock::acquire(&home.lock_file())?;
    ui.progress("installing…");
    let r = install::install(home, &config, &source)?;
    let mut warnings = vec![];
    if !r.signature_verified {
        warnings.push("installed local builds: not signature-verified".to_string());
    }
    if let (true, Some(k)) = (
        matches!(source, Source::Release { .. }),
        install::test_release_key(),
    ) {
        warnings.push(format!(
            "{}=1: also trusting the test release key {k} from {} (for tests only)",
            names::INSTALL_TEST_ENV,
            names::INSTALL_TEST_PUBKEY_ENV
        ));
    }
    if r.changed && node::zebrad(home, &config).running().is_some() {
        warnings.push(format!(
            "the node is running the previous binaries: restart it: {}, then {}",
            names::cmd("node stop"),
            names::cmd("node start")
        ));
    }
    // Before `init` there is no network or wallet to set up yet: `init` creates the wallet.
    let wallet = if initialized {
        setup::complete_after_install(home, &config)?
    } else {
        WalletInitState::PendingInit
    };
    // A wallet started before this install keeps its old settings and binary until it restarts
    // (e.g. the backup gate before PLAN P58): restart it now.
    let wallet_restarted = initialized
        && wallet::exists(home, config.network)
        && wallet::restart_if_outdated(home, &config)?;
    let what = r
        .release_version
        .clone()
        .unwrap_or_else(|| "local builds".into());
    let mut text = if r.changed {
        format!("Installed {what} into {}.", home.bin_dir().display())
    } else {
        format!("{what} is already installed; nothing changed.")
    };
    quarantine_text(home, r.macos_quarantine.as_ref(), &mut text, &mut warnings);
    if wallet_restarted {
        text.push_str("\nThe running wallet was restarted with the installed version's settings.");
    }
    if !matches!(wallet, WalletInitState::Existing) {
        text.push_str(&format!("\n{}", wallet_text(config.network, &wallet)));
    }
    let next = setup::next_steps(&config, &wallet);
    let mut data = serde_json::to_value(&r).expect("serializes");
    data["wallet"] = serde_json::to_value(&wallet).expect("serializes");
    data["next_steps"] = json!(next);
    data["wallet_restarted"] = json!(wallet_restarted);
    data["gpu"] = serde_json::Value::Null;
    // Once installed, the GPU package follows every install and update of the release.
    if gpu || install::gpu_manifest_file(home).exists() {
        ui.progress("installing the GPU miner…");
        let g = match install::install_gpu(home, &config, &source) {
            Ok(g) => g,
            Err(e) if gpu => return Err(e),
            // Not asked for this time: the main install stands; say why the GPU miner didn't follow.
            Err(e) => {
                warnings.push(format!("the GPU miner was not updated: {}", e.message));
                return Ok(Done {
                    data,
                    text,
                    warnings,
                    failure: None,
                });
            }
        };
        if !g.signature_verified {
            warnings.push("installed a local GPU miner build: not signature-verified".to_string());
        }
        warnings.push(format!(
            "{} is GPL-3.0 (its CUDA solver cuda_djezo): you may share it under the GPL; the release notes name its source",
            names::GPU_MINER_BIN
        ));
        quarantine_text(home, g.macos_quarantine.as_ref(), &mut text, &mut warnings);
        text.push_str(&format!(
            "\n{} {} into {}.",
            names::GPU_MINER_BIN,
            if g.changed {
                "installed"
            } else {
                "is already installed"
            },
            home.bin_dir().display()
        ));
        data["gpu"] = serde_json::to_value(&g).expect("serializes");
    }
    Ok(Done {
        data,
        text,
        warnings,
        failure: None,
    })
}

pub fn node(ui: &Ui, home: &Home, c: NodeCmd) -> Result<Done, Error> {
    let config = Config::load(home)?;
    match c {
        NodeCmd::Start => {
            let _lock = DirLock::acquire(&home.lock_file())?;
            ui.progress("starting the node…");
            let r = start_all(ui, home, &config)?;
            Ok(r)
        }
        NodeCmd::Stop => {
            let _lock = DirLock::acquire(&home.lock_file())?;
            let w = wallet::stop(home, config.network)?;
            let z = node::stop_zebrad(home, &config)?;
            let text = match z {
                StopOutcome::NotRunning => "The node was not running.",
                _ => "Node stopped.",
            };
            let mut warnings = vec![];
            if mining::pool_miner_running(home, &config) {
                warnings.push(format!(
                    "the pool miner keeps running (it doesn't need the node); to stop it, run: {}",
                    names::cmd("mine stop")
                ));
            }
            Ok(Done::new(
                json!({"network": config.network, "node": z, "wallet": w}),
                text,
            )
            .warn(warnings))
        }
        NodeCmd::Status => {
            let s = node::status(home, &config);
            let w = node::ProcessState::of(&wallet::process(home, config.network), false);
            let text = if !s.process.running {
                format!("Node: stopped ({}).", config.network.display_name())
            } else {
                format!(
                    "Node: running (pid {}), {}, height {} of about {} ({}), {} peers\nWallet: {}",
                    s.process.pid.unwrap_or(0),
                    config.network.display_name(),
                    s.blocks.map(|b| b.to_string()).unwrap_or("?".into()),
                    s.estimated_height
                        .map(|b| b.to_string())
                        .unwrap_or("?".into()),
                    if doctor::node_synced(config.network, &s) {
                        "synced"
                    } else {
                        "syncing"
                    },
                    s.peers.map(|b| b.to_string()).unwrap_or("?".into()),
                    if w.running { "running" } else { "stopped" }
                )
            };
            let mut data = serde_json::to_value(&s).expect("serializes");
            data["wallet"] = serde_json::to_value(&w).expect("serializes");
            data["synced"] = doctor::node_synced(config.network, &s).into();
            Ok(Done {
                data,
                text,
                warnings: vec![],
                failure: None,
            })
        }
        NodeCmd::Reset => {
            ui.confirm(&format!(
                "Delete the {} chain this node has stored ({}) and sync it again from the network? The wallet and config.toml are kept.",
                config.network.display_name(),
                home.node_state_dir(config.network).display()
            ))?;
            let _lock = DirLock::acquire(&home.lock_file())?;
            ui.progress("stopping the node and the wallet…");
            let r = node::reset(home, &config)?;
            let mut text = if r.removed {
                format!(
                    "Node state deleted ({}). The node and the wallet are stopped.",
                    r.state_dir
                )
            } else {
                "The node had no stored chain: nothing to delete. The node and the wallet are stopped."
                    .to_string()
            };
            text.push_str(&format!(
                "\nNext: {} (it syncs the chain again; check it has peers: {})",
                names::cmd("node start"),
                names::cmd("doctor")
            ));
            let mut warnings = vec![];
            if r.wallet_exists {
                warnings.push(reset_wallet_warning(home, config.network));
            }
            let mut data = serde_json::to_value(&r).expect("serializes");
            data["next_steps"] = json!([names::cmd("node start")]);
            Ok(Done::new(data, text).warn(warnings))
        }
        NodeCmd::Logs { lines, component } => {
            let c = match component {
                LogComponent::Node => Component::Node,
                LogComponent::Wallet => Component::Wallet,
            };
            let (path, lines) = node::logs(home, &config, c, lines)?;
            let text = lines.join("\n");
            Ok(Done::new(
                json!({"component": c, "log_file": path, "lines": lines}),
                text,
            ))
        }
    }
}

/// Starts zebrad and, if a wallet exists, the wallet.
pub fn start_all(ui: &Ui, home: &Home, config: &Config) -> Result<Done, Error> {
    let mut warnings = vec![];
    let miner = mining::solo_address(home, config)?;
    if config.mining.enabled && mining::configured_address(home, config)?.is_none() {
        warnings.push(format!(
            "mining is on but has no address yet: run: {}",
            names::cmd("mine start")
        ));
    }
    let z = node::start_zebrad(home, config, miner.as_ref().map(|(a, _)| a.as_str()))?;
    let w = if wallet::exists(home, config.network) {
        ui.progress("starting the wallet…");
        Some(wallet::start(home, config)?)
    } else {
        None
    };
    // Pool mining resumes with the node (it doesn't need it, but this is "start everything").
    // A miner that can't resume (uninstalled, no driver) doesn't stop the node from starting.
    let pool_miner = match mining::resume(home, config) {
        Ok(p) => p,
        Err(e) => {
            warnings.push(format!(
                "pool mining did not resume: {}{}",
                e.message,
                e.hint.map(|h| format!(" ({h})")).unwrap_or_default()
            ));
            None
        }
    };
    let text = format!(
        "{} on {} (pid {}).{}{}",
        if z.changed {
            "Node started"
        } else {
            "Node already running"
        },
        config.network.display_name(),
        z.pid.unwrap_or(0),
        match &w {
            Some(w) => format!(
                " Wallet {} (pid {}).",
                if w.changed {
                    "started"
                } else {
                    "already running"
                },
                w.pid.unwrap_or(0)
            ),
            None => " No wallet yet.".into(),
        },
        match &pool_miner {
            Some(p) => format!(" Pool miner running (pid {}).", p.pid.unwrap_or(0)),
            None => String::new(),
        }
    );
    Ok(Done::new(
        json!({"network": config.network, "node": z, "wallet": w,
               "mining": miner.is_some() || pool_miner.is_some(), "pool_miner": pool_miner}),
        text,
    )
    .warn(warnings))
}

pub fn wallet(ui: &Ui, home: &Home, c: WalletCmd) -> Result<Done, Error> {
    let config = Config::load(home)?;
    match c {
        WalletCmd::Address { kind, pq3, new } => {
            let kind = match (pq3, kind) {
                (true, _) | (false, AddressKindArg::Pq) => AddressKind::Pq,
                (false, AddressKindArg::Ironwood) => AddressKind::Ironwood,
                (false, AddressKindArg::Unified) => AddressKind::Unified,
            };
            let r = wallet::address(home, &config, kind, new)?;
            let text = r.address.clone();
            Ok(Done::new(r, text))
        }
        WalletCmd::Balance => {
            let mut b = wallet::balance(home, &config)?;
            let mut warnings = std::mem::take(&mut b.warnings);
            if b.recovering {
                warnings.insert(
                    0,
                    format!(
                        "the wallet is recovering the restored wallet's history (scanned {} of the node's {}): it scans the chain from its start for earlier payments, so the amounts are incomplete until it is done; to wait for it, run: {}",
                        b.wallet_height.map(|h| h.to_string()).unwrap_or("?".into()),
                        b.node_height.map(|h| h.to_string()).unwrap_or("?".into()),
                        names::cmd("status --wait synced --timeout 3600")
                    ),
                );
            } else if !b.wallet_scanned_to_tip() {
                warnings.insert(
                    0,
                    format!(
                        "the wallet is still syncing (height {} of the node's {}): the amounts are what it has scanned so far, and recently mined or received coins may not show yet; to wait for it, run: {}",
                        b.wallet_height.map(|h| h.to_string()).unwrap_or("?".into()),
                        b.node_height.map(|h| h.to_string()).unwrap_or("?".into()),
                        names::cmd("status --wait synced --timeout 600")
                    ),
                );
            } else if !b.node_synced {
                warnings.insert(
                    0,
                    format!(
                        "the node is still catching up with the network: the amounts are complete only up to its height {}; to wait for it, run: {}",
                        b.node_height.map(|h| h.to_string()).unwrap_or("?".into()),
                        names::cmd("status --wait synced --timeout 600")
                    ),
                );
            }
            let mut text = format!(
                "Spendable: {}\nPending:   {}",
                coins(b.spendable_zat),
                coins(b.pending_zat)
            );
            if b.immature_coinbase_zat > 0 {
                text.push_str(&format!(
                    "\n  of which mined, spendable after {} confirmations: {}",
                    wallet::COINBASE_MATURITY,
                    coins(b.immature_coinbase_zat)
                ));
            }
            for (pool, p) in &b.pools {
                text.push_str(&format!(
                    "\n  {pool:<12} {} spendable, {} pending",
                    coins(p.spendable_zat),
                    coins(p.pending_zat)
                ));
            }
            if b.recovering {
                text.push_str(&format!(
                    "\n(recovering the restored wallet's history: {} of {}; amounts incomplete)",
                    b.wallet_height.map(|h| h.to_string()).unwrap_or("?".into()),
                    b.node_height.map(|h| h.to_string()).unwrap_or("?".into())
                ));
            } else if !b.wallet_scanned_to_tip() {
                text.push_str(&format!(
                    "\n(the wallet is still syncing: {} of {})",
                    b.wallet_height.map(|h| h.to_string()).unwrap_or("?".into()),
                    b.node_height.map(|h| h.to_string()).unwrap_or("?".into())
                ));
            }
            Ok(Done::new(b, text).warn(warnings))
        }
        WalletCmd::Send { to, amount, memo } => {
            let zat = wallet::parse_amount(&amount)?;
            let kind = config.network.classify_address(&to)?;
            let public = if kind.is_transparent() {
                " (a transparent address: the amount will be public)"
            } else {
                ""
            };
            ui.confirm(&format!("Send {} to {to}{public}?", coins(zat)))?;
            // Nothing else (a backup that restarts the wallet, `mine start`, `node stop`) may
            // interrupt the payment while the wallet builds it (audit FC-20).
            let _lock = DirLock::acquire(&home.lock_file())?;
            wallet::wait_node_mempool(home, &config, "sent", || {
                ui.progress("the node is finishing sync: waiting for it to take transactions…")
            })?;
            ui.progress("building the transaction (this can take a minute)…");
            let p = wallet::send(home, &config, &to, zat, memo.as_deref())?;
            let text = format!("Sent {}: transaction {}", coins(zat), p.txid);
            Ok(Done::new(
                json!({"txid": p.txid, "operation_id": p.operation_id, "to": to, "amount_zat": zat}),
                text,
            ))
        }
        WalletCmd::Shield => {
            let _lock = DirLock::acquire(&home.lock_file())?;
            wallet::wait_node_mempool(home, &config, "shielded", || {
                ui.progress("the node is finishing sync: waiting for it to take transactions…")
            })?;
            ui.progress("shielding (this can take a minute)…");
            let ps = wallet::shield(home, &config)?;
            let text = ps
                .iter()
                .map(|p| format!("Shielded into Ironwood: transaction {}", p.txid))
                .collect::<Vec<_>>()
                .join("\n");
            // `txid`/`operation_id`: the first transaction (step 1's fields); all in `transactions`.
            Ok(Done::new(
                json!({"txid": ps[0].txid, "operation_id": ps[0].operation_id, "transactions": ps}),
                text,
            ))
        }
        WalletCmd::Operations { id } => {
            let ops = wallet::operations(home, &config, id.as_deref())?;
            let text = if ops.is_empty() {
                match &id {
                    Some(id) => format!(
                        "The wallet has no operation {id} (it forgets them when it restarts): '{}' shows whether a payment left.",
                        names::cmd("wallet balance")
                    ),
                    None => "The wallet has no operations since it started.".to_string(),
                }
            } else {
                ops.iter()
                    .map(|o| {
                        format!(
                            "{}  {}  {}{}",
                            o.operation_id,
                            o.method.as_deref().unwrap_or("?"),
                            o.status,
                            o.txid
                                .as_deref()
                                .map(|t| format!("  transaction {t}"))
                                .or(o.error.as_deref().map(|e| format!("  {e}")))
                                .unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Done::new(json!({ "operations": ops }), text))
        }
        WalletCmd::Backup {
            show,
            to_file,
            confirm,
            backup_confirmed,
            db,
            db_dir,
        } => backup(
            ui,
            home,
            &config,
            show,
            to_file,
            (confirm || backup_confirmed).then_some(backup_confirmed),
            db.then_some(db_dir),
        ),
    }
}

/// Records that the recovery phrase was revealed (audit FC-31 (a)).
fn mark_phrase_revealed(home: &Home, n: Network) -> Result<(), Error> {
    let mut state = wallet::WalletState::load(home, n)?;
    state.phrase_revealed_at = Some(tcash_core::now());
    state.save(home, n)
}

fn backup(
    ui: &Ui,
    home: &Home,
    config: &Config,
    show: bool,
    to_file: Option<PathBuf>,
    // `Some(stated)`: confirm the backup; `stated`: `--backup-confirmed` was given.
    confirm: Option<bool>,
    db: Option<Option<PathBuf>>,
) -> Result<Done, Error> {
    let n = config.network;
    if show {
        // stdout too: `--show > file` would write the phrase into a file (audit FC-31 (b)).
        if ui.json || !ui.interactive || !std::io::stdout().is_terminal() {
            return Err(Error::new(
                ErrorCode::Usage,
                "the recovery phrase is shown only on a terminal, never in JSON",
            )
            .hint(format!(
                "the person runs it on their own terminal; or write it into a new private file: {}",
                names::cmd("wallet backup --to-file <FILE>")
            )));
        }
        // Revealing restarts the wallet: not in the middle of a payment (audit FC-20).
        let _lock = DirLock::acquire(&home.lock_file())?;
        let phrase = wallet::reveal_mnemonic(home, config)?;
        mark_phrase_revealed(home, n)?;
        let words: Vec<&str> = phrase.split_whitespace().collect();
        let mut text = String::from(
            "Your recovery phrase (write it down; never share it, never type it into a website):\n\n",
        );
        for (i, w) in words.iter().enumerate() {
            text.push_str(&format!(
                "{:>4}. {:<10}{}",
                i + 1,
                w,
                if i % 4 == 3 { "\n" } else { "" }
            ));
        }
        text.push_str(&format!(
            "\nThen run: {} wallet backup --confirm",
            names::CLI
        ));
        return Ok(Done {
            data: json!({"shown": true}),
            text,
            warnings: vec![],
            failure: None,
        });
    }
    if let Some(path) = to_file {
        let _lock = DirLock::acquire(&home.lock_file())?;
        let phrase = wallet::reveal_mnemonic(home, config)?;
        let body = Zeroizing::new(format!(
            "# {} recovery phrase. Lines starting with # are ignored by '{} init --restore'.\n{}\n",
            n.display_name(),
            names::CLI,
            phrase.as_str()
        ));
        fsutil::write_new_private(&path, body.as_bytes())?;
        // Remembered, so `wallet backup` and `doctor` can say while it is still there.
        let abs = std::fs::canonicalize(&path).unwrap_or(path.clone());
        let mut state = wallet::WalletState::load(home, n)?;
        let abs_text = abs.display().to_string();
        if !state.phrase_files.contains(&abs_text) {
            state.phrase_files.push(abs_text);
        }
        state.phrase_revealed_at = Some(tcash_core::now());
        state.save(home, n)?;
        let text = format!(
            "Wrote the recovery phrase to {} (readable only by you). Copy it onto paper, then delete the file and run '{} wallet backup --confirm'.",
            path.display(),
            names::CLI
        );
        return Ok(Done::new(json!({"file": path}), text).warn([
            "the file holds your recovery phrase in plain text: delete it once it is written down"
                .to_string(),
        ]));
    }
    if let Some(stated) = confirm {
        let state = wallet::WalletState::load(home, n)?;
        if state.backup_confirmed_at.is_none() {
            // PLAN-ONBOARDING §9.4: `--yes` never answers this; only an explicit statement does.
            if stated {
                // Nobody can have written down a phrase that was never shown (audit FC-31 (a)).
                if state.phrase_revealed_at.is_none() && !state.restored {
                    return Err(Error::new(
                        ErrorCode::ConfirmationRequired,
                        "the recovery phrase was never shown or written out, so it can't have been written down",
                    )
                    .hint(format!(
                        "the person runs on their own terminal: {} (or: {}), writes it down, then run: {}",
                        names::cmd("wallet backup --show"),
                        names::cmd("wallet backup --to-file <FILE>"),
                        names::cmd("wallet backup --confirm --backup-confirmed")
                    )));
                }
                let _lock = DirLock::acquire(&home.lock_file())?;
                wallet::confirm_backup_automatically(home, config)?;
            } else if ui.interactive {
                let _lock = DirLock::acquire(&home.lock_file())?;
                wallet::confirm_backup_on_terminal(home, config)?;
            } else {
                return Err(Error::new(
                    ErrorCode::ConfirmationRequired,
                    "confirming the seed's backup without a terminal needs --backup-confirmed",
                )
                .hint(wallet::backup_hint()));
            }
        }
    }
    if let Some(dir) = db {
        let path = wallet::backup_db(home, config, dir.as_deref())?;
        let identity = home.wallet_dir(n).join(wallet::IDENTITY_FILE);
        let text = format!(
            "Wallet database written to {}.\nIt needs the identity file {} to be usable: keep a copy of both, safely.",
            path.display(),
            identity.display()
        );
        return Ok(Done::new(
            json!({"db_backup": path, "identity_file": identity}),
            text,
        ));
    }
    let s = wallet::WalletState::load(home, n)?;
    if !wallet::exists(home, n) {
        return Err(
            Error::new(ErrorCode::NotInitialized, "there is no wallet yet")
                .hint(install::install_hint()),
        );
    }
    let left = s.phrase_files_left();
    let mut text = match s.backup_confirmed_at {
        Some(_) => "The recovery phrase's backup is confirmed.".to_string(),
        None => backup_instructions(),
    };
    let mut warnings = vec![];
    if !left.is_empty() {
        let w = phrase_files_warning(&left);
        text.push_str(&format!("\n{w}"));
        warnings.push(w);
    }
    Ok(Done::new(
        json!({
            "seed_fingerprint": s.seed_fingerprint,
            "backup_confirmed": s.backup_confirmed_at.is_some(),
            "backup_confirmed_at": s.backup_confirmed_at,
            "backup_required_for_addresses": wallet::requires_backup(n),
            "last_db_backup": s.last_db_backup.as_ref().map(|(t, p)| json!({"at": t, "file": p})),
            "phrase_files_left": left,
        }),
        text,
    )
    .warn(warnings))
}

/// The warning for recovery phrase files `wallet backup --to-file` wrote that are still there.
fn phrase_files_warning(left: &[String]) -> String {
    format!(
        "the recovery phrase is still in plain text in {}: once it is written on paper, delete {}: rm {}",
        left.join(", "),
        if left.len() == 1 { "it" } else { "them" },
        left.iter()
            .map(|p| fsutil::shell_quote(p))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

pub fn mine(ui: &Ui, home: &Home, c: MineCmd) -> Result<Done, Error> {
    let mut config = Config::load(home)?;
    let network = config.network;
    let describe = |r: &mining::MiningReport| {
        let pool = match &r.pool {
            Some(p) => format!(
                "\nPool: {} as {}, {} miner{}\nHash rate: {}, shares accepted {}, rejected {}, stale {}, duplicate {}",
                p.url,
                p.worker,
                p.solver.to_uppercase(),
                if p.gpu_devices.is_empty() {
                    String::new()
                } else {
                    format!(" (GPUs {:?})", p.gpu_devices)
                },
                p.stats
                    .hashrate_sols
                    .map(|h| format!("{h:.1} Sol/s"))
                    .unwrap_or("not measured yet".into()),
                p.stats.shares_accepted,
                p.stats.shares_rejected,
                p.stats.shares_stale,
                p.stats.shares_duplicate
            ),
            None => String::new(),
        };
        let now = tcash_core::now();
        let ago = |t: u64| format!("{} min ago", now.saturating_sub(t) / 60);
        let solo = match (
            r.mining_since,
            r.last_block_mined_at,
            r.last_block_mined_height,
        ) {
            (Some(since), last, height) => format!(
                "\nMiner started {}; last block mined: {}",
                ago(since),
                match (last, height) {
                    (Some(t), Some(h)) => format!("height {h}, {}", ago(t)),
                    (Some(t), None) => ago(t),
                    _ => "none yet".into(),
                }
            ),
            (None, _, _) => String::new(),
        };
        let hashing = r.hashing(now).map(|h| format!("\n{h}")).unwrap_or_default();
        format!(
            "{}{}\nAddress: {}\nHeight: {}, blocks mined since the node started: {}{solo}{hashing}{pool}",
            // CLI UX1-2: one summary line first.
            r.summary(network),
            match &r.node_restart_reason {
                Some(why) => format!("\n({why})"),
                None => String::new(),
            },
            r.address.as_deref().unwrap_or("-"),
            r.blocks.map(|b| b.to_string()).unwrap_or("-".into()),
            r.blocks_mined_since_start
        )
    };
    match c {
        MineCmd::Start {
            cpu,
            to,
            to_pq3,
            to_ironwood,
            pool,
            solo,
            worker,
            gpu,
        } => {
            let to = match (to, to_pq3, to_ironwood) {
                (Some(a), _, _) => Some(mining::MineTo::Address(a)),
                (None, true, _) => Some(mining::MineTo::WalletPq3),
                (None, false, true) => Some(mining::MineTo::WalletIronwood),
                (None, false, false) => None,
            };
            let _lock = DirLock::acquire(&home.lock_file())?;
            ui.progress(
                "starting to mine… (the node and wallet start if needed; solo mining waits up to 90 s for the node's first peer, then for the node to sync with the network and a new wallet's first scan, which can take a few minutes)",
            );
            let o = mining::StartOptions {
                cpu,
                to,
                pool,
                solo,
                worker,
                gpu,
                // A person at a terminal waits for a new wallet's first sync (minutes on the
                // Testnet) rather than being told to run the command again (PLAN P57).
                sync_wait: ui.interactive.then_some(PERSON_SYNC_WAIT),
            };
            let (r, mut warnings) =
                mining::start(home, &mut config, o, &mut |m: &str| ui.progress(m))?;
            let mut text = describe(&r);
            if let Some(reminder) = backup_reminder(home, network) {
                // CLI UX1-5: an exported phrase only needs its offline backup confirmed.
                if phrase_exported(home, network) {
                    text.push_str(&format!("\nReminder: {reminder}"));
                } else {
                    text.push_str(&format!(
                        "\nReminder: back up your recovery phrase: {}",
                        names::cmd("wallet backup --show")
                    ));
                }
                warnings.push(reminder);
            }
            Ok(Done::new(mining_doc(home, &config, &r), text).warn(warnings))
        }
        MineCmd::Stop => {
            let _lock = DirLock::acquire(&home.lock_file())?;
            let r = mining::stop(home, &mut config)?;
            let text = describe(&r);
            Ok(Done::new(mining_doc(home, &config, &r), text))
        }
        MineCmd::Status { wait: None, .. } => {
            let r = mining::status(home, &config)?;
            let text = describe(&r);
            Ok(Done::new(mining_doc(home, &config, &r), text))
        }
        MineCmd::Status {
            wait: Some(MineWaitFor::Block),
            timeout,
        } => {
            let t0 = std::time::Instant::now();
            // CLI UX1-3: a line about every 10 s, not at every look.
            let mut every = mining::Every::new(mining::PROGRESS_EVERY);
            let (before, r, found) = mining::wait_block(
                home,
                &config,
                std::time::Duration::from_secs(timeout),
                WAIT_EVERY,
                |r| {
                    if every.due() {
                        ui.progress(&r.wait_line(t0.elapsed().as_secs(), network))
                    }
                },
            )?;
            let mut text = describe(&r);
            let mut data = mining_doc(home, &config, &r);
            data["wait"] = json!({"for": "block", "found": found,
                "waited_secs": t0.elapsed().as_secs(),
                "blocks_mined_before": before.blocks_mined_since_start});
            let failure = (!found).then(|| {
                Error::new(
                    ErrorCode::Timeout,
                    format!("no block mined within {timeout} s"),
                )
                .hint(format!(
                    "solo mining finds blocks at random, so a wait can be long: run the same command again: {}",
                    names::cmd(&format!("mine status --wait block --timeout {timeout}"))
                ))
            });
            if found {
                text.push_str(&format!(
                    "\nA new block: {} mined since the miner started",
                    r.blocks_mined_since_start
                ));
            }
            Ok(Done {
                data,
                text,
                warnings: vec![],
                failure,
            })
        }
    }
}

/// A mining report with `sync` (as `status`'s): whether the node and wallet are synced, so a
/// caller of `mine start` or `mine status` sees whether the wallet already shows the blocks mined.
fn mining_doc(home: &Home, config: &Config, r: &mining::MiningReport) -> serde_json::Value {
    let mut data = serde_json::to_value(r).expect("serializes");
    data["sync"] = serde_json::to_value(doctor::sync_now(home, config).1).expect("serializes");
    // PLAN P58: whether the recovery phrase's backup is confirmed (`null`: no wallet).
    data["backup_confirmed"] = json!(backup_confirmed(home, config.network));
    data
}

/// How long `mine start` on a terminal waits for a new wallet to sync before its first address.
const PERSON_SYNC_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// How often `status --wait` looks.
const WAIT_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// `status`; with `wait_synced`, first waits (at most that long) for the node and wallet to sync.
pub fn status(
    ui: &Ui,
    home: &Home,
    wait_synced: Option<std::time::Duration>,
) -> Result<Done, Error> {
    let config = Config::load(home)?;
    let waited = match wait_synced {
        None => None,
        Some(timeout) => {
            let t0 = std::time::Instant::now();
            // CLI UX1-3: a line about every 10 s (it looks every 5 s), with the peers.
            let mut every = mining::Every::new(mining::PROGRESS_EVERY);
            let (_, synced) = doctor::wait_synced(home, &config, timeout, WAIT_EVERY, |ns, s| {
                if every.due() {
                    ui.progress(&doctor::wait_line(
                        t0.elapsed().as_secs(),
                        config.network,
                        ns,
                        s,
                    ))
                }
            })?;
            Some((synced, t0.elapsed().as_secs(), timeout.as_secs()))
        }
    };
    let s = doctor::status(home, &config);
    let node = if s.node.process.running {
        format!(
            "running, height {}, {} peers",
            s.node.blocks.map(|b| b.to_string()).unwrap_or("?".into()),
            s.node.peers.map(|b| b.to_string()).unwrap_or("?".into()),
        )
    } else {
        "stopped".into()
    };
    let wallet = match (&s.wallet.balance, s.wallet.exists, s.wallet.running) {
        (Some(b), _, _) => format!(
            "running, {} spendable, {} pending{}",
            coins(b.spendable_zat),
            coins(b.pending_zat),
            if b.recovering {
                " (recovering the restored wallet's history: incomplete)"
            } else {
                ""
            }
        ),
        (None, true, true) => "running".into(),
        (None, true, false) => "stopped".into(),
        (None, false, _) => "none yet".into(),
    };
    let mining = match &s.mining {
        Some(m) if m.active => format!(
            "on, {} blocks mined since the node started",
            m.blocks_mined_since_start
        ),
        Some(m) if m.enabled => "on (node stopped)".into(),
        _ => "off".into(),
    };
    let reminder = backup_reminder(home, config.network);
    let text = format!(
        "{}  ({})\nInstalled:{}\nNode:      {node}\nWallet:    {wallet}{}\nMining:    {mining}\nSync:      {}",
        config.network.display_name(),
        s.home,
        s.installed.clone().unwrap_or("nothing".into()),
        match (s.wallet.exists && !s.wallet.backup_confirmed, &reminder) {
            // CLI UX1-5: exported with `--to-file`, only the offline backup isn't confirmed.
            (true, Some(r)) if phrase_exported(home, config.network) => format!("\nBackup:    {r}"),
            (true, _) => format!(
                " (recovery phrase not backed up yet: {})",
                names::cmd("wallet backup --show")
            ),
            (false, _) => String::new(),
        },
        s.sync.describe(),
    );
    let mut warnings = vec![];
    if s.wallet.exists && !s.wallet.backup_confirmed {
        warnings.extend(reminder);
    }
    if !s.sync.synced && s.node.process.running && waited.is_none() {
        warnings.push(format!(
            "{}; to wait for it, run: {}",
            s.sync.describe(),
            names::cmd("status --wait synced --timeout 600")
        ));
    }
    let failure = match waited {
        Some((false, _, timeout)) => Some(
            Error::new(
                ErrorCode::Timeout,
                format!("not synced after {timeout} s: {}", s.sync.describe()),
            )
            .hint(format!(
                "it is still catching up: run the same command again: {}",
                names::cmd(&format!("status --wait synced --timeout {timeout}"))
            )),
        ),
        _ => None,
    };
    let mut data = serde_json::to_value(&s).expect("serializes");
    if let Some((synced, secs, _)) = waited {
        data["wait"] = json!({"for": "synced", "synced": synced, "waited_secs": secs});
    } else {
        data["wait"] = serde_json::Value::Null;
    }
    Ok(Done {
        data,
        text,
        warnings,
        failure,
    })
}

pub fn doctor(home: &Home) -> Result<Done, Error> {
    let config = Config::load(home)?;
    let checks = doctor::doctor(home, &config);
    let failed = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Fail)
        .count();
    let warned = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();
    let mut text = String::new();
    for c in &checks {
        let mark = match c.status {
            CheckStatus::Ok => "ok  ",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
            CheckStatus::Skip => "-   ",
        };
        text.push_str(&format!("[{mark}] {:<14} {}\n", c.id, c.message));
        if let Some(f) = &c.fix
            && c.status != CheckStatus::Ok
        {
            // A multi-line fix (a config.toml snippet, CLI UX1-4) stays copyable, indented.
            let f = f.replace('\n', &format!("\n       {:<14}      ", ""));
            text.push_str(&format!("       {:<14} fix: {f}\n", ""));
        }
    }
    let mut done = Done::new(
        json!({"checks": checks, "failed": failed, "warned": warned}),
        text,
    );
    if failed > 0 {
        done.failure = Some(Error::new(
            ErrorCode::ChecksFailed,
            format!("{failed} check(s) failed"),
        ));
    }
    Ok(done)
}
