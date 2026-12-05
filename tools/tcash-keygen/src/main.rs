//! `tcash-keygen`: offline TCASH key and address tool. See README.md.

use std::{
    io::{self, BufRead, IsTerminal, Read},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use tcash_keygen::{
    Derived, Error, Network, derive, generate_mnemonic, parse_mnemonic, pq_secret_key_hex,
    seed_from_mnemonic, write_seed_file,
};
use zeroize::Zeroizing;

/// The most stdin input accepted for a mnemonic (a 24-word phrase is under 300 bytes).
const MAX_MNEMONIC_INPUT: u64 = 4096;

/// Offline key tool for TCASH: creates a BIP 39 mnemonic and derives TCASH unified (Ironwood +
/// transparent) and post-quantum transparent (`tcpq`) addresses from it. Never accesses the
/// network.
#[derive(Parser)]
#[command(name = "tcash-keygen", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate a new 24-word mnemonic and print account 0's first addresses and UFVK.
    New {
        #[command(flatten)]
        common: Common,
        /// Write the mnemonic to this new file (mode 0600). Refuses to overwrite a file.
        #[arg(long, value_name = "PATH")]
        seed_file: Option<PathBuf>,
        /// Also print the mnemonic to stdout. Needed if --seed-file isn't given.
        #[arg(long)]
        print_seed: bool,
    },
    /// Read a mnemonic from stdin and print account 0's first addresses and UFVK.
    Restore {
        #[command(flatten)]
        common: Common,
    },
    /// Read a mnemonic from stdin and print the addresses for an account and address index.
    Address {
        #[command(flatten)]
        common: Common,
        /// ZIP 32 account number.
        #[arg(long, default_value_t = 0)]
        account: u32,
        /// Address index (Orchard diversifier index and transparent child index).
        #[arg(long, default_value_t = 0)]
        index: u32,
    },
}

#[derive(Args)]
struct Common {
    /// TCASH network.
    #[arg(long, value_enum)]
    network: Network,
    /// Print JSON instead of text (field names are documented in README.md).
    #[arg(long)]
    json: bool,
    /// Also print the legacy transparent (P2PKH, `T1…`/`Tm…`) address and the legacy unified
    /// address with a P2PKH receiver. By default the transparent address and the unified
    /// address's transparent receiver are post-quantum (`tcpq`, PLAN P39).
    #[arg(long)]
    legacy_transparent: bool,
    /// Also print the SLH-DSA secret key of the `tcpq` address (SECRET; the mnemonic already
    /// recovers it). Prints a warning.
    #[arg(long)]
    print_pq_secret_key: bool,
}

/// The warning printed with `--print-pq-secret-key`.
const PQ_SECRET_KEY_WARNING: &str = "--print-pq-secret-key prints the SLH-DSA secret key of the \
     tcpq address to stdout. Anyone who sees it can spend everything that address receives. Avoid \
     logged sessions, CI, shared terminals and scrollback; the mnemonic already recovers this key.";

/// The `--json` output object.
#[derive(Serialize)]
struct JsonOutput<'a> {
    #[serde(flatten)]
    derived: &'a Derived,
    /// The legacy transparent address and its path, only with `--legacy-transparent`.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    legacy: Option<Legacy<'a>>,
    /// The PQ3 secret key, only with `--print-pq-secret-key`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pq_secret_key: Option<&'a str>,
    /// The seed file written by `new`, if any.
    seed_file: Option<String>,
    /// The mnemonic, only with `new --print-seed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    mnemonic: Option<&'a str>,
    warnings: Vec<String>,
}

/// The legacy transparent fields of the `--json` output.
#[derive(Serialize)]
struct Legacy<'a> {
    legacy_unified_address: &'a str,
    transparent_address: &'a str,
    transparent_path: &'a str,
}

/// Everything one command prints about its keys.
struct Keys {
    derived: Derived,
    pq_secret_key: Option<Zeroizing<String>>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Error> {
    match cli.command {
        Command::New {
            common,
            seed_file,
            print_seed,
        } => {
            if seed_file.is_none() && !print_seed {
                return Err(Error::SeedFile(
                    "`new` needs --seed-file <PATH> (recommended) or --print-seed; \
                     otherwise the mnemonic would be lost"
                        .into(),
                ));
            }
            warn(&common);
            let mnemonic = generate_mnemonic()?;
            let seed = seed_from_mnemonic(&mnemonic);
            let keys = derive_keys(seed.as_ref(), &common, 0, 0)?;
            // Write the seed before printing anything, so a failure never leaves addresses
            // without their mnemonic.
            if let Some(path) = &seed_file {
                write_seed_file(path, mnemonic.phrase())?;
            }
            let printed_seed = print_seed.then(|| mnemonic.phrase());
            output(&common, &keys, seed_file.as_ref(), printed_seed);
            Ok(())
        }
        Command::Restore { common } => {
            warn(&common);
            let keys = derive_from_stdin(&common, 0, 0)?;
            output(&common, &keys, None, None);
            Ok(())
        }
        Command::Address {
            common,
            account,
            index,
        } => {
            warn(&common);
            let keys = derive_from_stdin(&common, account, index)?;
            output(&common, &keys, None, None);
            Ok(())
        }
    }
}

fn warn(common: &Common) {
    for w in warnings(common) {
        eprintln!("WARNING: {w}");
    }
}

fn warnings(common: &Common) -> Vec<String> {
    let mut warnings = common.network.warnings();
    if common.print_pq_secret_key {
        warnings.push(PQ_SECRET_KEY_WARNING.to_string());
    }
    warnings
}

fn derive_keys(seed: &[u8], common: &Common, account: u32, index: u32) -> Result<Keys, Error> {
    let derived = derive(seed, common.network, account, index)?;
    let pq_secret_key = common
        .print_pq_secret_key
        .then(|| pq_secret_key_hex(seed, common.network, account, index))
        .transpose()?;
    Ok(Keys {
        derived,
        pq_secret_key,
    })
}

fn derive_from_stdin(common: &Common, account: u32, index: u32) -> Result<Keys, Error> {
    let input = read_mnemonic_input().map_err(|e| Error::InvalidMnemonic(e.to_string()))?;
    let mnemonic = parse_mnemonic(&input)?;
    let seed = seed_from_mnemonic(&mnemonic);
    derive_keys(seed.as_ref(), common, account, index)
}

/// Reads the mnemonic from stdin: one line from a terminal, otherwise everything up to EOF.
fn read_mnemonic_input() -> io::Result<Zeroizing<String>> {
    // Sized for the largest accepted input, so reading never reallocates and leaves an
    // unzeroized copy behind (4096 always fits in a usize).
    let mut input = Zeroizing::new(String::with_capacity(MAX_MNEMONIC_INPUT as usize));
    let stdin = io::stdin();
    if stdin.is_terminal() {
        eprintln!("Enter the mnemonic (it is shown as you type), then press Enter:");
        stdin
            .lock()
            .take(MAX_MNEMONIC_INPUT)
            .read_line(&mut input)?;
    } else {
        stdin
            .lock()
            .take(MAX_MNEMONIC_INPUT)
            .read_to_string(&mut input)?;
    }
    Ok(input)
}

fn output(common: &Common, keys: &Keys, seed_file: Option<&PathBuf>, mnemonic: Option<&str>) {
    let d = &keys.derived;
    let pq_secret_key = keys.pq_secret_key.as_ref().map(|k| k.as_str());
    if common.json {
        let out = JsonOutput {
            derived: d,
            legacy: common.legacy_transparent.then(|| Legacy {
                legacy_unified_address: &d.legacy_unified_address,
                transparent_address: &d.transparent_address,
                transparent_path: &d.transparent_path,
            }),
            pq_secret_key,
            seed_file: seed_file.map(|p| p.display().to_string()),
            mnemonic,
            warnings: warnings(common),
        };
        let text = Zeroizing::new(
            serde_json::to_string_pretty(&out).expect("the output serializes to JSON"),
        );
        println!("{}", text.as_str());
        return;
    }

    println!(
        "{} ({}), coin type {}, account {}, address index {}",
        d.network.display_name(),
        d.network,
        d.coin_type,
        d.account,
        d.address_index
    );
    println!();
    println!("Unified address (Ironwood/Orchard + post-quantum transparent receivers):");
    println!("  {}", d.unified_address);
    println!();
    println!("Post-quantum transparent address (PQ3, SLH-DSA; amounts are public):");
    println!("  {}", d.pq_address);
    println!("  key: {}", d.pq_path);
    if common.legacy_transparent {
        println!();
        println!("Legacy unified address (Ironwood/Orchard + legacy transparent P2PKH receivers):");
        println!("  {}", d.legacy_unified_address);
        println!();
        println!(
            "Legacy transparent address (P2PKH, {}; the legacy unified address's transparent receiver):",
            d.transparent_path
        );
        println!("  {}", d.transparent_address);
    }
    println!();
    println!(
        "Unified full viewing key, account {} (views the account's Ironwood and legacy \
         transparent funds, not tcpq ones; can't spend):",
        d.account
    );
    println!("  {}", d.ufvk);
    println!();
    println!(
        "For zebrad.toml (tcpq is recommended and transparent; the unified address mines \
         privately into Ironwood):"
    );
    println!("  [mining]");
    println!("  miner_address = \"{}\"", d.pq_address);
    println!(
        "Mined coins must be shielded into Ironwood before any other use (PLAN P6), with a \
         wallet restored from the mnemonic (tcash-wallet tcpq support: PLAN P36)."
    );

    if let Some(key) = pq_secret_key {
        println!();
        println!(
            "SLH-DSA-SHA2-128s secret key of the tcpq address (SECRET: anyone with it can spend):"
        );
        println!("  {key}");
    }
    if let Some(path) = seed_file {
        println!();
        println!(
            "Mnemonic written to {} (mode 0600). Back it up offline; anyone with it can spend.",
            path.display()
        );
    }
    if let Some(phrase) = mnemonic {
        println!();
        println!("Mnemonic (SECRET: anyone with these words can spend):");
        println!("  {phrase}");
    }
}
