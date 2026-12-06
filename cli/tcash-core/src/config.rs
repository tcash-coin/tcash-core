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

/// A local port's setting in `config.toml` (CLI UX1-4: named in the port-conflict snippet).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortSetting {
    /// `[node] rpc_port`.
    NodeRpc,
    /// `[node] indexer_port`.
    NodeIndexer,
    /// `[node] p2p_port`.
    NodeP2p,
    /// `[wallet] rpc_port`.
    WalletRpc,
}

impl PortSetting {
    /// Its table in `config.toml`.
    pub fn table(self) -> &'static str {
        match self {
            PortSetting::NodeRpc | PortSetting::NodeIndexer | PortSetting::NodeP2p => "node",
            PortSetting::WalletRpc => "wallet",
        }
    }

    /// Its key in that table.
    pub fn key(self) -> &'static str {
        match self {
            PortSetting::NodeRpc | PortSetting::WalletRpc => "rpc_port",
            PortSetting::NodeIndexer => "indexer_port",
            PortSetting::NodeP2p => "p2p_port",
        }
    }

    /// What it is, for people.
    pub fn label(self) -> &'static str {
        match self {
            PortSetting::NodeRpc => "RPC",
            PortSetting::NodeIndexer => "indexer",
            PortSetting::NodeP2p => "P2P",
            PortSetting::WalletRpc => "wallet RPC",
        }
    }
}

/// Whether a local port can be listened on now (another program doesn't hold it): the test
/// `node start`, `wallet` start and `doctor` use.
pub fn port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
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
    /// Extra trusted minisign public keys, besides those built in. **Trusted only by a `tcash`
    /// built with the tests-only `test-release-keys` feature** (audit T6, as INST13 for the
    /// environment): anyone (or any agent) who can edit this file could otherwise make `tcash
    /// install` trust their binaries. A release build ignores the list and `doctor` warns.
    #[serde(default)]
    pub trusted_public_keys: Vec<String>,
    /// Extra trusted keys set in code by a program linking this library (its tests), never read
    /// from `config.toml`, the environment or a command-line flag, so no instruction to an agent
    /// can add one. Empty in `tcash`.
    #[serde(skip)]
    pub library_public_keys: Vec<String>,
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

    /// Every local port, with its `config.toml` setting and its effective value.
    pub fn port_settings(&self) -> [(PortSetting, u16); 4] {
        let p = self.ports();
        [
            (PortSetting::NodeRpc, p.rpc),
            (PortSetting::NodeIndexer, p.indexer),
            (PortSetting::NodeP2p, p.p2p),
            (PortSetting::WalletRpc, p.wallet_rpc),
        ]
    }

    /// The settings among `settings` whose port another program holds now ([`port_free`]).
    pub fn busy_ports(&self, settings: &[PortSetting]) -> Vec<(PortSetting, u16)> {
        self.port_settings()
            .into_iter()
            .filter(|(s, port)| settings.contains(s) && !port_free(*port))
            .collect()
    }

    /// A `config.toml` snippet that moves each of `busy` to a free port (CLI UX1-4): the real
    /// tables and keys (`[node]` `rpc_port`, `indexer_port`, `p2p_port`; `[wallet]` `rpc_port`),
    /// each with the first port above the busy one, within 1,000, that `is_free` accepts and no
    /// other setting uses. `None` when `busy` is empty or no free port was found.
    pub fn free_ports_snippet(
        &self,
        busy: &[(PortSetting, u16)],
        is_free: impl Fn(u16) -> bool,
    ) -> Option<String> {
        if busy.is_empty() {
            return None;
        }
        let mut taken: Vec<u16> = self.port_settings().iter().map(|(_, p)| *p).collect();
        let mut chosen: Vec<(PortSetting, u16)> = vec![];
        for (s, port) in busy {
            let free = (1..=1000u16)
                .filter_map(|k| port.checked_add(k))
                .find(|p| !taken.contains(p) && is_free(*p))?;
            taken.push(free);
            chosen.push((*s, free));
        }
        let mut out = vec![];
        for table in ["node", "wallet"] {
            let lines: Vec<String> = chosen
                .iter()
                .filter(|(s, _)| s.table() == table)
                .map(|(s, p)| format!("{} = {p}", s.key()))
                .collect();
            if !lines.is_empty() {
                out.push(format!("[{table}]\n{}", lines.join("\n")));
            }
        }
        Some(out.join("\n"))
    }

    /// What to do about `busy` ports, for an error's hint or `doctor`'s `fix`: stop the other
    /// program, or paste the [`Config::free_ports_snippet`] (probed now) into `config_file`.
    pub fn busy_ports_fix(&self, busy: &[(PortSetting, u16)], config_file: &str) -> String {
        match self.free_ports_snippet(busy, port_free) {
            Some(snippet) => format!(
                "stop the program using it, or move to free ports: put these lines in {config_file} (into its [node] or [wallet] table if it already has one; add a missing table as shown), then start again:\n{snippet}"
            ),
            None => format!("stop the program using it, or set other ports in {config_file}"),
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

    /// CLI UX1-4: occupied ports get a copyable `config.toml` snippet with the real keys and
    /// free ports, which `config.toml` takes as it is.
    #[test]
    fn ux1_busy_ports_get_a_snippet_with_free_ports() {
        let c = Config::new(Network::Testnet);
        // Testnet: P2P 18533, RPC 18532, indexer 18530, wallet RPC 18538.
        let busy = [
            (PortSetting::NodeRpc, 18532),
            (PortSetting::WalletRpc, 18538),
        ];
        // 18533 is the P2P port and 18534 is taken: RPC moves to 18535.
        let snippet = c.free_ports_snippet(&busy, |p| p != 18534).unwrap();
        assert_eq!(
            snippet,
            "[node]\nrpc_port = 18535\n[wallet]\nrpc_port = 18539"
        );
        assert_eq!(c.free_ports_snippet(&[], |_| true), None);
        assert_eq!(
            c.free_ports_snippet(&[(PortSetting::NodeP2p, 18533)], |_| false),
            None,
            "no free port found"
        );
        let all = c
            .free_ports_snippet(
                &[
                    (PortSetting::NodeRpc, 18532),
                    (PortSetting::NodeIndexer, 18530),
                    (PortSetting::NodeP2p, 18533),
                ],
                |_| true,
            )
            .unwrap();
        // Every chosen port differs from every other setting's.
        assert_eq!(
            all,
            "[node]\nrpc_port = 18534\nindexer_port = 18531\np2p_port = 18535"
        );

        // The snippet, put into a saved config.toml's tables, is a valid config with those ports.
        let mut doc: toml::Table = toml::from_str(&toml::to_string(&c).unwrap()).unwrap();
        for s in [&snippet, &all] {
            let add: toml::Table = toml::from_str(s).unwrap();
            for (table, keys) in add {
                let t = doc
                    .entry(table)
                    .or_insert(toml::Value::Table(Default::default()));
                for (k, v) in keys.as_table().unwrap() {
                    t.as_table_mut().unwrap().insert(k.clone(), v.clone());
                }
            }
        }
        let moved: Config = toml::from_str(&toml::to_string(&doc).unwrap()).unwrap();
        moved.validate().unwrap();
        assert_eq!(
            [
                moved.ports().rpc,
                moved.ports().indexer,
                moved.ports().p2p,
                moved.ports().wallet_rpc
            ],
            [18534, 18531, 18535, 18539]
        );

        // A port really held by another program: found, and the fix names a free one.
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let mut c = Config::new(Network::Regtest);
        c.node.rpc_port = Some(port);
        let busy = c.busy_ports(&[PortSetting::NodeRpc, PortSetting::WalletRpc]);
        assert_eq!(busy, vec![(PortSetting::NodeRpc, port)]);
        let fix = c.busy_ports_fix(&busy, "/h/.tcash/config.toml");
        assert!(fix.contains("/h/.tcash/config.toml"), "{fix}");
        let line = fix.lines().last().unwrap();
        let free: u16 = line.strip_prefix("rpc_port = ").unwrap().parse().unwrap();
        assert!(free > port && port_free(free), "{fix}");
        assert!(fix.contains("\n[node]\nrpc_port = "), "{fix}");
    }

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
