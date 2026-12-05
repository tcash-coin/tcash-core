//! The TCASH networks the explorer can serve, and their address prefixes (PLAN.md §1.3).
//!
//! The explorer refuses to start against any other chain: every TCASH network is an explicit
//! arm, and Zcash's chain names (`main`, `test`, `regtest`) are rejected.

use serde::Serialize;

/// A TCASH network, identified by the `chain` field of zebrad's `getblockchaininfo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Network {
    Mainnet,
    Testnet,
    Regtest,
}

/// `getblockchaininfo.chain` named a chain that isn't TCASH.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error(
    "zebrad reports chain {0:?}, which is not a TCASH network (tcash, tcashtest, tcashregtest)"
)]
pub struct UnsupportedChain(pub String);

impl Network {
    pub const ALL: [Network; 3] = [Network::Mainnet, Network::Testnet, Network::Regtest];

    /// The network for a `getblockchaininfo.chain` value.
    pub fn from_chain(chain: &str) -> Result<Self, UnsupportedChain> {
        match chain {
            "tcash" => Ok(Network::Mainnet),
            "tcashtest" => Ok(Network::Testnet),
            "tcashregtest" => Ok(Network::Regtest),
            other => Err(UnsupportedChain(other.to_owned())),
        }
    }

    /// The `getblockchaininfo.chain` value.
    pub fn chain(self) -> &'static str {
        match self {
            Network::Mainnet => "tcash",
            Network::Testnet => "tcashtest",
            Network::Regtest => "tcashregtest",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Network::Mainnet => "Mainnet",
            Network::Testnet => "Testnet",
            Network::Regtest => "Regtest",
        }
    }

    /// The two leading characters of every P2PKH and P2SH (Base58Check) address.
    pub fn transparent_leads(self) -> [&'static str; 2] {
        match self {
            Network::Mainnet => ["T1", "T3"],
            // Testnet and Regtest share the Base58 prefixes, as in Zcash.
            Network::Testnet | Network::Regtest => ["Tm", "T2"],
        }
    }

    /// The human-readable part of a PQ3 (`tcpq…`) address.
    pub fn pq_hrp(self) -> &'static str {
        match self {
            Network::Mainnet => "tcpq",
            Network::Testnet => "tcpqtest",
            Network::Regtest => "tcpqregtest",
        }
    }

    /// The human-readable parts of addresses and keys that never have a public balance:
    /// unified addresses (R0, R2 shielded-only, R2 transparent-inclusive), TEX, viewing keys.
    pub fn private_hrps(self) -> [&'static str; 8] {
        match self {
            Network::Mainnet => [
                "tcu", "tczu", "tctu", "tctex", "tcuview", "tcuvf", "tcuivk", "tcuvi",
            ],
            Network::Testnet => [
                "tcutest",
                "tczutest",
                "tctutest",
                "tctextest",
                "tcuviewtest",
                "tcuvftest",
                "tcuivktest",
                "tcuvitest",
            ],
            Network::Regtest => [
                "tcuregtest",
                "tczuregtest",
                "tcturegtest",
                "tctexregtest",
                "tcuviewregtest",
                "tcuvfregtest",
                "tcuivkregtest",
                "tcuviregtest",
            ],
        }
    }

    /// TCASH's Sapling human-readable parts: decoded only to be refused (TCASH has no Sapling).
    pub fn sapling_hrps(self) -> [&'static str; 3] {
        match self {
            Network::Mainnet => ["tcs", "tcxviews", "secret-extended-key-tcash"],
            Network::Testnet => ["tcstest", "tcxviewstest", "secret-extended-key-tcashtest"],
            Network::Regtest => [
                "tcsregtest",
                "tcxviewsregtest",
                "secret-extended-key-tcashregtest",
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tcash_chains_are_accepted() {
        for network in Network::ALL {
            assert_eq!(Network::from_chain(network.chain()), Ok(network));
        }
        for chain in ["main", "test", "regtest", "", "TCASH", "tcash "] {
            assert_eq!(
                Network::from_chain(chain),
                Err(UnsupportedChain(chain.to_owned()))
            );
        }
    }
}
