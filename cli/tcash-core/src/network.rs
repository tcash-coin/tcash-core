//! TCASH networks: names, ports, address prefixes and peers.
//!
//! Only TCASH networks exist here: the CLI never runs a Zcash network. TCASH Mainnet has not
//! launched (PLAN P12), so it is named but refused.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorCode};

/// A TCASH network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// TCASH Mainnet: not launched yet.
    Mainnet,
    /// The public TCASH Testnet.
    Testnet,
    /// A local TCASH Regtest chain, for tests.
    Regtest,
}

/// Default ports of one network's node and wallet, all on 127.0.0.1 except P2P.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    /// zebrad's peer-to-peer port.
    pub p2p: u16,
    /// zebrad's JSON-RPC port (localhost only, cookie authentication).
    pub rpc: u16,
    /// zebrad's indexer gRPC port, which the wallet reads (localhost only).
    pub indexer: u16,
    /// tcash-wallet's JSON-RPC port (localhost only, cookie authentication).
    pub wallet_rpc: u16,
}

impl Network {
    /// The network `tcash init` sets up when none is named, and the one `tcash install` assumes
    /// before `init` (the one-line installer, PLAN P57): the Testnet, while Mainnet hasn't
    /// launched (PLAN P48). Mainnet is never chosen by default; `init --network mainnet` is
    /// refused until it launches ([`Network::ensure_supported`]).
    pub const DEFAULT: Network = Network::Testnet;

    /// Every network, in display order.
    pub const ALL: [Network; 3] = [Network::Testnet, Network::Regtest, Network::Mainnet];

    /// The name used in `config.toml`, in directory names and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Network::Mainnet => "mainnet",
            Network::Testnet => "testnet",
            Network::Regtest => "regtest",
        }
    }

    /// Refuses networks the CLI can't run yet.
    pub fn ensure_supported(self) -> Result<(), Error> {
        match self {
            Network::Mainnet => Err(Error::new(
                ErrorCode::Unsupported,
                "TCASH Mainnet has not launched yet",
            )
            .hint("use --network testnet")),
            Network::Testnet | Network::Regtest => Ok(()),
        }
    }

    /// zebrad's `network.network` value.
    pub fn zebrad_name(self) -> &'static str {
        match self {
            Network::Mainnet => "Tcash",
            Network::Testnet => "TcashTestnet",
            Network::Regtest => "TcashRegtest",
        }
    }

    /// tcash-wallet's `consensus.network` value.
    pub fn wallet_name(self) -> &'static str {
        match self {
            Network::Mainnet => "tcash",
            Network::Testnet => "tcashtest",
            Network::Regtest => "tcashregtest",
        }
    }

    /// The `chain` that zebrad's `getblockchaininfo` reports.
    pub fn chain_name(self) -> &'static str {
        match self {
            Network::Mainnet => "tcash",
            Network::Testnet => "tcashtest",
            Network::Regtest => "tcashregtest",
        }
    }

    /// Default ports: PLAN.md §1.3 (D6), the published identity values: P2P, RPC, zebrad's indexer
    /// gRPC and the tcash-wallet (Zallet) RPC port.
    pub fn default_ports(self) -> Ports {
        match self {
            Network::Mainnet => Ports {
                p2p: 8533,
                rpc: 8532,
                indexer: 8530,
                wallet_rpc: 8538,
            },
            Network::Testnet => Ports {
                p2p: 18533,
                rpc: 18532,
                indexer: 18530,
                wallet_rpc: 18538,
            },
            Network::Regtest => Ports {
                p2p: 18544,
                rpc: 18543,
                indexer: 18541,
                wallet_rpc: 18549,
            },
        }
    }

    /// Peers a new node starts from (docs/tcash/operators.md).
    pub fn default_peers(self) -> Vec<String> {
        match self {
            Network::Mainnet => vec![],
            Network::Testnet => vec![
                "testnet.seeder.tcash.one:18533".to_string(),
                "peers.testnet.tcash.one:18533".to_string(),
            ],
            Network::Regtest => vec![],
        }
    }

    /// Whether zebrad should listen for peers on every interface (Testnet, Mainnet) or only on
    /// localhost (Regtest).
    pub fn listens_publicly(self) -> bool {
        match self {
            Network::Mainnet | Network::Testnet => true,
            Network::Regtest => false,
        }
    }

    /// Human-readable prefixes of this network's addresses.
    pub fn address_prefixes(self) -> AddressPrefixes {
        match self {
            Network::Mainnet => AddressPrefixes {
                unified: "tcu",
                pq: "tcpq",
                transparent: &["T1", "T3"],
            },
            Network::Testnet => AddressPrefixes {
                unified: "tcutest",
                pq: "tcpqtest",
                transparent: &["Tm", "T2"],
            },
            Network::Regtest => AddressPrefixes {
                unified: "tcuregtest",
                pq: "tcpqregtest",
                transparent: &["Tm", "T2"],
            },
        }
    }

    /// Classifies `address` for this network, refusing Zcash addresses and other TCASH networks'
    /// addresses with a hint. This checks the shape only: zebrad and the wallet check the
    /// checksum and receivers in full.
    pub fn classify_address(self, address: &str) -> Result<AddressKind, Error> {
        let bad = |why: String| Err(Error::new(ErrorCode::Usage, why));
        let address = address.trim();
        let ours = self.address_prefixes();
        let bech32_ok = |data: &str| {
            data.len() >= 40
                && data
                    .chars()
                    .all(|c| matches!(c, '0'..='9' | 'a'..='z') && !"1bio".contains(c))
        };
        if let Some(data) = address.strip_prefix(&format!("{}1", ours.unified)) {
            return if bech32_ok(data) {
                Ok(AddressKind::Unified)
            } else {
                bad(format!(
                    "'{address}' is not a valid {} unified address",
                    self.display_name()
                ))
            };
        }
        if let Some(data) = address.strip_prefix(&format!("{}1", ours.pq)) {
            return if bech32_ok(data) {
                Ok(AddressKind::PqTransparent)
            } else {
                bad(format!(
                    "'{address}' is not a valid {} post-quantum address",
                    self.display_name()
                ))
            };
        }
        if ours.transparent.iter().any(|p| address.starts_with(p)) {
            let base58 = address
                .chars()
                .all(|c| c.is_ascii_alphanumeric() && !"0OIl".contains(c));
            return if address.len() == 35 && base58 {
                Ok(AddressKind::Transparent)
            } else {
                bad(format!(
                    "'{address}' is not a valid {} transparent address",
                    self.display_name()
                ))
            };
        }
        for other in Network::ALL.into_iter().filter(|n| *n != self) {
            let p = other.address_prefixes();
            if address.starts_with(&format!("{}1", p.unified))
                || address.starts_with(&format!("{}1", p.pq))
                || p.transparent.iter().any(|t| address.starts_with(t))
            {
                return bad(format!(
                    "'{address}' is a {} address; this is {}",
                    other.display_name(),
                    self.display_name()
                ));
            }
        }
        const ZCASH: &[&str] = &[
            "t1",
            "t3",
            "tm",
            "t2",
            "u1",
            "utest1",
            "uregtest1",
            "zs1",
            "ztestsapling1",
            "tex1",
            "textest1",
        ];
        if ZCASH.iter().any(|p| address.starts_with(p)) {
            return bad(format!(
                "'{address}' is a Zcash address; {} has its own addresses",
                crate::names::PRODUCT
            ));
        }
        bad(format!(
            "'{address}' is not a {} address (it must start with {}1, {}1 or {})",
            self.display_name(),
            ours.unified,
            ours.pq,
            ours.transparent[0]
        ))
    }

    /// "TCASH Testnet" etc.
    pub fn display_name(self) -> String {
        let suffix = match self {
            Network::Mainnet => "Mainnet",
            Network::Testnet => "Testnet",
            Network::Regtest => "Regtest",
        };
        format!("{} {suffix}", crate::names::PRODUCT)
    }
}

/// Human-readable prefixes of one network's addresses.
#[derive(Clone, Copy, Debug)]
pub struct AddressPrefixes {
    /// Unified addresses (Ironwood and other receivers), followed by `1`.
    pub unified: &'static str,
    /// Post-quantum transparent (PQ3) addresses, followed by `1`.
    pub pq: &'static str,
    /// Legacy transparent (Base58) prefixes.
    pub transparent: &'static [&'static str],
}

/// What kind of address a string is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressKind {
    /// A unified address; on TCASH its shielded receiver is Ironwood.
    Unified,
    /// A post-quantum transparent `tcpq` address (PLAN P39).
    PqTransparent,
    /// A legacy transparent address.
    Transparent,
}

/// What an address is, in the one vocabulary every command uses (`address_type`, cli/SCHEMA.md
/// "Addresses"): a unified address (on TCASH, with an Ironwood receiver and, from this wallet,
/// a post-quantum PQ3 receiver), a bare post-quantum `tcpq` address, or a legacy transparent one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressType {
    /// A unified address (`tcutest1…`): private when paid in Ironwood.
    Unified,
    /// A bare post-quantum transparent address (`tcpqtest1…`): amounts are public.
    Pq,
    /// A legacy transparent address (`tm…`/`t2…` on the Testnet): amounts are public.
    Transparent,
}

impl From<AddressKind> for AddressType {
    fn from(k: AddressKind) -> Self {
        match k {
            AddressKind::Unified => AddressType::Unified,
            AddressKind::PqTransparent => AddressType::Pq,
            AddressKind::Transparent => AddressType::Transparent,
        }
    }
}

impl AddressKind {
    /// Whether payments to this address reveal the amount on the chain.
    pub fn is_transparent(self) -> bool {
        match self {
            AddressKind::Unified => false,
            AddressKind::PqTransparent | AddressKind::Transparent => true,
        }
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Network {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "mainnet" | "main" => Ok(Network::Mainnet),
            "testnet" | "test" => Ok(Network::Testnet),
            "regtest" => Ok(Network::Regtest),
            other => Err(Error::new(
                ErrorCode::Usage,
                format!("unknown network '{other}' (expected testnet, regtest or mainnet)"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UA_DATA: &str = "qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";

    #[test]
    fn names_round_trip_and_mainnet_is_refused() {
        for n in Network::ALL {
            assert_eq!(n.as_str().parse::<Network>().unwrap(), n);
        }
        assert_eq!(
            Network::Mainnet.ensure_supported().unwrap_err().code,
            ErrorCode::Unsupported
        );
        Network::Testnet.ensure_supported().unwrap();
        assert!("zcash".parse::<Network>().is_err());
    }

    #[test]
    fn ports_differ_between_networks_and_within_one() {
        let mut all = vec![];
        for n in Network::ALL {
            let p = n.default_ports();
            all.extend([p.p2p, p.rpc, p.indexer, p.wallet_rpc]);
        }
        let mut dedup = all.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(all.len(), dedup.len(), "ports collide: {all:?}");
    }

    /// The values in PLAN.md §1.3: P2P, RPC, zebrad indexer gRPC, tcash-wallet RPC.
    #[test]
    fn ports_are_plan_section_1_3() {
        let ports = |n: Network| {
            let p = n.default_ports();
            [p.p2p, p.rpc, p.indexer, p.wallet_rpc]
        };
        assert_eq!(ports(Network::Mainnet), [8533, 8532, 8530, 8538]);
        assert_eq!(ports(Network::Testnet), [18533, 18532, 18530, 18538]);
        assert_eq!(ports(Network::Regtest), [18544, 18543, 18541, 18549]);
    }

    #[test]
    fn addresses_are_classified_per_network() {
        let t = Network::Testnet;
        // `address_type`: one vocabulary for `wallet address` and `mine start`/`mine status`.
        let ty = |a: &str| AddressType::from(t.classify_address(a).unwrap());
        assert_eq!(ty(&format!("tcutest1{UA_DATA}")), AddressType::Unified);
        assert_eq!(ty(&format!("tcpqtest1{UA_DATA}")), AddressType::Pq);
        assert_eq!(
            ty("Tm9iMLAuYMzJ6jtFLcA7rzUmfreGuKvr7Ma"),
            AddressType::Transparent
        );
        assert_eq!(
            serde_json::to_value([
                AddressType::Unified,
                AddressType::Pq,
                AddressType::Transparent
            ])
            .unwrap(),
            serde_json::json!(["unified", "pq", "transparent"])
        );
        assert_eq!(
            t.classify_address(&format!("tcutest1{UA_DATA}")).unwrap(),
            AddressKind::Unified
        );
        assert_eq!(
            t.classify_address(&format!("tcpqtest1{UA_DATA}")).unwrap(),
            AddressKind::PqTransparent
        );
        assert_eq!(
            t.classify_address("Tm9iMLAuYMzJ6jtFLcA7rzUmfreGuKvr7Ma")
                .unwrap(),
            AddressKind::Transparent
        );
        // Other networks and Zcash are refused with a reason naming them.
        let e = t
            .classify_address(&format!("tcuregtest1{UA_DATA}"))
            .unwrap_err();
        assert!(e.message.contains("Regtest"), "{e}");
        let e = t.classify_address(&format!("tcu1{UA_DATA}")).unwrap_err();
        assert!(e.message.contains("Mainnet"), "{e}");
        let e = t.classify_address(&format!("utest1{UA_DATA}")).unwrap_err();
        assert!(e.message.contains("Zcash"), "{e}");
        assert!(t.classify_address("tcutest1short").is_err());
        assert!(t.classify_address("hello").is_err());
        // Regtest and Testnet share transparent prefixes but not bech32 ones.
        let r = Network::Regtest;
        assert_eq!(
            r.classify_address(&format!("tcpqregtest1{UA_DATA}"))
                .unwrap(),
            AddressKind::PqTransparent
        );
        assert!(r.classify_address(&format!("tcpqtest1{UA_DATA}")).is_err());
    }
}
