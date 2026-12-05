//! Command-line interface for Zaino.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use zaino_common::xdg::resolve_path_with_xdg_config_defaults;

/// The directory, under each XDG base directory, of the TCASH indexer's files (PLAN P27,
/// PLAN-PHASE4 ZN6; upstream's is `zaino`).
pub const TCASH_INDEXER_DIR: &str = "tcash-indexer";

/// Returns the default config path following XDG Base Directory spec.
///
/// Uses `$XDG_CONFIG_HOME/tcash-indexer/zainod.toml` if set,
/// otherwise falls back to `$HOME/.config/tcash-indexer/zainod.toml`,
/// or `/tmp/zaino/.config/tcash-indexer/zainod.toml` if HOME is unset.
pub fn default_config_path() -> PathBuf {
    resolve_path_with_xdg_config_defaults(&format!("{TCASH_INDEXER_DIR}/zainod.toml"))
}

/// The TCASH light-wallet indexer (Zaino).
#[derive(Parser, Debug)]
#[command(
    name = "tcash-indexer",
    version,
    about = "tcash-indexer - the TCASH light-wallet indexer (Zaino, the Zcash Indexing Service)",
    long_about = None
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    /// TCASH (PLAN P27, PLAN-PHASE4 ZN6): the binary is `tcash-indexer`, and its default config
    /// lives under the `tcash-indexer` directory.
    #[test]
    fn uses_tcash_indexer_names() {
        let command = super::Cli::command();
        assert_eq!(command.get_name(), "tcash-indexer");
        let help = command.clone().render_help().to_string();
        assert!(help.contains("tcash-indexer"), "{help}");
        assert!(!help.contains("zainod"), "{help}");
        let path = super::default_config_path();
        assert!(
            path.ends_with("tcash-indexer/zainod.toml"),
            "{}",
            path.display()
        );
        assert!(
            !path.to_string_lossy().contains("/zaino/"),
            "{}",
            path.display()
        );
    }
}

/// Available subcommands.
#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Start the Zaino indexer service.
    Start {
        /// Path to the configuration file. Defaults to $XDG_CONFIG_HOME/tcash-indexer/zainod.toml
        #[arg(short, long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
    /// Generate a configuration file with default values.
    GenerateConfig {
        /// Output path for the generated config file. Defaults to
        /// $XDG_CONFIG_HOME/tcash-indexer/zainod.toml
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

impl Command {
    /// Generate a configuration file with default values.
    pub fn generate_config(output: Option<PathBuf>) {
        let path = output.unwrap_or_else(default_config_path);

        let content = match crate::config::generate_default_config() {
            Ok(content) => content,
            Err(e) => {
                eprintln!("Error generating config: {}", e);
                std::process::exit(1);
            }
        };

        // Create parent directories if needed
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    eprintln!("Error creating directory {}: {}", parent.display(), e);
                    std::process::exit(1);
                }
            }
        }

        if let Err(e) = std::fs::write(&path, &content) {
            eprintln!("Error writing to {}: {}", path.display(), e);
            std::process::exit(1);
        }

        eprintln!("Generated config file: {}", path.display());
    }
}
