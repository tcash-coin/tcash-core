//! `tcash`: one command to install, run and mine TCASH (PLAN P41). A thin front end on
//! `tcash-core`; `cli/SCHEMA.md` documents its JSON output and exit codes.

mod commands;
mod output;

use clap::{Parser, Subcommand};
use output::{Done, Ui, emit};
use std::path::PathBuf;

use tcash_core::install::Source;
use tcash_core::{Error, Home, Network};

/// Install, run and mine TCASH: node, wallet and miner, all under ~/.tcash (or $TCASH_HOME).
#[derive(Debug, Parser)]
#[command(name = "tcash", version, about)]
struct Cli {
    /// Print one JSON document on stdout (schema: cli/SCHEMA.md). Never prompts.
    #[arg(long, global = true)]
    json: bool,
    /// Answer yes to every confirmation. Without a terminal, commands that need one fail with
    /// exit code 8 unless this is given.
    #[arg(long, short = 'y', global = true)]
    yes: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create the data directory, config.toml and (once installed) the wallet, usable at once.
    /// It says where the wallet is; view its recovery phrase any time on your own terminal with
    /// 'tcash wallet backup --show'. Never overwrites.
    Init {
        /// The network (the Testnet until Mainnet launches).
        #[arg(long, default_value_t = Network::DEFAULT)]
        network: Network,
        /// Restore the wallet from an existing recovery phrase instead of creating a new one.
        /// On a terminal the wallet asks for it; otherwise use --phrase-file.
        #[arg(long)]
        restore: bool,
        /// With --restore: read the phrase from this file ('-': standard input; lines starting
        /// with '#' are ignored). Never pass the phrase itself as an argument.
        #[arg(
            long,
            value_name = "PATH",
            requires = "restore",
            alias = "mnemonic-file"
        )]
        phrase_file: Option<PathBuf>,
    },
    /// Install tcash, the node, wallet and miner binaries into ~/.tcash/bin: a signed release
    /// (minisign over SHA256SUMS), or local builds with --from-dir. Works before 'init'.
    /// Idempotent.
    Install(InstallArgs),
    /// Run the node (zebrad) in the background.
    #[command(subcommand)]
    Node(NodeCmd),
    /// The wallet (tcash-wallet): addresses, balance, payments, backup.
    #[command(subcommand)]
    Wallet(WalletCmd),
    /// Mine: solo with the node's CPU miner (N threads), or at a stratum pool (CPU, or NVIDIA GPUs).
    #[command(subcommand)]
    Mine(MineCmd),
    /// One summary: network, installed version, node, wallet, mining, sync. With --wait synced,
    /// first waits until the node and the wallet have caught up (exit 10 after --timeout).
    Status {
        /// Wait for this first: `synced` (the node with the network, and the wallet with the
        /// node).
        #[arg(long, value_enum, value_name = "WHAT")]
        wait: Option<WaitFor>,
        /// With --wait: give up after this many seconds (exit 10, with the status reached).
        #[arg(long, value_name = "SECONDS", default_value_t = 600, requires = "wait")]
        timeout: u64,
    },
    /// Check everything (binaries, miner, GPUs, disk, ports, sync, peers, clock, wallet, backup) and
    /// say what to fix. Exit 7 if a check fails.
    Doctor,
    /// Update tcash itself, the node, the wallet and the miners to the newest signed release (or
    /// --version). Same as `install` without --from-dir. Restart a running node afterwards.
    Update(ReleaseArgs),
}

#[derive(Debug, Subcommand)]
enum NodeCmd {
    /// Start the node in the background and wait until it answers. Idempotent.
    Start,
    /// Stop the node gracefully. Idempotent.
    Stop,
    /// Process, sync height, peers.
    Status,
    /// The last lines of the node's (or wallet's) log.
    Logs {
        /// How many lines.
        #[arg(long, short = 'n', default_value_t = 50)]
        lines: usize,
        /// Whose log.
        #[arg(long, value_enum, default_value = "node")]
        component: LogComponent,
    },
    /// Delete this network's node state (the chain the node has stored) and nothing else: not the
    /// wallet, not config.toml. Stops the node and wallet first; the next `node start` syncs the
    /// chain again. Asks for confirmation (or --yes).
    Reset,
}

#[derive(Debug, Subcommand)]
enum WalletCmd {
    /// A receive address. Default: a private Ironwood address (with a post-quantum receiver),
    /// the same one each time.
    Address {
        /// ironwood (private, with a PQ3 receiver; the default), pq (a bare post-quantum
        /// transparent tcpq address; amounts public; same as --pq3), or unified (the wallet's
        /// own default unified address).
        #[arg(long, value_enum, default_value = "ironwood")]
        kind: AddressKindArg,
        /// A bare post-quantum tcpq address (amounts public), the same one each time.
        #[arg(long, conflicts_with = "kind")]
        pq3: bool,
        /// Derive a new address, unlinkable to earlier ones.
        #[arg(long)]
        new: bool,
    },
    /// Spendable and pending balance, in zatoshis per pool.
    Balance,
    /// Pay an address. Asks for confirmation (or --yes).
    Send {
        /// The recipient address.
        #[arg(long)]
        to: String,
        /// The amount in TCSH, e.g. 1.5.
        #[arg(long)]
        amount: String,
        /// A text memo (Ironwood recipients only).
        #[arg(long)]
        memo: Option<String>,
    },
    /// Move mature mined transparent and post-quantum (tcpq) coins into Ironwood (required
    /// before spending them, PLAN P6).
    Shield,
    /// The wallet's payments and shieldings since it started (operation ids, status, txid):
    /// how to tell whether a `send` or `shield` whose answer was lost went through.
    Operations {
        /// Only this operation (as `send` or `shield` returned it, or named in an error).
        #[arg(long, value_name = "OPID")]
        id: Option<String>,
    },
    /// The seed's backup: without options, its status.
    Backup {
        /// Show the recovery phrase (only on a terminal, never in JSON).
        #[arg(long, conflicts_with_all = ["confirm", "db"])]
        show: bool,
        /// Write the recovery phrase into this new file (owner-only permissions).
        #[arg(long, value_name = "PATH", conflicts_with_all = ["confirm", "db"])]
        to_file: Option<PathBuf>,
        /// Record that the phrase is written down. On a terminal the wallet asks for three of
        /// its words. Without a terminal it needs --backup-confirmed (--yes doesn't answer it).
        #[arg(long)]
        confirm: bool,
        /// States that the person has written the recovery phrase down and stored it safely:
        /// tcash then answers the wallet's quiz itself. Implies --confirm.
        #[arg(long, conflicts_with_all = ["show", "to_file"])]
        backup_confirmed: bool,
        /// Write a snapshot of the wallet database (into wallet/<network>/backups, or --db-dir).
        #[arg(long)]
        db: bool,
        /// With --db: the directory to write the snapshot into.
        #[arg(long, value_name = "DIR", requires = "db")]
        db_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum MineCmd {
    /// Start mining: solo with the node's CPU miner (default), or at a stratum pool with
    /// tcash-nheqminer (--pool; CPU, or NVIDIA GPUs with --gpu). Starts the node and the wallet
    /// first when they aren't running. Idempotent.
    Start {
        /// CPU threads (default 1, remembered): solo mining runs zebrad's internal miner with N
        /// threads; pool mining runs N solver threads.
        #[arg(long)]
        cpu: Option<u32>,
        /// Mine at this stratum pool (stratum+tcp://HOST:PORT) with tcash-nheqminer (Linux
        /// x86-64). Remembered: later starts mine there until --solo.
        #[arg(long, value_name = "URL", conflicts_with = "solo")]
        pool: Option<String>,
        /// Back to solo mining with the node's own CPU miner.
        #[arg(long)]
        solo: bool,
        /// The worker name at the pool (default: tcash).
        #[arg(long, value_name = "NAME")]
        worker: Option<String>,
        /// Mine at the pool on the NVIDIA GPUs (tcash-nheqminer-cuda, GPL-3.0; install it with
        /// 'tcash install --gpu').
        #[arg(long, conflicts_with = "solo")]
        gpu: bool,
        /// The address mined coins go to (remembered). Default: the wallet's private Ironwood
        /// address (with a post-quantum receiver).
        #[arg(long, conflicts_with_all = ["to_pq3", "to_ironwood"])]
        to: Option<String>,
        /// Mine to the wallet's bare post-quantum tcpq address (remembered). Amounts are public
        /// and the coins must be shielded before use ('wallet shield').
        #[arg(long, conflicts_with = "to_ironwood")]
        to_pq3: bool,
        /// Mine to the wallet's Ironwood address again (the default) after --to or --to-pq3.
        #[arg(long)]
        to_ironwood: bool,
    },
    /// Stop mining. A running node is restarted without its miner (zebrad reads its miner
    /// settings only at start), and keeps running. Idempotent.
    Stop,
    /// Whether mining, where to, height, blocks mined. With --wait block, first waits until
    /// this node's miner finds a new block (exit 10 after --timeout).
    Status {
        /// Wait for this first: `block` (solo mining: the miner's next block, the first one or
        /// one more).
        #[arg(long, value_enum, value_name = "WHAT")]
        wait: Option<MineWaitFor>,
        /// With --wait: give up after this many seconds (exit 10, with the status reached).
        #[arg(long, value_name = "SECONDS", default_value_t = 600, requires = "wait")]
        timeout: u64,
    },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum MineWaitFor {
    Block,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum AddressKindArg {
    Ironwood,
    #[value(alias = "pq3")]
    Pq,
    Unified,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum WaitFor {
    Synced,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum LogComponent {
    Node,
    Wallet,
}

#[derive(Debug, clap::Args)]
struct InstallArgs {
    /// Install local builds from this directory (repeatable; the first that has a binary wins).
    /// Not signature-verified. tools/build-local.sh (in the source tree) builds them all into
    /// target/tcash-local.
    #[arg(long, value_name = "DIR")]
    from_dir: Vec<PathBuf>,
    /// Also install the NVIDIA GPU miner, tcash-nheqminer-cuda: a separate GPL-3.0 package of
    /// the same release (Linux x86-64), for 'tcash mine start --pool URL --gpu'.
    #[arg(long)]
    gpu: bool,
    #[command(flatten)]
    release: ReleaseArgs,
}

#[derive(Debug, clap::Args)]
struct ReleaseArgs {
    /// The release directory URL (https://, file:// or a path; never http://). Default:
    /// config.toml's release.url, or the newest release on GitHub.
    #[arg(long)]
    url: Option<String>,
    /// Install exactly this version (e.g. v0.1.0-testnet).
    #[arg(long)]
    version: Option<String>,
    /// Allow installing a release older than the installed one (a rollback), or the same
    /// version with a different archive. Never below a signed minimum version (a revoked one).
    #[arg(long)]
    allow_downgrade: bool,
}

impl Command {
    fn name(&self) -> String {
        match self {
            Command::Init { .. } => "init".into(),
            Command::Install(_) => "install".into(),
            Command::Status { .. } => "status".into(),
            Command::Doctor => "doctor".into(),
            Command::Update(_) => "update".into(),
            Command::Node(c) => format!(
                "node {}",
                match c {
                    NodeCmd::Start => "start",
                    NodeCmd::Stop => "stop",
                    NodeCmd::Status => "status",
                    NodeCmd::Logs { .. } => "logs",
                    NodeCmd::Reset => "reset",
                }
            ),
            Command::Mine(c) => format!(
                "mine {}",
                match c {
                    MineCmd::Start { .. } => "start",
                    MineCmd::Stop => "stop",
                    MineCmd::Status { .. } => "status",
                }
            ),
            Command::Wallet(c) => format!(
                "wallet {}",
                match c {
                    WalletCmd::Address { .. } => "address",
                    WalletCmd::Balance => "balance",
                    WalletCmd::Send { .. } => "send",
                    WalletCmd::Shield => "shield",
                    WalletCmd::Operations { .. } => "operations",
                    WalletCmd::Backup { .. } => "backup",
                }
            ),
        }
    }
}

fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind;
            let json = std::env::args().any(|a| a == "--json");
            if json && !matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let err = Error::new(
                    tcash_core::ErrorCode::Usage,
                    e.to_string().trim().to_string(),
                );
                println!("{}", output::error_doc("", &err));
                std::process::exit(err.code.exit_code());
            }
            e.exit();
        }
    };
    let ui = Ui::new(cli.json, cli.yes);
    let name = cli.command.name();
    // The daily update check (PLAN P54), beside the command; never for install and update.
    let check = match cli.command {
        Command::Install(_) | Command::Update(_) => None,
        _ => Home::locate()
            .ok()
            .and_then(tcash_core::update_check::start),
    };
    let result = run(&ui, cli.command);
    let update = check.and_then(|c| c.finish());
    std::process::exit(emit(&ui, &name, result, update.as_ref()));
}

fn run(ui: &Ui, command: Command) -> Result<Done, Error> {
    let home = Home::locate()?;
    // Audit S9: the logs of running processes stay bounded (copy-truncate, never fails).
    tcash_core::process::rotate_logs(&home.logs_dir());
    match command {
        Command::Init {
            network,
            restore,
            phrase_file,
        } => commands::init(ui, &home, network, restore, phrase_file),
        Command::Install(a) => {
            let source = if a.from_dir.is_empty() {
                commands::release_source(
                    &home,
                    a.release.url,
                    a.release.version,
                    a.release.allow_downgrade,
                )?
            } else {
                if a.release.url.is_some()
                    || a.release.version.is_some()
                    || a.release.allow_downgrade
                {
                    return Err(Error::new(
                        tcash_core::ErrorCode::Usage,
                        "--from-dir can't be combined with --url, --version or --allow-downgrade",
                    ));
                }
                Source::LocalDirs(a.from_dir)
            };
            commands::install(ui, &home, source, a.gpu)
        }
        Command::Update(a) => {
            let source = commands::release_source(&home, a.url, a.version, a.allow_downgrade)?;
            commands::install(ui, &home, source, false)
        }
        Command::Node(c) => commands::node(ui, &home, c),
        Command::Wallet(c) => commands::wallet(ui, &home, c),
        Command::Mine(c) => commands::mine(ui, &home, c),
        Command::Status { wait, timeout } => commands::status(
            ui,
            &home,
            wait.map(|WaitFor::Synced| std::time::Duration::from_secs(timeout)),
        ),
        Command::Doctor => commands::doctor(&home),
    }
}
