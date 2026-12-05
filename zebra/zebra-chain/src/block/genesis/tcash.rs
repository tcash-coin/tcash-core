//! TCASH genesis blocks: the embedded TCASH Testnet and Regtest genesis blocks, the inputs they
//! were generated from, and the deterministic builder that the `tcash-genesis` tool in
//! `zebra-utils` uses to generate them.
//!
//! # Genesis block structure
//!
//! A TCASH genesis block has the same shape as Zcash's genesis blocks:
//!
//! - Header: version 4, previous block hash zero, the Merkle root of its single transaction, the
//!   reserved commitment field all zeroes (genesis is in the `Genesis` network upgrade, so Zebra
//!   parses that field as [`Commitment::PreSaplingReserved`](crate::block::Commitment)), the
//!   genesis time, `nBits` = the network's PoW limit in compact form, and an Equihash nonce and
//!   solution.
//! - One coinbase transaction in Zcash's genesis transaction format: a version 1
//!   (pre-Overwinter) transaction, lock time 0, with
//!   - one input with the null prevout (`[0; 32]`, index `0xffff_ffff`), sequence `0xffff_ffff`,
//!     and the script `OP_0 <headline>` (see [`genesis_coinbase_script`]), and
//!   - exactly one output with value **zero** and the script `OP_RETURN`.
//!
//! No value is created at genesis: the only output is zero-valued and provably unspendable, and
//! Zebra never adds genesis outputs to the UTXO set or the transparent value pool anyway.
//!
//! # Genesis coinbase script
//!
//! The genesis coinbase predates BIP-34 in Zcash: Zcash's genesis script has no height prefix,
//! and Zebra recognises it by its exact bytes. The TCASH genesis script `OP_0 <headline>` starts
//! with `OP_0`, the minimal encoding of height 0 (what `push_num(0)` produces), followed by one
//! direct push of the headline. Zebra's BIP-34 height parser rejects an `OP_0` prefix, so Zebra
//! recognises the TCASH genesis scripts by their exact bytes too, see
//! [`is_tcash_genesis_coinbase_script`].
//!
//! # PoW
//!
//! On TCASH Mainnet and Testnet the builder solves Equihash (200, 9) with the `TcashPoW`
//! personalization until the block hash meets `nBits`. TCASH Regtest disables PoW checks, as
//! Zcash Regtest does, so its genesis block has a 36-byte all-zero solution: Zebra's checkpoint
//! verifier only checks that `nBits` is within the PoW limit on networks with PoW disabled, and
//! 36 bytes is the solution size that Zebra parses on Regtest networks.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use hex::FromHex;
use thiserror::Error;

use crate::{
    block::{merkle, Block, Header},
    fmt::HexDebug,
    parameters::{tcash::TcashKind, Network, GENESIS_PREVIOUS_BLOCK_HASH},
    serialization::{sha256d, CompactSizeMessage, ZcashDeserializeInto, ZcashSerialize},
    transaction,
    work::{difficulty::ParameterDifficulty, equihash::Solution},
};

#[cfg(test)]
mod tests;

/// The inputs to the deterministic TCASH genesis block builder.
///
/// The same inputs always produce the same genesis block bytes.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GenesisInputs<'a> {
    /// The TCASH network.
    pub kind: TcashKind,
    /// The headline in the coinbase script, printable ASCII, 1 to 75 bytes.
    pub headline: &'a str,
    /// The block time, in seconds since the Unix epoch.
    pub time: u32,
    /// The first Equihash nonce the builder tries. The nonce is a 256-bit little-endian integer,
    /// so this is its low 64 bits; the other bytes are zero.
    ///
    /// On TCASH Regtest PoW is not solved, so this is the block's nonce.
    pub start_nonce: u64,
}

/// The inputs that generated the embedded TCASH Testnet genesis block.
///
/// The time is when the `tcash-genesis` tool was run to generate it for the PQ3 Testnet reset:
/// 2026-12-04 05:29:36 UTC.
pub const TCASH_TESTNET_GENESIS_INPUTS: GenesisInputs<'static> = GenesisInputs {
    kind: TcashKind::Testnet,
    headline: "TCASH Testnet genesis 2026-12-04",
    time: TCASH_TESTNET_GENESIS_TIME,
    start_nonce: 0,
};

/// The inputs that generated the embedded TCASH Regtest genesis block.
///
/// The time is that of the first TCASH Testnet genesis, before the PQ3 Testnet reset; Regtest's block
/// is unchanged by the reset.
pub const TCASH_REGTEST_GENESIS_INPUTS: GenesisInputs<'static> = GenesisInputs {
    kind: TcashKind::Regtest,
    headline: "TCASH Regtest genesis",
    time: TCASH_REGTEST_GENESIS_TIME,
    start_nonce: 0,
};

/// The time when the `tcash-genesis` tool generated the TCASH Testnet genesis block for the PQ3
/// Testnet reset, in seconds since the Unix epoch (2026-12-04 05:29:36 UTC).
const TCASH_TESTNET_GENESIS_TIME: u32 = 1_796_362_176;

/// The TCASH Regtest genesis time, in seconds since the Unix epoch (2026-12-03 13:27:32 UTC): the
/// time of the first TCASH Testnet genesis, before the PQ3 Testnet reset.
const TCASH_REGTEST_GENESIS_TIME: u32 = 1_796_304_452;

/// Returns the inputs of the embedded genesis block of the TCASH network of `kind`, or `None` if
/// that network has no genesis block yet.
///
/// TCASH Mainnet's genesis block is generated last, after the TCASH Testnet has run.
pub fn genesis_inputs(kind: TcashKind) -> Option<GenesisInputs<'static>> {
    match kind {
        TcashKind::Mainnet => None,
        TcashKind::Testnet => Some(TCASH_TESTNET_GENESIS_INPUTS),
        TcashKind::Regtest => Some(TCASH_REGTEST_GENESIS_INPUTS),
    }
}

/// Returns the embedded genesis block of the TCASH network of `kind`, or `None` if that network
/// has no genesis block yet (TCASH Mainnet).
pub fn genesis_block(kind: TcashKind) -> Option<Arc<Block>> {
    match kind {
        TcashKind::Mainnet => None,
        TcashKind::Testnet => Some(tcash_testnet_genesis_block()),
        TcashKind::Regtest => Some(tcash_regtest_genesis_block()),
    }
}

/// The genesis block of TCASH Testnet, generated by the `tcash-genesis` tool from
/// [`TCASH_TESTNET_GENESIS_INPUTS`].
pub fn tcash_testnet_genesis_block() -> Arc<Block> {
    parse_embedded_block(include_str!("block-tcash-testnet-0.txt"))
}

/// The genesis block of TCASH Regtest, generated by the `tcash-genesis` tool from
/// [`TCASH_REGTEST_GENESIS_INPUTS`].
pub fn tcash_regtest_genesis_block() -> Arc<Block> {
    parse_embedded_block(include_str!("block-tcash-regtest-0.txt"))
}

/// Parses a hard-coded hex genesis block.
fn parse_embedded_block(hex: &str) -> Arc<Block> {
    <Vec<u8>>::from_hex(hex.trim())
        .expect("hard-coded TCASH genesis block bytes are valid hex")
        .zcash_deserialize_into()
        .map(Arc::new)
        .expect("hard-coded TCASH genesis block data must deserialize successfully")
}

/// The maximum headline length, so that the headline is a single direct push.
pub const MAX_HEADLINE_LEN: usize = 75;

/// The `OP_RETURN` opcode, the whole script of the genesis coinbase output.
const OP_RETURN: u8 = 0x6a;

/// The `OP_0` opcode, the minimal script encoding of height 0.
const OP_0: u8 = 0x00;

/// An error building a TCASH genesis block.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum GenesisError {
    /// The headline is empty, too long, or not printable ASCII.
    #[error("the headline must be 1 to {MAX_HEADLINE_LEN} bytes of printable ASCII")]
    InvalidHeadline,

    /// This build can't solve Equihash.
    #[error("solving Equihash on {0:?} needs zebra-chain's `internal-miner` feature")]
    SolverUnavailable(TcashKind),

    /// Every nonce up to the maximum was tried without finding a solution.
    #[error("no solution found before the nonce counter overflowed")]
    NoncesExhausted,
}

/// Returns `true` if `headline` is a valid genesis headline.
fn headline_is_valid(headline: &str) -> bool {
    (1..=MAX_HEADLINE_LEN).contains(&headline.len())
        && headline.bytes().all(|byte| (b' '..=b'~').contains(&byte))
}

/// Returns the genesis coinbase script for `headline`: `OP_0`, then one direct push of the
/// headline bytes.
#[allow(clippy::unwrap_in_result)]
pub fn genesis_coinbase_script(headline: &str) -> Result<Vec<u8>, GenesisError> {
    if !headline_is_valid(headline) {
        return Err(GenesisError::InvalidHeadline);
    }

    let len = u8::try_from(headline.len()).expect("headline length was checked");

    let mut script = vec![OP_0, len];
    script.extend_from_slice(headline.as_bytes());

    Ok(script)
}

/// Returns `true` if `script_sig` is the coinbase script of an embedded TCASH genesis block.
///
/// Like Zcash's genesis coinbase script, these scripts don't parse as a BIP-34 height, so Zebra
/// recognises them by their exact bytes as height 0. Only the scripts of the genesis blocks in
/// [`genesis_inputs`] are recognised.
pub fn is_tcash_genesis_coinbase_script(script_sig: &[u8]) -> bool {
    // This runs on every coinbase input Zebra parses, so it compares in place rather than
    // building each script. It matches `genesis_coinbase_script(headline)` exactly, because every
    // recorded headline is valid (checked by tests).
    TcashKind::iter()
        .filter_map(genesis_inputs)
        .any(|inputs| match script_sig {
            [OP_0, len, headline @ ..] => {
                usize::from(*len) == headline.len() && headline == inputs.headline.as_bytes()
            }
            _ => false,
        })
}

/// Returns the serialized genesis coinbase transaction for `headline`.
///
/// This is Zcash's genesis transaction format: a version 1 transaction with one null-prevout
/// input and one output, and lock time 0. The output has value zero and the script `OP_RETURN`.
#[allow(clippy::unwrap_in_result)]
pub fn genesis_coinbase_transaction(headline: &str) -> Result<Vec<u8>, GenesisError> {
    let script = genesis_coinbase_script(headline)?;

    let mut tx = Vec::new();
    // Version 1, not overwintered.
    tx.extend_from_slice(&1u32.to_le_bytes());

    // One input: the null prevout, the coinbase script, and the final sequence number.
    tx.push(1);
    tx.extend_from_slice(&[0; 32]);
    tx.extend_from_slice(&u32::MAX.to_le_bytes());
    CompactSizeMessage::try_from(script.len())
        .expect("genesis script length is small")
        .zcash_serialize(&mut tx)
        .expect("serialization into a vec can't fail");
    tx.extend_from_slice(&script);
    tx.extend_from_slice(&u32::MAX.to_le_bytes());

    // One output: value zero, script `OP_RETURN`.
    tx.push(1);
    tx.extend_from_slice(&0i64.to_le_bytes());
    tx.push(1);
    tx.push(OP_RETURN);

    // Lock time 0.
    tx.extend_from_slice(&0u32.to_le_bytes());

    Ok(tx)
}

/// Returns the 32-byte Equihash nonce for `counter`: a 256-bit little-endian integer.
pub fn nonce_bytes(counter: u64) -> [u8; 32] {
    let mut nonce = [0; 32];
    nonce[..8].copy_from_slice(&counter.to_le_bytes());
    nonce
}

/// Returns the genesis block header for `inputs` and the coinbase transaction `coinbase`,
/// before Equihash is solved.
///
/// Its nonce is the starting nonce. Its solution is all zeroes, with the size Zebra parses for
/// the network: 1344 bytes on TCASH Mainnet and Testnet, 36 bytes on TCASH Regtest.
pub fn unsolved_genesis_header(inputs: &GenesisInputs, coinbase: &[u8]) -> Header {
    let network = Network::new_tcash(inputs.kind);

    let mut txid = sha256d::Writer::default();
    std::io::Write::write_all(&mut txid, coinbase).expect("hashing into a writer can't fail");
    let merkle_root: merkle::Root = [transaction::Hash(txid.finish())].into_iter().collect();

    let solution = match inputs.kind {
        TcashKind::Mainnet | TcashKind::Testnet => Solution::Common([0; 1344]),
        TcashKind::Regtest => Solution::Regtest([0; 36]),
    };

    Header {
        version: 4,
        previous_block_hash: GENESIS_PREVIOUS_BLOCK_HASH,
        merkle_root,
        commitment_bytes: HexDebug([0; 32]),
        time: DateTime::<Utc>::from_timestamp(inputs.time.into(), 0)
            .expect("every u32 is a valid timestamp"),
        difficulty_threshold: network.target_difficulty_limit().to_compact(),
        nonce: HexDebug(nonce_bytes(inputs.start_nonce)),
        solution,
    }
}

/// Builds the serialized TCASH genesis block for `inputs`.
///
/// The same inputs always return the same bytes. On TCASH Mainnet and Testnet this solves
/// Equihash (see [`solve_genesis_header`]), which needs the `internal-miner` feature and can
/// take minutes. On TCASH Regtest it doesn't solve anything.
#[allow(clippy::unwrap_in_result)]
pub fn build_genesis_block(inputs: &GenesisInputs) -> Result<Vec<u8>, GenesisError> {
    let coinbase = genesis_coinbase_transaction(inputs.headline)?;
    let header = unsolved_genesis_header(inputs, &coinbase);

    let header = match inputs.kind {
        TcashKind::Regtest => header,
        #[cfg(feature = "internal-miner")]
        TcashKind::Mainnet | TcashKind::Testnet => solve_genesis_header(header, inputs)?,
        #[cfg(not(feature = "internal-miner"))]
        kind @ (TcashKind::Mainnet | TcashKind::Testnet) => {
            return Err(GenesisError::SolverUnavailable(kind))
        }
    };

    let mut block = header
        .zcash_serialize_to_vec()
        .expect("serialization into a vec can't fail");
    block.push(1);
    block.extend_from_slice(&coinbase);

    Ok(block)
}

/// Solves Equihash (200, 9) for `header` with the personalization of `inputs.kind`.
///
/// Tries the nonces `inputs.start_nonce`, `inputs.start_nonce + 1`, ... in order. For each
/// nonce it runs the solver once, and checks its solutions in the solver's (sorted) order. It
/// returns the header with the first solution that is valid and whose block hash meets the
/// header's `nBits`.
#[cfg(feature = "internal-miner")]
#[allow(clippy::unwrap_in_result)]
pub fn solve_genesis_header(
    mut header: Header,
    inputs: &GenesisInputs,
) -> Result<Header, GenesisError> {
    use crate::work::equihash::pow_personalization;

    let network = Network::new_tcash(inputs.kind);
    let threshold = header
        .difficulty_threshold
        .to_expanded()
        .expect("the PoW limit is a valid difficulty");

    let mut counter = inputs.start_nonce;
    loop {
        header.nonce = HexDebug(nonce_bytes(counter));

        let serialized = header
            .zcash_serialize_to_vec()
            .expect("serialization into a vec can't fail");
        let mut nonce = Some(*header.nonce);
        let solutions = equihash::tromp::solve_200_9_with_personalization(
            pow_personalization(&network),
            &serialized[..Solution::INPUT_LENGTH],
            || nonce.take(),
        );

        for solution in solutions {
            header.solution =
                Solution::from_bytes(&solution).expect("the solver returns 1344-byte solutions");

            if header.solution.check(&header, &network).is_ok() && header.hash() <= threshold {
                return Ok(header);
            }
        }

        counter = counter
            .checked_add(1)
            .ok_or(GenesisError::NoncesExhausted)?;
    }
}
