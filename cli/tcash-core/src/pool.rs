//! Pool mining: `tcash-nheqminer` (CPU solvers) or `tcash-nheqminer-cuda` (NVIDIA, GPL) against a
//! stratum pool (PLAN-ONBOARDING §5; docs/tcash/mining.md, docs/tcash/pool.md), managed like the
//! node: a background process with a pid file in `miner/<network>/`, a log in `logs/`, and its
//! hash rate and shares read from that log.
//!
//! The miners are built for Linux x86-64 only (release/build-in-container.sh). Elsewhere a miner
//! someone built and put in `~/.tcash/bin` is used; without one, `tcash` says what to do instead.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorCode, Result};
use crate::network::Network;
use crate::paths::Home;
use crate::process::Managed;
use crate::{install, names};

/// The platform the pool miners are built for.
pub const MINER_PLATFORM: &str = "linux-x86_64";

/// How long `mine start` watches a new miner for an early exit (bad arguments, no pool).
pub const STARTUP_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// A stratum pool's address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolUrl {
    /// Host name or IP.
    pub host: String,
    /// TCP port.
    pub port: u16,
}

impl PoolUrl {
    /// `host:port`, as nheqminer's `-l` takes it.
    pub fn location(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Parses `stratum+tcp://host:port`, `stratum://host:port` or `host:port`. TLS pools are
/// refused: nheqminer speaks plain stratum only.
pub fn parse_pool_url(s: &str) -> Result<PoolUrl> {
    let bad = |why: &str| {
        Error::new(
            ErrorCode::Usage,
            format!("'{s}' is not a stratum pool address: {why}"),
        )
        .hint("use stratum+tcp://HOST:PORT (or HOST:PORT), e.g. stratum+tcp://pool.example:3333")
    };
    let rest = match s.split_once("://") {
        None => s,
        Some(("stratum+tcp" | "stratum" | "tcp", rest)) => rest,
        Some(("stratum+ssl" | "stratum+tls" | "ssl" | "tls", _)) => {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "the pool miner speaks plain stratum only, not TLS",
            )
            .hint("use the pool's stratum+tcp:// address"));
        }
        Some(_) => return Err(bad("unknown scheme")),
    };
    let rest = rest.trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':').ok_or_else(|| bad("no port"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port: u16 = port
        .parse()
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| bad("bad port"))?;
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c))
    {
        return Err(bad("bad host"));
    }
    Ok(PoolUrl {
        host: host.to_string(),
        port,
    })
}

/// Checks a worker name: letters, digits, `-` and `_`, at most 32 characters.
pub fn check_worker(w: &str) -> Result<()> {
    if w.is_empty()
        || w.len() > 32
        || !w
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(Error::new(
            ErrorCode::Usage,
            format!("'{w}' is not a worker name: use 1 to 32 letters, digits, '-' or '_'"),
        ));
    }
    Ok(())
}

/// The pool miner process.
pub fn process(home: &Home, network: Network) -> Managed {
    Managed {
        name: names::POOL_MINER_BIN.into(),
        pid_file: miner_dir(home, network).join(format!("{}.pid", names::POOL_MINER_BIN)),
        log_file: home.log_file(names::POOL_MINER_BIN, network),
    }
}

/// `miner/<network>/`.
pub fn miner_dir(home: &Home, network: Network) -> PathBuf {
    home.miner_dir().join(network.as_str())
}

/// What the running miner was started with, to restart it only when that changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinerRun {
    /// The executable.
    pub exe: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
}

impl MinerRun {
    fn file(home: &Home, network: Network) -> PathBuf {
        miner_dir(home, network).join("pool-miner.json")
    }

    /// The last start's record, if any.
    pub fn load(home: &Home, network: Network) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::file(home, network)).ok()?).ok()
    }

    /// Records this start.
    pub fn save(&self, home: &Home, network: Network) -> Result<()> {
        crate::fsutil::write_atomic(
            &Self::file(home, network),
            &serde_json::to_vec_pretty(self).expect("serializes"),
            true,
        )
    }
}

/// nheqminer's arguments: `-l host:port -u user -t cpu_threads [-cd devices…]`. Always `-l` and
/// `-u`: without them upstream nheqminer mines for a NiceHash account (docs/tcash/mining.md).
pub fn miner_args(
    pool: &PoolUrl,
    user: &str,
    cpu_threads: u32,
    gpu_devices: Option<&[u32]>,
) -> Vec<String> {
    let mut a = vec![
        "-l".to_string(),
        pool.location(),
        "-u".to_string(),
        user.to_string(),
        "-t".to_string(),
        cpu_threads.to_string(),
    ];
    if let Some(devs) = gpu_devices {
        a.push("-cd".into());
        a.extend(devs.iter().map(u32::to_string));
    }
    a
}

/// The stratum user name: `<address>.<worker>`. The pool credits shares to it.
pub fn stratum_user(address: &str, worker: &str) -> String {
    format!("{address}.{worker}")
}

/// The installed miner binary (`gpu`: the CUDA package), or what to do without one.
pub fn find_miner(home: &Home, gpu: bool, alternative: &str) -> Result<PathBuf> {
    let name = if gpu {
        names::GPU_MINER_BIN
    } else {
        names::POOL_MINER_BIN
    };
    let p = home.bin(name);
    if p.is_file() {
        return Ok(p);
    }
    missing_miner(&install::platform(), gpu, alternative)
}

/// The error for a missing miner on `platform`: install it where it is built, else say it isn't
/// available here and what to use instead (`alternative`: the Docker command for this pool).
pub fn missing_miner(platform: &str, gpu: bool, alternative: &str) -> Result<PathBuf> {
    let name = if gpu {
        names::GPU_MINER_BIN
    } else {
        names::POOL_MINER_BIN
    };
    if platform == MINER_PLATFORM {
        let install = if gpu { "install --gpu" } else { "install" };
        return Err(Error::new(
            ErrorCode::BinaryMissing,
            format!("{} is not installed", names::exe(name)),
        )
        .hint(format!("run: {}", names::cmd(install))));
    }
    let solo = names::cmd("mine start --solo --cpu 1");
    if gpu {
        return Err(Error::new(
            ErrorCode::Unsupported,
            format!(
                "GPU mining ({name}, NVIDIA CUDA) is built only for Linux x86-64; this computer is {platform}"
            ),
        )
        .hint(format!(
            "mine solo with the node's CPU miner instead, run: {solo}; or mine on a Linux x86-64 computer with an NVIDIA GPU"
        )));
    }
    Err(Error::new(
        ErrorCode::Unsupported,
        format!(
            "pool mining ({name}) is built only for Linux x86-64; this computer is {platform}"
        ),
    )
    .hint(format!(
        "mine solo with the node's CPU miner instead, run: {solo}; or run the pool miner in Docker from a checkout of the TCASH source: {alternative}"
    )))
}

/// The Docker commands that run the CPU pool miner on any OS (x86-64 emulated where needed):
/// infra/nheqminer/Dockerfile.
pub fn docker_alternative(pool: &PoolUrl, user: &str, threads: u32) -> String {
    format!(
        "docker build -t {img} infra/nheqminer && docker run --rm --platform linux/amd64 {img} -l {loc} -u {user} -t {threads}",
        img = names::POOL_MINER_DOCKER_IMAGE,
        loc = pool.location(),
    )
}

/// The miner's hash rate and shares since it last started, from its log.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MinerStats {
    /// Equihash solutions per second (the hash rate), from the latest speed report.
    pub hashrate_sols: Option<f64>,
    /// Solver iterations per second, from the latest speed report.
    pub iterations_per_sec: Option<f64>,
    /// Shares the pool accepted.
    pub shares_accepted: u64,
    /// Shares the pool rejected as bad work (an invalid solution, a low-difficulty share, a bad
    /// nonce or time…): not counting [`Self::shares_stale`] and [`Self::shares_duplicate`].
    pub shares_rejected: u64,
    /// Shares the pool rejected as stale: their job was already replaced by a new block's
    /// ("job not found"). Some are normal, the more the faster blocks come (Regtest: ~2 s).
    pub shares_stale: u64,
    /// Shares the pool rejected as already submitted ("duplicate share"): rare and harmless.
    pub shares_duplicate: u64,
}

impl MinerStats {
    /// Every share the pool answered: accepted, rejected, stale and duplicate.
    pub fn shares_submitted(&self) -> u64 {
        self.shares_accepted + self.shares_rejected + self.shares_stale + self.shares_duplicate
    }
}

/// Why the pool rejected a share, from the reason nheqminer prints after it:
/// `Rejected share #N (<reason>)` (libstratum/StratumClient.cpp; the reasons are the pool's, e.g.
/// node-stratum-pool's jobManager.js: "job not found", "duplicate share", "invalid solution",
/// "low difficulty share of …").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// Bad work: counted in `shares_rejected`.
    Invalid,
    /// Its job was gone: `shares_stale`.
    Stale,
    /// Already submitted: `shares_duplicate`.
    Duplicate,
}

/// Classifies a rejection reason (see [`Rejection`]); unknown reasons are [`Rejection::Invalid`].
pub fn rejection(reason: &str) -> Rejection {
    let r = reason.to_ascii_lowercase();
    if r.contains("job not found") || r.contains("stale") {
        Rejection::Stale
    } else if r.contains("duplicate") {
        Rejection::Duplicate
    } else {
        Rejection::Invalid
    }
}

impl crate::logscan::LogState for MinerStats {
    /// One line of nheqminer's log; a start banner begins a new run.
    fn line(&mut self, line: &str) {
        if line.contains(crate::process::START_BANNER) {
            *self = MinerStats::default();
            return;
        }
        let line = strip_ansi(line);
        if line.contains("Accepted share #") {
            self.shares_accepted += 1;
        } else if let Some(rest) = line.split("Rejected share #").nth(1) {
            // "Rejected share #3 (job not found)"
            let reason = rest
                .split_once('(')
                .map(|(_, r)| r.rsplit_once(')').map_or(r, |(r, _)| r))
                .unwrap_or("");
            match rejection(reason) {
                Rejection::Invalid => self.shares_rejected += 1,
                Rejection::Stale => self.shares_stale += 1,
                Rejection::Duplicate => self.shares_duplicate += 1,
            }
        } else if let Some(rest) = line.split("Speed [").nth(1) {
            // "Speed [15 sec]: 12.5 I/s, 23.4 Sols/s"
            let num_before = |unit: &str| {
                rest.split(',')
                    .find(|p| p.contains(unit))
                    .and_then(|p| p.rsplit(':').next())
                    .and_then(|p| p.split_whitespace().next())
                    .and_then(|n| n.parse::<f64>().ok())
            };
            self.iterations_per_sec = num_before("I/s").or(self.iterations_per_sec);
            self.hashrate_sols = num_before("Sols/s").or(self.hashrate_sols);
        }
    }
}

/// Reads [`MinerStats`] from nheqminer's log text after the last start banner.
pub fn parse_log(text: &str) -> MinerStats {
    use crate::logscan::LogState;
    let mut s = MinerStats::default();
    for line in text.lines() {
        s.line(line);
    }
    s
}

/// The stats of the miner whose log is `log`, read incrementally: only the lines added since
/// the last reading, the counts kept in `<log>.scan` ([`crate::logscan`], audit S17).
pub fn stats(log: &Path) -> MinerStats {
    crate::logscan::scan(log)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_urls() {
        let p = parse_pool_url("stratum+tcp://pool.tcash.example:3333").unwrap();
        assert_eq!(p.location(), "pool.tcash.example:3333");
        assert_eq!(parse_pool_url("127.0.0.1:3333/").unwrap().port, 3333);
        assert_eq!(
            parse_pool_url("stratum://[::1]:3333").unwrap().location(),
            "[::1]:3333"
        );
        assert_eq!(
            parse_pool_url("stratum+ssl://p:3334").unwrap_err().code,
            ErrorCode::Unsupported
        );
        for bad in [
            "pool",
            "p:0",
            "p:x",
            "http://p:1",
            "stratum+tcp://:3333",
            "a b:1",
        ] {
            assert_eq!(
                parse_pool_url(bad).unwrap_err().code,
                ErrorCode::Usage,
                "{bad}"
            );
        }
        check_worker("rig-1_a").unwrap();
        assert!(check_worker("").is_err() && check_worker("a.b").is_err());
    }

    #[test]
    fn arguments_always_name_the_pool_and_user() {
        let p = parse_pool_url("p:3333").unwrap();
        assert_eq!(
            miner_args(&p, &stratum_user("tcutest1x", "w"), 4, None),
            ["-l", "p:3333", "-u", "tcutest1x.w", "-t", "4"]
        );
        assert_eq!(
            miner_args(&p, "u.w", 0, Some(&[0, 2])),
            ["-l", "p:3333", "-u", "u.w", "-t", "0", "-cd", "0", "2"]
        );
    }

    #[test]
    fn missing_miners_say_what_to_do() {
        let e = missing_miner("linux-x86_64", false, "x").unwrap_err();
        assert_eq!(
            (e.code, e.hint.as_deref()),
            (ErrorCode::BinaryMissing, Some("run: tcash install"))
        );
        let e = missing_miner("linux-x86_64", true, "x").unwrap_err();
        assert_eq!(e.hint.as_deref(), Some("run: tcash install --gpu"));
        for platform in ["macos-aarch64", "windows-x86_64", "linux-aarch64"] {
            let p = parse_pool_url("p:3333").unwrap();
            let e = missing_miner(platform, false, &docker_alternative(&p, "a.w", 2)).unwrap_err();
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert!(e.message.contains(platform));
            let hint = e.hint.unwrap();
            assert!(
                hint.contains("run: tcash mine start --solo --cpu 1"),
                "{hint}"
            );
            assert!(
                hint.contains(
                    "docker run --rm --platform linux/amd64 tcash-nheqminer -l p:3333 -u a.w -t 2"
                ),
                "{hint}"
            );
            let e = missing_miner(platform, true, "x").unwrap_err();
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert!(e.message.contains("NVIDIA"));
        }
    }

    #[test]
    fn hash_rate_and_shares_come_from_the_log() {
        let banner = crate::process::START_BANNER;
        // Lines as tcash-nheqminer logs them (libstratum/StratumClient.cpp: "Accepted share #N",
        // "Rejected share #N (<the pool's reason>)"; node-stratum-pool's reasons).
        let log = format!(
            "[10:00:00] Accepted share #1\n{banner} old run\n\
             [10:00:01][0x1] \u{1b}[33mSpeed [15 sec]: 12.5 I/s, 23.4 Sols/s\u{1b}[0m\n\
             [10:00:02] stratum | \u{1b}[32mAccepted share #2\u{1b}[0m\n\
             [10:00:03] stratum | \u{1b}[31mRejected share #3\u{1b}[0m (job not found)\n\
             [10:00:04] stratum | Accepted share #4\n\
             [10:00:05] stratum | Rejected share #5 (duplicate share)\n\
             [10:00:06] stratum | Rejected share #6 (low difficulty share of 0.0001)\n\
             [10:00:07] stratum | Rejected share #7 (invalid solution)\n\
             [10:00:08] stratum | Rejected share #8 (unknown)\n\
             [10:00:09] stratum | Rejected share #9 (Job not found)\n\
             [10:00:16] Speed [15 sec]: 13 I/s, 25.0 Sols/s\n"
        );
        let s = parse_log(&log);
        assert_eq!(
            s,
            MinerStats {
                hashrate_sols: Some(25.0),
                iterations_per_sec: Some(13.0),
                shares_accepted: 2,
                shares_rejected: 3,
                shares_stale: 2,
                shares_duplicate: 1,
            }
        );
        assert_eq!(s.shares_submitted(), 8);
        assert_eq!(parse_log(""), MinerStats::default());
    }

    #[test]
    fn rejections_are_stale_duplicate_or_bad_work() {
        assert_eq!(rejection("job not found"), Rejection::Stale);
        assert_eq!(rejection("Stale share"), Rejection::Stale);
        assert_eq!(rejection("duplicate share"), Rejection::Duplicate);
        for bad in [
            "invalid solution",
            "low difficulty share of 0.5",
            "incorrect size of nonce",
            "ntime out of range",
            "unknown",
            "",
        ] {
            assert_eq!(rejection(bad), Rejection::Invalid, "{bad}");
        }
    }
}
