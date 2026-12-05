//! Network type for Zaino configuration.

use std::fmt;

use serde::{Deserialize, Serialize};
use zebra_chain::parameters::testnet::ConfiguredActivationHeights;

/// The network *kind* zaino is configured for. Deliberately payload-free:
/// activation heights are chain facts the validator owns, so a config value
/// cannot carry them — the backends adopt the runtime schedule from the
/// validator's `getblockchaininfo.upgrades` at spawn and hold it as a
/// `zebra_chain::parameters::Network`
/// (<https://github.com/zingolabs/zaino/issues/1076>). A pre-adoption
/// height read is unrepresentable: this type has no heights to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum Network {
    /// Mainnet network
    Mainnet,
    /// The Public Testnet: the shared-consensus test network, whose
    /// activation heights come only from checked-in zebra parameters —
    /// never from configuration. Accepts the legacy config spelling
    /// `"Testnet"`.
    #[serde(alias = "Testnet")]
    PubTestnet,
    /// Regtest network (for local testing)
    Regtest,
    /// TCASH Mainnet (PLAN-PHASE4 ZN2). Config spelling `"tcash"`, the chain name zebrad
    /// reports (PLAN §1.3); `"TcashMainnet"` is also accepted.
    #[serde(rename = "tcash", alias = "TcashMainnet")]
    TcashMainnet,
    /// TCASH Testnet. Config spelling `"tcashtest"`; `"TcashTestnet"` is also accepted.
    #[serde(rename = "tcashtest", alias = "TcashTestnet")]
    TcashTestnet,
    /// TCASH Regtest, a local network with TCASH's fixed activation schedule (every upgrade
    /// through NU7 at height 1; nothing is configured or adopted). Config spelling
    /// `"tcashregtest"`; `"TcashRegtest"` is also accepted.
    #[serde(rename = "tcashregtest", alias = "TcashRegtest")]
    TcashRegtest,
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Network::Mainnet => write!(f, "Mainnet"),
            Network::PubTestnet => write!(f, "PubTestnet"),
            Network::Regtest => write!(f, "Regtest"),
            Network::TcashMainnet => write!(f, "TcashMainnet"),
            Network::TcashTestnet => write!(f, "TcashTestnet"),
            Network::TcashRegtest => write!(f, "TcashRegtest"),
        }
    }
}

/// Configurable activation heights for a Regtest validator launch.
///
/// We use our own type instead of the zebra type
/// as the zebra type is missing a number of useful
/// traits, notably Debug, PartialEq, and Eq
///
/// This also allows us to define our own set
/// of defaults
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Copy)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ActivationHeights {
    /// Activation height for `BeforeOverwinter` network upgrade.
    pub before_overwinter: Option<u32>,
    /// Activation height for `Overwinter` network upgrade.
    pub overwinter: Option<u32>,
    /// Activation height for `Sapling` network upgrade.
    pub sapling: Option<u32>,
    /// Activation height for `Blossom` network upgrade.
    pub blossom: Option<u32>,
    /// Activation height for `Heartwood` network upgrade.
    pub heartwood: Option<u32>,
    /// Activation height for `Canopy` network upgrade.
    pub canopy: Option<u32>,
    /// Activation height for `NU5` network upgrade.
    #[serde(rename = "NU5")]
    pub nu5: Option<u32>,
    /// Activation height for `NU6` network upgrade.
    #[serde(rename = "NU6")]
    pub nu6: Option<u32>,
    /// Activation height for `NU6.1` network upgrade.
    /// see <https://zips.z.cash/#nu6-1-candidate-zips> for info on NU6.1
    #[serde(rename = "NU6.1")]
    pub nu6_1: Option<u32>,
    /// Activation height for `NU6.2` network upgrade.
    #[serde(rename = "NU6.2")]
    pub nu6_2: Option<u32>,
    /// Activation height for `NU6.3` network upgrade.
    #[serde(rename = "NU6.3")]
    pub nu6_3: Option<u32>,
    /// Activation height for `NU7` network upgrade.
    #[serde(rename = "NU7")]
    pub nu7: Option<u32>,
}

impl Default for ActivationHeights {
    fn default() -> Self {
        ActivationHeights {
            before_overwinter: Some(1),
            overwinter: Some(1),
            sapling: Some(1),
            blossom: Some(1),
            heartwood: Some(1),
            canopy: Some(1),
            nu5: Some(2),
            nu6: Some(2),
            nu6_1: Some(2),
            nu6_2: Some(2),
            nu6_3: None,
            nu7: None,
        }
    }
}

/// Records the `NetworkUpgrade`-variant ↔ `ActivationHeights`-field correspondence
/// exactly once, generating everything derived from it: the two field-by-field
/// `From` conversions between [`ActivationHeights`] and zebra's
/// [`ConfiguredActivationHeights`] (the structs share field names), the
/// all-`None` [`ActivationHeights::NEVER_ACTIVATED`] schedule, and the
/// per-upgrade [`ActivationHeights::slot_mut`] accessor.
///
/// A declarative macro rather than functions because plain `fn`s cannot abstract
/// over struct fields, and the variant/field spellings (`Nu5`/`nu5`) differ only
/// by casing, which `macro_rules!` cannot derive — hence explicit pairs.
///
/// Zebra's side of these conversions is structurally stable; the recurring edit
/// here is a new network upgrade, which lands as a single `(Variant, field)`
/// entry in the invocation below (after adding the struct field). The exhaustive
/// destructures and match keep full compile-time drift detection: a new zebra
/// field or variant fails the build until its pair is added.
macro_rules! activation_heights_mirror {
    ($(($variant:ident, $field:ident)),* $(,)?) => {
        impl From<ConfiguredActivationHeights> for ActivationHeights {
            fn from(
                ConfiguredActivationHeights { $($field),* }: ConfiguredActivationHeights,
            ) -> Self {
                Self { $($field),* }
            }
        }

        impl From<ActivationHeights> for ConfiguredActivationHeights {
            fn from(ActivationHeights { $($field),* }: ActivationHeights) -> Self {
                Self { $($field),* }
            }
        }

        impl ActivationHeights {
            /// The all-`None` schedule: every upgrade never-activated. The
            /// starting point for building heights from an external report,
            /// where an upgrade absent from the report must stay unset.
            pub const NEVER_ACTIVATED: Self = Self { $($field: None),* };

            /// Mutable slot for `upgrade`'s activation height, or `None` for
            /// `Genesis` (height 0 by definition; it has no slot) and for TCASH's
            /// `TcashPq`.
            pub fn slot_mut(
                &mut self,
                upgrade: zebra_chain::parameters::NetworkUpgrade,
            ) -> Option<&mut Option<u32>> {
                match upgrade {
                    zebra_chain::parameters::NetworkUpgrade::Genesis => None,
                    // TCASH (PLAN-PQ3-SPEC §1): `TcashPq` exists only on the compiled
                    // TCASH networks, which never adopt a schedule (PLAN-PHASE4 ZN2), and
                    // Zebra's configurable (Zcash) heights have no field for it.
                    zebra_chain::parameters::NetworkUpgrade::TcashPq => None,
                    $(
                        zebra_chain::parameters::NetworkUpgrade::$variant => {
                            Some(&mut self.$field)
                        }
                    )*
                }
            }
        }
    };
}

activation_heights_mirror!(
    (BeforeOverwinter, before_overwinter),
    (Overwinter, overwinter),
    (Sapling, sapling),
    (Blossom, blossom),
    (Heartwood, heartwood),
    (Canopy, canopy),
    (Nu5, nu5),
    (Nu6, nu6),
    (Nu6_1, nu6_1),
    (Nu6_2, nu6_2),
    (Nu6_3, nu6_3),
    (Nu7, nu7),
);

impl Network {
    /// Determines if we should wait for the server to fully sync. Used for testing
    ///
    /// - Mainnet / The Public Testnet: Skip sync (false) because we don't want
    ///   to sync real chains in tests
    /// - Regtest: Enable sync (true) because regtest is local and fast to sync
    pub fn wait_on_server_sync(&self) -> bool {
        match self {
            // Real networks - don't try to sync the whole chain
            Network::Mainnet | Network::PubTestnet => false,
            // Local network - safe and fast to sync
            Network::Regtest => true,
            // TCASH (PLAN-PHASE4 ZN2): the same split as Zcash.
            Network::TcashMainnet | Network::TcashTestnet => false,
            Network::TcashRegtest => true,
        }
    }

    /// The TCASH network kind of this network, or `None` for a Zcash network.
    pub fn tcash_kind(&self) -> Option<zebra_chain::parameters::tcash::TcashKind> {
        use zebra_chain::parameters::tcash::TcashKind;
        match self {
            Network::Mainnet | Network::PubTestnet | Network::Regtest => None,
            Network::TcashMainnet => Some(TcashKind::Mainnet),
            Network::TcashTestnet => Some(TcashKind::Testnet),
            Network::TcashRegtest => Some(TcashKind::Regtest),
        }
    }
}

impl From<zebra_chain::parameters::Network> for Network {
    fn from(value: zebra_chain::parameters::Network) -> Self {
        match value {
            zebra_chain::parameters::Network::Mainnet => Network::Mainnet,
            zebra_chain::parameters::Network::Testnet(parameters) => {
                if parameters.is_regtest() {
                    Network::Regtest
                } else {
                    Network::PubTestnet
                }
            }
            // TCASH (PLAN-PHASE4 ZN2): each TCASH network maps to its own kind.
            zebra_chain::parameters::Network::Tcash(parameters) => match parameters.kind() {
                zebra_chain::parameters::tcash::TcashKind::Mainnet => Network::TcashMainnet,
                zebra_chain::parameters::tcash::TcashKind::Testnet => Network::TcashTestnet,
                zebra_chain::parameters::tcash::TcashKind::Regtest => Network::TcashRegtest,
            },
        }
    }
}

impl ActivationHeights {
    /// Builds the runtime regtest network for a chain whose schedule is
    /// known first-hand: a validator being *launched* with these heights, or
    /// a test fixture that is its own chain (mockchain sources, proptest
    /// block generators). Production indexer code never calls this with
    /// configured values — it adopts the runtime network from the
    /// validator's reported schedule instead (zaino#1076).
    pub fn to_regtest_network(&self) -> zebra_chain::parameters::Network {
        zebra_chain::parameters::Network::new_regtest(
            Into::<ConfiguredActivationHeights>::into(*self).into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Network;
    use zebra_chain::parameters::tcash::TcashKind;

    /// TCASH (PLAN-PQ3-SPEC §1): `TcashPq` has no configurable height, like `Genesis`; NU7
    /// keeps its slot.
    #[test]
    fn tcash_pq_has_no_activation_height_slot() {
        use zebra_chain::parameters::NetworkUpgrade;
        let mut heights = super::ActivationHeights::NEVER_ACTIVATED;
        assert!(heights.slot_mut(NetworkUpgrade::TcashPq).is_none());
        assert!(heights.slot_mut(NetworkUpgrade::Genesis).is_none());
        *heights
            .slot_mut(NetworkUpgrade::Nu7)
            .expect("NU7 has a slot") = Some(7);
        assert_eq!(heights.nu7, Some(7));
    }

    /// TCASH (PLAN-PHASE4 ZN2): each TCASH Zebra network maps to its own kind and back, and
    /// never to a Zcash kind; the Zcash mappings are unchanged.
    #[test]
    fn tcash_networks_map_to_their_own_kinds() {
        for (zebra, kind, tcash_kind) in [
            (
                zebra_chain::parameters::Network::new_tcash_mainnet(),
                Network::TcashMainnet,
                TcashKind::Mainnet,
            ),
            (
                zebra_chain::parameters::Network::new_tcash_testnet(),
                Network::TcashTestnet,
                TcashKind::Testnet,
            ),
            (
                zebra_chain::parameters::Network::new_tcash_regtest(),
                Network::TcashRegtest,
                TcashKind::Regtest,
            ),
        ] {
            assert_eq!(Network::from(zebra), kind);
            assert_eq!(kind.tcash_kind(), Some(tcash_kind));
        }
        assert_eq!(
            Network::from(zebra_chain::parameters::Network::Mainnet),
            Network::Mainnet
        );
        assert_eq!(
            Network::from(zebra_chain::parameters::Network::new_default_testnet()),
            Network::PubTestnet
        );
        for zcash in [Network::Mainnet, Network::PubTestnet, Network::Regtest] {
            assert_eq!(zcash.tcash_kind(), None);
        }
        assert!(Network::TcashRegtest.wait_on_server_sync());
        assert!(!Network::TcashMainnet.wait_on_server_sync());
        assert!(!Network::TcashTestnet.wait_on_server_sync());
    }

    /// TCASH (PLAN-PHASE4 ZN2): the config spellings are the chain names of PLAN §1.3
    /// (`tcash`, `tcashtest`, `tcashregtest`), with the `Display` names as aliases; the Zcash
    /// spellings are unchanged.
    #[test]
    fn tcash_config_spellings() {
        #[derive(serde::Deserialize, serde::Serialize)]
        struct Wrapper {
            network: Network,
        }
        let parse = |text: &str| -> Network {
            toml::from_str::<Wrapper>(&format!("network = \"{text}\""))
                .unwrap_or_else(|e| panic!("{text}: {e}"))
                .network
        };
        for (spellings, kind) in [
            (["tcash", "TcashMainnet"], Network::TcashMainnet),
            (["tcashtest", "TcashTestnet"], Network::TcashTestnet),
            (["tcashregtest", "TcashRegtest"], Network::TcashRegtest),
        ] {
            for spelling in spellings {
                assert_eq!(parse(spelling), kind);
            }
            let written = toml::to_string(&Wrapper { network: kind }).unwrap();
            assert_eq!(written.trim(), format!("network = \"{}\"", spellings[0]));
        }
        assert_eq!(parse("Mainnet"), Network::Mainnet);
        assert_eq!(parse("PubTestnet"), Network::PubTestnet);
        assert_eq!(parse("Testnet"), Network::PubTestnet);
        assert_eq!(parse("Regtest"), Network::Regtest);
        assert!(toml::from_str::<Wrapper>("network = \"main\"").is_err());
    }

    use super::ActivationHeights;

    #[test]
    fn activation_heights_round_trip_nu6_2() {
        let heights = ActivationHeights {
            before_overwinter: Some(1),
            overwinter: Some(1),
            sapling: Some(1),
            blossom: Some(1),
            heartwood: Some(1),
            canopy: Some(1),
            nu5: Some(1),
            nu6: Some(1),
            nu6_1: Some(1),
            nu6_2: Some(2),
            nu6_3: Some(500),
            nu7: Some(1000),
        };

        let zebra_heights: zebra_chain::parameters::testnet::ConfiguredActivationHeights =
            heights.into();
        assert_eq!(zebra_heights.nu6_2, Some(2));
    }
}
