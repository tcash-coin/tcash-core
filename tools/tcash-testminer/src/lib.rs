//! A minimal ZIP 301 (Zcash stratum) test miner for TCASH pools.
//!
//! It exists to test the pool end to end on any platform (tcash-nheqminer only builds on Linux
//! x86-64): it subscribes, authorizes, solves each job with this repository's Equihash (200, 9)
//! tromp solver under a chosen BLAKE2b personalization, and submits every solution that meets
//! the pool's share target. With `ZcashPoW` it plays a stock Zcash miner, whose shares a TCASH
//! pool must reject.
//!
//! ZIP 301: <https://zips.z.cash/zip-0301>.

use sha2::{Digest, Sha256};

/// TCASH's Equihash personalization prefix (PLAN D3).
pub const TCASH_POW: [u8; 8] = *b"TcashPoW";

/// Zcash's Equihash personalization prefix.
pub const ZCASH_POW: [u8; 8] = equihash::ZCASH_POW_PERSONALIZATION;

/// Length of the header without the 32-byte nonce.
pub const HEADER_PREFIX_LEN: usize = 108;

/// Length of an Equihash (200, 9) solution, without its CompactSize prefix.
pub const SOLUTION_LEN: usize = 1344;

/// Errors from parsing pool messages.
#[derive(Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError(msg.into()))
}

/// Parses a personalization name: exactly 8 ASCII bytes.
pub fn parse_personalization(name: &str) -> Result<[u8; 8], ParseError> {
    let bytes = name.as_bytes();
    if bytes.len() != 8 || !name.is_ascii() {
        return err(format!(
            "personalization must be 8 ASCII bytes, got {name:?}"
        ));
    }
    let mut out = [0u8; 8];
    out.copy_from_slice(bytes);
    Ok(out)
}

fn hex_field<const N: usize>(value: &serde_json::Value, what: &str) -> Result<[u8; N], ParseError> {
    let s = value
        .as_str()
        .ok_or_else(|| ParseError(format!("{what}: not a string")))?;
    let bytes = hex::decode(s).map_err(|e| ParseError(format!("{what}: {e}")))?;
    bytes
        .try_into()
        .map_err(|b: Vec<u8>| ParseError(format!("{what}: {} bytes, expected {N}", b.len())))
}

/// A `mining.notify` job. All fields are in header byte order, as ZIP 301 sends them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub job_id: String,
    pub version: [u8; 4],
    pub prev_hash: [u8; 32],
    pub merkle_root: [u8; 32],
    pub reserved: [u8; 32],
    pub time: [u8; 4],
    pub bits: [u8; 4],
    pub clean_jobs: bool,
}

impl Job {
    /// Parses `mining.notify` params: `[JOB_ID, VERSION, PREVHASH, MERKLEROOT, RESERVED, TIME,
    /// BITS, CLEAN_JOBS, ...]`. Extra trailing params (s-nomp sends `"200_9"` and the
    /// personalization) are ignored: ZIP 301 has no personalization field.
    pub fn from_notify(params: &serde_json::Value) -> Result<Job, ParseError> {
        let p = params
            .as_array()
            .ok_or_else(|| ParseError("notify params: not an array".into()))?;
        if p.len() < 8 {
            return err(format!(
                "notify params: {} items, expected at least 8",
                p.len()
            ));
        }
        Ok(Job {
            job_id: p[0]
                .as_str()
                .ok_or_else(|| ParseError("job id: not a string".into()))?
                .to_owned(),
            version: hex_field(&p[1], "version")?,
            prev_hash: hex_field(&p[2], "prevhash")?,
            merkle_root: hex_field(&p[3], "merkleroot")?,
            reserved: hex_field(&p[4], "reserved")?,
            time: hex_field(&p[5], "time")?,
            bits: hex_field(&p[6], "bits")?,
            clean_jobs: p[7].as_bool().unwrap_or(false),
        })
    }

    /// The first 108 header bytes (everything but the nonce).
    pub fn header_prefix(&self) -> [u8; HEADER_PREFIX_LEN] {
        let mut h = [0u8; HEADER_PREFIX_LEN];
        h[0..4].copy_from_slice(&self.version);
        h[4..36].copy_from_slice(&self.prev_hash);
        h[36..68].copy_from_slice(&self.merkle_root);
        h[68..100].copy_from_slice(&self.reserved);
        h[100..104].copy_from_slice(&self.time);
        h[104..108].copy_from_slice(&self.bits);
        h
    }
}

/// Parses a `mining.set_target` target: 32 bytes, big-endian hex.
pub fn parse_target(params: &serde_json::Value) -> Result<[u8; 32], ParseError> {
    let t = params
        .as_array()
        .and_then(|p| p.first())
        .ok_or_else(|| ParseError("set_target: no target".into()))?;
    hex_field(t, "target")
}

/// Builds a 32-byte nonce: the pool's `NONCE_1` followed by the miner's `NONCE_2`, which is
/// `counter` (little-endian) and then `salt`, truncated or zero-padded to fit.
pub fn nonce(nonce1: &[u8], salt: u64, counter: u64) -> Result<[u8; 32], ParseError> {
    if nonce1.len() > 24 {
        return err(format!(
            "NONCE_1 is {} bytes; at most 24 supported",
            nonce1.len()
        ));
    }
    let mut n = [0u8; 32];
    n[..nonce1.len()].copy_from_slice(nonce1);
    let mut tail = [0u8; 16];
    tail[..8].copy_from_slice(&counter.to_le_bytes());
    tail[8..].copy_from_slice(&salt.to_le_bytes());
    let room = 32 - nonce1.len();
    let take = room.min(16);
    n[nonce1.len()..nonce1.len() + take].copy_from_slice(&tail[..take]);
    Ok(n)
}

/// Solves one nonce. Returns the (possibly empty) list of 1344-byte solutions.
pub fn solve(
    personalization: &[u8; 8],
    prefix: &[u8; HEADER_PREFIX_LEN],
    nonce: [u8; 32],
) -> Vec<Vec<u8>> {
    let mut once = Some(nonce);
    equihash::tromp::solve_200_9_with_personalization(personalization, prefix, || once.take())
}

/// Whether `solution` is valid for the header under `personalization`.
pub fn is_valid(
    personalization: &[u8; 8],
    prefix: &[u8; HEADER_PREFIX_LEN],
    nonce: &[u8; 32],
    solution: &[u8],
) -> bool {
    equihash::is_valid_solution_with_personalization(
        personalization,
        200,
        9,
        prefix,
        nonce,
        solution,
    )
    .is_ok()
}

/// The solution with its CompactSize length prefix (`fd4005` for 1344 bytes), as stratum and
/// the block header carry it.
pub fn solution_with_prefix(solution: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(solution.len() + 3);
    let len = solution.len();
    if len < 0xfd {
        out.push(len as u8);
    } else {
        out.push(0xfd);
        out.extend_from_slice(&(len as u16).to_le_bytes());
    }
    out.extend_from_slice(solution);
    out
}

/// The block hash (SHA-256d of the header with its solution), in internal (little-endian) order.
pub fn block_hash(prefix: &[u8; HEADER_PREFIX_LEN], nonce: &[u8; 32], solution: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(prefix);
    h.update(nonce);
    h.update(solution_with_prefix(solution));
    Sha256::digest(h.finalize()).into()
}

/// Whether a block hash (internal order) is at or below a big-endian target, as the pool and
/// consensus compare them.
pub fn meets_target(hash: &[u8; 32], target: &[u8; 32]) -> bool {
    let mut be = *hash;
    be.reverse();
    be <= *target
}

/// `mining.submit` params: `[WORKER_NAME, JOB_ID, TIME, NONCE_2, EQUIHASH_SOLUTION]`.
pub fn submit_params(
    worker: &str,
    job: &Job,
    nonce1_len: usize,
    nonce: &[u8; 32],
    solution: &[u8],
) -> serde_json::Value {
    serde_json::json!([
        worker,
        job.job_id,
        hex::encode(job.time),
        hex::encode(&nonce[nonce1_len..]),
        hex::encode(solution_with_prefix(solution)),
    ])
}

/// The target encoded by a header's compact `bits` (in header byte order, little-endian).
pub fn bits_target(bits: &[u8; 4]) -> [u8; 32] {
    let compact = u32::from_le_bytes(*bits);
    let exponent = (compact >> 24) as usize;
    let mantissa = compact & 0x007f_ffff;
    let mut t = [0u8; 32];
    for i in 0..3 {
        let byte = ((mantissa >> (8 * (2 - i))) & 0xff) as u8;
        // Big-endian position of mantissa byte i: 32 - exponent + i.
        let pos = 32isize - exponent as isize + i as isize;
        if (0..32).contains(&pos) {
            t[pos as usize] = byte;
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn notify() -> serde_json::Value {
        // s-nomp's job params, with its two non-ZIP-301 trailing items.
        json!([
            "cccd",
            "04000000",
            "11".repeat(32),
            "22".repeat(32),
            "33".repeat(32),
            "78563412",
            "0f0f0f20",
            true,
            "200_9",
            "TcashPoW"
        ])
    }

    #[test]
    fn notify_parses_into_header_order() {
        let job = Job::from_notify(&notify()).unwrap();
        assert_eq!(job.job_id, "cccd");
        assert!(job.clean_jobs);
        let h = job.header_prefix();
        assert_eq!(&h[0..4], &[4, 0, 0, 0]);
        assert_eq!(&h[4..36], &[0x11; 32]);
        assert_eq!(&h[36..68], &[0x22; 32]);
        assert_eq!(&h[68..100], &[0x33; 32]);
        assert_eq!(&h[100..104], &[0x78, 0x56, 0x34, 0x12]);
        assert_eq!(&h[104..108], &[0x0f, 0x0f, 0x0f, 0x20]);
    }

    #[test]
    fn malformed_notify_is_refused() {
        assert!(Job::from_notify(&json!(["x", "04000000"])).is_err());
        let mut short_hash = notify();
        short_hash[2] = json!("11");
        assert!(Job::from_notify(&short_hash).is_err());
    }

    #[test]
    fn personalization_must_be_8_ascii_bytes() {
        assert_eq!(parse_personalization("TcashPoW"), Ok(TCASH_POW));
        assert_eq!(parse_personalization("ZcashPoW"), Ok(ZCASH_POW));
        assert!(parse_personalization("Tcash").is_err());
        assert!(parse_personalization("TcashPoW1").is_err());
    }

    #[test]
    fn nonce_is_nonce1_then_nonce2() {
        let n = nonce(&[0xaa, 0xbb, 0xcc, 0xdd], 0x0102030405060708, 9).unwrap();
        assert_eq!(&n[0..4], &[0xaa, 0xbb, 0xcc, 0xdd]);
        assert_eq!(&n[4..12], &9u64.to_le_bytes());
        assert_eq!(&n[12..20], &0x0102030405060708u64.to_le_bytes());
        assert_eq!(&n[20..], &[0; 12]);
        assert!(nonce(&[0; 25], 0, 0).is_err());
    }

    #[test]
    fn solution_prefix_is_compact_size() {
        let s = solution_with_prefix(&[7; SOLUTION_LEN]);
        assert_eq!(&s[..3], &[0xfd, 0x40, 0x05]);
        assert_eq!(s.len(), 1347);
        assert_eq!(solution_with_prefix(&[1; 36])[0], 36);
    }

    #[test]
    fn targets_compare_like_the_pool() {
        // TCASH Regtest's PoW limit, compact 0x200f0f0f.
        let t = bits_target(&[0x0f, 0x0f, 0x0f, 0x20]);
        assert_eq!(&t[..3], &[0x0f, 0x0f, 0x0f]);
        assert_eq!(&t[3..], &[0; 29]);
        let mut low = [0u8; 32];
        low[31] = 0x0f; // internal order: most significant byte last
        assert!(meets_target(&low, &t));
        low[31] = 0x10;
        assert!(!meets_target(&low, &t));
        // Zcash-style mainnet-ish compact 0x1d00ffff.
        let t = bits_target(&0x1d00ffffu32.to_le_bytes());
        assert_eq!(&t[..6], &[0, 0, 0, 0, 0xff, 0xff]);
    }

    /// The fixed job used for the fixtures below (and `infra/equihashverify/test/fixtures`).
    fn fixture_prefix() -> [u8; HEADER_PREFIX_LEN] {
        Job::from_notify(&notify()).unwrap().header_prefix()
    }

    #[test]
    fn tcash_solutions_are_tcash_only() {
        let prefix = fixture_prefix();
        let mut found = 0;
        for counter in 0..4 {
            let n = nonce(&[0, 0, 0, 1], 0, counter).unwrap();
            for s in solve(&TCASH_POW, &prefix, n) {
                assert_eq!(s.len(), SOLUTION_LEN);
                assert!(is_valid(&TCASH_POW, &prefix, &n, &s));
                assert!(!is_valid(&ZCASH_POW, &prefix, &n, &s));
                found += 1;
            }
        }
        assert!(found > 0, "no solutions in 4 nonces");
    }

    #[test]
    fn zcash_solutions_are_zcash_only() {
        let prefix = fixture_prefix();
        let mut found = 0;
        for counter in 0..4 {
            let n = nonce(&[0, 0, 0, 1], 0, counter).unwrap();
            for s in solve(&ZCASH_POW, &prefix, n) {
                assert!(is_valid(&ZCASH_POW, &prefix, &n, &s));
                assert!(!is_valid(&TCASH_POW, &prefix, &n, &s));
                found += 1;
            }
        }
        assert!(found > 0, "no solutions in 4 nonces");
    }
}
