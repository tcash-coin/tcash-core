//! Zebrad Subcommands

#![allow(non_local_definitions)]

use std::path::PathBuf;

use abscissa_core::{config::Override, Command, Configurable, FrameworkError, Runnable};
use color_eyre::eyre::{eyre, Report};

use zebra_chain::parameters::Network;

use crate::config::ZebradConfig;

pub use self::{entry_point::EntryPoint, start::StartCmd};

use self::{copy_state::CopyStateCmd, generate::GenerateCmd, tip_height::TipHeightCmd};

pub mod start;

mod copy_state;
mod entry_point;
mod generate;
mod tip_height;

#[cfg(test)]
mod tests;

use ZebradCmd::*;

/// Zebrad Configuration Filename
pub const CONFIG_FILE: &str = "zebrad.toml";

/// Zebrad Subcommands
#[derive(Command, Debug, clap::Subcommand)]
pub enum ZebradCmd {
    /// The `copy-state` subcommand, used to debug cached chain state (expert users only)
    // TODO: hide this command from users in release builds (#3279)
    CopyState(CopyStateCmd),

    /// Generate a default `zebrad.toml` configuration
    Generate(GenerateCmd),

    /// Start the application (default command)
    ///
    /// Release builds only start TCASH networks: Zcash Mainnet, Testnet and Regtest need a
    /// zebrad built with the `zcash-networks` feature, which is for testing only.
    Start(StartCmd),

    /// Print the tip block height of Zebra's chain state on disk
    TipHeight(TipHeightCmd),
}

impl ZebradCmd {
    /// Returns true if this command is a server command.
    ///
    /// Servers load extra components, and use the configured tracing filter.
    ///
    /// For example, `Start` acts as a Zcash node.
    pub(crate) fn is_server(&self) -> bool {
        // List all the commands, so new commands have to make a choice here
        match self {
            // Commands that run as a configured server
            CopyState(_) | Start(_) => true,

            // Utility commands that don't use server components
            Generate(_) | TipHeight(_) => false,
        }
    }

    /// Returns true if this command shows the Zebra intro logo and text.
    ///
    /// For example, `Start` acts as a Zcash node.
    pub(crate) fn uses_intro(&self) -> bool {
        // List all the commands, so new commands have to make a choice here
        match self {
            // Commands that need an intro
            Start(_) => true,

            // Utility commands
            CopyState(_) | Generate(_) | TipHeight(_) => false,
        }
    }

    /// Returns true if this command should ignore errors when
    /// attempting to load a config file.
    pub(crate) fn should_ignore_load_config_error(&self) -> bool {
        matches!(self, ZebradCmd::Generate(_))
    }

    /// Returns the default log level for this command, based on the `verbose` command line flag.
    ///
    /// Some commands need to be quiet by default.
    pub(crate) fn default_tracing_filter(&self, verbose: bool) -> &'static str {
        let only_show_warnings = match self {
            // Commands that generate quiet output by default.
            // This output:
            // - is used by automated tools, or
            // - needs to be read easily.
            Generate(_) | TipHeight(_) => true,

            // Commands that generate informative logging output by default.
            CopyState(_) | Start(_) => false,
        };

        if only_show_warnings && !verbose {
            "warn"
        } else if only_show_warnings || !verbose {
            "info"
        } else {
            "debug"
        }
    }
}

impl Runnable for ZebradCmd {
    fn run(&self) {
        match self {
            CopyState(cmd) => cmd.run(),
            Generate(cmd) => cmd.run(),
            Start(cmd) => cmd.run(),
            TipHeight(cmd) => cmd.run(),
        }
    }
}

/// This trait allows you to define how application configuration is loaded.
impl Configurable<ZebradConfig> for ZebradCmd {
    /// Location of the configuration file
    fn config_path(&self) -> Option<PathBuf> {
        let if_exists = |f: PathBuf| if f.exists() { Some(f) } else { None };

        dirs::preference_dir()
            .map(|path| path.join(CONFIG_FILE))
            .and_then(if_exists)

        // Note: Changes in how configuration is loaded may need usage
        // edits in generate.rs
    }

    /// Apply changes to the config after it's been loaded, e.g. overriding
    /// values in a config file using command-line options.
    ///
    /// This can be safely deleted if you don't want to override config
    /// settings from command-line options.
    fn process_config(&self, config: ZebradConfig) -> Result<ZebradConfig, FrameworkError> {
        let config = match self {
            ZebradCmd::Start(cmd) => cmd.override_config(config)?,
            _ => config,
        };

        // Refuse Zcash networks before any component starts, the state is opened, or the
        // network is initialized.
        if let Some(network) = self.network_to_run(&config) {
            check_network_can_run(network)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
        }

        // Refuse to start TCASH Mainnet while it has no genesis block, before any component
        // starts. (`StartCmd::start` checks again.)
        if let Start(_) = self {
            start::genesis_block_to_commit(&config.network.network)
                .map_err(|error| std::io::Error::other(error.to_string()))?;

            // TCASH: refuse a configured miner address that this network can't pay, before any
            // component starts.
            check_miner_address(&config.network.network, &config.mining)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
        }

        Ok(config)
    }
}

impl ZebradCmd {
    /// Returns the network this command runs a node on or opens chain state for, or `None` if
    /// the command does neither.
    fn network_to_run<'a>(&'a self, config: &'a ZebradConfig) -> Option<&'a Network> {
        // List all the commands, so new commands have to make a choice here
        match self {
            // Run a node, or copy chain state, on the configured network.
            Start(_) | CopyState(_) => Some(&config.network.network),

            // Opens the chain state of the network given on the command line.
            TipHeight(cmd) => Some(cmd.network()),

            // Only writes a config file.
            Generate(_) => None,
        }
    }
}

/// TCASH: checks that a configured `mining.miner_address` can receive coinbase rewards on
/// `network`, using the same validation as `getblocktemplate`: it must be an address for this
/// network, and on TCASH it needs an Orchard (Ironwood), PQ3 or transparent receiver, or be a
/// bare PQ3 `tcpq…` address (PLAN P26 (2)).
///
/// Only TCASH networks are checked, and only when a miner address is configured. On Zcash
/// networks upstream's behaviour is kept: an unusable address is reported by `getblocktemplate`.
pub(crate) fn check_miner_address(
    network: &Network,
    mining: &zebra_rpc::config::mining::Config,
) -> Result<(), Report> {
    if !network.is_tcash() || mining.miner_address.is_none() {
        return Ok(());
    }

    zebra_rpc::MinerParams::new(network, mining.clone())
        .map(|_| ())
        .map_err(|error| {
            eyre!(
                "the configured `mining.miner_address` can't be used on {network}: {error}. \
                 Use a {network} transparent address, a {network} post-quantum `tcpq…` \
                 address, or a unified address with an Orchard receiver"
            )
        })
}

/// Whether this zebrad build may run a node or open chain state on Zcash networks.
///
/// Only builds with the test-only `zcash-networks` feature can: release builds run TCASH
/// networks only.
pub const ZCASH_NETWORKS_ALLOWED: bool = cfg!(feature = "zcash-networks");

/// Returns an error if this zebrad build must not run a node or open chain state on `network`.
///
/// See [`check_network_is_allowed`].
pub(crate) fn check_network_can_run(network: &Network) -> Result<(), Report> {
    check_network_is_allowed(network, ZCASH_NETWORKS_ALLOWED)
}

/// Returns an error if `network` is a Zcash network and `zcash_networks_allowed` is false.
///
/// TCASH networks are always allowed here. (TCASH Mainnet is still refused by `zebrad start`
/// while its genesis block is a placeholder.)
pub(crate) fn check_network_is_allowed(
    network: &Network,
    zcash_networks_allowed: bool,
) -> Result<(), Report> {
    match network {
        // Zcash Mainnet, the default Testnet, configured testnets and Regtest.
        Network::Mainnet | Network::Testnet(_) if !zcash_networks_allowed => Err(eyre!(
            "{network} is a Zcash network, and this zebrad was built without the \
             `zcash-networks` feature, so it only runs TCASH networks. \
             Hint: set `network.network` to TcashMainnet, TcashTestnet or TcashRegtest. \
             Zcash networks are for testing only: build zebrad with \
             `--features zcash-networks` to use them"
        )),
        Network::Mainnet | Network::Testnet(_) => Ok(()),
        Network::Tcash(_) => Ok(()),
    }
}
