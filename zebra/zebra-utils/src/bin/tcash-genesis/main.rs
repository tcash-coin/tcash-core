//! Builds a TCASH genesis block, deterministically from its inputs.
//!
//! The same inputs always produce the same block bytes. On TCASH Mainnet and Testnet the tool
//! solves Equihash (200, 9) with the `TcashPoW` personalization, trying nonces from the starting
//! nonce in order, until the block hash meets the network's PoW limit. TCASH Regtest disables PoW
//! checks, so its genesis block is not solved: it has a 36-byte all-zero Equihash solution.
//!
//! See `zebra_chain::block::genesis::tcash` for the block structure, and `INPUTS.md` next to this
//! file for the inputs of the embedded genesis blocks.
//!
//! For usage please refer to the program help: `tcash-genesis --help`

use clap::{Parser, ValueEnum};
use color_eyre::eyre::{eyre, Result};
use hex::ToHex;

use zebra_chain::{
    block::{
        genesis::tcash::{build_genesis_block, genesis_block, GenesisInputs},
        Block, Header,
    },
    parameters::tcash::TcashKind,
    serialization::{ZcashDeserialize, ZcashDeserializeInto, ZcashSerialize},
};
use zebra_utils::init_tracing;

/// A TCASH network.
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
enum NetworkArg {
    /// TCASH Mainnet.
    Mainnet,
    /// TCASH Testnet.
    Testnet,
    /// TCASH Regtest.
    Regtest,
}

impl From<NetworkArg> for TcashKind {
    fn from(network: NetworkArg) -> Self {
        match network {
            NetworkArg::Mainnet => TcashKind::Mainnet,
            NetworkArg::Testnet => TcashKind::Testnet,
            NetworkArg::Regtest => TcashKind::Regtest,
        }
    }
}

/// tcash-genesis arguments. Every argument is required, so no default can silently change the
/// block.
#[derive(Clone, Debug, Parser)]
struct Args {
    /// The TCASH network.
    #[arg(long, value_enum)]
    network: NetworkArg,

    /// The headline in the genesis coinbase script: 1 to 75 bytes of printable ASCII.
    #[arg(long)]
    headline: String,

    /// The block time, in seconds since the Unix epoch.
    #[arg(long)]
    time: u32,

    /// The first Equihash nonce to try, as the low 64 bits of a 256-bit little-endian integer.
    /// On TCASH Regtest this is the block's nonce.
    #[arg(long)]
    start_nonce: u64,
}

/// Process entry point for `tcash-genesis`
#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> Result<()> {
    init_tracing();
    color_eyre::install()?;

    let args = Args::parse();
    let inputs = GenesisInputs {
        kind: args.network.into(),
        headline: &args.headline,
        time: args.time,
        start_nonce: args.start_nonce,
    };

    eprintln!(
        "building the {:?} genesis block from {inputs:?}",
        inputs.kind
    );
    let block_bytes = build_genesis_block(&inputs)?;

    let header = Header::zcash_deserialize(block_bytes.as_slice())?;

    println!("network: {:?}", inputs.kind);
    println!("headline: {:?}", inputs.headline);
    println!("time: {}", inputs.time);
    println!("start nonce: {}", inputs.start_nonce);
    println!("nonce: {}", header.nonce.0.encode_hex::<String>());
    println!("block hash: {}", header.hash());
    println!("block hex: {}", block_bytes.encode_hex::<String>());

    // Check that Zebra parses the block as a height 0 block, with the same bytes. Zebra only
    // parses the coinbase scripts of the genesis blocks embedded in zebra-chain.
    match block_bytes.zcash_deserialize_into::<Block>() {
        Ok(block) => {
            if block.coinbase_height() != Some(zebra_chain::block::Height(0)) {
                return Err(eyre!("Zebra parses the block with a non-zero height"));
            }
            if block.zcash_serialize_to_vec()? != block_bytes {
                return Err(eyre!("Zebra re-serializes the block differently"));
            }
            eprintln!("Zebra parses the block as a genesis block");
        }
        Err(error) => eprintln!(
            "Zebra does not parse this block ({error}): Zebra only parses the coinbase scripts \
             of the genesis blocks embedded in zebra-chain"
        ),
    }

    match genesis_block(inputs.kind) {
        Some(embedded) if embedded.zcash_serialize_to_vec()? == block_bytes => {
            eprintln!(
                "the block is identical to the embedded {:?} genesis block",
                inputs.kind
            )
        }
        Some(_) => eprintln!(
            "the block differs from the embedded {:?} genesis block",
            inputs.kind
        ),
        None => eprintln!("{:?} has no embedded genesis block", inputs.kind),
    }

    Ok(())
}
