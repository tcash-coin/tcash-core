//! `config.toml`: one config for the node, the wallet, the miner and the network
//! (PLAN-ONBOARDING §3). The CLI generates zebrad's and the wallet's own config files from it
//! at every start, so this is the only file a person edits.

use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorCode, Result};
use crate::network::{Network, Ports};
use crate::paths::Home;

/// The config file format version.
pub const CONFIG_VERSION: u32 = 1;

/// The whole config.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The format version, [`CONFIG_VERSION`].
    pub version: u32,
    /// The network the node, wallet and miner run on.
    pub network: Network,
    /// Whether `tcash` checks once a day for a newer signed release and says so (PLAN P54,
    /// [`crate::update_check`]). On by default; `update_check = false` turns it off (so does
    /// `TCASH_NO_UPDATE_CHECK=1`). Written to the file only when off.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub update_check: bool,
    /// The node (zebrad).
    #[serde(default)]
    pub node: NodeConfig,
    /// The wallet (tcash-wallet).
    #[serde(default)]
    pub wallet: WalletConfig,
    /// Mining.
    #[serde(default)]
    pub mining: MiningConfig,
    /// Where releases come from, and which keys sign them.
    #[serde(default)]
    pub release: ReleaseConfig,
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// The node's settings. Unset values take the network's defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// Peers to start from (`host:port`). Unset: the network's seeders.
    pub peers: Option<Vec<String>>,
    /// zebrad's P2P port.
    pub p2p_port: Option<u16>,
    /// zebrad's JSON-RPC port on 127.0.0.1.
    pub rpc_port: Option<u16>,
    /// zebrad's indexer gRPC port on 127.0.0.1.
    pub indexer_port: Option<u16>,
    /// The public `ip:port` to advertise to peers. Unset: advertise nothing (right behind NAT).
    pub external_addr: Option<String>,
}

/// The wallet's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletConfig {
    /// tcash-wallet's JSON-RPC port on 127.0.0.1.
    pub rpc_port: Option<u16>,
}

/// How blocks are mined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MiningBackend {
    /// Solo, with zebrad's internal CPU miner.
    #[default]
    Solo,
    /// At a stratum pool, with tcash-nheqminer's CPU solvers or (`gpu`) tcash-nheqminer-cuda.
    Pool,
}

/// The miner's settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MiningConfig {
    /// Whether the node mines while it runs.
    pub enabled: bool,
    /// How blocks are mined.
    #[serde(default)]
    pub backend: MiningBackend,
    /// The address mined coins go to. Unset: the wallet's address chosen by `wallet_address`.
    pub address: Option<String>,
    /// Which of the wallet's addresses to mine to when `address` is unset.
    #[serde(default)]
    pub wallet_address: WalletReceiver,
    /// CPU threads requested.
    pub cpu_threads: u32,
    /// The stratum pool (`stratum+tcp://host:port`), for the `pool` backend.
    #[serde(default)]
    pub pool_url: Option<String>,
    /// The worker name at the pool. Unset: `tcash`.
    #[serde(default)]
    pub worker: Option<String>,
    /// Pool mining on the NVIDIA GPUs (tcash-nheqminer-cuda) besides `cpu_threads`.
    #[serde(default)]
    pub gpu: bool,
}

/// Which wallet address mining pays when no address is configured (PLAN P39).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WalletReceiver {
    /// The wallet's Ironwood unified address (with a PQ3 receiver): private. The default.
    #[default]
    Ironwood,
    /// The wallet's bare post-quantum `tcpq` address: public amounts, shield before use (P6).
    Pq3,
}

impl Default for MiningConfig {
    fn default() -> Self {
        MiningConfig {
            enabled: false,
            backend: MiningBackend::Solo,
            address: None,
            wallet_address: WalletReceiver::Ironwood,
            cpu_threads: 1,
            pool_url: None,
            worker: None,
            gpu: false,
        }
    }
}

/// Where releases come from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseConfig {
    /// The release directory URL (`https://`, `file://` or a path; never `http://`: FC-15),
    /// holding `SHA256SUMS`, `SHA256SUMS.minisig` and the archives. Unset: [`crate::names::DEFAULT_RELEASE_URL`].
    pub url: Option<String>,
    /// Extra trusted minisign public keys, besides those built in. For testing and for private
    /// builds: anyone who can edit this file can make `tcash install` trust their binaries.
    #[serde(default)]
    pub trusted_public_keys: Vec<String>,
}

impl Config {
    /// A new config for `network`.
    pub fn new(network: Network) -> Self {
        Config {
            version: CONFIG_VERSION,
            network,
            update_check: true,
            node: NodeConfig::default(),
            wallet: WalletConfig::default(),
            mining: MiningConfig::default(),
            release: ReleaseConfig::default(),
        }
    }

    /// The effective ports.
    pub fn ports(&self) -> Ports {
        let d = self.network.default_ports();
        Ports {
            p2p: self.node.p2p_port.unwrap_or(d.p2p),
            rpc: self.node.rpc_port.unwrap_or(d.rpc),
            indexer: self.node.indexer_port.unwrap_or(d.indexer),
            wallet_rpc: self.wallet.rpc_port.unwrap_or(d.wallet_rpc),
        }
    }

    /// The effective peers.
    pub fn peers(&self) -> Vec<String> {
        self.node
            .peers
            .clone()
            .unwrap_or_else(|| self.network.default_peers())
    }

    /// Checks values that would only fail later, inside zebrad or the wallet.
    pub fn validate(&self) -> Result<()> {
        if self.version != CONFIG_VERSION {
            return Err(Error::new(
                ErrorCode::Usage,
                format!(
                    "config.toml has version {}, this tcash reads version {CONFIG_VERSION}",
                    self.version
                ),
            ));
        }
        let p = self.ports();
        let all = [p.p2p, p.rpc, p.indexer, p.wallet_rpc];
        for (i, a) in all.iter().enumerate() {
            if *a == 0 || all[i + 1..].contains(a) {
                return Err(Error::new(
                    ErrorCode::Usage,
                    format!("config.toml: port {a} is zero or used twice"),
                ));
            }
        }
        for peer in self.peers() {
            let ok = peer
                .rsplit_once(':')
                .is_some_and(|(h, port)| !h.is_empty() && port.parse::<u16>().is_ok_and(|p| p > 0));
            if !ok {
                return Err(Error::new(
                    ErrorCode::Usage,
                    format!("config.toml: peer '{peer}' is not host:port"),
                ));
            }
        }
        if let Some(a) = &self.node.external_addr
            && a.parse::<std::net::SocketAddr>().is_err()
        {
            return Err(Error::new(
                ErrorCode::Usage,
                format!("config.toml: external_addr '{a}' is not ip:port"),
            ));
        }
        if let Some(a) = &self.mining.address {
            self.network.classify_address(a)?;
        }
        if self.mining.cpu_threads == 0 {
            return Err(Error::new(
                ErrorCode::Usage,
                "config.toml: mining.cpu_threads must be at least 1",
            ));
        }
        if let Some(u) = &self.mining.pool_url {
            crate::pool::parse_pool_url(u)?;
        }
        if let Some(w) = &self.mining.worker {
            crate::pool::check_worker(w)?;
        }
        match self.mining.backend {
            MiningBackend::Pool if self.mining.pool_url.is_none() => {
                return Err(Error::new(
                    ErrorCode::Usage,
                    "config.toml: mining.backend = \"pool\" needs mining.pool_url",
                ));
            }
            MiningBackend::Solo if self.mining.gpu => {
                return Err(Error::new(
                    ErrorCode::Usage,
                    "config.toml: mining.gpu needs mining.backend = \"pool\"",
                ));
            }
            MiningBackend::Pool | MiningBackend::Solo => {}
        }
        Ok(())
    }

    /// Reads `config.toml`; [`ErrorCode::NotInitialized`] if it doesn't exist.
    pub fn load(home: &Home) -> Result<Self> {
        let path = home.config_file();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::new(
                    ErrorCode::NotInitialized,
                    format!("no config at {}", path.display()),
                )
                .hint(format!(
                    "run: {}",
                    crate::names::cmd("init --network testnet")
                )));
            }
            Err(e) => return Err(Error::io(path.display(), e)),
        };
        let config: Config = toml::from_str(&text)
            .map_err(|e| Error::new(ErrorCode::Usage, format!("{}: {e}", path.display())))?;
        config.validate()?;
        Ok(config)
    }

    /// Writes `config.toml` atomically.
    pub fn save(&self, home: &Home) -> Result<()> {
        self.validate()?;
        let body = toml::to_string_pretty(self).map_err(|e| Error::io("config.toml", e))?;
        let text = format!(
            "# {} configuration (see `{} --help`). The node's and wallet's own config files are\n\
             # generated from this one at every start: edit this file, not those.\n\n{body}",
            crate::names::PRODUCT,
            crate::names::CLI
        );
        crate::fsutil::write_atomic(&home.config_file(), text.as_bytes(), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        assert_eq!(
            Config::load(&home).unwrap_err().code,
            ErrorCode::NotInitialized
        );
        let mut c = Config::new(Network::Testnet);
        c.mining.address = Some(format!("tcutest1{}", "q".repeat(60)));
        c.mining.wallet_address = WalletReceiver::Pq3;
        c.mining.backend = MiningBackend::Pool;
        c.mining.pool_url = Some("stratum+tcp://127.0.0.1:3333".into());
        c.mining.worker = Some("rig1".into());
        c.mining.gpu = true;
        c.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), c);
        assert!(
            !std::fs::read_to_string(home.config_file())
                .unwrap()
                .contains("update_check")
        );
        c.update_check = false;
        c.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), c);
        assert_eq!(c.ports(), Network::Testnet.default_ports());
        assert_eq!(c.peers(), Network::Testnet.default_peers());
    }

    #[test]
    fn minimal_file_parses_and_bad_values_are_refused() {
        let c: Config = toml::from_str("version = 1\nnetwork = \"regtest\"\n").unwrap();
        c.validate().unwrap();
        assert!(
            c.update_check,
            "the update check is on by default (PLAN P54)"
        );
        let off: Config =
            toml::from_str("version = 1\nnetwork = \"regtest\"\nupdate_check = false\n").unwrap();
        assert!(!off.update_check);
        assert!(toml::from_str::<Config>("version = 1\nnetwork = \"regtest\"\nfoo = 1\n").is_err());
        let mut bad = c.clone();
        bad.node.rpc_port = Some(bad.ports().p2p);
        assert_eq!(bad.validate().unwrap_err().code, ErrorCode::Usage);
        let mut bad = c.clone();
        bad.node.peers = Some(vec!["nohost".into()]);
        assert!(bad.validate().is_err());
        let mut bad = c.clone();
        bad.mining.address = Some("t1abc".into());
        assert!(bad.validate().is_err());
        let mut bad = c.clone();
        bad.mining.backend = MiningBackend::Pool;
        assert!(bad.validate().is_err(), "pool without a URL");
        let mut bad = c.clone();
        bad.mining.gpu = true;
        assert!(bad.validate().is_err(), "GPU needs the pool backend");
        let mut bad = c.clone();
        bad.mining.pool_url = Some("stratum+tcp://p".into());
        assert!(bad.validate().is_err());
        let mut bad = c;
        bad.version = 2;
        assert!(bad.validate().is_err());
    }
}
