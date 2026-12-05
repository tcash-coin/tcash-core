//! The data directory, `~/.tcash/` (PLAN-ONBOARDING §3), the same layout on every OS:
//!
//! ```text
//! ~/.tcash/
//!   config.toml          one config for node, wallet, miner, network
//!   bin/                 verified release binaries, and MANIFEST.json (what was installed)
//!   node/<network>/      zebrad's state, its generated zebrad.toml, RPC cookie and pid file
//!   wallet/<network>/    the wallet: database, encrypted seed, identity, state.json (backup)
//!   miner/               miner config and benchmarks (pool and GPU mining, later steps)
//!   logs/                logs per component and network
//! ```
//!
//! `TCASH_HOME` overrides the location. On Windows the home directory is `%USERPROFILE%`.

use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorCode, Result};
use crate::names;
use crate::network::Network;

/// The data directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    /// The data directory at `root`.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Home { root: root.into() }
    }

    /// `$TCASH_HOME`, or `~/.tcash`.
    pub fn locate() -> Result<Self> {
        Self::from_env(std::env::var_os(names::HOME_ENV), home_dir())
    }

    /// Resolves the location from the override and the user's home directory.
    pub fn from_env(over: Option<std::ffi::OsString>, home: Option<PathBuf>) -> Result<Self> {
        if let Some(dir) = over.filter(|d| !d.is_empty()) {
            // The path goes into generated configuration files and commands (audit FC-31 (c)).
            if dir.to_string_lossy().chars().any(char::is_control) {
                return Err(Error::new(
                    ErrorCode::Usage,
                    format!("{} contains a control character", names::HOME_ENV),
                )
                .hint(format!("set {} to a plain directory path", names::HOME_ENV)));
            }
            let dir = PathBuf::from(dir);
            if !dir.is_absolute() {
                let cwd = std::env::current_dir().map_err(|e| Error::io("current directory", e))?;
                return Ok(Home::at(cwd.join(dir)));
            }
            return Ok(Home::at(dir));
        }
        let home = home.ok_or_else(|| {
            Error::new(ErrorCode::Usage, "can't find the home directory")
                .hint(format!("set {} to the data directory", names::HOME_ENV))
        })?;
        Ok(Home::at(home.join(names::HOME_DIR)))
    }

    /// The data directory itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `config.toml`.
    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// The lock file that serialises commands which change the data directory.
    pub fn lock_file(&self) -> PathBuf {
        self.root.join(".lock")
    }

    /// `bin/`.
    pub fn bin_dir(&self) -> PathBuf {
        self.root.join("bin")
    }

    /// An installed binary.
    pub fn bin(&self, name: &str) -> PathBuf {
        self.bin_dir().join(names::exe(name))
    }

    /// `bin/MANIFEST.json`.
    pub fn manifest_file(&self) -> PathBuf {
        self.bin_dir().join("MANIFEST.json")
    }

    /// `node/<network>/`.
    pub fn node_dir(&self, network: Network) -> PathBuf {
        self.root.join("node").join(network.as_str())
    }

    /// `node/<network>/state/`: zebrad's state database, which the wallet reads too.
    pub fn node_state_dir(&self, network: Network) -> PathBuf {
        self.node_dir(network).join("state")
    }

    /// `wallet/<network>/`: the wallet's data directory.
    pub fn wallet_dir(&self, network: Network) -> PathBuf {
        self.root.join("wallet").join(network.as_str())
    }

    /// `miner/`.
    pub fn miner_dir(&self) -> PathBuf {
        self.root.join("miner")
    }

    /// `logs/`.
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// The log of a component on a network, e.g. `logs/zebrad-testnet.log`.
    pub fn log_file(&self, component: &str, network: Network) -> PathBuf {
        self.logs_dir().join(format!("{component}-{network}.log"))
    }

    /// Creates the layout for `network`, with private permissions on Unix. Idempotent.
    pub fn create_layout(&self, network: Network) -> Result<()> {
        for dir in [
            self.root.clone(),
            self.bin_dir(),
            self.node_dir(network),
            self.wallet_dir(network),
            self.miner_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
            crate::fsutil::make_private_dir(&dir)?;
        }
        Ok(())
    }
}

/// The user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let var = std::env::var_os("HOME");
    var.filter(|v| !v.is_empty()).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_wins_and_default_is_dot_tcash() {
        let base = std::env::temp_dir();
        let h = Home::from_env(
            Some(base.join("x").into_os_string()),
            Some(PathBuf::from("/home/u")),
        )
        .unwrap();
        assert_eq!(h.root(), base.join("x"));
        let h = Home::from_env(None, Some(PathBuf::from("/home/u"))).unwrap();
        assert_eq!(h.root(), Path::new("/home/u").join(".tcash"));
        // An empty override is ignored.
        let h = Home::from_env(Some("".into()), Some(PathBuf::from("/home/u"))).unwrap();
        assert_eq!(h.root(), Path::new("/home/u").join(".tcash"));
        assert_eq!(
            Home::from_env(None, None).unwrap_err().code,
            ErrorCode::Usage
        );
        // A relative override is made absolute.
        assert!(
            Home::from_env(Some("rel".into()), None)
                .unwrap()
                .root()
                .is_absolute()
        );
        // Audit FC-31 (c): control characters are refused.
        for bad in ["/tmp/x\n[mining]", "/tmp/x\ry", "/tmp/\u{1b}[31m"] {
            assert_eq!(
                Home::from_env(Some(bad.into()), None).unwrap_err().code,
                ErrorCode::Usage,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn layout_is_per_network() {
        let h = Home::at("/d");
        assert_eq!(h.node_dir(Network::Testnet), Path::new("/d/node/testnet"));
        assert_eq!(
            h.wallet_dir(Network::Regtest),
            Path::new("/d/wallet/regtest")
        );
        assert_eq!(
            h.log_file("zebrad", Network::Testnet),
            Path::new("/d/logs/zebrad-testnet.log")
        );
        assert_eq!(
            h.bin("zebrad"),
            Path::new("/d/bin").join(names::exe("zebrad"))
        );
        let tmp = tempfile::tempdir().unwrap();
        let h = Home::at(tmp.path().join("home"));
        h.create_layout(Network::Regtest).unwrap();
        h.create_layout(Network::Regtest).unwrap();
        for d in ["bin", "node/regtest", "wallet/regtest", "miner", "logs"] {
            assert!(h.root().join(d).is_dir(), "{d}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(h.wallet_dir(Network::Regtest))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "wallet dir must be private");
        }
    }
}
