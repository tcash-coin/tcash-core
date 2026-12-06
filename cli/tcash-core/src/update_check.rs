//! The daily update check (PLAN P54): `tcash` looks for a newer signed release at most once a
//! day and says so. It never installs or restarts anything; `tcash update` does that, when the
//! person runs it.
//!
//! - **What it fetches:** the release directory's `SHA256SUMS` and `SHA256SUMS.minisig`
//!   (`config.toml`'s `release.url`, or GitHub's newest release, [`names::DEFAULT_RELEASE_URL`]),
//!   verified exactly as `tcash install` verifies them ([`install::fetch_signed_release`]: a
//!   trusted key, the trusted comment's version and `min=`). An unsigned or badly signed answer
//!   is ignored, so a notice can't be spoofed by whoever answers the request.
//! - **What it announces:** only a version strictly newer than the last release installed here
//!   ([`install::compare_versions`], as FC-15 orders them). If the signed minimum version (`min=`)
//!   is above it, the installed version is no longer supported and the notice says so.
//! - **When:** at most one request a day: the time of the last attempt and what it found are
//!   cached in `~/.tcash/update-check.json` ([`names::UPDATE_CHECK_FILE`]), which also records the
//!   last failure (`last_error`, for debugging). Nothing is checked before a release has been
//!   installed here (no version to compare with). With local builds installed (`--from-dir`), it
//!   compares with the last release installed before them.
//! - **Never in the way:** a 3 s limit ([`TIMEOUT`]), run beside the command ([`start`]); any
//!   failure is silent and never changes the command's result or exit code.
//! - **Off:** `update_check = false` in `config.toml`, or `TCASH_NO_UPDATE_CHECK=1`
//!   ([`names::NO_UPDATE_CHECK_ENV`]). A check reveals this computer's IP address to the release
//!   host (GitHub) and that it runs `tcash`. It goes through the proxy in `ALL_PROXY`,
//!   `HTTPS_PROXY` or `HTTP_PROXY` (SOCKS included), if set, like `tcash install`; a proxy that
//!   is malformed or unreachable means no check, never a direct connection (audit T3).

use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::ErrorCode;
use crate::install;
use crate::names;
use crate::network::Network;
use crate::paths::Home;

/// The longest a check may take, from the start of the command.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// At most one request in this many seconds (a day).
pub const INTERVAL_SECS: u64 = 24 * 60 * 60;

/// A newer signed release than the installed one: the `update_available` field of the JSON
/// output (cli/SCHEMA.md).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateNotice {
    /// The newest signed release, e.g. `v0.1.1-testnet`.
    pub version: String,
    /// The last release installed here, which it is newer than.
    pub installed: String,
    /// Where to read about it: the release page, or the configured release directory.
    pub url: String,
    /// `false` when the installed version is below the release's signed minimum version (`min=`):
    /// it is no longer supported, and updating is urgent.
    pub supported: bool,
    /// Local builds are installed now (`--from-dir`): `installed` is the last release before them.
    pub local_build: bool,
    /// The command that installs it (run it only if the person agrees).
    pub command: String,
    /// One line for people.
    pub message: String,
}

impl UpdateNotice {
    fn new(
        version: String,
        installed: String,
        url: String,
        supported: bool,
        local_build: bool,
    ) -> Self {
        let command = names::cmd("update");
        let message = match (supported, local_build) {
            (false, _) => format!(
                "this version of {} ({installed}) is no longer supported: {version} is available; run `{command}`",
                names::CLI
            ),
            (true, false) => format!(
                "{} {version} is available (installed: {installed}): run `{command}`",
                names::CLI
            ),
            (true, true) => format!(
                "{} {version} is available (local builds are installed; the last release installed here is {installed}): run `{command}`",
                names::CLI
            ),
        };
        UpdateNotice {
            version,
            installed,
            url,
            supported,
            local_build,
            command,
            message,
        }
    }
}

/// `update-check.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Cache {
    /// Unix time of the last request (made before it is sent, so a hung request isn't retried).
    checked_at: u64,
    /// The release directory it asked.
    url: String,
    /// The newest release it verified there, if any.
    latest: Option<Latest>,
    /// Why the last request failed, for debugging; `None` after a success.
    last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Latest {
    version: String,
    minimum_version: Option<String>,
}

/// Whether `TCASH_NO_UPDATE_CHECK` turns the check off (any value but empty or `0`).
pub fn disabled_by_env() -> bool {
    std::env::var_os(names::NO_UPDATE_CHECK_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

/// A check running beside the command.
pub struct Check {
    rx: mpsc::Receiver<Option<UpdateNotice>>,
    deadline: Instant,
}

/// Starts the check in the background (unless `TCASH_NO_UPDATE_CHECK` is set); [`Check::finish`]
/// collects it after the command.
pub fn start(home: Home) -> Option<Check> {
    if disabled_by_env() {
        return None;
    }
    let deadline = Instant::now() + TIMEOUT;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // A malformed proxy: no check at all, never a direct connection (audit T3).
        let notice = install::download_config().ok().and_then(|c| {
            let agent: ureq::Agent = c.timeout_global(Some(TIMEOUT)).build().into();
            check(&home, crate::now(), &agent)
        });
        let _ = tx.send(notice);
    });
    Some(Check { rx, deadline })
}

impl Check {
    /// The notice, if any, waiting at most until [`TIMEOUT`] after [`start`]: a check still
    /// running then is abandoned (its attempt is recorded, so it isn't repeated today).
    pub fn finish(self) -> Option<UpdateNotice> {
        self.rx
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
            .ok()
            .flatten()
    }
}

/// Runs the check now (`now`: Unix time) with `agent`: from the cache if it is less than a day
/// old, else by asking the release directory. `None` when there is nothing to announce, the check
/// is off, or anything fails (recorded in the cache's `last_error`).
pub fn check(home: &Home, now: u64, agent: &ureq::Agent) -> Option<UpdateNotice> {
    let manifest = install::read_manifest(home).ok()??;
    let installed = manifest.last_release()?.version;
    let config = match Config::load(home) {
        Ok(c) => c,
        Err(e) if e.code == ErrorCode::NotInitialized => Config::new(Network::Testnet),
        Err(_) => return None,
    };
    if !config.update_check {
        return None;
    }
    let url = config
        .release
        .url
        .clone()
        .unwrap_or_else(|| names::DEFAULT_RELEASE_URL.to_string());
    install::check_release_url(&url).ok()?;
    let path = home.root().join(names::UPDATE_CHECK_FILE);
    let cached: Option<Cache> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|c: &Cache| c.url == url);
    let fresh = cached
        .as_ref()
        .is_some_and(|c| c.checked_at <= now && now - c.checked_at < INTERVAL_SECS);
    let latest = if fresh {
        cached.and_then(|c| c.latest)
    } else {
        let previous = cached.and_then(|c| c.latest);
        let save = |latest: Option<Latest>, last_error: Option<String>| {
            let cache = Cache {
                checked_at: now,
                url: url.clone(),
                latest,
                last_error,
            };
            let text = serde_json::to_vec_pretty(&cache).expect("the cache serializes");
            crate::fsutil::write_atomic(&path, &text, false).is_ok()
        };
        // Recorded first: a request that hangs or is cut off isn't repeated today. Without a
        // writable data directory there is no cache, so no request either.
        if !save(previous.clone(), Some("checking".into())) {
            return None;
        }
        let keys = install::release_keys(&config);
        match install::fetch_signed_release(
            agent,
            &keys,
            &install::release_base(&url),
            names::RELEASE_ARCHIVE_PREFIX,
        ) {
            Ok(r) => {
                let latest = Latest {
                    version: r.version,
                    minimum_version: r.minimum_version,
                };
                save(Some(latest.clone()), None);
                Some(latest)
            }
            Err(e) => {
                // A verified result from an earlier day stays valid.
                save(previous.clone(), Some(e.message));
                previous
            }
        }
    }?;
    if install::compare_versions(&latest.version, &installed) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let supported = latest.minimum_version.as_deref().is_none_or(|min| {
        install::compare_versions(&installed, min) != Some(std::cmp::Ordering::Less)
    });
    let page = match &config.release.url {
        None => format!("{}{}", names::RELEASE_PAGE_URL, latest.version),
        Some(u) => u.clone(),
    };
    Some(UpdateNotice::new(
        latest.version,
        installed,
        page,
        supported,
        manifest.source != "release",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::{fake_release, sign};
    use crate::install::{Source, install};
    use std::path::Path;

    const BINS: &[&str] = &["zebrad", "tcash-wallet", "tcash-wallet-zebra"];

    fn agent() -> ureq::Agent {
        agent_with(|_| None)
    }

    fn agent_with(var: impl Fn(&str) -> Option<String>) -> ureq::Agent {
        install::download_config_with(var)
            .unwrap()
            .timeout_global(Some(Duration::from_millis(500)))
            .build()
            .into()
    }

    /// A data directory with release `installed` installed from `rel` (signed with `kp`'s key,
    /// trusted in config.toml), and config.toml's `release.url` pointing at `latest`.
    fn installed(d: &Path, installed: &str, latest: &str) -> (Home, minisign::KeyPair) {
        let rel = d.join("installed");
        std::fs::create_dir_all(&rel).unwrap();
        let (pk, kp) = fake_release(&rel, installed, installed, BINS);
        let home = Home::at(d.join("home"));
        home.create_layout(Network::Regtest).unwrap();
        let mut config = Config::new(Network::Regtest);
        config.release.trusted_public_keys = vec![pk];
        config.save(&home).unwrap();
        install(
            &home,
            &config,
            &Source::Release {
                url: rel.display().to_string(),
                version: None,
                allow_downgrade: false,
            },
        )
        .unwrap();
        config.release.url = Some(latest.to_string());
        config.save(&home).unwrap();
        (home, kp)
    }

    /// Publishes release `version` (comment `comment`) at `dir`, signed with `kp`.
    fn publish(dir: &Path, version: &str, comment: &str, kp: &minisign::KeyPair) {
        std::fs::create_dir_all(dir).unwrap();
        fake_release(dir, version, version, BINS);
        sign(dir, kp, comment);
    }

    fn cache(home: &Home) -> Cache {
        serde_json::from_slice(&std::fs::read(home.root().join(names::UPDATE_CHECK_FILE)).unwrap())
            .unwrap()
    }

    #[test]
    fn a_newer_release_is_announced_once_a_day_and_older_ones_never() {
        let d = tempfile::tempdir().unwrap();
        let latest = d.path().join("latest");
        let (home, kp) = installed(d.path(), "v0.1.0-test", &latest.display().to_string());
        publish(&latest, "v0.1.1-test", "TCASH v0.1.1-test", &kp);
        let now = 1_800_000_000;
        let n = check(&home, now, &agent()).expect("a newer release is announced");
        assert_eq!(n.version, "v0.1.1-test");
        assert_eq!(n.installed, "v0.1.0-test");
        assert!(n.supported && !n.local_build);
        assert_eq!(n.command, "tcash update");
        assert_eq!(
            n.message,
            "tcash v0.1.1-test is available (installed: v0.1.0-test): run `tcash update`"
        );
        assert_eq!(n.url, latest.display().to_string());
        assert_eq!(cache(&home).checked_at, now);
        assert_eq!(cache(&home).last_error, None);

        // Within a day: no request (the release directory is gone), the cached answer.
        std::fs::remove_dir_all(&latest).unwrap();
        assert_eq!(check(&home, now + INTERVAL_SECS - 1, &agent()), Some(n));
        assert_eq!(cache(&home).checked_at, now);
        // A day later it asks again; a failure is silent, recorded, and keeps the verified result.
        assert!(check(&home, now + INTERVAL_SECS, &agent()).is_some());
        let c = cache(&home);
        assert_eq!(c.checked_at, now + INTERVAL_SECS);
        assert!(c.last_error.is_some());

        // The same version, or an older one: nothing to say.
        for v in ["v0.1.0-test", "v0.0.9-test"] {
            std::fs::remove_dir_all(&latest).ok();
            publish(&latest, v, &format!("TCASH {v}"), &kp);
            std::fs::remove_file(home.root().join(names::UPDATE_CHECK_FILE)).unwrap();
            assert_eq!(check(&home, now, &agent()), None, "{v}");
            assert_eq!(cache(&home).latest.unwrap().version, v);
        }
    }

    #[test]
    fn a_bad_signature_or_comment_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        let latest = d.path().join("latest");
        let (home, kp) = installed(d.path(), "v0.1.0-test", &latest.display().to_string());
        let now = 1_800_000_000;
        // Signed by a key that isn't trusted.
        let stranger = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        publish(&latest, "v0.2.0-test", "TCASH v0.2.0-test", &stranger);
        assert_eq!(check(&home, now, &agent()), None);
        assert!(cache(&home).last_error.unwrap().contains("not signed"));
        assert_eq!(cache(&home).latest, None);
        // Signed by the trusted key, but for another version than the archives.
        publish(&latest, "v0.2.0-test", "TCASH v0.3.0-test", &kp);
        assert_eq!(check(&home, now + INTERVAL_SECS, &agent()), None);
        assert!(cache(&home).last_error.unwrap().contains("trusted comment"));
        // Plain http:// is never asked.
        let mut config = Config::load(&home).unwrap();
        config.release.url = Some("http://127.0.0.1:9/".into());
        config.save(&home).unwrap();
        assert_eq!(check(&home, now + 3 * INTERVAL_SECS, &agent()), None);
        assert_eq!(cache(&home).checked_at, now + INTERVAL_SECS);
    }

    #[test]
    fn a_signed_minimum_above_the_installed_version_is_urgent() {
        let d = tempfile::tempdir().unwrap();
        let latest = d.path().join("latest");
        let (home, kp) = installed(d.path(), "v0.1.0-test", &latest.display().to_string());
        publish(
            &latest,
            "v0.2.0-test",
            "TCASH v0.2.0-test min=v0.2.0-test",
            &kp,
        );
        let n = check(&home, 1_800_000_000, &agent()).unwrap();
        assert!(!n.supported);
        assert_eq!(
            n.message,
            "this version of tcash (v0.1.0-test) is no longer supported: v0.2.0-test is available; run `tcash update`"
        );
        // A minimum the installed version meets: an ordinary notice.
        std::fs::remove_dir_all(&latest).unwrap();
        publish(
            &latest,
            "v0.2.0-test",
            "TCASH v0.2.0-test min=v0.1.0-test",
            &kp,
        );
        let n = check(&home, 1_800_000_000 + INTERVAL_SECS, &agent()).unwrap();
        assert!(n.supported);
    }

    #[test]
    fn opt_out_in_config_and_nothing_without_a_release() {
        let d = tempfile::tempdir().unwrap();
        let latest = d.path().join("latest");
        let (home, kp) = installed(d.path(), "v0.1.0-test", &latest.display().to_string());
        publish(&latest, "v0.2.0-test", "TCASH v0.2.0-test", &kp);
        let mut config = Config::load(&home).unwrap();
        config.update_check = false;
        config.save(&home).unwrap();
        assert_eq!(check(&home, 1_800_000_000, &agent()), None);
        assert!(!home.root().join(names::UPDATE_CHECK_FILE).exists());
        // Local builds after the release: still checked, against that release.
        config.update_check = true;
        config.save(&home).unwrap();
        let local = d.path().join("local");
        std::fs::create_dir_all(&local).unwrap();
        for b in BINS {
            std::fs::write(local.join(names::exe(b)), "local").unwrap();
        }
        install(&home, &config, &Source::LocalDirs(vec![local.clone()])).unwrap();
        let n = check(&home, 1_800_000_000, &agent()).unwrap();
        assert!(n.local_build && n.supported);
        assert_eq!(n.installed, "v0.1.0-test");
        assert!(
            n.message.contains("local builds are installed"),
            "{}",
            n.message
        );
        // Never a release installed here: nothing to compare with, no request.
        let fresh = Home::at(d.path().join("fresh"));
        fresh.create_layout(Network::Regtest).unwrap();
        config.save(&fresh).unwrap();
        install(&fresh, &config, &Source::LocalDirs(vec![local])).unwrap();
        assert_eq!(check(&fresh, 1_800_000_000, &agent()), None);
        assert!(!fresh.root().join(names::UPDATE_CHECK_FILE).exists());
    }

    #[test]
    fn a_server_that_never_answers_times_out_quietly() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            // Accept and hold every connection without a byte of answer.
            let mut held = vec![];
            for s in listener.incoming() {
                held.push(s);
            }
        });
        let d = tempfile::tempdir().unwrap();
        let (home, _) = installed(
            d.path(),
            "v0.1.0-test",
            &format!("https://127.0.0.1:{port}/"),
        );
        let t = Instant::now();
        assert_eq!(check(&home, 1_800_000_000, &agent()), None);
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        assert!(cache(&home).last_error.is_some());
        assert_eq!(cache(&home).checked_at, 1_800_000_000);
    }

    /// Audit T3 (external MD-01): with a SOCKS proxy set but unreachable, the check fails
    /// quietly and the release host never sees a direct connection.
    #[test]
    fn a_set_but_unreachable_proxy_never_connects_directly() {
        let release_host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        release_host.set_nonblocking(true).unwrap();
        let port = release_host.local_addr().unwrap().port();
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead.local_addr().unwrap().port();
        drop(dead);
        let d = tempfile::tempdir().unwrap();
        let (home, _) = installed(
            d.path(),
            "v0.1.0-test",
            &format!("https://127.0.0.1:{port}/"),
        );
        let proxy = format!("socks5h://127.0.0.1:{dead_port}");
        let agent = agent_with(|k| (k == "ALL_PROXY").then(|| proxy.clone()));
        assert_eq!(check(&home, 1_800_000_000, &agent), None);
        assert!(cache(&home).last_error.is_some());
        assert!(matches!(
            release_host.accept(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
        ));
    }
}
