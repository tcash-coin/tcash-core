//! Managed background processes (zebrad, tcash-wallet): started detached with their output in a
//! log file, tracked by a pid file, stopped gracefully.
//!
//! The pid file records the pid, the executable and the process's start time as the OS reports
//! it, so a stale file (the process died, or the pid was reused by something else) is recognised
//! and ignored: a live process is believed to be ours only if it started at the recorded time
//! **and** runs from the recorded executable's directory (audit FC-19). Stopping sends
//! SIGTERM (zebrad and the wallet shut down cleanly on it), waits, and only then kills.
//! On Windows, where there is no SIGTERM, the process is terminated.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};

use crate::error::{Error, ErrorCode, Result};
use crate::fsutil;

/// Logs bigger than this are rotated: when their process starts ([`Managed::start`]), and while it
/// runs, by every `tcash` command ([`rotate_logs`], audit S9).
pub const ROTATE_BYTES: u64 = 64 << 20;
/// Rotated logs kept: `<log>.1` … `<log>.3`.
const ROTATE_KEEP: u32 = 3;

/// The line `start` writes into the log before each start: what follows is this run's output.
pub const START_BANNER: &str = "=== started by tcash:";

/// The log's line before each start: `=== started by tcash: <exe> <args…> at <unix time>`, the
/// arguments shell-quoted, so `head` of a log shows how the process was started. Only for
/// arguments without secrets: tcash passes zebrad and the wallet file paths, and the pool miner
/// its pool, public payout address and worker, and thread or GPU counts.
pub fn start_banner(exe: &Path, args: &[String], at: u64) -> String {
    let mut line = format!(
        "{START_BANNER} {}",
        fsutil::shell_quote(&exe.display().to_string())
    );
    for a in args {
        line.push(' ');
        line.push_str(&fsutil::shell_quote(a));
    }
    format!("{line} at {at}")
}

/// How far a process's start time may be from its pid record's, in seconds.
const START_TIME_SLACK: u64 = 3;

/// A pid file's contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PidRecord {
    /// The process id.
    pub pid: u32,
    /// The executable that was started.
    pub exe: PathBuf,
    /// Unix time it was started: the OS's start time of the process when known, else the time
    /// it was spawned.
    pub started_at: u64,
}

/// One managed process.
#[derive(Clone, Debug)]
pub struct Managed {
    /// A short name for messages, e.g. `zebrad`.
    pub name: String,
    /// Its pid file.
    pub pid_file: PathBuf,
    /// Its log file.
    pub log_file: PathBuf,
}

/// How a stop went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopOutcome {
    /// It wasn't running.
    NotRunning,
    /// It exited after the graceful request.
    Graceful,
    /// It didn't exit in time and was killed.
    Killed,
}

impl Managed {
    /// The running process, if its pid file names a live process running the recorded
    /// executable. A stale pid file is removed.
    pub fn running(&self) -> Option<PidRecord> {
        let rec: PidRecord = serde_json::from_slice(&fs::read(&self.pid_file).ok()?).ok()?;
        if is_alive(&rec) {
            Some(rec)
        } else {
            let _ = fs::remove_file(&self.pid_file);
            None
        }
    }

    /// Starts `exe args…` in the background unless it is already running. Returns the record
    /// and whether it was started now.
    pub fn start(&self, exe: &Path, args: &[String], cwd: &Path) -> Result<(PidRecord, bool)> {
        if let Some(rec) = self.running() {
            return Ok((rec, false));
        }
        if let Some(dir) = self.log_file.parent() {
            fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e))?;
        }
        rotate(&self.log_file);
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_file)
            .map_err(|e| Error::io(self.log_file.display(), e))?;
        {
            use std::io::Write;
            writeln!(log, "{}", start_banner(exe, args, crate::now()))
                .map_err(|e| Error::io(self.log_file.display(), e))?;
        }
        let err = log
            .try_clone()
            .map_err(|e| Error::io(self.log_file.display(), e))?;
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err);
        detach(&mut cmd);
        let child = cmd
            .spawn()
            .map_err(|e| Error::io(format!("starting {}", exe.display()), e))?;
        let pid = Pid::from_u32(child.id());
        let started_at = system_with(pid)
            .process(pid)
            .map(|p| p.start_time())
            .filter(|&t| t > 0)
            .unwrap_or_else(crate::now);
        let rec = PidRecord {
            pid: child.id(),
            exe: fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf()),
            started_at,
        };
        // The child is not waited for: it outlives this process and is reaped by the OS.
        drop(child);
        let text = serde_json::to_vec(&rec).expect("pid record serializes");
        fsutil::write_atomic(&self.pid_file, &text, true)?;
        Ok((rec, true))
    }

    /// Whether the process exited (e.g. crashed at startup) since it was started.
    pub fn exited(&self, rec: &PidRecord) -> bool {
        !is_alive(rec)
    }

    /// Stops the process: a graceful request, then a kill after `grace`.
    pub fn stop(&self, grace: Duration) -> Result<StopOutcome> {
        let Some(rec) = self.running() else {
            return Ok(StopOutcome::NotRunning);
        };
        let outcome = terminate(&rec, grace)?;
        let _ = fs::remove_file(&self.pid_file);
        Ok(outcome)
    }
}

/// `<log>.<i>`: an older part of `log` (`.1` the newest).
pub fn rotated_name(log: &Path, i: u32) -> PathBuf {
    PathBuf::from(format!("{}.{i}", log.display()))
}

/// Makes room for a new `<log>.1`: `.1` → `.2` … up to `.ROTATE_KEEP`, the oldest dropped.
fn shift_rotated(log: &Path) {
    let _ = fs::remove_file(rotated_name(log, ROTATE_KEEP));
    for i in (1..ROTATE_KEEP).rev() {
        let _ = fs::rename(rotated_name(log, i), rotated_name(log, i + 1));
    }
}

fn over(log: &Path, limit: u64) -> bool {
    fs::metadata(log).map(|m| m.len() >= limit).unwrap_or(false)
}

/// Rotates a log nobody writes (its process is about to start) by renaming it.
fn rotate(log: &Path) {
    if !over(log, ROTATE_BYTES) {
        return;
    }
    shift_rotated(log);
    let _ = fs::rename(log, rotated_name(log, 1));
}

/// Rotates every log in `dir` (`~/.tcash/logs`) that has reached [`ROTATE_BYTES`], also while
/// its process runs and writes it (audit S9). Every `tcash` command calls it, so a node that runs
/// for weeks keeps a bounded log as long as something (`status`, `doctor`, `mine status`, an
/// agent's polling) runs `tcash` now and then. Never fails: a log it can't rotate is left as it is.
///
/// **Copy, then truncate**, not rename: zebrad, the wallet and the pool miner keep writing to the
/// descriptor [`Managed::start`] gave them, and would go on filling a renamed file. `start` opens
/// the log in append mode (`O_APPEND`), shared by the child's stdout and stderr, so after the
/// truncation each write lands at the new end, offset 0 (POSIX, Linux and macOS alike): no file
/// full of zeros, no reopening, nothing to signal. Lines written between the end of the copy and
/// the truncation (microseconds) are lost. A lock (`logs/.rotate.lock`, never waited for) keeps
/// two commands from rotating the same log twice.
pub fn rotate_logs(dir: &Path) {
    rotate_logs_over(dir, ROTATE_BYTES);
}

pub(crate) fn rotate_logs_over(dir: &Path, limit: u64) {
    // Never creates the directory: a command run before `init` leaves no trace.
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let logs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "log") && over(p, limit))
        .collect();
    if logs.is_empty() {
        return;
    }
    let Ok(_lock) = fsutil::DirLock::acquire(&dir.join(".rotate.lock")) else {
        return;
    };
    for log in logs {
        // Again under the lock: another command may have rotated it meanwhile.
        if over(&log, limit) {
            let _ = copy_truncate(&log);
        }
    }
}

/// Copies `log` into a new `<log>.1` and empties it; its writers' descriptors stay valid.
fn copy_truncate(log: &Path) -> std::io::Result<()> {
    let mut src = fs::File::open(log)?;
    shift_rotated(log);
    let mut dst = fs::File::create(rotated_name(log, 1))?;
    // Up to the end of the file as it is when the copy finishes.
    std::io::copy(&mut src, &mut dst)?;
    OpenOptions::new().write(true).open(log)?.set_len(0)
}

#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Its own process group: a Ctrl-C in the terminal that ran `tcash` doesn't reach it.
    cmd.process_group(0);
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

fn system_with(pid: Pid) -> System {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::Always),
    );
    sys
}

/// Whether `rec`'s process is alive and still runs the recorded executable.
pub fn is_alive(rec: &PidRecord) -> bool {
    let pid = Pid::from_u32(rec.pid);
    let sys = system_with(pid);
    let Some(p) = sys.process(pid) else {
        return false;
    };
    if matches!(
        p.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    ) {
        return false;
    }
    // Pid reuse (audit FC-19): the process must have started when the record says AND run from
    // the recorded executable's directory. Both are required: another `zebrad` (a second
    // TCASH_HOME, a system or Docker node) that got the pid of a stale record has the same file
    // name but another directory and start time. The directory rather than the file itself,
    // because a launcher may exec its sibling (`tcash-wallet` execs `tcash-wallet-zebra` from
    // `bin/`), and a binary replaced by `tcash update` while running has a new inode. A recorded
    // script (`#!`, a local wrapper) runs as its interpreter, wherever that is: the start time
    // alone decides.
    let exe_matches = p.exe().map(|e| same_dir(e, &rec.exe));
    identity_matches(
        p.start_time().abs_diff(rec.started_at) <= START_TIME_SLACK,
        exe_matches,
        is_script(&rec.exe),
    )
}

/// The identity rule of [`is_alive`] (audit FC-19), given the observations. `exe_matches` is
/// `None` when the process's executable can't be read at this instant, e.g. on Linux while
/// `tcash-wallet` execs `tcash-wallet-zebra` (FR3): the start time alone then decides, because
/// reporting a live process as dead makes `tcash` drop its pid record and start a second copy.
fn identity_matches(start_time_matches: bool, exe_matches: Option<bool>, script: bool) -> bool {
    start_time_matches && (exe_matches.unwrap_or(true) || script)
}

/// Whether `path` is a script (starts with `#!`).
fn is_script(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 2];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && &head == b"#!"
}

/// Whether `a` and `b` are in the same directory, after resolving symbolic links.
fn same_dir(a: &Path, b: &Path) -> bool {
    let dir = |p: &Path| {
        p.parent()
            .map(|d| fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf()))
    };
    matches!((dir(a), dir(b)), (Some(x), Some(y)) if x == y)
}

fn terminate(rec: &PidRecord, grace: Duration) -> Result<StopOutcome> {
    let pid = Pid::from_u32(rec.pid);
    let sys = system_with(pid);
    let Some(p) = sys.process(pid) else {
        return Ok(StopOutcome::NotRunning);
    };
    let graceful_sent = p.kill_with(Signal::Term).unwrap_or(false);
    if graceful_sent && wait_exit(rec, grace) {
        return Ok(StopOutcome::Graceful);
    }
    let sys = system_with(pid);
    if let Some(p) = sys.process(pid) {
        p.kill();
    }
    if wait_exit(rec, Duration::from_secs(10)) {
        Ok(StopOutcome::Killed)
    } else {
        Err(Error::new(
            ErrorCode::Timeout,
            format!("process {} did not exit", rec.pid),
        ))
    }
}

/// Waits up to `limit` for the process to exit.
fn wait_exit(rec: &PidRecord, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if !is_alive(rec) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    !is_alive(rec)
}

/// Waits up to `limit` for `ready` to return true, failing early if the process exits.
pub fn wait_ready(
    m: &Managed,
    rec: &PidRecord,
    limit: Duration,
    mut ready: impl FnMut() -> bool,
) -> Result<()> {
    let deadline = Instant::now() + limit;
    loop {
        if ready() {
            return Ok(());
        }
        // Two readings half a second apart (FR3): one reading can land on an instant where the
        // process can't be inspected, and a false "exited" here loses track of a live process.
        if m.exited(rec) && {
            std::thread::sleep(Duration::from_millis(500));
            m.exited(rec)
        } {
            let tail = fsutil::tail_lines(&m.log_file, 5)
                .unwrap_or_default()
                .join("\n");
            let _ = fs::remove_file(&m.pid_file);
            return Err(Error::new(
                ErrorCode::Internal,
                format!("{} exited while starting:\n{tail}", m.name),
            )
            .hint(format!("see {}", m.log_file.display())));
        }
        if Instant::now() >= deadline {
            return Err(Error::new(
                ErrorCode::Timeout,
                format!("{} did not become ready in {}s", m.name, limit.as_secs()),
            )
            .hint(format!(
                "it is still starting; see {}",
                m.log_file.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn unreadable_executable_does_not_make_a_live_process_dead() {
        // FR3: on Linux the executable can be unreadable while the wallet launcher execs its
        // backend; the start time then decides.
        assert!(identity_matches(true, None, false));
        assert!(identity_matches(true, Some(true), false));
        // Pid reuse (FC-19) is still caught: another start time, or another executable.
        assert!(!identity_matches(false, None, false));
        assert!(!identity_matches(false, Some(true), false));
        assert!(!identity_matches(true, Some(false), false));
        // A recorded script runs as its interpreter: the start time decides.
        assert!(identity_matches(true, Some(false), true));
    }

    fn managed(d: &Path) -> Managed {
        Managed {
            name: "sleeper".into(),
            pid_file: d.join("s.pid"),
            log_file: d.join("logs/s.log"),
        }
    }

    #[test]
    fn start_is_idempotent_and_stop_is_graceful() {
        let d = tempfile::tempdir().unwrap();
        let m = managed(d.path());
        assert!(m.running().is_none());
        let sh = PathBuf::from("/bin/sh");
        let args = vec!["-c".to_string(), "echo started; exec sleep 60".to_string()];
        let (rec, started) = m.start(&sh, &args, d.path()).unwrap();
        assert!(started);
        // Let the child write its line before it is stopped (a loaded machine may be slow).
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !fs::read_to_string(&m.log_file)
            .unwrap_or_default()
            .contains("started")
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        let (rec2, started2) = m.start(&sh, &args, d.path()).unwrap();
        assert!(!started2);
        assert_eq!(rec, rec2);
        assert!(m.running().is_some());
        assert_eq!(
            m.stop(Duration::from_secs(10)).unwrap(),
            StopOutcome::Graceful
        );
        assert!(m.running().is_none());
        assert!(!m.pid_file.exists());
        assert_eq!(
            m.stop(Duration::from_secs(1)).unwrap(),
            StopOutcome::NotRunning
        );
        let log = fs::read_to_string(&m.log_file).unwrap();
        assert!(
            log.contains("started") && log.starts_with(START_BANNER),
            "{log}"
        );
        // The first line records the command line.
        let first = log.lines().next().unwrap();
        assert!(
            first.starts_with("=== started by tcash: /bin/sh -c 'echo started; exec sleep 60' at "),
            "{first}"
        );
    }

    #[test]
    fn the_start_banner_records_the_command_line() {
        let args: Vec<String> = ["-l", "127.0.0.1:3333", "-u", "tcutest1x.rig 1", "-t", "2"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            start_banner(Path::new("/h/bin/tcash-nheqminer"), &args, 1_700_000_000),
            "=== started by tcash: /h/bin/tcash-nheqminer -l 127.0.0.1:3333 -u 'tcutest1x.rig 1' -t 2 at 1700000000"
        );
        assert_eq!(
            start_banner(Path::new("/a b/zebrad"), &[], 5),
            "=== started by tcash: '/a b/zebrad' at 5"
        );
    }

    #[test]
    fn ignoring_sigterm_gets_killed() {
        let d = tempfile::tempdir().unwrap();
        let m = managed(d.path());
        let args = vec![
            "-c".to_string(),
            "trap '' TERM; while :; do sleep 1; done".to_string(),
        ];
        m.start(Path::new("/bin/sh"), &args, d.path()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(m.stop(Duration::from_secs(1)).unwrap(), StopOutcome::Killed);
    }

    #[test]
    fn stale_and_reused_pid_files_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        let m = managed(d.path());
        // This test process is alive, but it isn't the recorded executable, and it didn't
        // start when the record says.
        let rec = PidRecord {
            pid: std::process::id(),
            exe: "/no/such/zebrad".into(),
            started_at: crate::now() + 3600,
        };
        fs::write(&m.pid_file, serde_json::to_vec(&rec).unwrap()).unwrap();
        assert!(m.running().is_none());
        assert!(!m.pid_file.exists(), "stale pid file removed");
        fs::write(&m.pid_file, "garbage").unwrap();
        assert!(m.running().is_none());
    }

    /// Audit FC-19 (ported from `audit/2026-12-04-full`): a stale pid file whose pid now
    /// belongs to an unrelated process with the same executable *name* (another home's
    /// `zebrad`) is not believed, and `stop` leaves that process alone.
    #[test]
    fn audit_fc19_stale_pid_file_never_stops_an_unrelated_process_with_the_same_name() {
        let mut other = Command::new("/bin/sleep")
            .arg("600")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let m = Managed {
            name: "sleep".into(),
            pid_file: d.path().join("sleep.pid"),
            log_file: d.path().join("sleep.log"),
        };
        let pid = Pid::from_u32(other.id());
        let real_start = system_with(pid).process(pid).unwrap().start_time();
        let real_exe = system_with(pid)
            .process(pid)
            .unwrap()
            .exe()
            .unwrap()
            .to_path_buf();
        for rec in [
            // Another install's binary of the same name, started long ago (the audit's case).
            PidRecord {
                pid: other.id(),
                exe: "/some/other/home/bin/sleep".into(),
                started_at: 1_000_000_000,
            },
            // The right start time but another directory.
            PidRecord {
                pid: other.id(),
                exe: "/some/other/home/bin/sleep".into(),
                started_at: real_start,
            },
            // The right executable but another start time (pid reused after a reboot).
            PidRecord {
                pid: other.id(),
                exe: real_exe.clone(),
                started_at: real_start - 3600,
            },
        ] {
            fs::write(&m.pid_file, serde_json::to_vec(&rec).unwrap()).unwrap();
            assert!(m.running().is_none(), "{rec:?}");
            fs::write(&m.pid_file, serde_json::to_vec(&rec).unwrap()).unwrap();
            assert_eq!(
                m.stop(Duration::from_secs(5)).unwrap(),
                StopOutcome::NotRunning
            );
            assert!(
                other.try_wait().unwrap().is_none(),
                "{rec:?}: it was stopped"
            );
        }
        // Both matching: it is believed.
        let rec = PidRecord {
            pid: other.id(),
            exe: real_exe,
            started_at: real_start,
        };
        fs::write(&m.pid_file, serde_json::to_vec(&rec).unwrap()).unwrap();
        assert!(m.running().is_some());
        let _ = other.kill();
        let _ = other.wait();
    }

    /// A process started through a launcher that execs a sibling in the same directory (as
    /// `tcash-wallet` execs `tcash-wallet-zebra`) is still recognised.
    #[test]
    fn a_launcher_that_execs_a_sibling_is_still_recognised() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        // The sibling is a copy of this test binary running `sleep_helper` (a copy of a system
        // binary such as /bin/sleep is killed by macOS's code signing checks).
        let sibling = bin.join("sibling");
        fs::copy(std::env::current_exe().unwrap(), &sibling).unwrap();
        let launcher = bin.join("launcher");
        fs::write(
            &launcher,
            format!(
                "#!/bin/sh\nTCASH_TEST_SLEEP_HELPER=1 exec '{}' --exact process::tests::sleep_helper --ignored --test-threads=1\n",
                sibling.display()
            ),
        )
        .unwrap();
        fsutil::make_executable(&launcher).unwrap();
        let m = managed(d.path());
        let (rec, _) = m.start(&launcher, &[], d.path()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid = Pid::from_u32(rec.pid);
        while Instant::now() < deadline
            && system_with(pid)
                .process(pid)
                .and_then(|p| p.exe().map(|e| e.ends_with("sibling")))
                != Some(true)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(m.running().is_some(), "{rec:?}");
        assert_eq!(
            m.stop(Duration::from_secs(10)).unwrap(),
            StopOutcome::Graceful
        );
    }

    #[test]
    fn same_dir_resolves_links_and_compares_directories_only() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(&bin, d.path().join("link")).unwrap();
        assert!(same_dir(
            &bin.join("tcash-wallet"),
            &d.path().join("link/tcash-wallet-zebra")
        ));
        assert!(!same_dir(&bin.join("zebrad"), Path::new("/usr/bin/zebrad")));
        fs::write(bin.join("s"), "#!/bin/sh\n").unwrap();
        fs::write(bin.join("n"), "\x7fELF").unwrap();
        assert!(is_script(&bin.join("s")) && !is_script(&bin.join("n")));
        assert!(!is_script(&bin.join("missing")));
    }

    /// Sleeps for a minute when run by `a_launcher_that_execs_a_sibling_is_still_recognised`.
    #[test]
    #[ignore = "a helper process, not a test"]
    fn sleep_helper() {
        if std::env::var_os("TCASH_TEST_SLEEP_HELPER").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    #[test]
    fn crash_at_startup_is_reported() {
        let d = tempfile::tempdir().unwrap();
        let m = managed(d.path());
        let args = vec!["-c".to_string(), "echo boom >&2; exit 3".to_string()];
        let (rec, _) = m.start(Path::new("/bin/sh"), &args, d.path()).unwrap();
        let e = wait_ready(&m, &rec, Duration::from_secs(10), || false).unwrap_err();
        assert!(e.message.contains("boom"), "{e}");
    }

    /// Audit S9: a log rotates while its process keeps writing it, and the process's next lines
    /// go to the start of the emptied log (append mode: no run of zeros before them).
    #[test]
    fn audit_s9_a_running_processs_log_rotates_in_place() {
        let d = tempfile::tempdir().unwrap();
        let m = managed(d.path());
        let args = vec![
            "-c".to_string(),
            "i=0; while :; do i=$((i+1)); echo line $i; sleep 0.02; done".to_string(),
        ];
        let (rec, _) = m.start(Path::new("/bin/sh"), &args, d.path()).unwrap();
        let wait_for = |what: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !what() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(what());
        };
        let len = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        wait_for(&|| len(&m.log_file) >= 2000);
        let logs = m.log_file.parent().unwrap().to_path_buf();
        // Under the limit: nothing happens.
        rotate_logs_over(&logs, 1 << 30);
        assert!(!rotated_name(&m.log_file, 1).exists());
        rotate_logs_over(&logs, 1000);
        let first = fs::read_to_string(rotated_name(&m.log_file, 1)).unwrap();
        assert!(first.starts_with(START_BANNER), "{first}");
        assert!(first.len() >= 2000);
        // The same process goes on writing, into the emptied log.
        assert_eq!(m.running(), Some(rec));
        wait_for(&|| {
            fs::read_to_string(&m.log_file)
                .unwrap_or_default()
                .lines()
                .count()
                >= 3
        });
        let after = fs::read(&m.log_file).unwrap();
        assert!(
            after.len() < first.len() && after.starts_with(b"line "),
            "{:?}",
            String::from_utf8_lossy(&after[..after.len().min(64)])
        );
        assert!(!after.contains(&0), "no zeros before the new lines");
        // Again and again: older parts move up, at most ROTATE_KEEP are kept.
        for _ in 0..=ROTATE_KEEP {
            wait_for(&|| len(&m.log_file) >= 200);
            rotate_logs_over(&logs, 200);
        }
        for i in 1..=ROTATE_KEEP {
            assert!(rotated_name(&m.log_file, i).exists(), "{i}");
        }
        assert!(!rotated_name(&m.log_file, ROTATE_KEEP + 1).exists());
        m.stop(Duration::from_secs(10)).unwrap();
        // Other files (not `*.log`) are left alone, and a missing directory isn't created.
        fs::write(logs.join("notes.txt"), vec![b'x'; 5000]).unwrap();
        rotate_logs_over(&logs, 200);
        assert!(!logs.join("notes.txt.1").exists());
        let missing = d.path().join("none");
        rotate_logs_over(&missing, 1);
        assert!(!missing.exists());
    }

    #[test]
    fn logs_rotate() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("x.log");
        fs::write(&log, vec![b'x'; ROTATE_BYTES as usize]).unwrap();
        rotate(&log);
        assert!(!log.exists());
        assert!(d.path().join("x.log.1").exists());
    }
}
