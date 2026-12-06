//! `tcash-core`: the shared core of the `tcash` CLI and the TCASH desktop app (PLAN P41,
//! docs/plans/PLAN-ONBOARDING.md).
//!
//! It owns the data directory (`~/.tcash/`, [`paths`]), its one config file ([`config`]), the
//! installed binaries ([`install`]), the node and wallet processes ([`process`], [`node`],
//! [`wallet`]), mining ([`mining`]), health checks ([`doctor`]) and the daily update check
//! ([`update_check`]). It talks to zebrad and tcash-wallet over JSON-RPC ([`rpc`]) and links no
//! Zebra or librustzcash crate.
//!
//! Every operation returns a serialisable report (the `data` of the CLI's JSON output,
//! `cli/SCHEMA.md`) or an [`Error`] with a stable [`ErrorCode`]. Nothing here prompts: the
//! front end decides what to ask people, and passes their answers in.

pub mod bip39;
pub mod config;
pub mod doctor;
pub mod error;
pub mod fsutil;
pub mod gpu;
pub mod install;
pub mod logscan;
pub mod mining;
pub mod names;
pub mod network;
pub mod node;
pub mod paths;
pub mod pool;
pub mod process;
pub mod rpc;
pub mod setup;
pub mod update_check;
pub mod wallet;

pub use error::{Error, ErrorCode, Result};
pub use network::Network;
pub use paths::Home;

/// The current Unix time in seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
