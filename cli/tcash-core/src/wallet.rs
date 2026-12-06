//! The wallet: tcash-wallet (the Zallet fork, `wallet/`) in `wallet/<network>/`, driven through
//! its own commands (create, seed, backup) and its JSON-RPC (addresses, balances, payments).
//!
//! Seed safety (PLAN-ONBOARDING §1): the wallet generates the seed and stores it encrypted to its
//! age identity; it never prints it. `tcash` shows it only on request (`reveal_mnemonic`: on a
//! terminal, or into a new private file), never in JSON or logs. The wallet works at once on every
//! network (PLAN P58: `keystore.require_backup = false`, no backup gate); until the backup is
//! confirmed `status`, `mine start` and `doctor` remind the person. `tcash` keeps its own record
//! in `state.json` for `doctor`.
//!
//! PQ3 (PLAN P36, P39; CHANGES WPQ-1..9): the default receive address is an Ironwood unified
//! address that also carries a post-quantum (PQ3, `tcpq`) receiver, the wallet's own default on
//! TCASH; `wallet address --pq3` hands out a bare `tcpq` address. Balances show the `pq3` pool,
//! and coinbase that the wallet won't spend before 100 confirmations (P42) as
//! `immature_coinbase_zat`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::config::Config;
use crate::error::{Error, ErrorCode, Result};
use crate::fsutil;
use crate::install::require_binary;
use crate::names;
use crate::network::Network;
use crate::node::ProcessState;
use crate::paths::Home;
use crate::process::{Managed, StopOutcome, wait_ready};
use crate::rpc::RpcClient;

/// How long `start` waits for the wallet's RPC (the first start warms proving caches).
pub const START_TIMEOUT: Duration = Duration::from_secs(300);
/// How long to wait for a graceful stop.
pub const STOP_GRACE: Duration = Duration::from_secs(60);
/// How long a payment may take to build and prove.
pub const OPERATION_TIMEOUT: Duration = Duration::from_secs(600);
/// The identity file name in the wallet directory (the wallet's default).
pub const IDENTITY_FILE: &str = "encryption-identity.txt";
/// The wallet database (the wallet's default).
pub const DB_FILE: &str = "wallet.db";
/// tcash's own record of the wallet.
pub const STATE_FILE: &str = "state.json";

/// The wallet process.
pub fn process(home: &Home, network: Network) -> Managed {
    Managed {
        name: names::WALLET_BIN.into(),
        pid_file: home
            .wallet_dir(network)
            .join(format!("{}.pid", names::WALLET_BIN)),
        log_file: home.log_file(names::WALLET_BIN, network),
    }
}

/// The wallet's RPC client.
pub fn rpc(home: &Home, config: &Config) -> RpcClient {
    let mut c = RpcClient::new(
        names::WALLET_BIN,
        config.ports().wallet_rpc,
        home.wallet_dir(config.network).join(".cookie"),
    );
    c.timeout = Duration::from_secs(120);
    c
}

/// Whether a wallet exists for `network`.
pub fn exists(home: &Home, network: Network) -> bool {
    let d = home.wallet_dir(network);
    d.join(DB_FILE).exists() || d.join(IDENTITY_FILE).exists()
}

/// `state.json`: what `tcash` knows about the wallet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WalletState {
    /// The seed's ZIP 32 fingerprint (public).
    pub seed_fingerprint: Option<String>,
    /// When the wallet was created.
    pub created_at: u64,
    /// Whether it was restored from an existing phrase.
    pub restored: bool,
    /// When the seed's backup was confirmed (restoring counts: the person has the phrase).
    pub backup_confirmed_at: Option<u64>,
    /// When the database was last backed up, and where.
    pub last_db_backup: Option<(u64, String)>,
    /// The account `tcash` uses.
    pub account_uuid: Option<String>,
    /// The Ironwood receive address handed out by `wallet address` (stable across calls).
    pub ironwood_address: Option<String>,
    /// Whether `ironwood_address` carries a PQ3 receiver (step 1's addresses were Ironwood-only;
    /// such an address is replaced by one with a PQ3 receiver at the next `wallet address`).
    pub ironwood_address_has_pq3: bool,
    /// The bare `tcpq` address handed out by `wallet address --pq3` (stable across calls).
    pub pq3_address: Option<String>,
    /// The wallet address `mine start` chose to mine to.
    pub miner_address: Option<String>,
    /// The files `wallet backup --to-file` wrote the recovery phrase into (absolute paths), so
    /// that `wallet backup` and `doctor` can say which are still there.
    pub phrase_files: Vec<String>,
    /// When `wallet backup --show` or `--to-file` last revealed the recovery phrase: without it,
    /// `wallet backup --confirm --backup-confirmed` refuses (audit FC-31 (a)), since nobody can
    /// have written down a phrase that was never shown.
    pub phrase_revealed_at: Option<u64>,
    /// The birthday height of the account `tcash` recovered for a restored phrase (audit T1):
    /// recorded before `z_recoveraccounts` is called, so a run that dies in between still
    /// reports the recovery. `None`: the account was created new (or before T1).
    pub recovery_birthday: Option<u64>,
    /// Since when (Unix time) the wallet has been seen scanned up to the synced node's tip
    /// during that recovery, without falling behind again; `None` when it was last seen behind.
    pub recovery_caught_up_at: Option<u64>,
    /// When the recovery was over ([`RECOVERY_SETTLE`] after it first caught up).
    pub recovery_done_at: Option<u64>,
}

impl WalletState {
    /// The files written by `wallet backup --to-file` that still exist: each holds the recovery
    /// phrase in plain text until the person deletes it.
    pub fn phrase_files_left(&self) -> Vec<String> {
        self.phrase_files
            .iter()
            .filter(|p| Path::new(p).exists())
            .cloned()
            .collect()
    }

    /// The reminder `status`, `mine start` and `doctor` give while the recovery phrase's backup
    /// isn't confirmed (PLAN P58: a reminder, not a gate); `None` once it is. After `wallet
    /// backup --to-file` it says where the phrase was exported and that only the offline backup's
    /// confirmation is missing (CLI UX1-5), instead of "not backed up yet".
    pub fn backup_reminder(&self) -> Option<String> {
        if self.backup_confirmed_at.is_some() {
            return None;
        }
        let confirm = format!(
            "once it is written down and stored offline, run: {} (without a terminal: {}), then delete the file",
            names::cmd("wallet backup --confirm"),
            names::cmd("wallet backup --confirm --backup-confirmed")
        );
        let left = self.phrase_files_left();
        Some(match (left.as_slice(), self.phrase_files.is_empty()) {
            ([], true) => format!(
                "the recovery phrase is not backed up yet: the person views it on their own terminal ({}), writes it down, then: {}",
                names::cmd("wallet backup --show"),
                names::cmd("wallet backup --confirm")
            ),
            ([], false) => format!(
                "Recovery phrase exported (the file is gone now); offline backup not confirmed yet: once it is written down and stored offline, run: {} (without a terminal: {})",
                names::cmd("wallet backup --confirm"),
                names::cmd("wallet backup --confirm --backup-confirmed")
            ),
            (files, _) => format!(
                "Recovery phrase exported to {}; offline backup not confirmed yet: {confirm}",
                files.join(", ")
            ),
        })
    }

    /// Reads the state, or the default if there is none.
    pub fn load(home: &Home, network: Network) -> Result<Self> {
        let p = home.wallet_dir(network).join(STATE_FILE);
        match fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| Error::io(p.display(), e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::io(p.display(), e)),
        }
    }

    /// Writes the state.
    pub fn save(&self, home: &Home, network: Network) -> Result<()> {
        let p = home.wallet_dir(network).join(STATE_FILE);
        fsutil::write_atomic(
            &p,
            &serde_json::to_vec_pretty(self).expect("state serializes"),
            true,
        )
    }

    /// Whether the account `tcash` recovered for a restored phrase is still recovering: the
    /// wallet is scanning the chain from its start for the phrase's earlier payments (audit T1).
    pub fn recovering(&self) -> bool {
        self.recovery_birthday.is_some() && self.recovery_done_at.is_none()
    }

    /// Records what was seen of a recovering wallet at `now`: whether it was `caught_up` (scanned
    /// up to the synced node's tip, its balance answering). The recovery is over once it has
    /// stayed caught up for [`RECOVERY_SETTLE`]. Returns whether anything changed.
    pub fn observe_recovery(&mut self, caught_up: bool, now: u64) -> bool {
        if !self.recovering() {
            return false;
        }
        let before = (self.recovery_caught_up_at, self.recovery_done_at);
        match (caught_up, self.recovery_caught_up_at) {
            (false, _) => self.recovery_caught_up_at = None,
            (true, None) => self.recovery_caught_up_at = Some(now),
            (true, Some(t)) if now.saturating_sub(t) >= RECOVERY_SETTLE.as_secs() => {
                self.recovery_done_at = Some(now)
            }
            (true, Some(_)) => {}
        }
        before != (self.recovery_caught_up_at, self.recovery_done_at)
    }
}

/// How long a recovering wallet must stay caught up before its recovery counts as over: two of
/// the wallet's PQ3 gap checks (every 10 s, tcash-wallet's `PQ3_GAP_CHECK_INTERVAL`). Each
/// check can find PQ3 payments near the end of the watched `tcpq` addresses, watch 20 more and
/// queue a rescan from the birthday (FC-06b), which puts the wallet behind again (audit S13).
pub const RECOVERY_SETTLE: Duration = Duration::from_secs(20);

/// Records what was seen of the wallet's recovery ([`WalletState::observe_recovery`]) and returns
/// whether it is still recovering. Best effort: the state file is written only when the recovery
/// changes, and an error keeps the last recorded answer.
pub fn observe_recovery(home: &Home, n: Network, caught_up: bool) -> bool {
    let Ok(mut s) = WalletState::load(home, n) else {
        return false;
    };
    if s.observe_recovery(caught_up, crate::now()) {
        let _ = s.save(home, n);
    }
    s.recovering()
}

/// The wallet's `zallet.toml` for `config`. Authentication to zebrad and of the wallet's own RPC
/// is by cookie files only: no password is written anywhere.
pub fn wallet_toml(home: &Home, config: &Config, wallet_version: &str) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let p = config.ports();
    let n = config.network;
    // One line, control characters escaped: a path is the user's (audit FC-31 (c)).
    let config_path = format!("{:?}", home.config_file().display().to_string());
    format!(
        "# Generated by `{cli}` from {cfg} before each wallet command. Edit that file instead.\n\
         [builder]\n[builder.limits]\n\
         [consensus]\nnetwork = {net}\n\
         [database]\n[external]\n\
         [features]\nas_of_version = {ver}\n[features.deprecated]\n[features.experimental]\n\
         [indexer]\nvalidator_address = {rpc}\nvalidator_cookie_path = {cookie}\n\
         [indexer.read_state_service]\ngrpc_address = {grpc}\nzebra_state_path = {state}\n\
         [keystore]\nrequire_backup = false\n[note_management]\n\
         [rpc]\nbind = [{bind}]\n",
        cli = names::CLI,
        cfg = config_path,
        net = q(n.wallet_name()),
        ver = q(wallet_version),
        rpc = q(&format!("127.0.0.1:{}", p.rpc)),
        cookie = q(&home.node_dir(n).join(".cookie").display().to_string()),
        grpc = q(&format!("127.0.0.1:{}", p.indexer)),
        state = q(&home.node_state_dir(n).display().to_string()),
        bind = q(&format!("127.0.0.1:{}", p.wallet_rpc)),
    )
}

/// The installed wallet's version (`tcash-wallet --version` prints `tcash-wallet <version>`).
fn wallet_version(exe: &Path) -> Result<String> {
    let out = Command::new(exe)
        .arg("--version")
        .output()
        .map_err(|e| Error::io(exe.display(), e))?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .nth(1)
        .map(String::from)
        .ok_or_else(|| {
            Error::new(
                ErrorCode::VerificationFailed,
                format!("unexpected `{} --version`: {text}", names::WALLET_BIN),
            )
        })
}

/// Writes `zallet.toml` and returns the wallet binary.
fn prepare(home: &Home, config: &Config) -> Result<PathBuf> {
    let exe = require_binary(home, names::WALLET_BIN)?;
    require_binary(home, names::WALLET_BACKEND_BIN)?;
    let dir = home.wallet_dir(config.network);
    fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
    fsutil::make_private_dir(&dir)?;
    let toml = wallet_toml(home, config, &wallet_version(&exe)?);
    fsutil::write_atomic(&dir.join(names::WALLET_CONFIG_FILE), toml.as_bytes(), true)?;
    Ok(exe)
}

/// Runs a wallet command (the wallet stopped) and returns its exit status and captured output.
fn spawn_wallet(
    home: &Home,
    config: &Config,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<std::process::Output> {
    let exe = prepare(home, config)?;
    let dir = home.wallet_dir(config.network);
    let mut cmd = Command::new(&exe);
    cmd.arg("--datadir").arg(&dir).args(args).current_dir(&dir);
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    run_with_input(cmd, stdin)
}

/// Runs `cmd` (stdout and stderr piped), writing `stdin` to it, and always waits for it. A
/// command that exits before reading its input (a broken pipe) is reported by its exit status,
/// not as a write error (CHANGES CLI2-13).
fn run_with_input(mut cmd: Command, stdin: Option<&[u8]>) -> Result<std::process::Output> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd.spawn().map_err(|e| Error::io(&name, e))?;
    let written = match (stdin, child.stdin.take()) {
        // The pipe is closed when `si` is dropped, so the child sees the end of its input.
        (Some(data), Some(mut si)) => si.write_all(data),
        _ => Ok(()),
    };
    let out = child.wait_with_output().map_err(|e| Error::io(&name, e))?;
    match written {
        Err(e) if out.status.success() || e.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(Error::io(format!("{name} stdin"), e))
        }
        _ => Ok(out),
    }
}

/// Runs a wallet command (the wallet stopped), returning its output. Output is captured, never
/// shown or logged: commands that would print a secret are only run by functions that keep it.
/// A failure's message quotes the wallet's last line of output, so commands that read a secret
/// use [`spawn_wallet`] and a fixed message instead.
fn run_wallet(home: &Home, config: &Config, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
    let out = spawn_wallet(home, config, args, stdin)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err
            .lines()
            .chain(stdout.lines())
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("");
        return Err(Error::new(
            ErrorCode::Internal,
            format!(
                "{} {} failed: {}",
                names::WALLET_BIN,
                args.first().unwrap_or(&""),
                strip_ansi(last)
            ),
        ));
    }
    Ok(stdout)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        match (esc, c) {
            (false, '\u{1b}') => esc = true,
            (true, 'm') => esc = false,
            (true, _) => {}
            (false, c) => out.push(c),
        }
    }
    out
}

fn parse_seed_fingerprint(output: &str) -> Option<String> {
    output.lines().find_map(|l| {
        strip_ansi(l)
            .split("Seed fingerprint: ")
            .nth(1)
            .map(|s| s.trim().to_string())
    })
}

/// Where a new wallet's seed comes from.
pub enum SeedSource {
    /// A new seed generated by the wallet.
    Generate,
    /// An existing phrase. Passed to the wallet through a pipe
    /// (`import-mnemonic --phrase-file -`), never in arguments.
    Restore(Zeroizing<String>),
    /// An existing phrase typed by the person directly into the wallet's own prompt.
    RestoreOnTerminal,
}

/// What creating the wallet did.
#[derive(Debug, Serialize)]
pub struct WalletCreated {
    /// The wallet directory.
    pub wallet_dir: String,
    /// The seed's fingerprint (public).
    pub seed_fingerprint: Option<String>,
    /// Whether it was restored.
    pub restored: bool,
    /// Whether the seed's backup still has to be confirmed.
    pub backup_required: bool,
}

/// Creates the wallet for the configured network: an encryption identity, the encrypted
/// database and a seed. Refuses ([`ErrorCode::AlreadyExists`]) if any of it exists.
pub fn create(home: &Home, config: &Config, seed: SeedSource) -> Result<WalletCreated> {
    let n = config.network;
    if exists(home, n) {
        return Err(Error::new(
            ErrorCode::AlreadyExists,
            format!(
                "a {} wallet already exists in {}",
                n.display_name(),
                home.wallet_dir(n).display()
            ),
        )
        .hint("nothing was changed; to start over, move that directory away first"));
    }
    if let SeedSource::Restore(phrase) = &seed {
        check_phrase(phrase)?;
    }
    run_wallet(home, config, &["generate-encryption-identity"], None)?;
    run_wallet(home, config, &["init-wallet-encryption"], None)?;
    let (out, restored) = match seed {
        SeedSource::Generate => (
            run_wallet(home, config, &["generate-mnemonic"], None)?,
            false,
        ),
        SeedSource::Restore(phrase) => (
            import_from_phrase(home, config, &phrase).inspect_err(|_| discard_new(home, n))?,
            true,
        ),
        SeedSource::RestoreOnTerminal => (
            import_on_terminal(home, config).inspect_err(|_| discard_new(home, n))?,
            true,
        ),
    };
    let fp = parse_seed_fingerprint(&out);
    let now = crate::now();
    let state = WalletState {
        seed_fingerprint: fp.clone(),
        created_at: now,
        restored,
        backup_confirmed_at: restored.then_some(now),
        ..Default::default()
    };
    state.save(home, n)?;
    Ok(WalletCreated {
        wallet_dir: home.wallet_dir(n).display().to_string(),
        seed_fingerprint: fp,
        restored,
        backup_required: !restored,
    })
}

/// Removes the empty wallet `create` made when the phrase to restore was refused, so `init
/// --restore` can be repeated: the database holds no seed yet, and the new identity protects
/// nothing else.
fn discard_new(home: &Home, n: Network) {
    let d = home.wallet_dir(n);
    for f in [DB_FILE, IDENTITY_FILE] {
        let _ = fs::remove_file(d.join(f));
    }
}

/// The most a recovery phrase's text may hold (a phrase file with comments): 24 words of at
/// most 8 letters are under 220 bytes.
pub const MAX_PHRASE_TEXT: usize = 4096;

/// Reads a recovery phrase's text into a zeroizing buffer sized once, so no copy of it is left
/// behind by a reallocation (CHANGES CLI2-14). More than [`MAX_PHRASE_TEXT`] bytes is an error.
pub fn read_phrase_text(r: impl Read) -> std::io::Result<Zeroizing<String>> {
    // Room beyond the limit, so the buffer never fills up and never grows.
    let mut text = Zeroizing::new(String::with_capacity(MAX_PHRASE_TEXT + 64));
    r.take(MAX_PHRASE_TEXT as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_PHRASE_TEXT {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("more than {MAX_PHRASE_TEXT} bytes: not a recovery phrase"),
        ));
    }
    Ok(text)
}

/// The words of a phrase's text outside `#` comment lines (as `wallet backup --to-file` writes
/// them), separated by single spaces, in a zeroizing buffer sized once.
pub fn phrase_words(text: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(text.len()));
    for w in text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Checks a BIP 39 phrase: word count, the English word list and the checksum ([`bip39::check`];
/// an error names a bad word's position, never the word).
pub fn check_phrase(phrase: &str) -> Result<()> {
    crate::bip39::check(phrase)
}

fn import_on_terminal(home: &Home, config: &Config) -> Result<String> {
    let exe = prepare(home, config)?;
    let dir = home.wallet_dir(config.network);
    let out = Command::new(&exe)
        .arg("--datadir")
        .arg(&dir)
        .arg("import-mnemonic")
        .current_dir(&dir)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| Error::io(exe.display(), e))?;
    if !out.status.success() {
        return Err(Error::new(
            ErrorCode::Rejected,
            "the wallet did not accept the recovery phrase",
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Imports `phrase` with the wallet's `import-mnemonic --phrase-file -` (CHANGES CLI2-6): the
/// phrase goes through a pipe, never into arguments, a file or a terminal. The wallet's own
/// output is never shown (CLI2-10): its BIP 39 errors quote the word it did not know, which is
/// close to a seed word. [`check_phrase`] has already checked the words and the checksum.
fn import_from_phrase(home: &Home, config: &Config, phrase: &str) -> Result<String> {
    let mut line = Zeroizing::new(String::with_capacity(phrase.len() + 1));
    line.push_str(&phrase_words(phrase));
    line.push('\n');
    let args = ["import-mnemonic", "--phrase-file", "-"];
    let out = spawn_wallet(home, config, &args, Some(line.as_bytes()))?;
    if !out.status.success() {
        return Err(Error::new(
            ErrorCode::Rejected,
            format!(
                "the wallet did not import the recovery phrase ({} import-mnemonic: {}); its \
                 error output is not shown because it can contain words of the phrase",
                names::WALLET_BIN,
                out.status
            ),
        )
        .hint("nothing was kept; check the phrase, then repeat the command"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Starts the wallet (the node must be running) and waits for its RPC.
pub fn start(home: &Home, config: &Config) -> Result<ProcessState> {
    let m = process(home, config.network);
    if m.running().is_some() {
        return Ok(ProcessState::of(&m, false));
    }
    // Another program on the wallet's RPC port would answer `tcash`'s calls (audit FC-31 (f)).
    let busy = config.busy_ports(&[crate::config::PortSetting::WalletRpc]);
    if let Some((_, port)) = busy.first() {
        return Err(Error::new(
            ErrorCode::Usage,
            format!("the wallet's RPC port {port} is in use by another program"),
        )
        // CLI UX1-4: a snippet with a free port.
        .hint(config.busy_ports_fix(&busy, &home.config_file().display().to_string())));
    }
    let exe = prepare(home, config)?;
    let dir = home.wallet_dir(config.network);
    let _ = fs::remove_file(dir.join(".cookie"));
    let args = vec![
        "--datadir".to_string(),
        dir.display().to_string(),
        "start".to_string(),
    ];
    let (rec, _) = m.start(&exe, &args, &dir)?;
    let client = rpc(home, config);
    wait_ready(&m, &rec, START_TIMEOUT, || client.answers("getwalletinfo"))?;
    Ok(ProcessState::of(&m, true))
}

/// Whether `zallet.toml` on disk (what a running wallet read when it started) differs from what
/// `tcash` writes now for the installed wallet: after an update, e.g. one that drops the backup
/// gate (PLAN P58, `require_backup = false`) or installs a new wallet version.
pub fn config_outdated(home: &Home, config: &Config) -> Result<bool> {
    let exe = require_binary(home, names::WALLET_BIN)?;
    let want = wallet_toml(home, config, &wallet_version(&exe)?);
    let file = home
        .wallet_dir(config.network)
        .join(names::WALLET_CONFIG_FILE);
    Ok(fs::read_to_string(file).ok().as_deref() != Some(want.as_str()))
}

/// After `install` or `update`: restarts a running wallet whose settings or binary are older
/// than what is installed now, so that it doesn't keep them (and, from before PLAN P58, its
/// backup gate) until some later restart. Returns whether it restarted it.
pub fn restart_if_outdated(home: &Home, config: &Config) -> Result<bool> {
    if process(home, config.network).running().is_none() || !config_outdated(home, config)? {
        return Ok(false);
    }
    stop(home, config.network)?;
    start(home, config)?;
    Ok(true)
}

/// Stops the wallet gracefully.
pub fn stop(home: &Home, network: Network) -> Result<StopOutcome> {
    process(home, network).stop(STOP_GRACE)
}

/// Runs `f` with the wallet stopped (its offline commands lock its directory), restarting it
/// afterwards if it was running.
fn with_wallet_stopped<T>(
    home: &Home,
    config: &Config,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let was_running = process(home, config.network).running().is_some();
    if was_running {
        stop(home, config.network)?;
    }
    let r = f();
    if was_running {
        start(home, config)?;
    }
    r
}

/// The seed phrase, decrypted. Only for showing it to its owner or confirming its backup.
pub fn reveal_mnemonic(home: &Home, config: &Config) -> Result<Zeroizing<String>> {
    require_wallet(home, config.network)?;
    with_wallet_stopped(home, config, || {
        let armored = Zeroizing::new(run_wallet(
            home,
            config,
            &["export-mnemonic", "--armor"],
            None,
        )?);
        let start = armored
            .find("-----BEGIN AGE ENCRYPTED FILE-----")
            .ok_or_else(|| {
                Error::new(ErrorCode::Internal, "export-mnemonic printed no age file")
            })?;
        decrypt_age(
            &home.wallet_dir(config.network).join(IDENTITY_FILE),
            armored[start..].as_bytes(),
        )
    })
}

/// Decrypts an (armored) age file with the identities in `identity_file`.
pub fn decrypt_age(identity_file: &Path, ciphertext: &[u8]) -> Result<Zeroizing<String>> {
    let fail = |e: &dyn std::fmt::Display| {
        Error::new(ErrorCode::Internal, format!("decrypting the seed: {e}"))
    };
    let ids = age::IdentityFile::from_file(identity_file.display().to_string())
        .map_err(|e| fail(&e))?
        .into_identities()
        .map_err(|e| fail(&e))?;
    let dec =
        age::Decryptor::new(age::armor::ArmoredReader::new(ciphertext)).map_err(|e| fail(&e))?;
    let mut r = dec
        .decrypt(ids.iter().map(|i| i.as_ref() as &dyn age::Identity))
        .map_err(|e| fail(&e))?;
    let out = read_phrase_text(&mut r).map_err(|e| fail(&e))?;
    let phrase = phrase_words(&out);
    check_phrase(&phrase)?;
    Ok(phrase)
}

/// Confirms the seed's backup by answering the wallet's own quiz (`confirm-backup`) with the
/// decrypted phrase. The caller must have had the person confirm they hold the phrase.
pub fn confirm_backup_automatically(home: &Home, config: &Config) -> Result<()> {
    let phrase = reveal_mnemonic(home, config)?;
    let words: Vec<&str> = phrase.split_whitespace().collect();
    with_wallet_stopped(home, config, || {
        let exe = prepare(home, config)?;
        let dir = home.wallet_dir(config.network);
        let mut child = Command::new(&exe)
            .arg("--datadir")
            .arg(&dir)
            .arg("confirm-backup")
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::io(exe.display(), e))?;
        let mut stdin = child.stdin.take().expect("piped");
        let mut stdout = child.stdout.take().expect("piped");
        let mut seen = String::new();
        let mut answered = 0usize;
        let mut buf = [0u8; 1024];
        loop {
            let n = stdout
                .read(&mut buf)
                .map_err(|e| Error::io("confirm-backup", e))?;
            if n == 0 {
                break;
            }
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
            // Each prompt is "Enter word #<n>: " (possibly with Unicode isolation marks).
            while let Some(pos) = quiz_position(&seen, answered) {
                let word = words.get(pos.wrapping_sub(1)).ok_or_else(|| {
                    Error::new(
                        ErrorCode::Internal,
                        "the wallet asked for a word the phrase doesn't have",
                    )
                })?;
                let mut answer = Zeroizing::new(format!("{word}\n"));
                stdin
                    .write_all(answer.as_bytes())
                    .map_err(|e| Error::io("confirm-backup", e))?;
                answer.clear();
                answered += 1;
            }
        }
        drop(stdin);
        let status = child.wait().map_err(|e| Error::io("confirm-backup", e))?;
        if !status.success()
            || !(seen.contains("Backup confirmed") || seen.contains("already been confirmed"))
        {
            return Err(Error::new(
                ErrorCode::Internal,
                "the wallet did not confirm the backup",
            ));
        }
        Ok(())
    })?;
    record_backup_confirmed(home, config.network)
}

/// Confirms the backup interactively: the wallet quizzes the person on this terminal.
pub fn confirm_backup_on_terminal(home: &Home, config: &Config) -> Result<()> {
    require_wallet(home, config.network)?;
    with_wallet_stopped(home, config, || {
        let exe = prepare(home, config)?;
        let dir = home.wallet_dir(config.network);
        let status = Command::new(&exe)
            .arg("--datadir")
            .arg(&dir)
            .arg("confirm-backup")
            .current_dir(&dir)
            .status()
            .map_err(|e| Error::io(exe.display(), e))?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::new(
                ErrorCode::Rejected,
                "backup not confirmed (a word was wrong)",
            ))
        }
    })?;
    record_backup_confirmed(home, config.network)
}

fn record_backup_confirmed(home: &Home, n: Network) -> Result<()> {
    let mut s = WalletState::load(home, n)?;
    if s.backup_confirmed_at.is_none() {
        s.backup_confirmed_at = Some(crate::now());
        s.save(home, n)?;
    }
    Ok(())
}

/// The word position asked by the `answered`-th prompt in `seen`, if it has appeared.
fn quiz_position(seen: &str, answered: usize) -> Option<usize> {
    let prompt = seen.split("Enter word #").nth(answered + 1)?;
    let digits: String = prompt
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    // Wait for the whole prompt (up to the colon) so a split read doesn't cut the number.
    if !prompt.contains(':') {
        return None;
    }
    digits.parse().ok()
}

fn require_wallet(home: &Home, n: Network) -> Result<()> {
    if exists(home, n) {
        Ok(())
    } else {
        Err(Error::new(
            ErrorCode::NotInitialized,
            format!("there is no {} wallet yet", n.display_name()),
        )
        .hint(format!(
            "{} (it creates the wallet after '{}')",
            crate::install::install_hint(),
            names::cmd("init")
        )))
    }
}

/// The wallet's RPC, or [`ErrorCode::NotRunning`] with the right hint.
fn running_rpc(home: &Home, config: &Config) -> Result<RpcClient> {
    require_wallet(home, config.network)?;
    if process(home, config.network).running().is_none() {
        return Err(
            Error::new(ErrorCode::NotRunning, "the wallet is not running")
                .hint(format!("run: {}", names::cmd("node start"))),
        );
    }
    Ok(rpc(home, config))
}

/// The wallet's scanned height and the node tip it knows (`getwalletstatus`), without touching
/// its account: for waiting on its sync.
pub fn sync_heights(home: &Home, config: &Config) -> Result<(Option<u64>, Option<u64>)> {
    let st = running_rpc(home, config)?.call("getwalletstatus", json!([]))?;
    Ok((
        st["fully_synced_height"].as_u64(),
        st["node_tip"]["height"].as_u64(),
    ))
}

/// The account `tcash` uses, creating it if needed.
pub fn ensure_account(home: &Home, config: &Config) -> Result<String> {
    ensure_account_within(home, config, ACCOUNT_SYNC_WAIT)
}

/// How long [`ensure_account`] waits for a new wallet to sync before it can create the account.
pub const ACCOUNT_SYNC_WAIT: Duration = Duration::from_secs(120);

/// [`ensure_account`], waiting at most `wait` for the wallet to sync first (exit 10 after it).
pub fn ensure_account_within(home: &Home, config: &Config, wait: Duration) -> Result<String> {
    ensure_account_waiting(home, config, wait, &mut || {})
}

/// [`ensure_account_within`], calling `waiting` each time the wallet answers that it must sync
/// first (every 2 s while it scans: for progress, CLI UX1-1).
pub fn ensure_account_waiting(
    home: &Home,
    config: &Config,
    wait: Duration,
    waiting: &mut dyn FnMut(),
) -> Result<String> {
    let state = WalletState::load(home, config.network)?;
    if let Some(a) = &state.account_uuid {
        return Ok(a.clone());
    }
    let c = running_rpc(home, config)?;
    ensure_account_with(home, config, &c, state, wait, waiting)
}

/// What [`ensure_account`] does, from the wallet's account list.
#[derive(Debug, PartialEq, Eq)]
pub enum AccountAction {
    /// The wallet has an account: use it and create nothing (also after a run that died
    /// between the wallet making the account and `tcash` recording it).
    Use(String),
    /// A restored wallet without accounts: recover account 0 from the chain's start
    /// (`z_recoveraccounts` at [`recovery_birthday`]), so that payments made before the restore
    /// are found (audit T1).
    Recover,
    /// A new wallet without accounts: a new account whose birthday is the current tip
    /// (`z_getnewaccount`); its seed can't have received anything before.
    Create,
}

/// The decision behind [`ensure_account`]: `accounts` is `z_listaccounts`'s answer.
pub fn account_action(restored: bool, accounts: &Value) -> AccountAction {
    match accounts.as_array().and_then(|a| a.first()) {
        Some(a) => AccountAction::Use(a["account_uuid"].as_str().unwrap_or_default().to_string()),
        None if restored => AccountAction::Recover,
        None => AccountAction::Create,
    }
}

/// The birthday height of the account recovered for a restored phrase: the first block a
/// TCASH wallet scans. Every TCASH network activates Sapling and every later upgrade (Ironwood,
/// PQ3) at height 1 (zebra-chain `parameters/network/tcash.rs`), and the genesis block pays
/// nothing a wallet holds; the wallet anchors this birthday on block 0's note commitment trees.
/// A wallet setting, not a consensus value.
pub fn recovery_birthday(n: Network) -> u64 {
    match n {
        Network::Mainnet | Network::Testnet | Network::Regtest => 1,
    }
}

/// `z_recoveraccounts`'s parameters: account 0 of the seed `seedfp`, from `birthday`.
fn recover_params(seedfp: &str, birthday: u64) -> Value {
    json!([[{"name": "default", "seedfp": seedfp, "zip32_account_index": 0,
              "birthday_height": birthday}]])
}

/// [`ensure_account_within`] with the wallet's RPC client. It lists the wallet's accounts
/// first, so a rerun after a run that died once the wallet had made the account never makes a
/// second one: `z_recoveraccounts` and `z_getnewaccount` add an account at each call.
fn ensure_account_with(
    home: &Home,
    config: &Config,
    c: &RpcClient,
    mut state: WalletState,
    wait: Duration,
    waiting: &mut dyn FnMut(),
) -> Result<String> {
    let n = config.network;
    let accounts = c.call("z_listaccounts", json!([]))?;
    let action = account_action(state.restored, &accounts);
    if !matches!(action, AccountAction::Use(_))
        && state.backup_confirmed_at.is_none()
        && requires_backup(n)
    {
        return Err(Error::new(
            ErrorCode::BackupRequired,
            "the seed's backup has not been confirmed yet",
        )
        .hint(backup_hint()));
    }
    let uuid = match action {
        AccountAction::Use(uuid) => uuid,
        AccountAction::Recover => {
            let seedfp = state.seed_fingerprint.clone().ok_or_else(|| {
                Error::new(
                    ErrorCode::Internal,
                    "the restored wallet's seed fingerprint is not recorded, so its account can't be recovered",
                )
            })?;
            let birthday = recovery_birthday(n);
            // Recorded before the call: a run that dies after the wallet made the account
            // still reports it recovering.
            state.recovery_birthday = Some(birthday);
            state.recovery_caught_up_at = None;
            state.recovery_done_at = None;
            state.save(home, n)?;
            let params = recover_params(&seedfp, birthday);
            create_account(
                home,
                config,
                c,
                wait,
                waiting,
                "z_recoveraccounts",
                params,
                |v| {
                    v["accounts"][0]["account_uuid"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string()
                },
            )?
        }
        AccountAction::Create => create_account(
            home,
            config,
            c,
            wait,
            waiting,
            "z_getnewaccount",
            json!(["default"]),
            |v| v["account_uuid"].as_str().unwrap_or_default().to_string(),
        )?,
    };
    if uuid.is_empty() {
        return Err(Error::new(
            ErrorCode::Internal,
            "the wallet listed an account without a UUID",
        ));
    }
    state.account_uuid = Some(uuid.clone());
    state.save(home, n)?;
    Ok(uuid)
}

/// What to do to confirm the seed's backup: the person writes the phrase down, then the exact
/// command an agent runs once they say so.
pub fn backup_hint() -> String {
    format!(
        "the person writes the recovery phrase down (they run '{}' on their own terminal, or \
         read the new file '{}' writes and delete it); once they say it is stored safely, run: {}",
        names::cmd("wallet backup --show"),
        names::cmd("wallet backup --to-file <FILE>"),
        names::cmd("wallet backup --confirm --backup-confirmed")
    )
}

/// Whether the wallet refuses to derive accounts before the backup is confirmed. Never, since
/// PLAN P58 (owner, 2026-12-05): the wallet is usable at once on every network, and the backup
/// is a reminder (`status`, `mine start`, `doctor`) until confirmed. `zallet.toml` sets
/// `keystore.require_backup = false` ([`wallet_toml`]), overriding the wallet's own default (on
/// everywhere but Regtest).
pub fn requires_backup(n: Network) -> bool {
    match n {
        Network::Mainnet | Network::Testnet | Network::Regtest => false,
    }
}

/// Makes the account with `method` (`z_getnewaccount` or `z_recoveraccounts`, with `params`),
/// whose answer `uuid_of` reads; `waiting` hears each answer that the wallet must sync first.
#[allow(clippy::too_many_arguments)]
fn create_account(
    home: &Home,
    config: &Config,
    c: &RpcClient,
    wait: Duration,
    waiting: &mut dyn FnMut(),
    method: &str,
    params: Value,
    uuid_of: impl Fn(&Value) -> String,
) -> Result<String> {
    // The wallet creates accounts only once it has synced to the node's tip.
    let deadline = Instant::now() + wait;
    loop {
        match c.call(method, params.clone()) {
            Ok(v) => return Ok(uuid_of(&v)),
            Err(e) if e.message.contains("sync required") && config.network == Network::Regtest => {
                // A Regtest chain with only its genesis block never counts as synced: create the
                // account offline instead (its birthday is the chain's start, so this also
                // recovers a restored phrase's history).
                with_wallet_stopped(home, config, || {
                    run_wallet(
                        home,
                        config,
                        &["regtest", "generate-account-and-miner-address"],
                        None,
                    )
                })?;
                let a = c.call("z_listaccounts", json!([]))?;
                return Ok(a[0]["account_uuid"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string());
            }
            Err(e) if e.message.contains("sync required") && Instant::now() < deadline => {
                waiting();
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(e) if e.message.contains("sync required") => {
                return Err(Error::new(
                    ErrorCode::Timeout,
                    "the wallet is still syncing with the node",
                )
                .hint(format!(
                    "wait a few minutes, then run the same command again (progress: {})",
                    names::cmd("status --json")
                )));
            }
            // A wallet started before PLAN P58 still has its backup gate until it restarts.
            Err(e)
                if e.message.to_lowercase().contains("backup")
                    && !requires_backup(config.network) =>
            {
                return Err(Error::new(ErrorCode::BackupRequired, e.message).hint(format!(
                    "the running wallet was started with older settings: restart it, run: {}, then: {}",
                    names::cmd("node stop"),
                    names::cmd("node start")
                )));
            }
            Err(e) if e.message.to_lowercase().contains("backup") => {
                return Err(Error::new(ErrorCode::BackupRequired, e.message).hint(backup_hint()));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Which address `wallet address` hands out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressKind {
    /// A unified address with an Ironwood receiver and a post-quantum PQ3 receiver (PLAN P39,
    /// WPQ-8): private when paid in Ironwood, which wallets and zebrad's miner prefer. The default.
    Ironwood,
    /// A bare post-quantum transparent `tcpq` address (PLAN P36, P39): amounts are public.
    Pq,
    /// The wallet's own default unified address (on TCASH also Ironwood and PQ3, WPQ-8).
    Unified,
}

/// What the address `wallet address --kind K` hands out is (`address_type`).
pub fn address_type(kind: AddressKind) -> crate::network::AddressType {
    match kind {
        AddressKind::Ironwood | AddressKind::Unified => crate::network::AddressType::Unified,
        AddressKind::Pq => crate::network::AddressType::Pq,
    }
}

/// The receiver types to ask `z_getaddressforaccount` for (`None`: the wallet's default).
/// [`AddressKind::Pq`] is not a unified address: it comes from `z_getnewpq3address`.
pub fn receiver_types(kind: AddressKind) -> Option<Vec<&'static str>> {
    match kind {
        AddressKind::Ironwood => Some(vec!["orchard", "pq3"]),
        AddressKind::Unified | AddressKind::Pq => None,
    }
}

/// A receive address.
#[derive(Debug, Serialize)]
pub struct AddressReport {
    /// The address.
    pub address: String,
    /// What it is: `unified` (Ironwood and PQ3 receivers), or `pq` (a bare `tcpq` address); the
    /// vocabulary of `mine start`'s `address_type`.
    pub address_type: crate::network::AddressType,
    /// Which address was asked for (`--kind`: `ironwood`, `pq` or `unified`).
    pub kind: AddressKind,
    /// The account.
    pub account_uuid: String,
    /// Whether it was derived now (`false`: the same address as before).
    pub new: bool,
}

/// A receive address. The Ironwood and `tcpq` addresses are derived once and then handed out
/// again, unless `fresh` asks for a new one (unlinkable to the earlier ones).
pub fn address(
    home: &Home,
    config: &Config,
    kind: AddressKind,
    fresh: bool,
) -> Result<AddressReport> {
    let account = ensure_account(home, config)?;
    let n = config.network;
    let mut state = WalletState::load(home, n)?;
    let cached = match kind {
        AddressKind::Ironwood if state.ironwood_address_has_pq3 => state.ironwood_address.clone(),
        AddressKind::Pq => state.pq3_address.clone(),
        AddressKind::Ironwood | AddressKind::Unified => None,
    };
    if let (Some(a), false) = (cached, fresh) {
        return Ok(AddressReport {
            address: a,
            address_type: address_type(kind),
            kind,
            account_uuid: account,
            new: false,
        });
    }
    let c = running_rpc(home, config)?;
    let no_block = |e: Error| {
        if e.message.contains("chain height is unknown") {
            Error::new(ErrorCode::Timeout, "the wallet has not seen a block yet")
                .hint("run the same command again once the node has a block")
        } else {
            e
        }
    };
    let address = match kind {
        AddressKind::Pq => {
            let v = c
                .call("z_getnewpq3address", json!([account]))
                .map_err(no_block)?;
            v.as_str()
                .or_else(|| v["address"].as_str())
                .unwrap_or_default()
                .to_string()
        }
        AddressKind::Ironwood | AddressKind::Unified => {
            let params = match receiver_types(kind) {
                Some(t) => json!([account, t]),
                None => json!([account]),
            };
            let v = c.call("z_getaddressforaccount", params).map_err(no_block)?;
            v["address"].as_str().unwrap_or_default().to_string()
        }
    };
    let got = n.classify_address(&address)?;
    let want = match kind {
        AddressKind::Pq => crate::network::AddressKind::PqTransparent,
        AddressKind::Ironwood | AddressKind::Unified => crate::network::AddressKind::Unified,
    };
    if got != want {
        return Err(Error::new(
            ErrorCode::Internal,
            format!("the wallet returned a {got:?} address for {kind:?}"),
        ));
    }
    match kind {
        AddressKind::Ironwood if !state.ironwood_address_has_pq3 => {
            state.ironwood_address = Some(address.clone());
            state.ironwood_address_has_pq3 = true;
            state.save(home, n)?;
        }
        AddressKind::Pq if state.pq3_address.is_none() => {
            state.pq3_address = Some(address.clone());
            state.save(home, n)?;
        }
        _ => {}
    }
    Ok(AddressReport {
        address,
        address_type: address_type(kind),
        kind,
        account_uuid: account,
        new: true,
    })
}

/// The account's first unified address (diversifier index 0): stable, available before the
/// wallet has synced, and paid in Ironwood by zebrad's miner (it pays the Orchard receiver first).
pub fn default_unified_address(home: &Home, config: &Config) -> Result<String> {
    let account = ensure_account(home, config)?;
    let c = running_rpc(home, config)?;
    let v = c.call("z_listaccounts", json!([]))?;
    v.as_array()
        .into_iter()
        .flatten()
        .find(|a| a["account_uuid"] == account.as_str())
        .and_then(|a| {
            a["addresses"]
                .as_array()?
                .iter()
                .find_map(|x| x["ua"].as_str().map(String::from))
        })
        .ok_or_else(|| {
            Error::new(
                ErrorCode::Internal,
                "the wallet listed no unified address for the account",
            )
        })
}

/// Confirmations a coinbase output needs before the wallet spends it (PLAN P42; WPQ-7): the
/// consensus maturity for transparent and PQ3 coinbase, and tcash-wallet's policy for shielded
/// (Ironwood) coinbase.
pub const COINBASE_MATURITY: u64 = 100;

/// Balances in zatoshis.
#[derive(Debug, Default, Serialize)]
pub struct Balance {
    /// Whether the balance is complete: the node has caught up with the network and the wallet
    /// has scanned up to the node's tip (as `status`'s `sync.synced`, cli/SCHEMA.md "Synced").
    pub synced: bool,
    /// Whether the node has caught up with the network ([`crate::doctor::node_synced`]).
    pub node_synced: bool,
    /// Whether the wallet is recovering a restored phrase's history (audit T1): it scans the
    /// chain from its start, and `synced` stays `false` until that is over
    /// ([`WalletState::recovering`]).
    pub recovering: bool,
    /// The wallet's scanned height.
    pub wallet_height: Option<u64>,
    /// The node's height.
    pub node_height: Option<u64>,
    /// Spendable now, all pools.
    pub spendable_zat: u64,
    /// Not yet spendable (unconfirmed, immature coinbase, or locked), all pools.
    pub pending_zat: u64,
    /// The part of `pending_zat` that is mined coinbase waiting for its 100 confirmations
    /// (PLAN P42).
    pub immature_coinbase_zat: u64,
    /// Per pool (`ironwood`, `pq3`, `transparent`, …).
    pub pools: std::collections::BTreeMap<String, PoolBalance>,
    /// Warnings for the caller (not part of the balance).
    #[serde(skip)]
    pub warnings: Vec<String>,
}

impl Balance {
    /// Whether the wallet has scanned up to the node's tip (as the wallet sees it).
    pub fn wallet_scanned_to_tip(&self) -> bool {
        self.wallet_height.is_some() && self.wallet_height == self.node_height
    }
}

/// One pool's balance.
#[derive(Debug, Default, Serialize)]
pub struct PoolBalance {
    /// Spendable now.
    pub spendable_zat: u64,
    /// Not yet spendable.
    pub pending_zat: u64,
    /// The part of `pending_zat` that is immature coinbase.
    pub immature_coinbase_zat: u64,
}

/// The pools `z_getbalances` reports, in its names (`pq3`: TCASH post-quantum, WPQ-2).
const BALANCE_POOLS: [&str; 5] = ["transparent", "pq3", "orchard", "ironwood", "sapling"];

/// The name `tcash` shows for a pool the wallet names (PLAN P53: no output names a Zcash legacy
/// pool). The inherited Zcash shielded pools TCASH doesn't use (consensus keeps them empty) are
/// shown together as `legacy`.
fn public_pool(pool: &str) -> &str {
    match pool {
        "orchard" | "sapling" | "sprout" => "legacy",
        other => other,
    }
}

/// The account's balance per pool from its `z_getbalances` entry, under [`public_pool`] names:
/// an entry for each pool the wallet reports for the account.
fn pool_balances(acct: &Value) -> std::collections::BTreeMap<String, PoolBalance> {
    let zat = |v: &Value, k: &str| v[k]["valueZat"].as_u64().unwrap_or(0);
    let mut pools = std::collections::BTreeMap::<String, PoolBalance>::new();
    for pool in BALANCE_POOLS {
        let p = &acct[pool];
        if p.is_null() {
            continue;
        }
        // Transparent balances are split into regular and coinbase outputs.
        let parts: Vec<&Value> = if p.get("spendable").is_some() {
            vec![p]
        } else {
            vec![&p["regular"], &p["coinbase"]]
        };
        let pb = pools.entry(public_pool(pool).to_string()).or_default();
        for part in parts {
            pb.spendable_zat += zat(part, "spendable");
            pb.pending_zat += zat(part, "pending") + zat(part, "locked");
        }
    }
    pools
}

/// The account's balance. While the wallet is catching up, `synced` is false and the amounts are
/// what it has scanned so far (zero if it can't say yet).
pub fn balance(home: &Home, config: &Config) -> Result<Balance> {
    let account = ensure_account(home, config)?;
    balance_of(home, config, &account, BALANCE_LOAD_WAIT)
}

/// The balance if the wallet already has its account; `None` if not. Never creates the account
/// or restarts the wallet: for `status`, which only reads (audit FC-31 (e)).
pub fn balance_if_account(home: &Home, config: &Config) -> Result<Option<Balance>> {
    let n = config.network;
    let account = match WalletState::load(home, n)?.account_uuid {
        Some(a) => a,
        None => {
            let accounts = running_rpc(home, config)?.call("z_listaccounts", json!([]))?;
            match accounts
                .as_array()
                .and_then(|a| a.first())
                .and_then(|a| a["account_uuid"].as_str())
            {
                Some(a) if !a.is_empty() => a.to_string(),
                _ => return Ok(None),
            }
        }
    };
    // `status` doesn't wait for a wallet still loading: its balance is `null` then, not zero.
    balance_of(home, config, &account, Duration::ZERO).map(Some)
}

fn balance_of(home: &Home, config: &Config, account: &str, wait: Duration) -> Result<Balance> {
    let account = account.to_string();
    let c = running_rpc(home, config)?;
    let st = c.call("getwalletstatus", json!([]))?;
    let mut b = Balance {
        wallet_height: st["fully_synced_height"].as_u64(),
        node_height: st["node_tip"]["height"].as_u64(),
        ..Default::default()
    };
    b.node_synced = crate::doctor::node_synced(config.network, &crate::node::status(home, config));
    b.synced = b.node_synced && b.wallet_scanned_to_tip();
    let acct = match account_balance(
        &c,
        &account,
        b.wallet_scanned_to_tip(),
        wait,
        Duration::from_secs(1),
    )? {
        Some(acct) => acct,
        None => {
            b.synced = false;
            b.recovering = observe_recovery(home, config.network, false);
            return Ok(b);
        }
    };
    b.recovering = observe_recovery(home, config.network, b.synced);
    if b.recovering {
        b.synced = false;
    }
    b.pools = pool_balances(&acct);
    for pb in b.pools.values() {
        b.spendable_zat += pb.spendable_zat;
        b.pending_zat += pb.pending_zat;
    }
    if let Some(h) = b.wallet_height {
        let (found, complete) = immature_coinbase(home, config, &c, &account, h)?;
        let transparent_pending = ["pq3", "transparent"]
            .iter()
            .any(|p| b.pools.get(*p).is_some_and(|pb| pb.pending_zat > 0));
        if !complete && transparent_pending {
            b.warnings.push(
                "tcash-wallet can't list unspent outputs while it holds immature shielded coinbase: immature post-quantum and transparent coinbase is shown as pending only".into(),
            );
        }
        for (pool, value, _) in found {
            let pb = b.pools.entry(pool).or_default();
            // Never more than the wallet counts as pending (its view is the authority).
            let value = value.min(pb.pending_zat - pb.immature_coinbase_zat);
            pb.immature_coinbase_zat += value;
            b.immature_coinbase_zat += value;
        }
    }
    Ok(b)
}

/// How long `wallet balance` waits for a wallet that has just started to answer its balance
/// query ([`account_balance`]).
pub const BALANCE_LOAD_WAIT: Duration = Duration::from_secs(20);

/// The account's entry in the wallet's `z_getbalances`. `None` while the wallet is still
/// scanning (`scanned_to_tip` false and the wallet answers "catching up"): the caller reports what
/// it has so far, with `synced` false. FR1 (Linux first run): for up to about 10 s after it
/// starts, the wallet reports the node's tip in `getwalletstatus` while its balance queries
/// answer `null` (or "catching up", or without the account); a zero balance read then isn't
/// real. So this asks again every `every`, at most `wait`, and then fails with
/// [`ErrorCode::Timeout`] ("still loading") rather than report it.
fn account_balance(
    c: &RpcClient,
    account: &str,
    scanned_to_tip: bool,
    wait: Duration,
    every: Duration,
) -> Result<Option<Value>> {
    let deadline = Instant::now() + wait;
    loop {
        match c.call("z_getbalances", json!([])) {
            Ok(v) => {
                if let Some(acct) = v["accounts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|a| a["account_uuid"] == account)
                {
                    return Ok(Some(acct.clone()));
                }
            }
            Err(e) if e.message.contains("catching up") => {
                if !scanned_to_tip {
                    return Ok(None);
                }
            }
            Err(e) => return Err(e),
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(wallet_loading());
        }
        std::thread::sleep(every.min(deadline - now));
    }
}

/// The error while the wallet doesn't answer its balance yet (it has just started).
fn wallet_loading() -> Error {
    Error::new(
        ErrorCode::Timeout,
        "the wallet is still loading: it doesn't report the account's balance yet",
    )
    .hint(format!(
        "wait for it, then ask again: {}, then {}",
        names::cmd("status --wait synced --timeout 600"),
        names::cmd("wallet balance --json")
    ))
}

/// Whether the wallet answers the account's balance now (one `z_getbalances`; FR1): `None`
/// when there is no account yet or the wallet doesn't answer. Part of [`crate::doctor::SyncState`]:
/// `status --wait synced` waits for it.
pub fn balance_ready(home: &Home, config: &Config) -> Option<bool> {
    let account = WalletState::load(home, config.network).ok()?.account_uuid?;
    match running_rpc(home, config)
        .ok()?
        .call("z_getbalances", json!([]))
    {
        Ok(v) => Some(
            v["accounts"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|a| a["account_uuid"] == account.as_str()),
        ),
        Err(e) if e.message.contains("catching up") => Some(false),
        Err(_) => None,
    }
}

/// The account's coinbase that is mined but has fewer than [`COINBASE_MATURITY`] confirmations
/// at the wallet's next block (`height` + 1), per pool, and whether the list is complete.
///
/// - Shielded (Ironwood) coinbase: the wallet's listings can't say (`z_listunspent` leaves
///   immature coinbase notes out, `z_listtransactions` doesn't mark coinbase and fails on
///   zebrad's coinbase memos), so: each recent block's coinbase transaction (zebrad's
///   `getblock`), viewed by the wallet (`z_viewtransaction`: `generated`, the account's outputs).
/// - Transparent and PQ3 coinbase: `z_listunspent` (`generated`, `blockstomaturity`).
///   `z_viewtransaction` doesn't show PQ3 outputs. tcash-wallet's `z_listunspent` fails while the
///   account holds an immature shielded coinbase note: then this part is left out (`false`).
fn immature_coinbase(
    home: &Home,
    config: &Config,
    c: &RpcClient,
    account: &str,
    height: u64,
) -> Result<(Vec<ImmatureOutput>, bool)> {
    let node = crate::node::rpc(home, config);
    let mut out = vec![];
    for h in first_immature_height(height)..=height {
        let block = node.call("getblock", json!([h.to_string(), 1]))?;
        let Some(txid) = block["tx"][0].as_str() else {
            continue;
        };
        let view = match c.call("z_viewtransaction", json!([txid])) {
            Ok(v) => v,
            Err(e) if e.message.contains("non-wallet transaction") => continue,
            Err(e) => return Err(e),
        };
        out.extend(
            immature_outputs(&view, account)
                .into_iter()
                .map(|(p, v)| (p, v, h + COINBASE_MATURITY)),
        );
    }
    let complete = match c.call("z_listunspent", json!([])) {
        Ok(unspent) => {
            out.extend(immature_unspent(&unspent, account, height));
            true
        }
        Err(e) if e.message.contains("select_unspent_notes") => false,
        Err(e) => return Err(e),
    };
    Ok((out, complete))
}

/// The account's immature transparent and PQ3 coinbase outputs in `z_listunspent` (wallet at
/// `height`), with the height of the first block that can spend each.
fn immature_unspent(unspent: &Value, account: &str, height: u64) -> Vec<(String, u64, u64)> {
    unspent
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| {
            o["account_uuid"] == account
                && o["generated"] == true
                && o["blockstomaturity"].as_u64().unwrap_or(0) > 0
                && matches!(o["pool"].as_str(), Some("pq3" | "transparent"))
        })
        .filter_map(|o| {
            Some((
                o["pool"].as_str()?.to_string(),
                o["valueZat"].as_u64()?,
                height + o["blockstomaturity"].as_u64()?,
            ))
        })
        .collect()
}

/// An immature coinbase output: pool, value, and the first block that can spend it.
type ImmatureOutput = (String, u64, u64);

/// The lowest height whose coinbase is still immature at the block after `height`: mined at
/// `h`, an output has `height + 1 - h` confirmations then.
fn first_immature_height(height: u64) -> u64 {
    (height + 2).saturating_sub(COINBASE_MATURITY).max(1)
}

/// The account's shielded outputs of a coinbase transaction, from `z_viewtransaction`, per pool.
fn immature_outputs(view: &Value, account: &str) -> Vec<(String, u64)> {
    if view["generated"] != true {
        return vec![];
    }
    view["outputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| {
            o["account_uuid"] == account
                && o["outgoing"] != true
                && matches!(o["pool"].as_str(), Some("ironwood" | "orchard" | "sapling"))
        })
        .filter_map(|o| {
            Some((
                public_pool(o["pool"].as_str()?).to_string(),
                o["valueZat"].as_u64()?,
            ))
        })
        .collect()
}

/// Parses an amount in TCSH ("1.5", up to 8 decimals) into zatoshis.
pub fn parse_amount(s: &str) -> Result<u64> {
    let bad = || {
        Error::new(
            ErrorCode::Usage,
            format!("'{s}' is not an amount in {} (e.g. 1.5)", names::TICKER),
        )
    };
    let (whole, frac) = s.trim().split_once('.').unwrap_or((s.trim(), ""));
    if whole.is_empty() && frac.is_empty()
        || frac.len() > 8
        || !whole
            .chars()
            .chain(frac.chars())
            .all(|c| c.is_ascii_digit())
    {
        return Err(bad());
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| bad())?
    };
    let frac: u64 = format!("{frac:0<8}").parse().map_err(|_| bad())?;
    let zat = whole
        .checked_mul(names::ZATOSHIS_PER_COIN)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(bad)?;
    if zat == 0 {
        return Err(Error::new(
            ErrorCode::Usage,
            "the amount must be more than zero",
        ));
    }
    Ok(zat)
}

fn zat_to_decimal(zat: u64) -> String {
    format!(
        "{}.{:08}",
        zat / names::ZATOSHIS_PER_COIN,
        zat % names::ZATOSHIS_PER_COIN
    )
}

/// A finished payment.
#[derive(Debug, Serialize)]
pub struct Payment {
    /// The transaction id.
    pub txid: String,
    /// The wallet's operation id.
    pub operation_id: String,
}

/// The `z_sendmany` parameters for paying `amount_zat` to `to` from `from`.
pub fn send_params(
    network: Network,
    from: &str,
    to: &str,
    amount_zat: u64,
    memo: Option<&str>,
) -> Result<Value> {
    let kind = network.classify_address(to)?;
    let mut recipient = json!({"address": to, "amount": zat_to_decimal(amount_zat).parse::<f64>().expect("decimal")});
    if let Some(m) = memo {
        if kind.is_transparent() {
            return Err(Error::new(
                ErrorCode::Usage,
                "a memo can only be sent to a shielded (Ironwood) address",
            ));
        }
        if m.len() > 512 {
            return Err(Error::new(ErrorCode::Usage, "a memo is at most 512 bytes"));
        }
        recipient["memo"] = json!(hex::encode(m.as_bytes()));
    }
    // Paying a transparent or tcpq address reveals the recipient and amount; the caller has
    // asked for it by naming such an address.
    let policy = if kind.is_transparent() {
        "AllowRevealedRecipients"
    } else {
        "FullPrivacy"
    };
    Ok(json!([from, [recipient], 1, null, policy]))
}

/// Pays `amount_zat` to `to`, waiting for the transaction to be built and sent.
pub fn send(
    home: &Home,
    config: &Config,
    to: &str,
    amount_zat: u64,
    memo: Option<&str>,
) -> Result<Payment> {
    let from = default_unified_address(home, config)?;
    let params = send_params(config.network, &from, to, amount_zat, memo)?;
    let c = running_rpc(home, config)?;
    let sent = c
        .call("z_sendmany", params)
        .map_err(outcome_unknown)
        .and_then(|opid| wait_operation(&c, opid.as_str().unwrap_or_default()))
        .map_err(kept_by_wallet);
    sent.map_err(|e| match insufficient(&e.message) {
        // PLAN P42: say when coins that are mined but not yet mature would have covered it.
        Some((have, need)) => {
            let immature = ensure_account(home, config).and_then(|account| {
                let st = c.call("getwalletstatus", json!([]))?;
                let h = st["fully_synced_height"].as_u64().unwrap_or(0);
                Ok(immature_coinbase(home, config, &c, &account, h)?.0)
            });
            match immature {
                Ok(list) => explain_insufficient(e, have, need, &list),
                Err(_) => e,
            }
        }
        None => e,
    })
}

/// `have` and `need` from the wallet's "Insufficient balance (have X, need Y including fee)".
fn insufficient(message: &str) -> Option<(u64, u64)> {
    let rest = message.split("Insufficient balance (have ").nth(1)?;
    let (have, rest) = rest.split_once(", need ")?;
    let need = rest.split_whitespace().next()?;
    Some((have.trim().parse().ok()?, need.trim().parse().ok()?))
}

/// Adds to an insufficient-balance error how much mined coinbase is still immature and from
/// which block enough of it is spendable (`immature`: pool, value, first block that can spend
/// it).
fn explain_insufficient(e: Error, have: u64, need: u64, immature: &[(String, u64, u64)]) -> Error {
    let total: u64 = immature.iter().map(|(_, v, _)| v).sum();
    if total == 0 {
        return e;
    }
    let mut by_height: Vec<(u64, u64)> = immature.iter().map(|(_, v, h)| (*h, *v)).collect();
    by_height.sort();
    let mut acc = have;
    let enough_at = by_height.iter().find_map(|(h, v)| {
        acc += v;
        (acc >= need).then_some(*h)
    });
    let coins = |z: u64| {
        format!(
            "{} {}",
            zat_to_decimal(z)
                .trim_end_matches('0')
                .trim_end_matches('.'),
            names::TICKER
        )
    };
    let message = format!(
        "{}; {} more is mined coinbase that becomes spendable after {COINBASE_MATURITY} confirmations{}",
        e.message,
        coins(total),
        match enough_at {
            Some(h) => format!(" (enough of it for this payment at height {h})"),
            None => " (not enough for this payment even then)".to_string(),
        }
    );
    let hint = match enough_at {
        Some(h) => format!(
            "wait until the chain reaches height {h} ({} shows it), then run the same command again",
            names::cmd("node status --json")
        ),
        None => format!(
            "send at most what '{}' shows as spendable",
            names::cmd("wallet balance --json")
        ),
    };
    Error::new(e.code, message).hint(hint)
}

/// How many PQ3 coinbase outputs one shielding transaction takes (each input is about 7.9 kB;
/// docs/tcash/mining.md): more are shielded by running `wallet shield` again.
pub const PQ3_SHIELD_BATCH: u32 = 50;

/// Shields mature mined coins into the account's Ironwood receiver (PLAN P6): the account's
/// transparent coinbase, and the PQ3 coinbase of its `tcpq` address (`wallet address --pq3`,
/// `mine start --to-pq3`). Returns one payment per shielding transaction;
/// [`ErrorCode::Rejected`] if there was nothing mature to shield.
pub fn shield(home: &Home, config: &Config) -> Result<Vec<Payment>> {
    let account = ensure_account(home, config)?;
    let to = default_unified_address(home, config)?;
    let c = running_rpc(home, config)?;
    let state = WalletState::load(home, config.network)?;
    let nothing = |e: &Error| {
        let m = e.message.to_lowercase();
        m.contains("no coinbase")
            || m.contains("could not find any")
            || m.contains("no source transparent addresses")
            || m.contains("insufficient balance (have 0,")
    };
    let mut done = vec![];
    // The wallet sweeps an account's transparent coinbase when given the account's UUID; PQ3
    // coinbase only from its `tcpq` address (WPQ-3).
    let mut sources = vec![(json!(account), Value::Null)];
    if let Some(pq) = &state.pq3_address {
        sources.push((json!(pq), json!(PQ3_SHIELD_BATCH)));
    }
    for (from, limit) in sources {
        match c.call("z_shieldcoinbase", json!([from, to, null, limit])) {
            Ok(v) => {
                let opid = v["opid"].as_str().unwrap_or_default().to_string();
                done.push(wait_operation(&c, &opid).map_err(kept_by_wallet)?);
            }
            Err(e) if nothing(&e) => {}
            Err(e) => return Err(outcome_unknown(e)),
        }
    }
    if done.is_empty() {
        return Err(Error::new(
            ErrorCode::Rejected,
            format!(
                "there is no mature mined coinbase to shield (coinbase matures after {COINBASE_MATURITY} confirmations)"
            ),
        ));
    }
    Ok(done)
}

/// Before `wallet send` and `wallet shield` (FR1): waits, at most [`crate::node::MEMPOOL_WAIT`], while
/// zebrad's mempool is still disabled (zebrad finishing its sync, up to about 30 s after the
/// node counts as synced by height), calling `progress` once if it waits. Still disabled then:
/// [`ErrorCode::Rejected`] with [`crate::node::MEMPOOL_HINT`], and nothing was sent (`what`: "sent" or
/// "shielded").
pub fn wait_node_mempool(
    home: &Home,
    config: &Config,
    what: &str,
    progress: impl FnMut(),
) -> Result<()> {
    let c = RpcClient {
        timeout: Duration::from_secs(10),
        ..crate::node::rpc(home, config)
    };
    if crate::node::wait_mempool(
        &c,
        crate::node::MEMPOOL_WAIT,
        Duration::from_secs(2),
        progress,
    ) {
        Ok(())
    } else {
        Err(crate::node::mempool_still_disabled(what))
    }
}

/// A payment the wallet built and stored but couldn't hand to the node (zebrad's mempool was
/// disabled, FR1, or any other refusal of the broadcast; audit T7). The wallet stored the
/// transaction before sending it and hands it to the node again at each new block (TCASH WR1),
/// so the payment may still be made and repeating it could pay twice: the error says it is kept
/// by the wallet, with its txid when the wallet names it, and not to repeat it, with a hint. The
/// wallet's broadcast failures all start "SendTransaction: Transaction commit failed"; a payment
/// it refused after storing it but could not mark failed (audit S1) is kept too. Any other
/// failure (an earlier one, or a refusal the wallet marked failed) sent nothing and is left as
/// it is.
fn kept_by_wallet(e: Error) -> Error {
    if e.code != ErrorCode::Rejected
        || !(e.message.contains(BROADCAST_FAILED) || e.message.contains(NOT_MARKED_FAILED))
    {
        return e;
    }
    // The wallet names the kept transactions ("kept by the wallet as <txid>, <txid> (…") since
    // T7; an older wallet does not.
    let txids = e
        .message
        .split_once(KEPT_AS)
        .map(|(_, rest)| {
            rest.split(|c: char| !c.is_ascii_hexdigit())
                .take_while(|t| t.len() == 64 || t.is_empty())
                .filter(|t| t.len() == 64)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|t| !t.is_empty());
    let cause = e
        .message
        .split_once(KEPT_AS)
        .map_or(e.message.as_str(), |(cause, _)| {
            cause.trim_end_matches("; ")
        });
    let kept = match &txids {
        Some(t) => format!("kept by the wallet as {t}"),
        None => "kept by the wallet".to_string(),
    };
    let wait = if crate::node::mempool_disabled(cause) {
        "the node is still finishing sync; in a minute, "
    } else {
        ""
    };
    Error::new(
        ErrorCode::Rejected,
        format!(
            "{cause}; the transaction was {kept}, which hands it to the node again at the next block: do not repeat the payment"
        ),
    )
    .hint(format!(
        "{wait}check with {} and {} (a sent payment shows as a lower balance) instead of repeating it",
        names::cmd("wallet operations --json"),
        names::cmd("wallet balance --json")
    ))
}

/// How the wallet's error for a failed broadcast of a stored payment starts.
const BROADCAST_FAILED: &str = "SendTransaction: Transaction commit failed";
/// What precedes the kept transactions' ids in that error (tcash-wallet since audit T7).
const KEPT_AS: &str = "kept by the wallet as ";
/// How tcash-wallet says that it refused to send a payment it had built and stored but could
/// not mark it failed (audit S1; a database error): the wallet may still hand it to the node, so
/// it counts as kept. A refusal it marked failed sent nothing and is left as it is.
const NOT_MARKED_FAILED: &str = "but the wallet could not mark transaction(s)";

/// `wallet send` and `wallet shield` are not idempotent (audit FC-20): when the wallet may have
/// accepted the request but its answer was lost (a timeout, the wallet stopping mid-request, an
/// I/O error or an unreadable answer: audit T7), the error says so and how to find out, instead
/// of inviting a retry that would pay twice. The code stays as it was ([`ErrorCode::Timeout`],
/// [`ErrorCode::NotRunning`] or [`ErrorCode::Internal`]).
fn outcome_unknown(e: Error) -> Error {
    if !matches!(
        e.code,
        ErrorCode::Timeout | ErrorCode::NotRunning | ErrorCode::Internal
    ) {
        return e;
    }
    let message = format!(
        "{}; outcome unknown: the wallet may have accepted the payment: don't repeat it before checking",
        e.message
    );
    Error::new(e.code, message).hint(format!(
        "run: {} (the wallet's payments, while it runs), and {} (a sent payment shows as a lower balance); repeat only if neither shows it",
        names::cmd("wallet operations --json"),
        names::cmd("wallet balance --json")
    ))
}

/// Like [`outcome_unknown`], with the operation id: the wallet has the request.
fn operation_unfinished(e: Error, opid: &str) -> Error {
    Error::new(
        e.code,
        format!(
            "{}; operation {opid} was accepted by the wallet and may still complete: don't repeat the payment",
            e.message
        ),
    )
    .hint(format!(
        "run: {}",
        names::cmd(&format!("wallet operations --id {opid} --json"))
    ))
}

fn wait_operation(c: &RpcClient, opid: &str) -> Result<Payment> {
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    loop {
        let st = c
            .call("z_getoperationstatus", json!([[opid]]))
            .map_err(|e| operation_unfinished(e, opid))?;
        let status = st[0]["status"].as_str().unwrap_or("");
        if !matches!(status, "queued" | "executing") {
            break;
        }
        if Instant::now() > deadline {
            return Err(operation_unfinished(
                Error::new(
                    ErrorCode::Timeout,
                    format!("operation {opid} is still running"),
                ),
                opid,
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let r = c
        .call("z_getoperationresult", json!([[opid]]))
        .map_err(|e| operation_unfinished(e, opid))?;
    let r = &r[0];
    if r["status"] != "success" {
        let msg = r["error"]["message"].as_str().unwrap_or("failed");
        return Err(Error::new(ErrorCode::Rejected, msg.to_string()));
    }
    Ok(Payment {
        txid: r["result"]["txid"].as_str().unwrap_or_default().to_string(),
        operation_id: opid.to_string(),
    })
}

/// One of the wallet's asynchronous operations (`z_sendmany`, `z_shieldcoinbase`).
#[derive(Debug, Serialize)]
pub struct Operation {
    /// The operation id (`opid-…`), as `wallet send` and `wallet shield` return it.
    pub operation_id: String,
    /// The RPC method, e.g. `z_sendmany`.
    pub method: Option<String>,
    /// `queued`, `executing`, `success`, `failed` or `cancelled`.
    pub status: String,
    /// Unix time it was created.
    pub creation_time: Option<u64>,
    /// The transaction id, once it succeeded.
    pub txid: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// Its parameters (for `z_sendmany`: from, recipients and amounts, minconf, fee, policy).
    pub params: Value,
}

/// The wallet's operations since it started (all, or `id`; empty if it has no such operation),
/// oldest first. The wallet keeps them in memory only: after a restart, `wallet balance` is the
/// way to see whether a payment left.
pub fn operations(home: &Home, config: &Config, id: Option<&str>) -> Result<Vec<Operation>> {
    let c = running_rpc(home, config)?;
    let v = c.call("z_getoperationstatus", operations_params(id))?;
    let mut ops: Vec<Operation> = v
        .as_array()
        .into_iter()
        .flatten()
        .map(parse_operation)
        .collect();
    ops.sort_by_key(|o| o.creation_time);
    Ok(ops)
}

/// `z_getoperationstatus`'s parameters: always the list of ids, empty for all (tcash-wallet
/// refuses a call without it).
fn operations_params(id: Option<&str>) -> Value {
    json!([id.into_iter().collect::<Vec<_>>()])
}

fn parse_operation(v: &Value) -> Operation {
    let text = |v: &Value| v.as_str().map(str::to_string);
    Operation {
        operation_id: text(&v["id"]).unwrap_or_default(),
        method: text(&v["method"]),
        status: text(&v["status"]).unwrap_or_default(),
        creation_time: v["creation_time"].as_u64(),
        txid: text(&v["result"]["txid"]),
        error: text(&v["error"]["message"]),
        params: v.get("params").cloned().unwrap_or(Value::Null),
    }
}

/// Writes a snapshot of the wallet database into `dir` (default `wallet/<network>/backups/`).
pub fn backup_db(home: &Home, config: &Config, dir: Option<&Path>) -> Result<PathBuf> {
    require_wallet(home, config.network)?;
    let dir = dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.wallet_dir(config.network).join("backups"));
    fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
    fsutil::make_private_dir(&dir)?;
    let dest = dir.join(format!("wallet-{}-{}.db", config.network, crate::now()));
    run_wallet(home, config, &["backup", &dest.display().to_string()], None)?;
    let mut s = WalletState::load(home, config.network)?;
    s.last_db_backup = Some((crate::now(), dest.display().to_string()));
    s.save(home, config.network)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CLI UX1-5: an exported phrase (`wallet backup --to-file`) whose backup isn't confirmed is
    /// "exported, offline backup not confirmed yet", not "not backed up yet".
    #[test]
    fn ux1_an_exported_phrase_only_needs_its_backup_confirmed() {
        let d = tempfile::tempdir().unwrap();
        let mut s = WalletState::default();
        assert!(
            s.backup_reminder()
                .unwrap()
                .starts_with("the recovery phrase is not backed up yet: ")
        );
        let file = d.path().join("phrase.txt");
        std::fs::write(&file, "words").unwrap();
        let f = file.display().to_string();
        s.phrase_files = vec![f.clone()];
        assert_eq!(
            s.backup_reminder().unwrap(),
            format!(
                "Recovery phrase exported to {f}; offline backup not confirmed yet: once it is written down and stored offline, run: tcash wallet backup --confirm (without a terminal: tcash wallet backup --confirm --backup-confirmed), then delete the file"
            )
        );
        std::fs::remove_file(&file).unwrap();
        assert!(s.backup_reminder().unwrap().starts_with(
            "Recovery phrase exported (the file is gone now); offline backup not confirmed yet: "
        ));
        s.backup_confirmed_at = Some(1);
        assert_eq!(s.backup_reminder(), None);
    }

    /// FR1: right after it starts, the wallet answers its balance query with `null` (or without
    /// the account, or "catching up" at the tip) for a few seconds: `wallet balance` waits, and
    /// never reports that as a zero balance.
    #[test]
    fn a_wallet_still_loading_has_no_balance_yet() {
        let ok = |result: Value| json!({"jsonrpc": "2.0", "id": 1, "result": result});
        let catching_up = json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -4,
            "message": "Wallet is catching up with the chain (scanned 10 of 12)"}});
        let acct = json!({"account_uuid": "u1", "ironwood": {"spendable": {"valueZat": 5}}});
        let loaded = ok(json!({"accounts": [acct.clone()]}));
        let every = Duration::from_millis(10);

        let d = tempfile::tempdir().unwrap();
        let (c, methods) = crate::rpc::mock_endpoint(
            d.path(),
            vec![
                ok(Value::Null),
                ok(json!({"accounts": []})),
                catching_up.clone(),
                loaded.clone(),
            ],
        );
        let got = account_balance(&c, "u1", true, Duration::from_secs(30), every).unwrap();
        assert_eq!(got, Some(acct));
        assert_eq!(methods.lock().unwrap().len(), 4);

        // Still null at the deadline: exit 10 with a hint, not a zero balance.
        let d = tempfile::tempdir().unwrap();
        let (c, _) = crate::rpc::mock_endpoint(d.path(), vec![ok(Value::Null)]);
        let e = account_balance(&c, "u1", true, Duration::from_millis(100), every).unwrap_err();
        assert_eq!((e.code, e.code.exit_code()), (ErrorCode::Timeout, 10));
        assert!(e.message.contains("still loading"), "{}", e.message);
        assert!(e.hint.unwrap().contains("tcash status --wait synced"));

        // A wallet still scanning: what it has so far, at once (the caller says it's syncing).
        let d = tempfile::tempdir().unwrap();
        let (c, methods) = crate::rpc::mock_endpoint(d.path(), vec![catching_up]);
        let got = account_balance(&c, "u1", false, Duration::from_secs(30), every).unwrap();
        assert_eq!(got, None);
        assert_eq!(methods.lock().unwrap().len(), 1);
    }

    /// FR1: a payment the wallet built while zebrad's mempool was disabled stays in the wallet,
    /// which sends it again: the error says not to repeat it, with a hint (an older wallet, which
    /// does not name the transaction).
    #[test]
    fn a_payment_refused_by_a_disabled_mempool_is_not_repeated() {
        let e = kept_by_wallet(Error::new(
            ErrorCode::Rejected,
            "SendTransaction: Transaction commit failed:: mempool is disabled since synchronization is behind the chain tip",
        ));
        assert_eq!(e.code.exit_code(), 14);
        assert_eq!(
            e.message,
            "SendTransaction: Transaction commit failed:: mempool is disabled since synchronization is behind the chain tip; the transaction was kept by the wallet, which hands it to the node again at the next block: do not repeat the payment"
        );
        let hint = e.hint.unwrap();
        assert!(
            hint.starts_with("the node is still finishing sync"),
            "{hint}"
        );
        assert!(hint.contains("tcash wallet balance --json"), "{hint}");
        // Refusals before the wallet stored anything and outcome-unknown errors are left as
        // they are.
        let other = kept_by_wallet(Error::new(ErrorCode::Rejected, "Insufficient balance"));
        assert_eq!(
            (other.message.as_str(), other.hint),
            ("Insufficient balance", None)
        );
        let t = kept_by_wallet(Error::new(ErrorCode::Timeout, "mempool is disabled"));
        assert_eq!(t.code, ErrorCode::Timeout);
        assert!(t.hint.is_none());
    }

    /// Audit S1: a payment the wallet built but refused to send (a post-build check failed) is
    /// marked failed by the wallet and never sent: a plain refusal, left as the wallet says it,
    /// never "kept by the wallet". Only if the wallet could not mark it failed is it kept.
    #[test]
    fn a_payment_the_wallet_refused_after_building_is_a_plain_refusal() {
        let a = "ab".repeat(32);
        let refused = format!(
            "tcash-wallet z_sendmany: Internal error: the transaction's post-quantum transparent outputs differ from the requested payments; not sent: the wallet marked transaction(s) {a} failed and will never send them"
        );
        let e = kept_by_wallet(Error::new(ErrorCode::Rejected, refused.clone()));
        assert_eq!(e.code, ErrorCode::Rejected);
        assert_eq!(e.message, refused);
        assert!(!e.message.contains("kept"), "{e}");
        assert!(e.hint.is_none());
        // The wallet could not mark it failed (a database error): it may still be sent, so it
        // is kept, and not to be repeated.
        let e = kept_by_wallet(Error::new(
            ErrorCode::Rejected,
            format!(
                "tcash-wallet z_sendmany: refused; not sent now, but the wallet could not mark transaction(s) {a} (database is locked) failed: it may hand them to the node at a later block until they expire"
            ),
        ));
        assert!(
            e.message
                .ends_with("the transaction was kept by the wallet, which hands it to the node again at the next block: do not repeat the payment"),
            "{e}"
        );
        assert!(e.hint.is_some());
    }

    /// Audit T7: any broadcast failure after the wallet stored the payment (not only a disabled
    /// mempool) says "kept by the wallet, do not repeat", with the txids the wallet names.
    #[test]
    fn any_failed_broadcast_of_a_stored_payment_is_kept_with_its_txid() {
        let a = "ab".repeat(32);
        let b = "0c".repeat(32);
        let e = kept_by_wallet(Error::new(
            ErrorCode::Rejected,
            format!(
                "tcash-wallet z_sendmany: SendTransaction: Transaction commit failed:: transaction did not pass consensus validation; kept by the wallet as {a}, {b} (the wallet hands its unmined transactions to the node again at each new block): do not repeat the payment"
            ),
        ));
        assert_eq!(e.code, ErrorCode::Rejected);
        assert_eq!(
            e.message,
            format!(
                "tcash-wallet z_sendmany: SendTransaction: Transaction commit failed:: transaction did not pass consensus validation; the transaction was kept by the wallet as {a}, {b}, which hands it to the node again at the next block: do not repeat the payment"
            )
        );
        assert_eq!(
            e.hint.as_deref(),
            Some(
                "check with tcash wallet operations --json and tcash wallet balance --json (a sent payment shows as a lower balance) instead of repeating it"
            )
        );
        // The same from a disabled mempool: also the wait.
        let e = kept_by_wallet(Error::new(
            ErrorCode::Rejected,
            format!(
                "SendTransaction: Transaction commit failed:: mempool is disabled; kept by the wallet as {a} (the wallet ...): do not repeat the payment"
            ),
        ));
        assert!(
            e.message.contains(&format!("kept by the wallet as {a},")),
            "{e}"
        );
        assert!(
            e.hint
                .unwrap()
                .starts_with("the node is still finishing sync")
        );
    }

    #[test]
    fn a_lost_answer_says_the_payment_may_have_left() {
        // The request may have reached the wallet: no invitation to retry. An I/O error or an
        // unreadable answer (exit 1) is as unknown as a timeout (audit T7).
        for code in [
            ErrorCode::Timeout,
            ErrorCode::NotRunning,
            ErrorCode::Internal,
        ] {
            let e = outcome_unknown(Error::new(code, "tcash-wallet RPC z_sendmany timed out"));
            assert_eq!(e.code, code);
            assert!(e.message.contains("outcome unknown"), "{e}");
            assert!(e.message.contains("don't repeat it"), "{e}");
            assert!(
                e.hint
                    .as_deref()
                    .is_some_and(|h| h.starts_with("run: tcash wallet operations --json")),
                "{e:?}"
            );
        }
        // A refusal is definite: unchanged.
        let e = outcome_unknown(Error::new(ErrorCode::Rejected, "Insufficient balance"));
        assert_eq!(e.message, "Insufficient balance");
        assert!(e.hint.is_none());
        let e = operation_unfinished(
            Error::new(ErrorCode::Timeout, "operation opid-1 is still running"),
            "opid-1",
        );
        assert_eq!(
            e.hint.as_deref(),
            Some("run: tcash wallet operations --id opid-1 --json")
        );
        assert!(e.message.contains("don't repeat the payment"));
    }

    #[test]
    fn operations_params_always_pass_the_id_list() {
        assert_eq!(operations_params(None), json!([[]]));
        assert_eq!(operations_params(Some("opid-1")), json!([["opid-1"]]));
    }

    #[test]
    fn operations_parse_the_wallets_status() {
        let ok = parse_operation(&json!({
            "id": "opid-1", "method": "z_sendmany", "status": "success", "creation_time": 7,
            "result": {"txid": "ab"}, "execution_secs": 3,
            "params": {"fromaddress": "x", "amounts": [{"address": "y", "amount": 1.5}]}
        }));
        assert_eq!(ok.operation_id, "opid-1");
        assert_eq!(ok.method.as_deref(), Some("z_sendmany"));
        assert_eq!(ok.txid.as_deref(), Some("ab"));
        assert_eq!(ok.params["amounts"][0]["amount"], 1.5);
        let failed = parse_operation(&json!({
            "id": "opid-2", "status": "failed", "creation_time": 8,
            "error": {"code": -6, "message": "Insufficient balance"}
        }));
        assert_eq!(failed.error.as_deref(), Some("Insufficient balance"));
        assert!(failed.txid.is_none() && failed.params.is_null());
    }

    /// Review of INST1, item 8: a wallet whose `zallet.toml` predates the current settings (the
    /// backup gate before PLAN P58) or the installed wallet version is outdated; one written now
    /// is not.
    #[cfg(unix)]
    #[test]
    fn a_config_from_before_the_update_is_outdated() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let c = Config::new(Network::Testnet);
        fs::create_dir_all(home.bin_dir()).unwrap();
        let exe = home.bin(names::WALLET_BIN);
        let version = |v: &str| {
            fs::write(&exe, format!("#!/bin/sh\necho tcash-wallet {v}\n")).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        };
        version("0.1.0");
        fs::write(home.bin(names::WALLET_BACKEND_BIN), "").unwrap();
        let file = home
            .wallet_dir(Network::Testnet)
            .join(names::WALLET_CONFIG_FILE);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        // None yet: outdated (written at the next start).
        assert!(config_outdated(&home, &c).unwrap());
        let now = wallet_toml(&home, &c, "0.1.0");
        fs::write(&file, now.replace("require_backup = false\n", "")).unwrap();
        assert!(config_outdated(&home, &c).unwrap());
        fs::write(&file, &now).unwrap();
        assert!(!config_outdated(&home, &c).unwrap());
        // A new wallet version installed: outdated again.
        version("0.2.0");
        assert!(config_outdated(&home, &c).unwrap());
        // Not running: nothing to restart.
        assert!(!restart_if_outdated(&home, &c).unwrap());
    }

    #[test]
    fn wallet_toml_uses_cookies_and_local_ports() {
        let home = Home::at("/h");
        let c = Config::new(Network::Regtest);
        let t = wallet_toml(&home, &c, "0.1.0-beta.4");
        let v: toml::Value = toml::from_str(&t).unwrap();
        assert_eq!(v["consensus"]["network"].as_str(), Some("tcashregtest"));
        assert_eq!(
            v["indexer"]["validator_address"].as_str(),
            Some("127.0.0.1:18543")
        );
        assert_eq!(
            v["indexer"]["validator_cookie_path"].as_str(),
            Some("/h/node/regtest/.cookie")
        );
        assert_eq!(
            v["indexer"]["read_state_service"]["grpc_address"].as_str(),
            Some("127.0.0.1:18541")
        );
        assert_eq!(
            v["indexer"]["read_state_service"]["zebra_state_path"].as_str(),
            Some("/h/node/regtest/state")
        );
        assert_eq!(v["rpc"]["bind"][0].as_str(), Some("127.0.0.1:18549"));
        assert!(v["rpc"].get("auth").is_none(), "no passwords");
        assert!(!t.contains("password"));
        assert_eq!(
            v["features"]["as_of_version"].as_str(),
            Some("0.1.0-beta.4")
        );
        // PLAN P58: the wallet derives addresses before the backup is confirmed, on every network.
        for n in Network::ALL {
            let t = wallet_toml(&home, &Config::new(n), "0.1.0-beta.4");
            let v: toml::Value = toml::from_str(&t).unwrap();
            assert_eq!(v["keystore"]["require_backup"].as_bool(), Some(false));
        }
    }

    #[test]
    fn amounts() {
        assert_eq!(parse_amount("1.5").unwrap(), 150_000_000);
        assert_eq!(parse_amount("0.00000001").unwrap(), 1);
        assert_eq!(parse_amount("2").unwrap(), 200_000_000);
        assert_eq!(parse_amount(".5").unwrap(), 50_000_000);
        for bad in [
            "",
            ".",
            "0",
            "1.123456789",
            "-1",
            "1e3",
            "abc",
            "99999999999999999999",
        ] {
            assert!(parse_amount(bad).is_err(), "{bad}");
        }
        assert_eq!(zat_to_decimal(150_000_001), "1.50000001");
    }

    #[test]
    fn send_parameters_choose_the_privacy_policy() {
        let n = Network::Regtest;
        let ua = format!("tcuregtest1{}", "q".repeat(60));
        let p = send_params(n, &ua, &ua, 150_000_000, Some("hi")).unwrap();
        assert_eq!(p[4], "FullPrivacy");
        assert_eq!(p[1][0]["amount"], 1.5);
        assert_eq!(p[1][0]["memo"], "6869");
        let t = "Tm9iMLAuYMzJ6jtFLcA7rzUmfreGuKvr7Ma";
        assert_eq!(
            send_params(n, &ua, t, 1, None).unwrap()[4],
            "AllowRevealedRecipients"
        );
        assert!(send_params(n, &ua, t, 1, Some("memo")).is_err());
        assert!(send_params(n, &ua, &format!("tcutest1{}", "q".repeat(60)), 1, None).is_err());
    }

    #[test]
    fn immature_coinbase_is_found_per_pool() {
        let acct = "a-1";
        // Wallet at height 200: coinbase mined at 102..=200 is immature (99 to 1
        // confirmations at block 201), at 101 mature (100 confirmations).
        assert_eq!(first_immature_height(200), 102);
        assert_eq!(first_immature_height(50), 1);
        let out = |a: &str, pool: &str, v: u64, outgoing: bool| json!({"account_uuid": a, "pool": pool, "valueZat": v, "outgoing": outgoing});
        let view = json!({"generated": true, "outputs": [
            out(acct, "ironwood", 11, false),
            out(acct, "pq3", 7, false),
            out("other", "ironwood", 1, false),
            out(acct, "ironwood", 5, true)
        ]});
        assert_eq!(
            immature_outputs(&view, acct),
            vec![("ironwood".to_string(), 11)],
            "PQ3 comes from z_listunspent"
        );
        let unspent = json!([
            {"account_uuid": acct, "pool": "pq3", "generated": true, "blockstomaturity": 3, "valueZat": 7},
            {"account_uuid": acct, "pool": "pq3", "generated": true, "blockstomaturity": 0, "valueZat": 100},
            {"account_uuid": acct, "pool": "pq3", "generated": false, "valueZat": 1000},
            {"account_uuid": acct, "pool": "transparent", "generated": true, "blockstomaturity": 1, "valueZat": 5},
            {"account_uuid": "other", "pool": "pq3", "generated": true, "blockstomaturity": 9, "valueZat": 3},
            {"account_uuid": acct, "pool": "ironwood", "confirmations": 150, "valueZat": 9}
        ]);
        assert_eq!(
            immature_unspent(&unspent, acct, 200),
            vec![
                ("pq3".to_string(), 7, 203),
                ("transparent".to_string(), 5, 201)
            ]
        );
        let payment = json!({"generated": false, "outputs": [out(acct, "ironwood", 13, false)]});
        assert!(immature_outputs(&payment, acct).is_empty());
        // An inherited pool's output (never on TCASH) is shown as `legacy` (PLAN P53).
        let legacy = json!({"generated": true, "outputs": [out(acct, "orchard", 3, false)]});
        assert_eq!(
            immature_outputs(&legacy, acct),
            vec![("legacy".to_string(), 3)]
        );
    }

    #[test]
    fn balance_pools_never_name_a_legacy_pool() {
        // PLAN P53: the inherited pools the wallet reports are shown as `legacy`, summed.
        let v = |s: u64, p: u64| json!({"spendable": {"valueZat": s}, "pending": {"valueZat": p}});
        let acct = json!({
            "ironwood": v(10, 1),
            "pq3": {"regular": {"spendable": {"valueZat": 4}}, "coinbase": {"pending": {"valueZat": 2}}},
            "orchard": v(5, 0),
            "sapling": v(0, 7),
        });
        let pools = pool_balances(&acct);
        let names: Vec<&str> = pools.keys().map(String::as_str).collect();
        assert_eq!(names, ["ironwood", "legacy", "pq3"]);
        assert_eq!(
            (pools["legacy"].spendable_zat, pools["legacy"].pending_zat),
            (5, 7)
        );
        assert_eq!(
            (pools["pq3"].spendable_zat, pools["pq3"].pending_zat),
            (4, 2)
        );
        let shown = serde_json::to_string(&pools).unwrap();
        for word in ["sprout", "sapling", "orchard"] {
            assert!(!shown.contains(word), "{shown}");
        }
    }

    #[test]
    fn insufficient_balance_names_immature_coinbase() {
        let e = Error::new(
            ErrorCode::Rejected,
            "Insufficient balance (have 50000000, need 150010000 including fee)",
        );
        assert_eq!(insufficient(&e.message), Some((50_000_000, 150_010_000)));
        assert_eq!(insufficient("some other error"), None);
        let immature = [
            ("ironwood".to_string(), 208_333_333, 230),
            ("ironwood".to_string(), 208_333_333, 210),
            ("pq3".to_string(), 1, 205),
        ];
        let x = explain_insufficient(e.clone(), 50_000_000, 150_010_000, &immature);
        assert_eq!(x.code, ErrorCode::Rejected);
        assert!(
            x.message.ends_with(
                "; 4.16666667 TCSH more is mined coinbase that becomes spendable after 100 confirmations (enough of it for this payment at height 210)"
            ),
            "{}",
            x.message
        );
        assert!(x.hint.unwrap().contains("height 210"));
        // Not enough even when all of it matures.
        let x = explain_insufficient(e.clone(), 0, 1_000_000_000, &immature);
        assert!(
            x.message.contains("not enough for this payment even then"),
            "{}",
            x.message
        );
        // Nothing immature: the wallet's error as it was.
        assert_eq!(explain_insufficient(e.clone(), 0, 1, &[]), e);
    }

    #[test]
    fn quiz_prompts_are_parsed() {
        let s = "how to obtain…\n\nEnter word #\u{2068}3\u{2069}: ";
        assert_eq!(quiz_position(s, 0), Some(3));
        assert_eq!(quiz_position(s, 1), None);
        let s2 = format!("{s}Enter word #12: ");
        assert_eq!(quiz_position(&s2, 1), Some(12));
        assert_eq!(quiz_position("Enter word #1", 0), None, "incomplete prompt");
    }

    #[test]
    fn seed_fingerprint_is_found_in_wallet_output() {
        let out = "\u{1b}[2mlog\u{1b}[0m\nSeed fingerprint: zip32seedfp1abc\n\nThis phrase…";
        assert_eq!(
            parse_seed_fingerprint(out).as_deref(),
            Some("zip32seedfp1abc")
        );
        assert_eq!(parse_seed_fingerprint("nothing"), None);
    }

    #[test]
    fn phrase_text_is_read_into_one_buffer() {
        let text = read_phrase_text(
            "# TCASH recovery phrase\n  legal winner\r\nthank year wave sausage worth useful legal winner\n\n# end\nthank yellow\n"
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(text.capacity(), MAX_PHRASE_TEXT + 64, "never grown");
        let words = phrase_words(&text);
        assert_eq!(
            words.as_str(),
            "legal winner thank year wave sausage worth useful legal winner thank yellow"
        );
        assert!(words.capacity() <= text.len());
        assert_eq!(phrase_words("# only a comment\n").as_str(), "");
        let max = "a".repeat(MAX_PHRASE_TEXT);
        let t = read_phrase_text(max.as_bytes()).unwrap();
        assert_eq!(t.capacity(), MAX_PHRASE_TEXT + 64);
        assert!(read_phrase_text(format!("{max}b").as_bytes()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_exits_before_reading_is_waited_for_and_its_status_kept() {
        // 1 MiB: more than a pipe holds, so the write hits the closed pipe.
        let big = vec![b'x'; 1 << 20];
        let sh = |script: &str| {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c
        };
        let out = run_with_input(sh("echo secret >&2; exit 3"), Some(&big)).unwrap();
        assert_eq!(out.status.code(), Some(3));
        // Read and accepted: success, its output kept.
        let out = run_with_input(sh("wc -c"), Some(&big)).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1048576");
        // Closed its input but succeeded: the lost input is an error.
        let e = run_with_input(sh("exec 0<&-; exit 0"), Some(&big)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    #[test]
    fn phrases_and_receivers() {
        check_phrase(&[["abandon"; 23].join(" ").as_str(), "art"].join(" ")).unwrap();
        assert!(check_phrase("abandon abandon").is_err());
        assert!(check_phrase(&(["Abandon"; 11].join(" ") + " about")).is_err());
        // P39: the default receive address is Ironwood with a PQ3 receiver.
        assert_eq!(
            receiver_types(AddressKind::Ironwood),
            Some(vec!["orchard", "pq3"])
        );
        assert_eq!(receiver_types(AddressKind::Unified), None);
        // Agent trial 2: `wallet address` said "ironwood" and `mine start` "unified" for the
        // same address. `address_type` names it one way in both.
        use crate::network::AddressType;
        assert_eq!(address_type(AddressKind::Ironwood), AddressType::Unified);
        assert_eq!(address_type(AddressKind::Unified), AddressType::Unified);
        assert_eq!(address_type(AddressKind::Pq), AddressType::Pq);
        // PLAN P58: no backup gate on any network.
        assert!(Network::ALL.iter().all(|&n| !requires_backup(n)));
    }

    #[test]
    fn age_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let id = age::x25519::Identity::generate();
        let idf = d.path().join(IDENTITY_FILE);
        fs::write(
            &idf,
            format!(
                "# test\n{}\n",
                age::secrecy::ExposeSecret::expose_secret(&id.to_string())
            ),
        )
        .unwrap();
        let phrase = ["abandon"; 23].join(" ") + " art";
        let mut ct = vec![];
        let enc = age::Encryptor::with_recipients(std::iter::once(
            &id.to_public() as &dyn age::Recipient
        ))
        .unwrap();
        let armor = age::armor::ArmoredWriter::wrap_output(&mut ct, age::armor::Format::AsciiArmor)
            .unwrap();
        let mut w = enc.wrap_output(armor).unwrap();
        w.write_all(phrase.as_bytes()).unwrap();
        w.finish().unwrap().finish().unwrap();
        assert_eq!(decrypt_age(&idf, &ct).unwrap().as_str(), phrase);
        let other = d.path().join("other.txt");
        fs::write(
            &other,
            age::secrecy::ExposeSecret::expose_secret(
                &age::x25519::Identity::generate().to_string(),
            ),
        )
        .unwrap();
        assert!(decrypt_age(&other, &ct).is_err());
    }

    /// Audit T1: a restored wallet without accounts recovers account 0 from the chain's start;
    /// a new one gets a new account; a wallet with an account gets nothing new.
    #[test]
    fn a_restored_wallet_recovers_its_account_from_the_chains_start() {
        let none = json!([]);
        let one = json!([{"account_uuid": "u1", "addresses": []}]);
        assert_eq!(account_action(true, &none), AccountAction::Recover);
        assert_eq!(account_action(false, &none), AccountAction::Create);
        assert_eq!(account_action(true, &one), AccountAction::Use("u1".into()));
        assert_eq!(account_action(false, &one), AccountAction::Use("u1".into()));
        for n in [Network::Mainnet, Network::Testnet, Network::Regtest] {
            assert_eq!(recovery_birthday(n), 1);
        }
        assert_eq!(
            recover_params("zip32seedfp1x", 1),
            json!([[{"name": "default", "seedfp": "zip32seedfp1x", "zip32_account_index": 0,
                     "birthday_height": 1}]])
        );
    }

    /// `ensure_account` against a wallet's RPC: which method makes the account, what is recorded,
    /// and that a rerun after a run that died before recording the account makes no second one.
    #[test]
    fn the_account_is_recovered_once_and_recorded() {
        let ok = |result: Value| json!({"jsonrpc": "2.0", "id": 1, "result": result});
        let config = Config::new(Network::Regtest);
        let run = |state: WalletState, answers: Vec<Value>| {
            let d = tempfile::tempdir().unwrap();
            let home = Home::at(d.path());
            fs::create_dir_all(home.wallet_dir(Network::Regtest)).unwrap();
            let (c, methods) = crate::rpc::mock_endpoint(d.path(), answers);
            let uuid =
                ensure_account_with(&home, &config, &c, state, Duration::ZERO, &mut || {}).unwrap();
            let saved = WalletState::load(&home, Network::Regtest).unwrap();
            let methods = methods.lock().unwrap().clone();
            (uuid, saved, methods)
        };
        let restored = WalletState {
            seed_fingerprint: Some("zip32seedfp1x".into()),
            restored: true,
            ..Default::default()
        };

        // Restored, no account: z_recoveraccounts, and the recovery is recorded.
        let (uuid, saved, methods) = run(
            restored.clone(),
            vec![
                ok(json!([])),
                ok(
                    json!({"accounts": [{"account_uuid": "r1", "seedfp": "zip32seedfp1x",
                                        "zip32_account_index": 0}]}),
                ),
            ],
        );
        assert_eq!(uuid, "r1");
        assert_eq!(methods, ["z_listaccounts", "z_recoveraccounts"]);
        assert_eq!(saved.account_uuid.as_deref(), Some("r1"));
        assert_eq!(saved.recovery_birthday, Some(1));
        assert!(saved.recovering());

        // New, no account: z_getnewaccount; nothing is recovering.
        let (uuid, saved, methods) = run(
            WalletState::default(),
            vec![ok(json!([])), ok(json!({"account_uuid": "n1"}))],
        );
        assert_eq!(uuid, "n1");
        assert_eq!(methods, ["z_listaccounts", "z_getnewaccount"]);
        assert!(!saved.recovering() && saved.recovery_birthday.is_none());

        // The run died after the wallet recovered the account and before tcash recorded it:
        // the rerun takes the wallet's account and still reports the recovery.
        let died = WalletState {
            recovery_birthday: Some(1),
            ..restored.clone()
        };
        let (uuid, saved, methods) = run(died, vec![ok(json!([{"account_uuid": "r1"}]))]);
        assert_eq!(uuid, "r1");
        assert_eq!(methods, ["z_listaccounts"]);
        assert!(saved.recovering());

        // A restored wallet that already has an account (e.g. one restored before T1): used as is.
        let (uuid, saved, methods) = run(restored, vec![ok(json!([{"account_uuid": "t1"}]))]);
        assert_eq!((uuid.as_str(), methods.len()), ("t1", 1));
        assert!(!saved.recovering());
    }

    /// The recovery is over once the wallet has stayed caught up for RECOVERY_SETTLE (two PQ3 gap
    /// checks); falling behind again starts the wait over. A new wallet never recovers.
    #[test]
    fn recovery_ends_after_the_wallet_stays_caught_up() {
        let settle = RECOVERY_SETTLE.as_secs();
        let mut s = WalletState {
            recovery_birthday: Some(1),
            ..Default::default()
        };
        assert!(s.recovering());
        assert!(!s.observe_recovery(false, 100));
        assert!(s.observe_recovery(true, 100));
        assert_eq!(s.recovery_caught_up_at, Some(100));
        assert!(!s.observe_recovery(true, 100 + settle - 1));
        assert!(s.recovering());
        // A PQ3 gap extension queued a rescan: behind again, so the wait starts over.
        assert!(s.observe_recovery(false, 100 + settle - 1));
        assert!(s.observe_recovery(true, 200));
        assert!(s.observe_recovery(true, 200 + settle));
        assert!(!s.recovering() && s.recovery_done_at == Some(200 + settle));
        // Over for good: a later sync lag is ordinary syncing.
        assert!(!s.observe_recovery(false, 500));
        assert!(!s.recovering());
        let mut new = WalletState::default();
        assert!(!new.observe_recovery(true, 100) && !new.recovering());
    }

    #[test]
    fn without_a_wallet() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        let c = Config::new(Network::Regtest);
        assert!(!exists(&home, Network::Regtest));
        assert_eq!(
            balance(&home, &c).unwrap_err().code,
            ErrorCode::NotInitialized
        );
        assert_eq!(
            reveal_mnemonic(&home, &c).unwrap_err().code,
            ErrorCode::NotInitialized
        );
        assert_eq!(
            create(&home, &c, SeedSource::Generate).unwrap_err().code,
            ErrorCode::BinaryMissing
        );
        fs::create_dir_all(home.wallet_dir(Network::Regtest)).unwrap();
        fs::write(home.wallet_dir(Network::Regtest).join(DB_FILE), "").unwrap();
        assert_eq!(
            create(&home, &c, SeedSource::Generate).unwrap_err().code,
            ErrorCode::AlreadyExists
        );
    }
}
