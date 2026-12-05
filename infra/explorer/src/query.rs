//! Classifies user input (the search box and URL path segments) before anything reaches zebrad.
//!
//! Everything is bounded and checked locally: only a height, a 64-hex hash, or an address that
//! looks like one of this network's transparent or PQ3 addresses is ever sent to the node, and
//! the node then confirms the address checksum (`validateaddress`).

use crate::network::Network;

/// The longest input accepted anywhere (a unified address with several receivers is ~250 chars).
pub const MAX_INPUT_LEN: usize = 512;

/// What a search string or path segment refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Query {
    /// A block height.
    Height(u32),
    /// A block or transaction hash (lowercase hex).
    Hash(String),
    /// This network's P2PKH or P2SH address (`T1…`/`T3…` on Mainnet, `Tm…`/`T2…` otherwise).
    Transparent(String),
    /// This network's PQ3 address (`tcpq1…`, `tcpqtest1…`, `tcpqregtest1…`).
    Pq(String),
    /// Refused, with the reason shown to the user.
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Empty,
    TooLong,
    /// A unified address, TEX address or viewing key: it has no public balance.
    Private,
    /// A legacy-prefix TCASH address (`tcs…`): not a supported TCASH address.
    Unsupported,
    /// A TCASH address or key for another TCASH network.
    OtherTcashNetwork(Network),
    /// A Zcash address or key: not valid on TCASH.
    Zcash,
    /// Not a height, hash or address this explorer knows.
    Unrecognized,
}

impl Refusal {
    pub fn message(self) -> String {
        match self {
            Refusal::Empty => "Enter a block height, a block or transaction hash, or an address.".into(),
            Refusal::TooLong => "That input is too long.".into(),
            Refusal::Private => "Unified addresses, TEX addresses and viewing keys have no public balance or history: \
                 Ironwood is private. Only transparent (T…) and PQ3 (tcpq…) addresses can be looked up."
                .into(),
            Refusal::Unsupported => "That is not a supported TCASH address.".into(),
            Refusal::OtherTcashNetwork(network) => {
                format!("That is a TCASH {} address, not one for this network.", network.name())
            }
            Refusal::Zcash => "That is a Zcash address, not a TCASH address.".into(),
            Refusal::Unrecognized => {
                "Not a block height, block or transaction hash, or TCASH address.".into()
            }
        }
    }

    /// The HTTP status for a refusal.
    pub fn is_not_found(self) -> bool {
        matches!(self, Refusal::Unrecognized)
    }
}

const BASE58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const BECH32: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// Zcash human-readable parts (Mainnet, Testnet, Regtest): unified, TEX, Sapling and keys.
const ZCASH_HRPS: &[&str] = &[
    "u",
    "utest",
    "uregtest",
    "zu",
    "zutest",
    "zuregtest",
    "tu",
    "tutest",
    "turegtest",
    "tex",
    "textest",
    "texregtest",
    "uview",
    "uviewtest",
    "uviewregtest",
    "uivk",
    "uivktest",
    "uivkregtest",
    "uvf",
    "uvftest",
    "uvfregtest",
    "uvi",
    "uvitest",
    "uviregtest",
    "zs",
    "ztestsapling",
    "zregtestsapling",
    "zxviews",
    "zxviewtestsapling",
    "zxviewregtestsapling",
    "secret-extended-key-main",
    "secret-extended-key-test",
    "secret-extended-key-regtest",
];

/// Leading characters of Zcash Base58 addresses: transparent (`t1`, `t3`, `tm`, `t2`) and
/// Sprout (`zc`, `zt`).
const ZCASH_BASE58_LEADS: &[&str] = &["t1", "t3", "tm", "t2", "zc", "zt"];

/// A 64-character lowercase hex hash, as zebrad prints block hashes and txids.
pub fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Classifies `input` for `network`.
pub fn classify(input: &str, network: Network) -> Query {
    let s = input.trim();
    if s.is_empty() {
        return Query::Refused(Refusal::Empty);
    }
    if s.len() > MAX_INPUT_LEN {
        return Query::Refused(Refusal::TooLong);
    }
    if s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit()) {
        return match s.parse::<u32>() {
            Ok(height) => Query::Height(height),
            Err(_) => Query::Refused(Refusal::Unrecognized),
        };
    }
    if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Query::Hash(s.to_ascii_lowercase());
    }
    if let Some(query) = classify_base58(s, network) {
        return query;
    }
    if let Some(query) = classify_bech32(s, network) {
        return query;
    }
    Query::Refused(Refusal::Unrecognized)
}

fn classify_base58(s: &str, network: Network) -> Option<Query> {
    // Base58Check transparent addresses: 2-byte prefix + 20-byte hash + 4-byte checksum = 35 chars.
    if s.len() != 35 || !s.chars().all(|c| BASE58.contains(c)) {
        return None;
    }
    let lead = &s[..2];
    if network.transparent_leads().contains(&lead) {
        return Some(Query::Transparent(s.to_owned()));
    }
    for other in Network::ALL {
        if other.transparent_leads().contains(&lead) {
            return Some(Query::Refused(Refusal::OtherTcashNetwork(other)));
        }
    }
    if ZCASH_BASE58_LEADS.contains(&lead) {
        return Some(Query::Refused(Refusal::Zcash));
    }
    None
}

fn classify_bech32(s: &str, network: Network) -> Option<Query> {
    // Bech32/Bech32m: lowercase (or all uppercase) `hrp 1 data`; the HRP ends at the last '1'.
    let lower = s.to_ascii_lowercase();
    if lower != s && s.to_ascii_uppercase() != s {
        return None;
    }
    let (hrp, data) = lower.rsplit_once('1')?;
    if hrp.is_empty() || data.len() < 6 || !data.chars().all(|c| BECH32.contains(c)) {
        return None;
    }
    if hrp == network.pq_hrp() {
        return Some(Query::Pq(lower));
    }
    if network.private_hrps().contains(&hrp) {
        return Some(Query::Refused(Refusal::Private));
    }
    if network.sapling_hrps().contains(&hrp) {
        return Some(Query::Refused(Refusal::Unsupported));
    }
    for other in Network::ALL {
        if other.pq_hrp() == hrp
            || other.private_hrps().contains(&hrp)
            || other.sapling_hrps().contains(&hrp)
        {
            return Some(Query::Refused(Refusal::OtherTcashNetwork(other)));
        }
    }
    if ZCASH_HRPS.contains(&hrp) {
        return Some(Query::Refused(Refusal::Zcash));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use Network::*;

    // Key hash 0x09 × 20 (or 32) on each network, from tools/tcash-lightclient `encode`.
    const TM: &str = "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw";
    const T1: &str = "T18bWJVjVbDYBfp9QXsVee7e8tquzuGwvpo";
    const ZCASH_TM: &str = "tmAY8EgUDr45QEAq4QcE19fGCoqYSfBNXzh";
    const ZCASH_T1: &str = "t1JhNuqypTPZu5vdcjsvGHzbTCrTd9Xwtru";
    const PQ_REGTEST: &str =
        "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u";
    const PQ_TESTNET: &str = "tcpqtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjpsw6xp";
    const PQ_MAINNET: &str = "tcpq1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysj2mk86j";
    const UA_REGTEST: &str = "tcuregtest12m8e5za8zwlnj7j6r5mpst7687dkkuqsx0e98ru9k7s57ks20q5lmsyvutar4pz5sdee6rhcacq86qxjxn000p06fxzg25a2rc3esrka";

    #[test]
    fn heights_and_hashes() {
        assert_eq!(classify("0", Testnet), Query::Height(0));
        assert_eq!(classify(" 4294967295 ", Testnet), Query::Height(u32::MAX));
        assert_eq!(
            classify("4294967296", Testnet),
            Query::Refused(Refusal::Unrecognized)
        );
        assert_eq!(
            classify("12345678901", Testnet),
            Query::Refused(Refusal::Unrecognized)
        );
        let hash = "AB".repeat(32);
        assert_eq!(classify(&hash, Testnet), Query::Hash("ab".repeat(32)));
        assert_eq!(
            classify(&"ab".repeat(31), Testnet),
            Query::Refused(Refusal::Unrecognized)
        );
        assert_eq!(classify("", Testnet), Query::Refused(Refusal::Empty));
        assert_eq!(
            classify(&"1".repeat(513), Testnet),
            Query::Refused(Refusal::TooLong)
        );
    }

    #[test]
    fn transparent_addresses_per_network() {
        assert_eq!(classify(TM, Testnet), Query::Transparent(TM.into()));
        assert_eq!(classify(TM, Regtest), Query::Transparent(TM.into()));
        assert_eq!(classify(T1, Mainnet), Query::Transparent(T1.into()));
        assert_eq!(
            classify(TM, Mainnet),
            Query::Refused(Refusal::OtherTcashNetwork(Testnet))
        );
        assert_eq!(
            classify(T1, Testnet),
            Query::Refused(Refusal::OtherTcashNetwork(Mainnet))
        );
        for network in Network::ALL {
            assert_eq!(classify(ZCASH_TM, network), Query::Refused(Refusal::Zcash));
            assert_eq!(classify(ZCASH_T1, network), Query::Refused(Refusal::Zcash));
        }
    }

    #[test]
    fn pq_addresses_per_network() {
        assert_eq!(classify(PQ_REGTEST, Regtest), Query::Pq(PQ_REGTEST.into()));
        assert_eq!(classify(PQ_TESTNET, Testnet), Query::Pq(PQ_TESTNET.into()));
        assert_eq!(classify(PQ_MAINNET, Mainnet), Query::Pq(PQ_MAINNET.into()));
        assert_eq!(
            classify(&PQ_REGTEST.to_ascii_uppercase(), Regtest),
            Query::Pq(PQ_REGTEST.into())
        );
        assert_eq!(
            classify(PQ_TESTNET, Regtest),
            Query::Refused(Refusal::OtherTcashNetwork(Testnet))
        );
        assert_eq!(
            classify(PQ_MAINNET, Testnet),
            Query::Refused(Refusal::OtherTcashNetwork(Mainnet))
        );
    }

    #[test]
    fn private_sapling_and_zcash_bech32_are_refused() {
        assert_eq!(
            classify(UA_REGTEST, Regtest),
            Query::Refused(Refusal::Private)
        );
        assert_eq!(
            classify(UA_REGTEST, Testnet),
            Query::Refused(Refusal::OtherTcashNetwork(Regtest))
        );
        assert_eq!(
            classify("tcstest1qqqqqqqqqqqq", Testnet),
            Query::Refused(Refusal::Unsupported)
        );
        assert_eq!(
            classify("utest1qqqqqqqqqqqq", Testnet),
            Query::Refused(Refusal::Zcash)
        );
        assert_eq!(
            classify("zs1qqqqqqqqqqqqqq", Testnet),
            Query::Refused(Refusal::Zcash)
        );
        assert_eq!(
            classify("u1qqqqqqqqqqqqqq", Mainnet),
            Query::Refused(Refusal::Zcash)
        );
        assert_eq!(
            classify("MixedCase1qqqqqq", Mainnet),
            Query::Refused(Refusal::Unrecognized)
        );
        assert_eq!(
            classify("<script>alert(1)</script>", Mainnet),
            Query::Refused(Refusal::Unrecognized)
        );
    }
}
