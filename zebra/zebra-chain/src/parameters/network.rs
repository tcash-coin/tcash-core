//! Consensus parameters for each Zcash network.

use std::{fmt, str::FromStr, sync::Arc};

use thiserror::Error;

use crate::{
    amount::{Amount, NonNegative},
    block::{self, Height},
    parameters::NetworkUpgrade,
    transparent,
};

mod error;
pub mod magic;
pub mod subsidy;
pub mod tcash;
pub mod testnet;

#[cfg(test)]
mod tests;

// Mainnet temporary Orchard-disabling soft-fork height, shipped publicly in Zebra v4.5.3.
// This is DISTINCT from the NU6.2 *activation* (re-enable) height (3_364_600, see
// `network_upgrade.rs`), which lands 1_174 blocks later. Do NOT change this value: it is
// already deployed, so changing it would fork from live v4.5.3 nodes in the disable window.
const MAINNET_TEMPORARY_ORCHARD_DISABLING_SOFT_FORK_HEIGHT: Height = Height(3_363_426);

// Default Testnet temporary Orchard-disabling soft-fork height. As on Mainnet, this is DISTINCT
// from the NU6.2 *activation* (re-enable) height (4_052_000, see `network_upgrade.rs`), which
// lands 3_500 blocks later.
const TESTNET_TEMPORARY_ORCHARD_DISABLING_SOFT_FORK_HEIGHT: Height = Height(4_048_500);

/// An enum describing the kind of network, whether it's the production mainnet or a testnet.
// Note: The order of these variants is important for correct bincode (de)serialization
//       of history trees in the db format.
// TODO: Replace bincode (de)serialization of `HistoryTreeParts` in a db format upgrade?
#[derive(Copy, Clone, Default, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum NetworkKind {
    /// The production mainnet.
    #[default]
    Mainnet,

    /// A test network.
    Testnet,

    /// Regtest mode
    Regtest,

    /// TCASH Mainnet.
    TcashMainnet,

    /// TCASH Testnet.
    TcashTestnet,

    /// TCASH Regtest.
    TcashRegtest,
}

impl From<Network> for NetworkKind {
    fn from(net: Network) -> Self {
        NetworkKind::from(&net)
    }
}

impl From<&Network> for NetworkKind {
    fn from(net: &Network) -> Self {
        net.kind()
    }
}

/// An enum describing the possible network choices.
#[derive(Clone, Default, Eq, PartialEq, Serialize)]
#[serde(into = "NetworkKind")]
pub enum Network {
    /// The production mainnet.
    #[default]
    Mainnet,

    /// A test network such as the default public testnet,
    /// a configured testnet, or Regtest.
    Testnet(Arc<testnet::Parameters>),

    /// A TCASH network: TCASH Mainnet, TCASH Testnet or TCASH Regtest.
    ///
    /// TCASH networks have fixed parameters, see [`tcash::Parameters`].
    Tcash(Arc<tcash::Parameters>),
}

impl NetworkKind {
    /// Returns the human-readable prefix for Base58Check-encoded transparent
    /// pay-to-public-key-hash payment addresses for the network.
    pub fn b58_pubkey_address_prefix(self) -> [u8; 2] {
        match self {
            Self::Mainnet => zcash_address::constants::mainnet::B58_PUBKEY_ADDRESS_PREFIX,
            Self::Testnet | Self::Regtest => {
                zcash_address::constants::testnet::B58_PUBKEY_ADDRESS_PREFIX
            }
            Self::TcashMainnet => {
                zcash_address::constants::tcash_mainnet::B58_PUBKEY_ADDRESS_PREFIX
            }
            // TCASH Regtest uses TCASH Testnet's Base58 prefixes, like Zcash Regtest.
            Self::TcashTestnet | Self::TcashRegtest => {
                zcash_address::constants::tcash_testnet::B58_PUBKEY_ADDRESS_PREFIX
            }
        }
    }

    /// Returns the human-readable prefix for Base58Check-encoded transparent pay-to-script-hash
    /// payment addresses for the network.
    pub fn b58_script_address_prefix(self) -> [u8; 2] {
        match self {
            Self::Mainnet => zcash_address::constants::mainnet::B58_SCRIPT_ADDRESS_PREFIX,
            Self::Testnet | Self::Regtest => {
                zcash_address::constants::testnet::B58_SCRIPT_ADDRESS_PREFIX
            }
            Self::TcashMainnet => {
                zcash_address::constants::tcash_mainnet::B58_SCRIPT_ADDRESS_PREFIX
            }
            // TCASH Regtest uses TCASH Testnet's Base58 prefixes, like Zcash Regtest.
            Self::TcashTestnet | Self::TcashRegtest => {
                zcash_address::constants::tcash_testnet::B58_SCRIPT_ADDRESS_PREFIX
            }
        }
    }

    /// Return the network name as defined in
    /// [BIP70](https://github.com/bitcoin/bips/blob/master/bip-0070.mediawiki#paymentdetailspaymentrequest)
    ///
    /// TCASH networks use their own chain names, so wallets and lightwalletd can't mistake
    /// them for a Zcash network.
    pub fn bip70_network_name(&self) -> String {
        match self {
            Self::Mainnet => "main",
            Self::Testnet | Self::Regtest => "test",
            Self::TcashMainnet => "tcash",
            Self::TcashTestnet => "tcashtest",
            Self::TcashRegtest => "tcashregtest",
        }
        .to_string()
    }

    /// Returns the 2 bytes prefix for Bech32m-encoded transparent TEX
    /// payment addresses for the network as defined in [ZIP-320](https://zips.z.cash/zip-0320.html).
    ///
    /// Returns `None` on TCASH networks: TCASH has no binary TEX prefix, and TCASH TEX
    /// addresses are only encoded with their Bech32m HRPs.
    pub fn tex_address_prefix(self) -> Option<[u8; 2]> {
        // TODO: Add this bytes to `zcash_protocol::constants`?
        match self {
            Self::Mainnet => Some([0x1c, 0xb8]),
            Self::Testnet | Self::Regtest => Some([0x1d, 0x25]),
            Self::TcashMainnet | Self::TcashTestnet | Self::TcashRegtest => None,
        }
    }

    /// Returns true if this is the kind of a production network: Zcash Mainnet or TCASH Mainnet.
    pub fn is_mainnet(self) -> bool {
        match self {
            Self::Mainnet | Self::TcashMainnet => true,
            Self::Testnet | Self::Regtest | Self::TcashTestnet | Self::TcashRegtest => false,
        }
    }

    /// Returns true if transparent addresses of this kind and of `other` kind share an
    /// encoding, so an address of one is accepted on a network of the other.
    ///
    /// Each chain's Testnet and Regtest share their transparent address encoding. Zcash and
    /// TCASH addresses never match each other.
    pub fn shares_transparent_encoding_with(self, other: NetworkKind) -> bool {
        self.is_tcash() == other.is_tcash() && self.is_mainnet() == other.is_mainnet()
    }

    /// Returns true if this is the kind of a TCASH network.
    pub fn is_tcash(self) -> bool {
        match self {
            Self::Mainnet | Self::Testnet | Self::Regtest => false,
            Self::TcashMainnet | Self::TcashTestnet | Self::TcashRegtest => true,
        }
    }
}

impl From<NetworkKind> for &'static str {
    fn from(network: NetworkKind) -> &'static str {
        // These should be different from the `Display` impl for `Network` so that its lowercase form
        // can't be parsed as the default Testnet in the `Network` `FromStr` impl, it's easy to
        // distinguish them in logs, and so it's generally harder to confuse the two.
        match network {
            NetworkKind::Mainnet => "MainnetKind",
            NetworkKind::Testnet => "TestnetKind",
            NetworkKind::Regtest => "RegtestKind",
            NetworkKind::TcashMainnet => "TcashMainnetKind",
            NetworkKind::TcashTestnet => "TcashTestnetKind",
            NetworkKind::TcashRegtest => "TcashRegtestKind",
        }
    }
}

impl fmt::Display for NetworkKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str((*self).into())
    }
}

impl<'a> From<&'a Network> for &'a str {
    fn from(network: &'a Network) -> &'a str {
        match network {
            Network::Mainnet => "Mainnet",
            Network::Testnet(params) => params.network_name(),
            Network::Tcash(params) => params.network_name(),
        }
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.into())
    }
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mainnet => write!(f, "{self}"),
            Self::Testnet(params) if params.is_regtest() => f
                .debug_struct("Regtest")
                .field("activation_heights", params.activation_heights())
                .field("funding_streams", params.funding_streams())
                .field("lockbox_disbursements", &params.lockbox_disbursements())
                .field("checkpoints", &params.checkpoints())
                .finish(),
            Self::Testnet(params) if params.is_default_testnet() => {
                write!(f, "{self}")
            }
            Self::Testnet(params) => f.debug_tuple("ConfiguredTestnet").field(params).finish(),
            // TCASH networks have fixed parameters, so their name identifies them.
            Self::Tcash(_) => write!(f, "{self}"),
        }
    }
}

impl Network {
    /// Creates a new [`Network::Testnet`] with the default Testnet [`testnet::Parameters`].
    pub fn new_default_testnet() -> Self {
        Self::Testnet(Arc::new(testnet::Parameters::default()))
    }

    /// Creates a new configured [`Network::Testnet`] with the provided Testnet [`testnet::Parameters`].
    pub fn new_configured_testnet(params: testnet::Parameters) -> Self {
        Self::Testnet(Arc::new(params))
    }

    /// Creates a new [`Network::Testnet`] with `Regtest` parameters and the provided network upgrade activation heights.
    pub fn new_regtest(params: testnet::RegtestParameters) -> Self {
        Self::new_configured_testnet(
            testnet::Parameters::new_regtest(params)
                .expect("regtest parameters should always be valid"),
        )
    }

    /// Creates a new [`Network::Tcash`] for the TCASH network of `kind`.
    pub fn new_tcash(kind: tcash::TcashKind) -> Self {
        Self::Tcash(tcash::Parameters::new(kind))
    }

    /// Creates a new [`Network::Tcash`] for TCASH Mainnet.
    pub fn new_tcash_mainnet() -> Self {
        Self::new_tcash(tcash::TcashKind::Mainnet)
    }

    /// Creates a new [`Network::Tcash`] for TCASH Testnet.
    pub fn new_tcash_testnet() -> Self {
        Self::new_tcash(tcash::TcashKind::Testnet)
    }

    /// Creates a new [`Network::Tcash`] for TCASH Regtest.
    pub fn new_tcash_regtest() -> Self {
        Self::new_tcash(tcash::TcashKind::Regtest)
    }

    /// Returns a TCASH Regtest network whose `TcashPq` upgrade activates at `height` instead of
    /// height 1, so tests can exercise the TCASH NU7 epoch before it.
    pub fn new_tcash_regtest_with_tcash_pq_at(height: crate::block::Height) -> Self {
        Network::Tcash(tcash::Parameters::new_regtest_with_tcash_pq_at(height))
    }

    /// Returns true if the network is a TCASH network, or false if it is a Zcash network.
    pub fn is_tcash(&self) -> bool {
        match self {
            Self::Mainnet | Self::Testnet(_) => false,
            Self::Tcash(_) => true,
        }
    }

    /// Returns the [`tcash::TcashKind`] of a TCASH network, or `None` on Zcash networks.
    pub fn tcash_kind(&self) -> Option<tcash::TcashKind> {
        match self {
            Self::Mainnet | Self::Testnet(_) => None,
            Self::Tcash(params) => Some(params.kind()),
        }
    }

    /// Returns true if the network is the default Zcash Testnet, or false otherwise.
    ///
    /// Always false on TCASH networks.
    pub fn is_default_testnet(&self) -> bool {
        match self {
            Self::Mainnet | Self::Tcash(_) => false,
            Self::Testnet(params) => params.is_default_testnet(),
        }
    }

    /// Returns true if the network is Zcash Regtest or TCASH Regtest, or false otherwise.
    pub fn is_regtest(&self) -> bool {
        match self {
            Self::Mainnet => false,
            Self::Testnet(params) => params.is_regtest(),
            Self::Tcash(params) => params.kind() == tcash::TcashKind::Regtest,
        }
    }

    /// Returns the [`NetworkKind`] for this network.
    pub fn kind(&self) -> NetworkKind {
        match self {
            Network::Mainnet => NetworkKind::Mainnet,
            Network::Testnet(params) if params.is_regtest() => NetworkKind::Regtest,
            Network::Testnet(_) => NetworkKind::Testnet,
            Network::Tcash(params) => match params.kind() {
                tcash::TcashKind::Mainnet => NetworkKind::TcashMainnet,
                tcash::TcashKind::Testnet => NetworkKind::TcashTestnet,
                tcash::TcashKind::Regtest => NetworkKind::TcashRegtest,
            },
        }
    }

    /// Returns [`NetworkKind::Testnet`] on Testnet and Regtest, or [`NetworkKind::Mainnet`] on Mainnet.
    /// Returns [`NetworkKind::TcashTestnet`] on TCASH Testnet and TCASH Regtest, or
    /// [`NetworkKind::TcashMainnet`] on TCASH Mainnet.
    ///
    /// This is used for transparent addresses, as the address prefix is the same on Regtest as it is on Testnet.
    pub fn t_addr_kind(&self) -> NetworkKind {
        match self {
            Network::Mainnet => NetworkKind::Mainnet,
            Network::Testnet(_) => NetworkKind::Testnet,
            Network::Tcash(params) => match params.kind() {
                tcash::TcashKind::Mainnet => NetworkKind::TcashMainnet,
                tcash::TcashKind::Testnet | tcash::TcashKind::Regtest => NetworkKind::TcashTestnet,
            },
        }
    }

    /// Returns an iterator over the Zcash Mainnet and the default Zcash Testnet.
    ///
    /// Does not include TCASH networks, see [`Network::iter_tcash`].
    pub fn iter() -> impl Iterator<Item = Self> {
        [Self::Mainnet, Self::new_default_testnet()].into_iter()
    }

    /// Returns an iterator over the TCASH networks.
    pub fn iter_tcash() -> impl Iterator<Item = Self> {
        tcash::TcashKind::iter().map(Self::new_tcash)
    }

    /// Returns true if the maximum block time rule is active for `network` and `height`.
    ///
    /// Always returns true if `network` is the Mainnet.
    /// If `network` is the Testnet, the `height` should be at least
    /// TESTNET_MAX_TIME_START_HEIGHT to return true.
    /// Returns false otherwise.
    ///
    /// Part of the consensus rules at <https://zips.z.cash/protocol/protocol.pdf#blockheader>
    pub fn is_max_block_time_enforced(&self, height: block::Height) -> bool {
        match self {
            Network::Mainnet => true,
            // TODO: Move `TESTNET_MAX_TIME_START_HEIGHT` to a field on testnet::Parameters (#8364)
            Network::Testnet(_params) => height >= super::TESTNET_MAX_TIME_START_HEIGHT,
            // The maximum block time rule is enforced from genesis on every TCASH network.
            Network::Tcash(_) => true,
        }
    }

    /// Get the default port associated to this network.
    pub fn default_port(&self) -> u16 {
        match self {
            Network::Mainnet => 8233,
            // TODO: Add a `default_port` field to `testnet::Parameters` to return here. (zcashd uses 18344 for Regtest)
            Network::Testnet(_params) => 18233,
            Network::Tcash(params) => params.kind().default_port(),
        }
    }

    /// Get the mandatory minimum checkpoint height for this network.
    ///
    /// Mandatory checkpoints are a Zebra-specific feature.
    /// If a Zcash consensus rule only applies before the mandatory checkpoint,
    /// Zebra can skip validation of that rule.
    /// This is necessary because Zebra can't fully validate the blocks prior to Canopy.
    // TODO:
    // - Support constructing pre-Canopy coinbase tx and block templates and return `Height::MAX` instead of panicking
    //   when Canopy activation height is `None` (#8434)
    pub fn mandatory_checkpoint_height(&self) -> Height {
        // Currently this is just before Canopy activation
        NetworkUpgrade::Canopy
            .activation_height(self)
            .expect("Canopy activation height must be present on all networks")
            .previous()
            .expect("Canopy activation height must be above min height")
    }

    /// Return the network name as defined in
    /// [BIP70](https://github.com/bitcoin/bips/blob/master/bip-0070.mediawiki#paymentdetailspaymentrequest)
    pub fn bip70_network_name(&self) -> String {
        self.kind().bip70_network_name()
    }

    /// Return the lowercase network name.
    pub fn lowercase_name(&self) -> String {
        self.to_string().to_ascii_lowercase()
    }

    /// Returns the network's persistent storage namespace.
    ///
    /// Mainnet, public Testnet, and Regtest retain their existing directory names.
    /// Configured Testnets include their wire magic: distinct networks must use distinct magic,
    /// even when they share a human-readable name.
    ///
    /// TCASH networks use their lowercase names, which differ from every Zcash network's.
    pub fn directory_name(&self) -> String {
        let mut name = self.lowercase_name();
        let is_configured_testnet = match self {
            Self::Mainnet | Self::Tcash(_) => false,
            Self::Testnet(params) => !params.is_regtest() && !params.is_default_testnet(),
        };
        if is_configured_testnet {
            use fmt::Write;
            write!(name, "-{:08x}", u32::from_be_bytes(self.magic().0))
                .expect("writing to a String cannot fail");
        }
        name
    }

    /// Returns `true` if this network is a testing network.
    ///
    /// Zcash Testnets and Regtest, TCASH Testnet and TCASH Regtest are testing networks.
    /// Zcash Mainnet and TCASH Mainnet are not.
    ///
    /// This must not be used to select consensus rules: TCASH test networks do not have
    /// Zcash's Testnet-only consensus rules.
    pub fn is_a_test_network(&self) -> bool {
        match self {
            Network::Mainnet => false,
            Network::Testnet(_) => true,
            Network::Tcash(params) => match params.kind() {
                tcash::TcashKind::Mainnet => false,
                tcash::TcashKind::Testnet | tcash::TcashKind::Regtest => true,
            },
        }
    }

    /// Returns the Sapling activation height for this network.
    // TODO: Return an `Option` here now that network upgrade activation heights are configurable on Regtest and custom Testnets
    pub fn sapling_activation_height(&self) -> Height {
        super::NetworkUpgrade::Sapling
            .activation_height(self)
            .expect("Sapling activation height needs to be set")
    }

    /// Returns the expected total value of the sum of all NU6.1 one-time lockbox disbursement output values for this network at
    /// the provided height.
    pub fn lockbox_disbursement_total_amount(&self, height: Height) -> Amount<NonNegative> {
        if Some(height) != NetworkUpgrade::Nu6_1.activation_height(self) {
            return Amount::zero();
        };

        match self {
            Self::Mainnet => {
                subsidy::constants::mainnet::EXPECTED_NU6_1_LOCKBOX_DISBURSEMENTS_TOTAL
            }
            Self::Testnet(params) if params.is_default_testnet() => {
                subsidy::constants::testnet::EXPECTED_NU6_1_LOCKBOX_DISBURSEMENTS_TOTAL
            }
            Self::Testnet(params) => params.lockbox_disbursement_total_amount(),
            // TCASH has no lockbox disbursements, so this is zero.
            Self::Tcash(params) => params
                .testnet_parameters()
                .lockbox_disbursement_total_amount(),
        }
    }

    /// Returns the expected NU6.1 lockbox disbursement outputs for this network at the provided height.
    pub fn lockbox_disbursements(
        &self,
        height: Height,
    ) -> Vec<(transparent::Address, Amount<NonNegative>)> {
        if Some(height) != NetworkUpgrade::Nu6_1.activation_height(self) {
            return Vec::new();
        };

        let expected_lockbox_disbursements = match self {
            Self::Mainnet => subsidy::constants::mainnet::NU6_1_LOCKBOX_DISBURSEMENTS.to_vec(),
            Self::Testnet(params) if params.is_default_testnet() => {
                subsidy::constants::testnet::NU6_1_LOCKBOX_DISBURSEMENTS.to_vec()
            }
            Self::Testnet(params) => return params.lockbox_disbursements(),
            // TCASH has no lockbox disbursements, so this is empty.
            Self::Tcash(params) => return params.testnet_parameters().lockbox_disbursements(),
        };

        expected_lockbox_disbursements
            .into_iter()
            .map(|(addr, amount)| {
                (
                    addr.parse().expect("hard-coded address must deserialize"),
                    amount,
                )
            })
            .collect()
    }

    /// Returns the height at which the soft fork that temporarily disables Orchard
    /// actions in transactions activates, if it is configured for this network.
    pub fn temporary_orchard_disabling_soft_fork_height(&self) -> Option<Height> {
        match self {
            Network::Mainnet => Some(MAINNET_TEMPORARY_ORCHARD_DISABLING_SOFT_FORK_HEIGHT),
            Network::Testnet(parameters) => {
                parameters.temporary_orchard_disabling_soft_fork_height()
            }
            // TCASH has no temporary Orchard-disabling soft fork, so this is `None`.
            Network::Tcash(parameters) => parameters
                .testnet_parameters()
                .temporary_orchard_disabling_soft_fork_height(),
        }
    }

    /// Returns whether Orchard has been temporarily disabled in transactions.
    pub fn temporary_orchard_disabling_soft_fork_active(&self, height: Height) -> bool {
        self.temporary_orchard_disabling_soft_fork_height()
            .is_some_and(|h| height >= h)
    }

    /// Returns whether Orchard is temporarily disabled in transactions at `height`.
    ///
    /// The temporary-disable soft fork is bounded above by NU6.2, which re-enables
    /// Orchard actions: once NU6.2 is active the temporary-disable rule no longer
    /// applies. On networks where NU6.2 is unscheduled this matches
    /// [`Self::temporary_orchard_disabling_soft_fork_active`].
    pub fn is_orchard_temporarily_disabled(&self, height: Height) -> bool {
        self.temporary_orchard_disabling_soft_fork_active(height)
            && NetworkUpgrade::Nu6_2
                .activation_height(self)
                .is_none_or(|nu6_2| height < nu6_2)
    }

    /// Returns whether `height` is the first height at which the soft fork that
    /// temporarily disables Orchard actions applies.
    ///
    /// This is the boundary at which the mempool must revalidate its contents, to drop
    /// any transactions containing Orchard actions that were accepted before the soft
    /// fork activated.
    pub fn is_temporary_orchard_disabling_soft_fork_activation_height(
        &self,
        height: Height,
    ) -> bool {
        self.temporary_orchard_disabling_soft_fork_height() == Some(height)
    }

    /// Returns whether the consensus rule requiring a canonically-sized Orchard proof
    /// is active at `height`.
    ///
    /// This rule activates with the network upgrade that re-enables Orchard actions
    /// (NU6.2). On networks where NU6.2 is unscheduled the rule is always inactive. It is a
    /// constricting rule, so it must stay height-gated, or it would reject historical
    /// Orchard actions mined before the soft fork that temporarily disabled them, and
    /// prevent syncing.
    pub fn orchard_canonical_proof_size_rule_active(&self, height: Height) -> bool {
        NetworkUpgrade::Nu6_2
            .activation_height(self)
            .is_some_and(|h| height >= h)
    }
}

// This is used for parsing a command-line argument for the `TipHeight` command in zebrad.
impl FromStr for Network {
    type Err = InvalidNetworkError;

    fn from_str(string: &str) -> Result<Self, Self::Err> {
        match string.to_lowercase().as_str() {
            "mainnet" => Ok(Network::Mainnet),
            "testnet" => Ok(Network::new_default_testnet()),
            "tcashmainnet" | "tcash" => Ok(Network::new_tcash_mainnet()),
            "tcashtestnet" | "tcashtest" => Ok(Network::new_tcash_testnet()),
            "tcashregtest" => Ok(Network::new_tcash_regtest()),
            _ => Err(InvalidNetworkError(string.to_owned())),
        }
    }
}

#[derive(Clone, Debug, Error)]
#[error("Invalid network: {0}")]
pub struct InvalidNetworkError(String);

impl zcash_protocol::consensus::Parameters for Network {
    fn network_type(&self) -> zcash_protocol::consensus::NetworkType {
        self.kind().into()
    }

    fn activation_height(
        &self,
        nu: zcash_protocol::consensus::NetworkUpgrade,
    ) -> Option<zcash_protocol::consensus::BlockHeight> {
        NetworkUpgrade::from(nu)
            .activation_height(self)
            .map(|Height(h)| zcash_protocol::consensus::BlockHeight::from_u32(h))
    }
}
