//! Checks Equihash solutions from tcash-nheqminer with the `equihash` crate TCASH's Zebra uses.
//!
//! nheqminer's benchmark mode with `-s` prints one line per solution found:
//!
//! ```text
//! solution <140-byte header, hex> <solution, hex>
//! ```
//!
//! The header is the 108-byte Equihash input (the block header without nonce and solution)
//! followed by the 32-byte nonce, exactly as the solver hashed them. A solution passes only if
//! this repository's `equihash::is_valid_solution_with_personalization` accepts it under TCASH's
//! `TcashPoW` personalization **and** rejects it under Zcash's `ZcashPoW`, as Zebra does on TCASH
//! and Zcash networks (CHANGES L1, Z4).

use std::fmt;

/// TCASH's Equihash personalization (PLAN D3). Zebra: `zebra_chain::work::equihash::TCASH_POW_PERSONALIZATION`.
pub const TCASH_POW_PERSONALIZATION: [u8; 8] = *b"TcashPoW";

/// The length of the Equihash input before the nonce.
pub const INPUT_LEN: usize = 108;

/// The length of the nonce.
pub const NONCE_LEN: usize = 32;

/// A solution line printed by `nheqminer -b <n> -s`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SolutionLine {
    /// The 140-byte header: Equihash input and nonce.
    pub header: Vec<u8>,
    /// The minimal-encoding solution.
    pub solution: Vec<u8>,
}

/// Why a line or solution was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The line isn't `solution <hex> <hex>`.
    Malformed(String),
    /// `TcashPoW` rejected the solution.
    InvalidOnTcash(String),
    /// `ZcashPoW` accepted the solution, so the miner isn't using TCASH's personalization.
    ValidOnZcash,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Malformed(why) => write!(f, "malformed solution line: {why}"),
            Error::InvalidOnTcash(why) => write!(f, "invalid under TcashPoW: {why}"),
            Error::ValidOnZcash => write!(
                f,
                "valid under ZcashPoW: the miner is not using TCASH's personalization"
            ),
        }
    }
}

fn from_hex(hex: &str) -> Result<Vec<u8>, Error> {
    if !hex.len().is_multiple_of(2) {
        return Err(Error::Malformed(format!(
            "odd-length hex ({} chars)",
            hex.len()
        )));
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .map_err(|_| Error::Malformed(format!("not hex: {:?}", &hex[i..i + 2])))
        })
        .collect()
}

/// Parses a `solution <header> <solution>` line. Returns `None` for any other line (nheqminer's
/// log output).
pub fn parse_line(line: &str) -> Option<Result<SolutionLine, Error>> {
    let mut words = line.split_whitespace();
    if words.next() != Some("solution") {
        return None;
    }
    Some((|| {
        let (Some(header), Some(solution), None) = (words.next(), words.next(), words.next())
        else {
            return Err(Error::Malformed(
                "expected `solution <header hex> <solution hex>`".into(),
            ));
        };
        let header = from_hex(header)?;
        if header.len() != INPUT_LEN + NONCE_LEN {
            return Err(Error::Malformed(format!(
                "header is {} bytes, expected {}",
                header.len(),
                INPUT_LEN + NONCE_LEN
            )));
        }
        Ok(SolutionLine {
            header,
            solution: from_hex(solution)?,
        })
    })())
}

/// Checks that `line` is valid under `TcashPoW` and invalid under `ZcashPoW`, for Equihash (n, k).
pub fn check(n: u32, k: u32, line: &SolutionLine) -> Result<(), Error> {
    let (input, nonce) = line.header.split_at(INPUT_LEN);
    equihash::is_valid_solution_with_personalization(
        &TCASH_POW_PERSONALIZATION,
        n,
        k,
        input,
        nonce,
        &line.solution,
    )
    .map_err(|error| Error::InvalidOnTcash(error.to_string()))?;
    match equihash::is_valid_solution_with_personalization(
        &equihash::ZCASH_POW_PERSONALIZATION,
        n,
        k,
        input,
        nonce,
        &line.solution,
    ) {
        Ok(()) => Err(Error::ValidOnZcash),
        Err(_) => Ok(()),
    }
}
