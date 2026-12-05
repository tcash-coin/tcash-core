//! `tcash init`: the data directory and its config.

use serde::Serialize;

use crate::config::Config;
use crate::error::{Error, ErrorCode, Result};
use crate::fsutil::{self, DirLock};
use crate::network::Network;
use crate::paths::Home;
use crate::wallet::{self, SeedSource, WalletCreated};

/// What `init` did.
#[derive(Debug, Serialize)]
pub struct InitReport {
    /// The data directory.
    pub home: String,
    /// The network.
    pub network: Network,
    /// `config.toml`.
    pub config_file: String,
    /// The wallet's state after `init`.
    pub wallet: WalletInitState,
    /// Commands to run next, in order.
    pub next_steps: Vec<String>,
}

/// The wallet's state after `init` or `install`.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WalletInitState {
    /// `install` ran before `init` (the one-line installer, PLAN P57): the binaries are
    /// installed, and `tcash init` creates the data directory's config and the wallet.
    PendingInit,
    /// The wallet will be created as soon as `tcash install` has installed `tcash-wallet`.
    PendingInstall,
    /// `init --restore` was asked before the binaries were installed: run `tcash install`, then
    /// `tcash init --restore` again.
    PendingRestore,
    /// The wallet was created now.
    Created(WalletCreated),
    /// A wallet already existed; it was left as it was.
    Existing,
}

/// How `init` should make the wallet.
pub enum WalletPlan {
    /// A new seed.
    Generate,
    /// From an existing phrase (`--restore`).
    Restore(SeedSource),
}

/// Initializes `network`: the data directory, `config.toml` and, if `tcash-wallet` is installed,
/// the wallet. Never overwrites: refuses ([`ErrorCode::AlreadyExists`]) if a wallet exists, or
/// if a config exists for another network or with nothing left to do.
pub fn init(home: &Home, network: Network, plan: WalletPlan) -> Result<InitReport> {
    network.ensure_supported()?;
    let existing = if home.config_file().exists() {
        Some(Config::load(home)?)
    } else {
        None
    };
    let refuse = |why: String| {
        Err(Error::new(ErrorCode::AlreadyExists, why).hint(format!(
            "nothing was changed; to see what is there, run: {}",
            crate::names::cmd("status --json")
        )))
    };
    if let Some(c) = &existing {
        if c.network != network {
            return refuse(format!(
                "{} is already initialized for {}",
                home.root().display(),
                c.network.display_name()
            ));
        }
        if wallet::exists(home, network) {
            return refuse(format!(
                "{} is already initialized and has a {} wallet",
                home.root().display(),
                network.display_name()
            ));
        }
        if !wallet_installed(home) {
            return refuse(format!(
                "{} is already initialized; the wallet is created by '{} install'",
                home.root().display(),
                crate::names::CLI
            ));
        }
    }
    home.create_layout(network)?;
    let _lock = DirLock::acquire(&home.lock_file())?;
    let config = match existing {
        Some(c) => c,
        None => {
            if home.config_file().exists() {
                return refuse("initialized concurrently by another command".into());
            }
            let c = Config::new(network);
            c.save(home)?;
            c
        }
    };
    let restore_marker = home.wallet_dir(network).join(RESTORE_MARKER);
    let wallet = if !wallet_installed(home) {
        match plan {
            WalletPlan::Generate => WalletInitState::PendingInstall,
            WalletPlan::Restore(_) => {
                fsutil::write_atomic(&restore_marker, b"restore requested\n", true)?;
                WalletInitState::PendingRestore
            }
        }
    } else {
        let seed = match plan {
            WalletPlan::Generate => SeedSource::Generate,
            WalletPlan::Restore(s) => s,
        };
        let created = wallet::create(home, &config, seed)?;
        let _ = std::fs::remove_file(&restore_marker);
        WalletInitState::Created(created)
    };
    let next_steps = next_steps(&config, &wallet);
    Ok(InitReport {
        home: home.root().display().to_string(),
        network,
        config_file: home.config_file().display().to_string(),
        wallet,
        next_steps,
    })
}

/// Marks that `init --restore` waits for the binaries, so `install` doesn't generate a seed.
const RESTORE_MARKER: &str = "restore-pending";

fn wallet_installed(home: &Home) -> bool {
    home.bin(crate::names::WALLET_BIN).is_file()
        && home.bin(crate::names::WALLET_BACKEND_BIN).is_file()
}

/// After `install`: creates the wallet `init` left pending. Never overwrites.
pub fn complete_after_install(home: &Home, config: &Config) -> Result<WalletInitState> {
    let n = config.network;
    if wallet::exists(home, n) {
        return Ok(WalletInitState::Existing);
    }
    if home.wallet_dir(n).join(RESTORE_MARKER).exists() {
        return Ok(WalletInitState::PendingRestore);
    }
    Ok(WalletInitState::Created(wallet::create(
        home,
        config,
        SeedSource::Generate,
    )?))
}

/// What to run after `init` or `install`.
///
/// The install step is `tcash install` once a release can be verified
/// ([`crate::install::release_key_known`]), else `tcash install --from-dir <DIR>` (local builds,
/// `tools/build-local.sh`), since a release install would fail with exit 5.
pub fn next_steps(config: &Config, wallet: &WalletInitState) -> Vec<String> {
    let cli = crate::names::CLI;
    let network = config.network;
    let install = if crate::install::release_key_known(config) {
        format!("{cli} install")
    } else {
        format!("{cli} install --from-dir <DIR>")
    };
    // `mine start` starts the node and the wallet when they aren't running (PLAN P57).
    let run = vec![format!("{cli} mine start")];
    match wallet {
        WalletInitState::PendingInit => vec![format!("{cli} init")],
        WalletInitState::PendingInstall => vec![install],
        WalletInitState::PendingRestore => {
            vec![
                install,
                format!("{cli} init --network {network} --restore --phrase-file <FILE>"),
            ]
        }
        // PLAN P58: the wallet works before its backup; the backup is a reminder in the text,
        // `wallet.backup_required` and `status`, `mine start` and `doctor`, not a step to wait on.
        WalletInitState::Created(_) | WalletInitState::Existing => run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_step_installs_a_signed_release_once_a_release_key_exists() {
        let mut c = Config::new(Network::Testnet);
        // The Testnet release key is built in (PLAN P48).
        assert!(!crate::names::RELEASE_PUBLIC_KEYS.is_empty());
        assert_eq!(
            next_steps(&c, &WalletInitState::PendingRestore),
            [
                "tcash install",
                "tcash init --network testnet --restore --phrase-file <FILE>"
            ]
        );
        c.release.trusted_public_keys = vec!["RWQ…".into()];
        assert_eq!(
            next_steps(&c, &WalletInitState::PendingInstall),
            ["tcash install"]
        );
        assert_eq!(
            next_steps(&c, &WalletInitState::Existing),
            ["tcash mine start"]
        );
        // `install` before `init` (PLAN P57): `init` is next.
        assert_eq!(
            next_steps(&c, &WalletInitState::PendingInit),
            ["tcash init"]
        );
    }

    #[test]
    fn init_creates_and_then_refuses() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path().join("h"));
        let r = init(&home, Network::Regtest, WalletPlan::Generate).unwrap();
        assert_eq!(r.network, Network::Regtest);
        let before = std::fs::read(home.config_file()).unwrap();
        let e = init(&home, Network::Testnet, WalletPlan::Generate).unwrap_err();
        assert_eq!(e.code, ErrorCode::AlreadyExists);
        assert_eq!(
            std::fs::read(home.config_file()).unwrap(),
            before,
            "init must not change anything"
        );
        assert_eq!(Config::load(&home).unwrap().network, Network::Regtest);
        // Same network, still nothing installed: refused too.
        let e = init(&home, Network::Regtest, WalletPlan::Generate).unwrap_err();
        assert_eq!(e.code, ErrorCode::AlreadyExists);
    }

    #[test]
    fn restore_before_install_is_remembered() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path().join("h"));
        let r = init(
            &home,
            Network::Regtest,
            WalletPlan::Restore(SeedSource::RestoreOnTerminal),
        )
        .unwrap();
        assert!(matches!(r.wallet, WalletInitState::PendingRestore));
        let c = Config::load(&home).unwrap();
        // install then won't generate a seed.
        assert!(matches!(
            complete_after_install(&home, &c).unwrap(),
            WalletInitState::PendingRestore
        ));
        assert!(!wallet::exists(&home, Network::Regtest));
    }

    #[test]
    fn mainnet_is_refused_before_touching_disk() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path().join("h"));
        assert_eq!(
            init(&home, Network::Mainnet, WalletPlan::Generate)
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert!(!home.root().exists());
    }
}
