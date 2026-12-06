//! The wallet's view of the Zcash chain.
//!
//! [`Chain`] and [`ChainView`] are the backend-neutral interface the rest of the wallet
//! uses to read chain data. Each backend implementation lives in its own `backends/*`
//! workspace and ships as its own binary.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::ops::Range;

use futures::{future::BoxFuture, stream::BoxStream};
use nonempty::NonEmpty;
use serde::Deserialize;
use tracing::{error, info, warn};
#[cfg(not(feature = "spend-index"))]
use transparent::address::TransparentAddress;
#[cfg(feature = "spend-index")]
use transparent::bundle::OutPoint;
use zcash_client_backend::data_api::{
    TransactionStatus,
    chain::{ChainState, CommitmentTreeRoot},
};
use zcash_primitives::{
    block::{Block, BlockHash, BlockHeader},
    transaction::Transaction,
};
use zcash_protocol::{
    TxId,
    consensus::{self, BlockHeight},
};

use crate::error::{Error, ErrorKind};
use crate::fl;
use crate::network::{Network, network_upgrades};

use crate::{components::TaskHandle, config::ZalletConfig};

mod error;
pub use error::ChainError;

/// A capability for constructing the process's chain backend.
///
/// Implemented by a unit struct in each backend module. The selected factory is
/// registered at boot and consumed through a dyn-safe runtime boundary;
/// everything downstream of construction is statically dispatched over [`Chain`].
pub trait ChainFactory: Send + Sync + 'static {
    /// The concrete chain backend this factory constructs.
    type Chain: Chain;

    /// Which backend this factory provides, as named by the config file's top-level
    /// `backend` key.
    ///
    /// Must be a valid backend name (nonempty, lowercase alphanumeric plus hyphens),
    /// and by convention matches the `zallet-<NAME>` binary that ships the backend.
    const NAME: &'static str;

    /// Connects to and structurally admits the chain-data source described by `config`,
    /// returning the backend handle and the task driving its indexer.
    ///
    /// `Ok` guarantees that backend-specific discovery has found every service and
    /// capability required to implement this binary's complete [`Chain`] contract.
    /// Factories must reject a partially usable composition with an initialization error.
    /// This admission guarantee covers the composed service shape, not perpetual runtime
    /// availability; individual chain operations can still fail. Consensus compatibility
    /// is checked separately after construction.
    fn build(
        &self,
        config: &ZalletConfig,
    ) -> impl Future<Output = Result<(Self::Chain, TaskHandle), Error>> + Send;
}

/// The dyn-safe boundary through which commands reach the registered chain backend.
///
/// The blanket impl over [`ChainFactory`] encloses the whole chain-dependent tail of
/// each command, so the concrete [`Chain`] type never crosses this boundary — type
/// erasure costs one virtual call per command invocation.
pub trait ChainRuntime: Send + Sync {
    /// Which backend this runtime provides, as named by the config file's top-level
    /// `backend` key.
    fn backend_name(&self) -> &'static str;

    /// Runs the chain-dependent body of `zallet start`.
    fn run_start(&self) -> BoxFuture<'_, Result<(), Error>>;

    /// Runs the chain-dependent body of `zallet migrate-zcashd-wallet`.
    ///
    /// The command type is crate-private on purpose: this method exists for the
    /// command layer inside this crate, and backend crates only ever *implement* it
    /// (via the blanket impl), never call it.
    #[cfg(all(zallet_build = "wallet", feature = "zcashd-import"))]
    #[allow(private_interfaces)]
    fn run_migrate_zcashd_wallet<'a>(
        &'a self,
        cmd: &'a crate::cli::MigrateZcashdWalletCmd,
    ) -> BoxFuture<'a, Result<(), Error>>;

    /// Runs the chain-dependent body of `zallet import-address`.
    ///
    /// The command type is crate-private for the same reason as
    /// [`Self::run_migrate_zcashd_wallet`]'s.
    #[cfg(all(zallet_build = "wallet", feature = "transparent-key-import"))]
    #[allow(private_interfaces)]
    fn run_import_address<'a>(
        &'a self,
        cmd: &'a crate::cli::ImportAddressCmd,
    ) -> BoxFuture<'a, Result<(), Error>>;
}

impl<F: ChainFactory> ChainRuntime for F {
    fn backend_name(&self) -> &'static str {
        F::NAME
    }

    fn run_start(&self) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(crate::cli::StartCmd::run_with(self))
    }

    #[cfg(all(zallet_build = "wallet", feature = "zcashd-import"))]
    #[allow(private_interfaces)]
    fn run_migrate_zcashd_wallet<'a>(
        &'a self,
        cmd: &'a crate::cli::MigrateZcashdWalletCmd,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(cmd.run_with(self))
    }

    #[cfg(all(zallet_build = "wallet", feature = "transparent-key-import"))]
    #[allow(private_interfaces)]
    fn run_import_address<'a>(
        &'a self,
        cmd: &'a crate::cli::ImportAddressCmd,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(cmd.run_with(self))
    }
}

/// A handle to a source of Zcash chain data.
///
/// Cheap to clone; clones share the underlying source.
pub trait Chain: Clone + Send + Sync + 'static {
    /// A consistent, reorg-immune view of the chain captured by [`Chain::snapshot`].
    type View: ChainView;

    /// The network this backend follows, used to look up the activation heights this
    /// build of Zallet expects when checking consensus compatibility.
    fn params(&self) -> &Network;

    /// The network upgrades the backing full node reports, in backend-neutral form.
    ///
    /// Consumed by `check_consensus_compatibility` to confirm the node’s consensus
    /// rules are compatible with this build of Zallet.
    fn reported_upgrades(&self)
    -> impl Future<Output = Result<Vec<ReportedUpgrade>, Error>> + Send;

    /// The chain name the backing full node reports (`getblockchaininfo.chain`: `main`,
    /// `test`, `regtest`, `tcash`, `tcashtest` or `tcashregtest`).
    ///
    /// TCASH (PLAN-PHASE4 FA-14): consumed by `check_consensus_compatibility`, because the
    /// three TCASH networks report identical upgrade schedules.
    fn reported_chain_name(&self) -> impl Future<Output = Result<String, Error>> + Send;

    /// The hash of the genesis block of the wallet's network, as this build's chain
    /// parameters define it, if the backend knows it.
    fn expected_genesis_hash(&self) -> Option<BlockHash>;

    /// The hash of the backing full node's block at height 0 (`getblockhash 0`).
    fn reported_genesis_hash(&self) -> impl Future<Output = Result<BlockHash, Error>> + Send;

    /// Broadcasts a transaction to the network's mempool.
    fn broadcast_transaction(
        &self,
        tx: &Transaction,
    ) -> impl Future<Output = Result<(), ChainError>> + Send;

    /// Returns the ids of the transactions in the backing node's mempool now.
    ///
    /// Unlike [`ChainView`] reads this is not tied to a snapshot: the mempool changes
    /// independently of the chain tip.
    fn mempool_txids(&self) -> impl Future<Output = Result<HashSet<TxId>, ChainError>> + Send;

    /// TCASH WR3-1, WR3-6: the height of the backing node's live best-chain tip, if that chain
    /// holds `block`, asked of the node now rather than through a [`ChainView`]; `None` if it
    /// doesn't.
    ///
    /// A backend can serve views that lag the node it follows (the zebra backend rebuilds the
    /// node's newest blocks locally after it starts). When a view's tip is below the wallet's,
    /// this tells a view still catching up with a node that has the wallet's blocks apart from
    /// a node that really is behind the wallet, and says how far ahead of the wallet the node
    /// is. The default answers `None`, for a backend whose views are the node's live state.
    fn node_tip_holding(
        &self,
        block: ChainBlock,
    ) -> impl Future<Output = Result<Option<BlockHeight>, ChainError>> + Send {
        let _ = block;
        async { Ok(None) }
    }

    /// Returns the Sapling note commitment subtree roots, in index order.
    fn get_sapling_subtree_roots(
        &self,
    ) -> impl Future<Output = Result<Vec<CommitmentTreeRoot<sapling::Node>>, ChainError>> + Send;

    /// Returns the Orchard note commitment subtree roots, in index order.
    fn get_orchard_subtree_roots(
        &self,
    ) -> impl Future<
        Output = Result<Vec<CommitmentTreeRoot<orchard::tree::MerkleHashOrchard>>, ChainError>,
    > + Send;

    /// Returns the Ironwood note commitment subtree roots, in index order.
    ///
    /// Ironwood (NU6.3) shares the Orchard commitment tree's node type. These roots are
    /// required for received Ironwood notes to become spendable: without them the
    /// Ironwood tree never stabilizes and notes stay pending.
    fn get_ironwood_subtree_roots(
        &self,
    ) -> impl Future<
        Output = Result<Vec<CommitmentTreeRoot<orchard::tree::MerkleHashOrchard>>, ChainError>,
    > + Send;

    /// Captures a consistent view of the chain as of the current tip.
    ///
    /// Every read through the returned [`ChainView`] reflects one fixed chain history for
    /// the lifetime of the view, regardless of reorgs or new blocks observed afterward.
    fn snapshot(&self) -> impl Future<Output = Result<Self::View, ChainError>> + Send;
}

/// The status of a network upgrade as reported by a backing full node.
///
/// This is the neutral representation every backend produces. The `zebra` backend
/// deserializes the node’s `getblockchaininfo` status string directly into it. The
/// `Deserialize` encoding is the lowercase status string the node reports (`"active"`,
/// `"pending"`, `"disabled"`).
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpgradeStatus {
    /// The upgrade has activated on the node’s chain.
    Active,
    /// The upgrade is scheduled but has not yet activated.
    Pending,
    /// The upgrade has no activation height on the node’s network.
    Disabled,
}

/// A network upgrade reported by a backing full node, in a backend-neutral form.
///
/// Each [`Chain`] backend converts its own representation into this so that the
/// consensus-compatibility check (`check_consensus_compatibility`) is backend-neutral.
#[derive(Clone)]
pub struct ReportedUpgrade {
    branch_id: u32,
    name: String,
    activation_height: u32,
    status: UpgradeStatus,
}

impl ReportedUpgrade {
    /// Records a network upgrade as reported by the backing full node.
    ///
    /// The `activation_height` is ignored when `status` is [`UpgradeStatus::Disabled`],
    /// since a disabled upgrade never activates.
    pub fn new(
        branch_id: u32,
        name: String,
        activation_height: u32,
        status: UpgradeStatus,
    ) -> Self {
        Self {
            branch_id,
            name,
            activation_height,
            status,
        }
    }

    /// The consensus branch ID the node reports for this upgrade.
    pub fn branch_id(&self) -> u32 {
        self.branch_id
    }

    /// The node’s name for the upgrade, used for diagnostics only.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The activation height the node reports.
    pub fn activation_height(&self) -> u32 {
        self.activation_height
    }

    /// Whether the node treats the upgrade as active, pending, or disabled.
    pub fn status(&self) -> UpgradeStatus {
        self.status
    }
}

/// A way in which the backing full node’s consensus rules are incompatible with this
/// build of Zallet, such that Zallet could not maintain a correct view of the chain.
enum Incompatibility {
    /// The full node follows a network upgrade whose consensus branch ID this build of
    /// Zallet does not recognize, and so cannot interpret.
    UnknownUpgrade {
        /// The consensus branch ID reported by the full node.
        branch_id: u32,
        /// The full node’s name for the upgrade, used for diagnostics only.
        name: String,
        /// The height at which the full node activates this upgrade — the point past which
        /// this build can no longer interpret the chain.
        activation_height: u32,
    },
    /// The full node and this build of Zallet both recognize the upgrade’s consensus
    /// branch ID, but disagree about the height at which it activates, and so about
    /// where its consensus rules take effect.
    ActivationHeightMismatch {
        /// The recognized consensus branch ID.
        branch_id: u32,
        /// The full node’s name for the upgrade, used for diagnostics only.
        name: String,
        /// The activation height this build of Zallet expects, or `None` if it treats
        /// the upgrade as not scheduled on this network.
        expected: Option<u32>,
        /// The activation height the full node reports, or `None` if the full node
        /// treats the upgrade as disabled on this network.
        node: Option<u32>,
        /// The height at which the two sides’ rules first diverge: the earlier of `expected`
        /// and `node`.
        divergence_height: u32,
    },
}

impl Incompatibility {
    /// The height at or after which this build’s interpretation of the chain could diverge
    /// from the full node’s. The wallet can operate correctly below this height.
    fn divergence_height(&self) -> u32 {
        match self {
            Self::UnknownUpgrade {
                activation_height, ..
            } => *activation_height,
            Self::ActivationHeightMismatch {
                divergence_height, ..
            } => *divergence_height,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::UnknownUpgrade {
                branch_id,
                name,
                activation_height,
            } => format!(
                "{name} (branch ID {branch_id:08x}, unrecognized, activates at height {activation_height})"
            ),
            Self::ActivationHeightMismatch {
                branch_id,
                name,
                expected,
                node,
                ..
            } => {
                let side = |height: &Option<u32>| match height {
                    Some(height) => format!("activates it at height {height}"),
                    None => "does not schedule it".to_string(),
                };
                format!(
                    "{name} (branch ID {branch_id:08x}): full node {}, but this Zallet build {}",
                    side(node),
                    side(expected),
                )
            }
        }
    }
}

/// Identifies the ways in which the consensus rules of the backing full node and this build
/// of Zallet are incompatible on `params`’s network.
///
/// Every consensus branch ID either side knows about is examined once: the union of the
/// upgrades the node reports and the upgrades this build schedules on `params`'s chain
/// ([`network_upgrades`]: every Zcash upgrade on Zcash networks, and only `TcashPq` on TCASH
/// networks, matching what a TCASH full node reports).
/// For each, [`branch_incompatibility`] compares the node’s activation height against this
/// build’s. An upgrade neither side schedules never takes effect, so it is not flagged;
/// otherwise the sides diverge when they disagree about where — or whether — it activates.
fn detect_incompatibilities<P: consensus::Parameters>(
    params: &P,
    upgrades: &[ReportedUpgrade],
) -> Vec<Incompatibility> {
    // Index the node’s reported upgrades by consensus branch ID.
    let reported: HashMap<u32, &ReportedUpgrade> =
        upgrades.iter().map(|u| (u.branch_id, u)).collect();

    // Examine every branch ID either side knows about. Collecting into a `BTreeSet` dedups
    // the overlap (an upgrade both sides know) and gives a deterministic order.
    let ours = network_upgrades(params.network_type().chain())
        .iter()
        .map(|branch| u32::from(*branch));
    reported
        .keys()
        .copied()
        .chain(ours)
        .collect::<BTreeSet<u32>>()
        .into_iter()
        .filter_map(|branch_id| {
            branch_incompatibility(params, branch_id, reported.get(&branch_id).copied())
        })
        .collect()
}

/// The height at which this build activates `branch` on `params`'s network, or `None` if it
/// does not schedule it.
///
/// Network upgrades form an ordered chain in which each upgrade implies every earlier one, so
/// a branch is in effect from the earliest activation height of itself or any later upgrade
/// in [`network_upgrades`] for `params`'s chain. A branch with no activation height of its own is never taken to
/// activate at genesis: it activates only at the height of a subsequent upgrade that is
/// scheduled, as a full node resolves an omitted upgrade, and is unscheduled if no subsequent
/// upgrade is scheduled either. Sprout, which has no network upgrade of its own, precedes
/// every upgrade in the chain.
///
/// This is the upgrade's activation height, which is what a full node reports, rather than
/// the start of its consensus epoch from [`consensus::BranchId::height_bounds`]. The two
/// differ when several upgrades activate at the same height, as on a regtest network that
/// activates every upgrade at height 1: each earlier upgrade then has an empty epoch, which
/// `height_bounds` reports as never in effect even though the upgrade is still scheduled.
fn scheduled_activation_height<P: consensus::Parameters>(
    params: &P,
    branch: consensus::BranchId,
) -> Option<u32> {
    let own_height = |branch: consensus::BranchId| {
        branch
            .network_upgrade()
            .and_then(|upgrade| params.activation_height(upgrade))
    };

    let upgrades = network_upgrades(params.network_type().chain());

    // The branch itself and every upgrade after it, in activation order.
    let from_branch = match upgrades.iter().position(|&known| known == branch) {
        Some(index) => &upgrades[index..],
        None if branch == consensus::BranchId::Sprout => upgrades,
        // An upgrade this build does not order cannot be implied by a later one.
        None => return own_height(branch).map(u32::from),
    };

    from_branch
        .iter()
        .filter_map(|&upgrade| own_height(upgrade))
        .min()
        .map(u32::from)
}

/// Compares one consensus branch ID between the node — which reports it as `reported`, or not
/// at all (`None`) — and this build, yielding an [`Incompatibility`] if their rules diverge.
///
/// An upgrade with no activation height on a side is treated as not scheduled there:
/// [`UpgradeStatus::Disabled`] (or simply unreported) on the node, or a `None` from
/// [`scheduled_activation_height`] on our side.
fn branch_incompatibility<P: consensus::Parameters>(
    params: &P,
    branch_id: u32,
    reported: Option<&ReportedUpgrade>,
) -> Option<Incompatibility> {
    // The height at which the full node switches to this upgrade’s consensus rules, or `None`
    // if it does not schedule the upgrade (disabled, or not reported at all).
    let node = reported.and_then(|upgrade| match upgrade.status {
        UpgradeStatus::Disabled => None,
        UpgradeStatus::Active | UpgradeStatus::Pending => Some(upgrade.activation_height),
    });

    // TCASH (PLAN-PHASE4 ZL3): a branch ID is recognized only on its own chain. On TCASH that
    // is TCASH's NU7 and `TcashPq` (and Sprout); a TCASH node reports nothing else (P11), so a
    // Zcash branch ID reported to a TCASH wallet, Zcash's NU7 included, is treated as an
    // unknown upgrade, and a TCASH branch ID reported to a Zcash wallet likewise.
    let chain = params.network_type().chain();
    let recognized = consensus::BranchId::try_from(branch_id)
        .ok()
        .filter(|branch| {
            branch
                .chain()
                .is_none_or(|branch_chain| branch_chain == chain)
        });

    match recognized {
        // We recognize this branch ID, so we know which consensus rules it selects. Verify
        // that we also agree on where they take effect.
        Some(branch) => {
            let expected = scheduled_activation_height(params, branch);
            // Divergence begins at the earlier of the two scheduled heights.
            match (expected, node) {
                (Some(expected), Some(node)) if expected == node => None,
                (Some(expected), Some(node)) => Some(expected.min(node)),
                (Some(height), None) => Some(height),
                (None, mheight) => mheight,
            }
            .map(
                |divergence_height| Incompatibility::ActivationHeightMismatch {
                    branch_id,
                    // The node’s name for the upgrade if it reported one, else our own.
                    name: reported.map_or_else(|| format!("{branch:?}"), |u| u.name.clone()),
                    expected,
                    node,
                    divergence_height,
                },
            )
        }
        // We cannot interpret this branch ID at all. Flag it unless the node leaves it
        // disabled/unreported, in which case it never takes effect here. (An unrecognized
        // branch is never one this build schedules, so the node always named it.)
        None => node.map(|activation_height| Incompatibility::UnknownUpgrade {
            branch_id,
            name: reported.map_or_else(String::new, |u| u.name.clone()),
            activation_height,
        }),
    }
}

/// What `check_consensus_compatibility` should do about the detected incompatibilities,
/// given the node’s current tip. There is no “compatible” variant: [`classify`] is only
/// reached once at least one incompatibility exists, so compatibility is handled by its
/// caller before classification.
enum Decision {
    /// At least one incompatibility has already taken effect (its divergence height is at or
    /// below the current tip), so this build cannot be trusted: refuse to start.
    Diverged(Vec<Incompatibility>),
    /// All incompatibilities are still in the future. Warn, run normally, and shut down once
    /// the chain reaches `height` (the earliest divergence).
    Pending {
        height: u32,
        upgrades: Vec<Incompatibility>,
    },
}

/// Classifies `incompatibilities` against the node’s current `tip` height. An incompatibility
/// whose divergence height is at or below the tip has already taken effect. The input is
/// [`NonEmpty`] because there is nothing to classify when no incompatibilities were detected.
fn classify(incompatibilities: NonEmpty<Incompatibility>, tip: u32) -> Decision {
    // The earliest divergence height across all incompatibilities.
    let earliest = incompatibilities
        .minimum_by_key(|i| i.divergence_height())
        .divergence_height();

    // Anything whose divergence height is at or below the tip has already taken effect.
    let (active, pending): (Vec<_>, Vec<_>) = incompatibilities
        .into_iter()
        .partition(|i| i.divergence_height() <= tip);

    if active.is_empty() {
        // Nothing has diverged yet, so `pending` holds every incompatibility and `earliest`
        // is their earliest divergence: run normally and shut down once the chain reaches it.
        Decision::Pending {
            height: earliest,
            upgrades: pending,
        }
    } else {
        Decision::Diverged(active)
    }
}

/// TCASH (PLAN-PHASE4 FA-14): refuses a node on another TCASH network.
///
/// All three TCASH networks report the same upgrade schedule (only NU7, at height 1), so the
/// upgrade comparison cannot tell them apart; the node's chain name must equal the wallet's
/// network name instead. Zcash networks keep upstream behaviour (no chain-name check): their
/// activation heights already differ.
fn check_chain_name(params: &Network, node_chain: &str) -> Result<(), Error> {
    use consensus::Parameters as _;

    match params.network_type().chain() {
        consensus::Chain::Zcash => Ok(()),
        consensus::Chain::Tcash => {
            let expected = crate::network::kind::type_to_str(&params.network_type());
            if node_chain == expected {
                Ok(())
            } else {
                error!(
                    "Backing full node is on chain '{node_chain}', but this wallet is for \
                     '{expected}'"
                );
                Err(ErrorKind::Init
                    .context(format!(
                        "The backing full node is on chain '{node_chain}', but this wallet is \
                         configured for '{expected}'. Point [indexer] at a node on '{expected}'."
                    ))
                    .into())
            }
        }
    }
}

/// TCASH WR1: refuses a node whose genesis block is not the one this build's chain
/// parameters define: the node and the wallet were built for different chains (for example a
/// network reset between their builds). Upstream did not check, and such a wallet started and
/// sat at block 0. A wallet bug fix on every network; a backend that cannot say which genesis
/// block it expects (`expected` is `None`) is not checked.
fn check_genesis(
    params: &Network,
    expected: Option<BlockHash>,
    reported: BlockHash,
) -> Result<(), Error> {
    use consensus::Parameters as _;

    match expected {
        Some(expected) if expected != reported => {
            let network = crate::network::kind::type_to_str(&params.network_type());
            error!(
                "Backing full node's genesis block is {reported}, but this wallet's '{network}' \
                 parameters expect {expected}"
            );
            Err(ErrorKind::Init
                .context(format!(
                    "The backing full node's genesis block is {reported}, but this wallet's \
                     '{network}' chain parameters expect {expected}. The node and the wallet \
                     were built for different chains (for example before and after a network \
                     reset): use a wallet built from the same release as the node."
                ))
                .into())
        }
        Some(_) | None => Ok(()),
    }
}

/// Checks whether `chain`’s backing full node follows consensus rules compatible with this
/// build of Zallet.
///
/// * Returns `Err` (refusing startup) if any incompatibility has already taken effect on the
///   node’s current chain.
/// * Returns `Ok(Some(height))` if the only incompatibilities are still in the future: the
///   caller should run normally but shut down once the chain reaches `height`.
/// * Returns `Ok(None)` if the node is fully compatible.
pub(crate) async fn check_consensus_compatibility(
    chain: &impl Chain,
) -> Result<Option<BlockHeight>, Error> {
    check_chain_name(chain.params(), &chain.reported_chain_name().await?)?;
    check_genesis(
        chain.params(),
        chain.expected_genesis_hash(),
        chain.reported_genesis_hash().await?,
    )?;

    let upgrades = chain.reported_upgrades().await?;
    let Some(incompatibilities) =
        NonEmpty::from_vec(detect_incompatibilities(chain.params(), &upgrades))
    else {
        info!("Backing full node consensus rules are compatible with this Zallet build");
        return Ok(None);
    };

    // Classify against the node’s current tip: anything at or below it has already diverged.
    let tip = u32::from(chain.snapshot().await?.tip().await?.height);
    let describe = |upgrades: &[Incompatibility]| {
        upgrades
            .iter()
            .map(Incompatibility::describe)
            .collect::<Vec<_>>()
            .join(", ")
    };

    match classify(incompatibilities, tip) {
        Decision::Diverged(active) => {
            let upgrades = describe(&active);
            error!("Backing full node follows incompatible consensus rules: {upgrades}");
            Err(ErrorKind::Init
                .context(fl!("err-init-incompatible-consensus", upgrades = upgrades))
                .into())
        }
        Decision::Pending { height, upgrades } => {
            let upgrades = describe(&upgrades);
            warn!(
                "{}",
                fl!(
                    "warn-init-pending-incompatible-consensus",
                    upgrades = upgrades,
                    height = height
                )
            );
            Ok(Some(BlockHeight::from_u32(height)))
        }
    }
}

/// A shielded pool with a note commitment tree that [`ChainView::tree_state_as_of`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreePool {
    /// The Sapling pool, active from the Sapling network upgrade.
    Sapling,
    /// The Orchard pool, active from NU5.
    Orchard,
    /// The Ironwood pool, active from NU6.3. Shares the Orchard tree's shape.
    Ironwood,
}

impl TreePool {
    /// The network upgrade that activates this pool. Before it, the pool's note commitment
    /// tree is empty and validators legitimately report no tree at all.
    fn activated_by(self) -> consensus::NetworkUpgrade {
        match self {
            TreePool::Sapling => consensus::NetworkUpgrade::Sapling,
            TreePool::Orchard => consensus::NetworkUpgrade::Nu5,
            TreePool::Ironwood => consensus::NetworkUpgrade::Nu6_3,
        }
    }
}

impl fmt::Display for TreePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TreePool::Sapling => write!(f, "Sapling"),
            TreePool::Orchard => write!(f, "Orchard"),
            TreePool::Ironwood => write!(f, "Ironwood"),
        }
    }
}

/// Whether a validator reporting *no* note commitment tree for `pool` at `height` legitimately
/// means "the empty tree", rather than "I could not read it".
///
/// A validator has no tree to report for heights before the pool activates, so there the empty
/// tree is the correct answer. From activation onward a missing tree is an invariant violation
/// — corruption, an interrupted format upgrade, or a block the validator cannot resolve — and
/// substituting an empty frontier silently corrupts the wallet's shardtree (see
/// [`ChainView::tree_state_as_of`]). `zebra-state` takes the same position internally, treating
/// a missing post-activation tree as a panic rather than masking it.
///
/// Note this is deliberately a question about an *absent* tree, not an empty one: a tree that is
/// present but empty is perfectly legitimate just after activation, and on networks where the
/// pool has activated but no notes have been created yet.
///
/// Returns `true` when the pool has not activated at `height`, including on networks where the
/// activating upgrade is not scheduled at all.
pub fn empty_tree_is_legitimate(params: &Network, pool: TreePool, height: BlockHeight) -> bool {
    use consensus::Parameters as _;

    // Not scheduled at all, or scheduled above `height`: either way the pool is inactive here.
    params
        .activation_height(pool.activated_by())
        .is_none_or(|activation| height < activation)
}

/// A consistent, reorg-immune view of the chain as of a fixed tip.
///
/// A sequence of reads through one `ChainView` is mutually consistent.
pub trait ChainView: Clone + Send + Sync + 'static {
    /// Returns this view's chain tip.
    fn tip(&self) -> impl Future<Output = Result<ChainBlock, ChainError>> + Send;

    /// Returns the most recent entry of the caller-supplied block [`BlockLocator`] that
    /// lies on this view's best chain — the fork point — or `None` if no locator entry is
    /// on the best chain.
    fn find_fork_point(
        &self,
        locator: &BlockLocator,
    ) -> impl Future<Output = Result<Option<ChainBlock>, ChainError>> + Send;

    /// Returns the final note commitment tree state for each shielded pool as of `height`,
    /// or `None` if `height` is above this view's tip.
    ///
    /// # Correctness
    ///
    /// The frontiers in the returned [`ChainState`] are the wallet's *only* protection
    /// against note commitment tree corruption. `put_blocks` appears to validate them, but
    /// in Zallet's usage that check is circular: the scanned block's final tree size is
    /// derived from the same [`ChainState`] the check compares it against (Zallet builds
    /// `BlockMetadata` from `from_state`, and `scanning::full::scan_block` derives
    /// `*_final_tree_size` from that metadata). A wrong frontier of *any* size — including
    /// an empty one — is therefore committed to the wallet's shardtree without complaint,
    /// and only surfaces later as a `Conflict` when a correct frontier disagrees with it.
    /// By then the wallet is unrecoverable without a manual rewind.
    ///
    /// Implementations must therefore never substitute a placeholder frontier for one they
    /// could not read. Use [`empty_tree_is_legitimate`] to distinguish "this pool was not
    /// active yet, so the empty tree is the right answer" from "I could not read this
    /// tree", and report the latter as [`ChainError::Unavailable`] so the sync engine
    /// retries instead of corrupting the wallet.
    fn tree_state_as_of(
        &self,
        height: BlockHeight,
    ) -> impl Future<Output = Result<Option<ChainState>, ChainError>> + Send;

    /// Returns the block header at `height`, or `None` if above this view's tip.
    fn get_block_header(
        &self,
        height: BlockHeight,
    ) -> impl Future<Output = Result<Option<BlockHeader>, ChainError>> + Send;

    /// Returns the block at `height`, or `None` if above this view's tip.
    fn get_block(
        &self,
        height: BlockHeight,
    ) -> impl Future<Output = Result<Option<Block>, ChainError>> + Send;

    /// Streams blocks from `start` to this view's tip, inclusive.
    fn stream_blocks_to_tip(&self, start: BlockHeight) -> BoxStream<'_, Result<Block, ChainError>>;

    /// Streams blocks over `range`.
    fn stream_blocks(&self, range: &Range<BlockHeight>)
    -> BoxStream<'_, Result<Block, ChainError>>;

    /// Streams the current mempool. The stream ends when this view's tip changes.
    ///
    /// Returns `None` if the tip has already changed since the view was captured.
    /// Errors encountered while acquiring the stream are returned by the outer result;
    /// errors encountered while consuming it are yielded as stream items. A cleanly
    /// completed stream is the signal that the view's tip changed.
    fn get_mempool_stream(
        &self,
    ) -> impl Future<
        Output = Result<Option<BoxStream<'_, Result<Transaction, ChainError>>>, ChainError>,
    > + Send;

    /// Returns the transaction with the given txid, if known.
    fn get_transaction(
        &self,
        txid: TxId,
    ) -> impl Future<Output = Result<Option<ChainTx>, ChainError>> + Send;

    /// Returns the current status of the given transaction.
    fn get_transaction_status(
        &self,
        txid: TxId,
    ) -> impl Future<Output = Result<TransactionStatus, ChainError>> + Send;

    /// Returns the spend status of the transparent output `outpoint` on this view's chain.
    ///
    /// Spentness is authoritative (taken from the node's UTXO set); a per-outpoint spend index
    /// is used only to resolve the spending transaction. A spent output whose spender cannot yet
    /// be resolved is reported as [`SpendStatus::SpentSpenderUnknown`] so the caller retries
    /// rather than concluding the output is unspent (see ZcashFoundation/zebra#10806).
    #[cfg(feature = "spend-index")]
    fn outpoint_spend_status(
        &self,
        outpoint: &OutPoint,
    ) -> impl Future<Output = Result<SpendStatus, ChainError>> + Send;

    /// Returns the outpoints `(txid, output_index)` currently unspent at `address` on this
    /// view's chain, used (without a per-outpoint spend index) to cheaply decide whether any of
    /// the wallet's tracked outputs at the address have been spent.
    #[cfg(not(feature = "spend-index"))]
    fn get_address_unspent_outpoints(
        &self,
        address: &TransparentAddress,
    ) -> impl Future<Output = Result<Vec<(TxId, u32)>, ChainError>> + Send;

    /// Returns the txids of transactions involving `address` mined within `range`
    /// (start inclusive, end exclusive), used to recover the spending transaction once a missed
    /// spend has been detected on a backend without a per-outpoint spend index.
    #[cfg(not(feature = "spend-index"))]
    fn get_address_tx_ids(
        &self,
        address: &TransparentAddress,
        range: Range<BlockHeight>,
    ) -> impl Future<Output = Result<Vec<TxId>, ChainError>> + Send;

    /// Returns the height of the given block if it is on this view's main chain.
    ///
    /// Gated to the `zcashd-import` migration: its only caller resolves block hashes to
    /// heights for transactions imported from a `zcashd` wallet, so backends need not
    /// implement it in builds that cannot perform that import.
    #[cfg(all(zallet_build = "wallet", feature = "zcashd-import"))]
    fn block_height(
        &self,
        hash: &BlockHash,
    ) -> impl Future<Output = Result<Option<BlockHeight>, ChainError>> + Send;
}

/// A block's height and hash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChainBlock {
    height: BlockHeight,
    hash: BlockHash,
}

impl ChainBlock {
    /// Pairs a block's height with its hash.
    pub fn new(height: BlockHeight, hash: BlockHash) -> Self {
        Self { height, hash }
    }

    /// The block's height.
    pub fn height(&self) -> BlockHeight {
        self.height
    }

    /// The block's hash.
    pub fn hash(&self) -> BlockHash {
        self.hash
    }
}

/// An ordered list of a caller's own block hashes, highest chain height first, used to
/// locate where the caller's chain diverges from a backend's best chain (see
/// [`ChainView::find_fork_point`]).
pub struct BlockLocator(Vec<BlockHash>);

impl BlockLocator {
    /// Builds a locator from the caller's known blocks, highest height first.
    ///
    /// # Panics
    ///
    /// Panics unless `blocks` are in strictly-decreasing height order. This is a
    /// construction invariant, not input validation: a locator must list blocks from the
    /// chain tip downward so that fork-point detection returns the *highest* shared block,
    /// and the only producer builds it from its own contiguous history — so a violation is
    /// always a programming error, caught here rather than surfacing as a silently wrong
    /// fork point.
    pub fn from_blocks(blocks: impl IntoIterator<Item = ChainBlock>) -> Self {
        let mut hashes = Vec::new();
        let mut prev_height: Option<BlockHeight> = None;
        for block in blocks {
            if let Some(prev) = prev_height {
                assert!(
                    block.height < prev,
                    "block locator heights must strictly decrease, but {} follows {}",
                    block.height,
                    prev,
                );
            }
            prev_height = Some(block.height);
            hashes.push(block.hash);
        }
        Self(hashes)
    }

    /// The locator's block hashes, highest chain height first.
    pub fn hashes(&self) -> &[BlockHash] {
        &self.0
    }
}

/// A transaction together with the chain metadata the wallet needs to ingest it.
pub struct ChainTx {
    inner: Transaction,
    raw: Vec<u8>,
    block_hash: Option<BlockHash>,
    mined_height: Option<BlockHeight>,
    block_time: Option<u32>,
}

impl ChainTx {
    /// Combines a transaction with the chain metadata a backend knows about it.
    ///
    /// The metadata options are deliberately independent, reflecting the three states a
    /// backend reports: mined in the best chain (all `Some`), mined in a side chain
    /// (`block_hash` alone may be `Some`), or in the mempool (all `None`).
    pub fn new(
        inner: Transaction,
        raw: Vec<u8>,
        block_hash: Option<BlockHash>,
        mined_height: Option<BlockHeight>,
        block_time: Option<u32>,
    ) -> Self {
        Self {
            inner,
            raw,
            block_hash,
            mined_height,
            block_time,
        }
    }

    /// The parsed transaction.
    pub fn inner(&self) -> &Transaction {
        &self.inner
    }

    /// The transaction's raw serialized bytes.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// The hash of the block containing the transaction, if mined.
    pub fn block_hash(&self) -> Option<BlockHash> {
        self.block_hash
    }

    /// The height of the block containing the transaction, if mined.
    pub fn mined_height(&self) -> Option<BlockHeight> {
        self.mined_height
    }

    /// The timestamp of the block containing the transaction, if mined.
    pub fn block_time(&self) -> Option<u32> {
        self.block_time
    }

    /// Splits the transaction from its raw bytes, for consumers that need ownership.
    pub fn into_parts(self) -> (Transaction, Vec<u8>) {
        (self.inner, self.raw)
    }
}

/// The spend status of a transparent output, as reported by [`ChainView::outpoint_spend_status`].
#[cfg(feature = "spend-index")]
pub enum SpendStatus {
    /// The output is unspent on this view's chain.
    Unspent,
    /// The output was spent by the transaction with this txid.
    SpentBy(TxId),
    /// The output is spent, but the spending transaction cannot yet be resolved (e.g. the
    /// backend's spend index has not finished building); the caller should retry later.
    SpentSpenderUnknown,
}

#[cfg(test)]
pub(crate) use tests::{MockBlocks, MockChain, MockNode};

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::ops::Range;
    use std::sync::{Arc, Mutex};

    use futures::{
        StreamExt as _,
        stream::{self, BoxStream},
    };
    use proptest::prelude::*;
    use zcash_client_backend::data_api::{
        TransactionStatus,
        chain::{ChainState, CommitmentTreeRoot},
    };
    use zcash_primitives::{
        block::{Block, BlockHash, BlockHeader},
        transaction::Transaction,
    };
    use zcash_protocol::{
        TxId,
        consensus::{BlockHeight, BranchId, Network, NetworkType},
    };

    use crate::network::RegTestNuParam;

    #[cfg(feature = "spend-index")]
    use super::SpendStatus;
    use super::{
        BlockLocator, Chain, ChainBlock, ChainError, ChainTx, ChainView, Decision, Error,
        Incompatibility, NonEmpty, ReportedUpgrade, UpgradeStatus, branch_incompatibility,
        check_consensus_compatibility, classify, detect_incompatibilities,
        scheduled_activation_height,
    };
    #[cfg(not(feature = "spend-index"))]
    use transparent::address::TransparentAddress;
    #[cfg(feature = "spend-index")]
    use transparent::bundle::OutPoint;

    /// A trivial in-memory [`ChainView`], proving the trait is implementable without a live
    /// node and locking the contract.
    #[derive(Clone)]
    pub(crate) struct MockChainView {
        tip: ChainBlock,
        /// The node whose transaction statuses the view reports, if any.
        node: Option<Arc<MockNode>>,
        /// The blocks the view serves, if any ([`MockChain::with_blocks`]).
        blocks: Option<Arc<MockBlocks>>,
    }

    /// A chain of blocks, each holding only its coinbase transaction (no shielded or PQ3 data,
    /// so every note commitment tree stays empty), that a [`MockChain`] serves so that the
    /// wallet can scan them (TCASH WR4).
    pub(crate) struct MockBlocks {
        params: super::Network,
        /// The hash and the serialized block at each height (for genesis, only its header:
        /// `Block::read` does not parse a genesis block, and the wallet never scans one).
        blocks: Vec<(BlockHash, Vec<u8>)>,
    }

    impl MockBlocks {
        /// The blocks from genesis to `tip`, on `params`'s network (a TCASH one: the coinbase
        /// transactions are TCASH v6 transactions).
        pub(crate) fn new(params: super::Network, tip: u32) -> Self {
            use zcash_primitives::{
                block::BlockHeaderData,
                transaction::{Authorized, TransactionData},
            };
            let mut blocks = Vec::new();
            let mut prev_block = BlockHash([0; 32]);
            for height in 0..=tip {
                let header = BlockHeaderData {
                    version: 4,
                    prev_block,
                    merkle_root: [0; 32],
                    final_sapling_root: [0; 32],
                    time: height,
                    bits: 0,
                    nonce: [0; 32],
                    solution: vec![],
                }
                .freeze()
                .expect("a valid header");
                let hash = header.hash();
                let mut bytes = vec![];
                header.write(&mut bytes).expect("writes to a vector");
                if height > 0 {
                    let height = BlockHeight::from_u32(height);
                    let coinbase = transparent::builder::TransparentBuilder::empty()
                        .build_coinbase(height, None)
                        .expect("a valid coinbase input")
                        .map_authorization(transparent::builder::Coinbase);
                    let tx = TransactionData::<Authorized>::from_parts_tcash_v6(
                        BranchId::for_height(&params, height),
                        0,
                        height,
                        Some(coinbase),
                        None,
                        None,
                        None,
                        None,
                    )
                    .freeze()
                    .expect("a valid transaction");
                    // One transaction (a CompactSize below 0xfd is a single byte).
                    bytes.push(1);
                    tx.write(&mut bytes).expect("writes to a vector");
                }
                blocks.push((hash, bytes));
                prev_block = hash;
            }
            Self { params, blocks }
        }

        /// The block hash at `height`, if the chain has a block there.
        pub(crate) fn hash(&self, height: BlockHeight) -> Option<BlockHash> {
            self.blocks.get(u32::from(height) as usize).map(|b| b.0)
        }

        fn header(&self, height: BlockHeight) -> Option<BlockHeader> {
            self.blocks
                .get(u32::from(height) as usize)
                .map(|b| BlockHeader::read(&b.1[..]).expect("a valid header"))
        }

        fn block(&self, height: BlockHeight) -> Option<Block> {
            self.blocks
                .get(u32::from(height) as usize)
                .filter(|_| u32::from(height) > 0)
                .map(|b| Block::read(&b.1[..], &self.params).expect("a valid block"))
        }

        /// The blocks over `range`, up to `tip`.
        fn stream(
            &self,
            range: Range<BlockHeight>,
            tip: BlockHeight,
        ) -> BoxStream<'_, Result<Block, ChainError>> {
            let (start, end) = (u32::from(range.start), u32::from(range.end.min(tip + 1)));
            stream::iter(
                (start..end.max(start))
                    .filter_map(|h| self.block(BlockHeight::from_u32(h)))
                    .map(Ok)
                    .collect::<Vec<_>>(),
            )
            .boxed()
        }
    }

    impl ChainView for MockChainView {
        async fn tip(&self) -> Result<ChainBlock, ChainError> {
            Ok(self.tip)
        }

        async fn find_fork_point(
            &self,
            locator: &BlockLocator,
        ) -> Result<Option<ChainBlock>, ChainError> {
            // With blocks, the fork point is the locator's most recent block on the chain.
            if let Some(blocks) = &self.blocks {
                return Ok(locator.hashes().iter().find_map(|hash| {
                    (0..=u32::from(self.tip.height))
                        .rev()
                        .map(BlockHeight::from_u32)
                        .find(|h| blocks.hash(*h) == Some(*hash))
                        .map(|height| ChainBlock {
                            height,
                            hash: *hash,
                        })
                }));
            }
            // The mock knows only its own tip, so the fork point is locatable only when
            // the caller's locator includes that block; otherwise it cannot be located.
            Ok(locator
                .hashes()
                .contains(&self.tip.hash)
                .then_some(self.tip))
        }

        async fn tree_state_as_of(
            &self,
            height: BlockHeight,
        ) -> Result<Option<ChainState>, ChainError> {
            // Every tree is empty: the blocks hold no shielded outputs.
            Ok(self
                .blocks
                .as_ref()
                .filter(|_| height <= self.tip.height)
                .and_then(|blocks| blocks.hash(height))
                .map(|hash| ChainState::empty(height, hash)))
        }

        async fn get_block_header(
            &self,
            height: BlockHeight,
        ) -> Result<Option<BlockHeader>, ChainError> {
            Ok(self
                .blocks
                .as_ref()
                .filter(|_| height <= self.tip.height)
                .and_then(|blocks| blocks.header(height)))
        }

        async fn get_block(&self, height: BlockHeight) -> Result<Option<Block>, ChainError> {
            Ok(self
                .blocks
                .as_ref()
                .filter(|_| height <= self.tip.height)
                .and_then(|blocks| blocks.block(height)))
        }

        fn stream_blocks_to_tip(
            &self,
            start: BlockHeight,
        ) -> BoxStream<'_, Result<Block, ChainError>> {
            if let Some(blocks) = &self.blocks {
                return blocks.stream(start..self.tip.height + 1, self.tip.height);
            }
            if self
                .node
                .as_ref()
                .is_some_and(|node| node.blocks_unavailable)
            {
                stream::once(async {
                    Err(ChainError::Unavailable(
                        "mock node does not serve blocks".into(),
                    ))
                })
                .boxed()
            } else {
                stream::empty().boxed()
            }
        }

        fn stream_blocks(
            &self,
            range: &Range<BlockHeight>,
        ) -> BoxStream<'_, Result<Block, ChainError>> {
            match &self.blocks {
                Some(blocks) => blocks.stream(range.clone(), self.tip.height),
                None => stream::empty().boxed(),
            }
        }

        async fn get_mempool_stream(
            &self,
        ) -> Result<Option<BoxStream<'_, Result<Transaction, ChainError>>>, ChainError> {
            Ok(self
                .node
                .as_ref()
                .filter(|node| node.open_mempool_stream)
                .map(|_| stream::pending().boxed()))
        }

        async fn get_transaction(&self, _txid: TxId) -> Result<Option<ChainTx>, ChainError> {
            Ok(None)
        }

        async fn get_transaction_status(
            &self,
            txid: TxId,
        ) -> Result<TransactionStatus, ChainError> {
            Ok(self
                .node
                .as_ref()
                .and_then(|node| node.statuses.get(&txid).copied())
                .unwrap_or(TransactionStatus::TxidNotRecognized))
        }

        #[cfg(feature = "spend-index")]
        async fn outpoint_spend_status(
            &self,
            _outpoint: &OutPoint,
        ) -> Result<SpendStatus, ChainError> {
            Ok(SpendStatus::Unspent)
        }

        #[cfg(not(feature = "spend-index"))]
        async fn get_address_unspent_outpoints(
            &self,
            _address: &TransparentAddress,
        ) -> Result<Vec<(TxId, u32)>, ChainError> {
            Ok(Vec::new())
        }

        #[cfg(not(feature = "spend-index"))]
        async fn get_address_tx_ids(
            &self,
            _address: &TransparentAddress,
            _range: Range<BlockHeight>,
        ) -> Result<Vec<TxId>, ChainError> {
            Ok(Vec::new())
        }

        #[cfg(all(zallet_build = "wallet", feature = "zcashd-import"))]
        async fn block_height(&self, _hash: &BlockHash) -> Result<Option<BlockHeight>, ChainError> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn mock_view_reports_its_tip() {
        let tip = ChainBlock {
            height: BlockHeight::from_u32(42),
            hash: BlockHash([7u8; 32]),
        };
        let view = MockChainView {
            tip,
            node: None,
            blocks: None,
        };
        assert_eq!(view.tip().await.unwrap(), tip);
        // The fork point resolves when the locator includes the view's own tip, and
        // not for a locator that excludes it.
        let on_chain = BlockLocator::from_blocks([tip]);
        assert_eq!(view.find_fork_point(&on_chain).await.unwrap(), Some(tip));
        let off_chain = BlockLocator::from_blocks([ChainBlock {
            height: BlockHeight::from_u32(41),
            hash: BlockHash([0u8; 32]),
        }]);
        assert_eq!(view.find_fork_point(&off_chain).await.unwrap(), None);
    }

    fn block(height: u32, hash: u8) -> ChainBlock {
        ChainBlock {
            height: BlockHeight::from_u32(height),
            hash: BlockHash([hash; 32]),
        }
    }

    #[test]
    fn block_locator_keeps_hashes_in_descending_order() {
        let locator = BlockLocator::from_blocks([block(10, 10), block(9, 9), block(5, 5)]);
        assert_eq!(
            locator.hashes(),
            &[BlockHash([10; 32]), BlockHash([9; 32]), BlockHash([5; 32])],
        );
    }

    #[test]
    #[should_panic(expected = "strictly decrease")]
    fn block_locator_rejects_non_descending_heights() {
        // Equal heights violate the strictly-decreasing construction invariant.
        let _ = BlockLocator::from_blocks([block(10, 10), block(10, 9)]);
    }

    /// The network whose activation heights we test against. Mainnet implements
    /// [`zcash_protocol::consensus::Parameters`].
    const PARAMS: Network = Network::MainNetwork;

    /// An invalid consensus branch ID, standing in for a network upgrade
    /// from the future that this build of Zallet has never heard of.
    const UNKNOWN_BRANCH_ID: u32 = 0xdead_beef;

    /// The mainnet activation height this build of Zallet expects for `branch`.
    fn expected_height(branch: BranchId) -> u32 {
        scheduled_activation_height(&PARAMS, branch).expect("branch is scheduled on mainnet")
    }

    fn upgrade(branch_id: u32, height: u32, status: UpgradeStatus) -> ReportedUpgrade {
        ReportedUpgrade {
            branch_id,
            // The upgrade name is diagnostic only; the branch ID and height drive the
            // check, so the name is fixed here.
            name: "test".into(),
            activation_height: height,
            status,
        }
    }

    /// The full symmetric check (both passes).
    fn detect(upgrades: &[ReportedUpgrade]) -> Vec<Incompatibility> {
        detect_incompatibilities(&PARAMS, upgrades)
    }

    /// Compares only the node-reported upgrades, for tests that exercise that direction in
    /// isolation — without [`detect_incompatibilities`] also flagging every upgrade this build
    /// schedules that the minimal input omits.
    fn detect_node(upgrades: &[ReportedUpgrade]) -> Vec<Incompatibility> {
        upgrades
            .iter()
            .filter_map(|upgrade| branch_incompatibility(&PARAMS, upgrade.branch_id, Some(upgrade)))
            .collect()
    }

    #[test]
    fn recognized_upgrade_with_matching_height_is_compatible() {
        let branch = BranchId::Nu5;
        let known = u32::from(branch);
        let height = expected_height(branch);
        assert!(detect_node(&[upgrade(known, height, UpgradeStatus::Active)]).is_empty());
    }

    #[test]
    fn recognized_upgrade_with_mismatched_height_is_flagged() {
        let branch = BranchId::Nu5;
        let known = u32::from(branch);
        let wrong = expected_height(branch) + 1;
        let result = detect_node(&[upgrade(known, wrong, UpgradeStatus::Active)]);
        assert_eq!(result.len(), 1);
        assert!(matches!(
            result[0],
            Incompatibility::ActivationHeightMismatch {
                branch_id,
                expected: Some(_),
                node: Some(node),
                ..
            } if branch_id == known && node == wrong
        ));
    }

    #[test]
    fn recognized_upgrade_disabled_by_node_is_flagged() {
        // This build expects Nu5 to activate on mainnet, so a full node that reports it
        // disabled disagrees about whether its consensus rules apply at all.
        let known = u32::from(BranchId::Nu5);
        let result = detect_node(&[upgrade(known, 0, UpgradeStatus::Disabled)]);
        assert_eq!(result.len(), 1);
        assert!(matches!(
            result[0],
            Incompatibility::ActivationHeightMismatch {
                expected: Some(_),
                node: None,
                ..
            }
        ));
    }

    #[test]
    fn unknown_active_upgrade_is_flagged() {
        let result = detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 1, UpgradeStatus::Active)]);
        assert_eq!(result.len(), 1);
        assert!(matches!(
            result[0],
            Incompatibility::UnknownUpgrade {
                branch_id: UNKNOWN_BRANCH_ID,
                activation_height: 1,
                ..
            }
        ));
    }

    #[test]
    fn unknown_pending_upgrade_is_flagged() {
        let result = detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 42, UpgradeStatus::Pending)]);
        assert_eq!(result.len(), 1);
        assert!(matches!(
            result[0],
            Incompatibility::UnknownUpgrade {
                activation_height: 42,
                ..
            }
        ));
    }

    #[test]
    fn unknown_disabled_upgrade_is_ignored() {
        assert!(detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 1, UpgradeStatus::Disabled)]).is_empty());
    }

    #[test]
    fn divergence_height_of_unknown_upgrade_is_its_activation_height() {
        let result = detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 555, UpgradeStatus::Pending)]);
        assert_eq!(result[0].divergence_height(), 555);
    }

    #[test]
    fn divergence_height_of_mismatch_is_the_earlier_height() {
        // This build expects Nu5 at its mainnet height; the node reports a later one. The
        // earlier (our expected) height is where divergence begins.
        let branch = BranchId::Nu5;
        let ours = expected_height(branch);
        let later = ours + 100;
        let result = detect_node(&[upgrade(u32::from(branch), later, UpgradeStatus::Pending)]);
        assert_eq!(result[0].divergence_height(), ours);
    }

    /// Wraps [`classify`] (which takes a [`NonEmpty`]) for the tests below, every one of
    /// which feeds it a non-empty set. The empty case has no classification to make and is
    /// handled by `check_consensus_compatibility`, not `classify`, so it is tested there.
    fn decide(incompatibilities: Vec<Incompatibility>, tip: u32) -> Decision {
        classify(
            NonEmpty::from_vec(incompatibilities).expect("test input is non-empty"),
            tip,
        )
    }

    #[test]
    fn classify_all_future_is_pending_at_earliest_divergence() {
        // Two pending unknown upgrades at different heights, both above the tip.
        let earlier = detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 200, UpgradeStatus::Pending)]);
        let later = detect_node(&[upgrade(0xfeed_face, 300, UpgradeStatus::Pending)]);
        let both = earlier.into_iter().chain(later).collect();
        match decide(both, 100) {
            Decision::Pending { height, upgrades } => {
                assert_eq!(height, 200);
                assert_eq!(upgrades.len(), 2);
            }
            _ => panic!("expected Pending"),
        }
    }

    #[test]
    fn classify_at_or_below_tip_is_diverged() {
        let incompatibilities =
            detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 100, UpgradeStatus::Active)]);
        assert!(matches!(
            decide(incompatibilities, 100),
            Decision::Diverged(_)
        ));
    }

    #[test]
    fn classify_mixed_active_and_pending_is_diverged() {
        let active = detect_node(&[upgrade(UNKNOWN_BRANCH_ID, 100, UpgradeStatus::Active)]);
        let pending = detect_node(&[upgrade(0xfeed_face, 300, UpgradeStatus::Pending)]);
        let both = active.into_iter().chain(pending).collect();
        match decide(both, 150) {
            // Only the already-diverged upgrade blocks startup.
            Decision::Diverged(active) => assert_eq!(active.len(), 1),
            _ => panic!("expected Diverged"),
        }
    }

    /// The upgrade this build expects for `branch` on mainnet, reported active at the height
    /// this build schedules it — or `None` if `branch` is not scheduled on mainnet.
    fn reported_upgrade(branch: BranchId) -> Option<ReportedUpgrade> {
        let height = scheduled_activation_height(&PARAMS, branch)?;
        Some(upgrade(u32::from(branch), height, UpgradeStatus::Active))
    }

    /// Every upgrade this build schedules on mainnet, each reported at the height it expects —
    /// a fully compatible node-reported set.
    fn all_known() -> Vec<ReportedUpgrade> {
        crate::network::NETWORK_UPGRADES
            .iter()
            .copied()
            .filter_map(reported_upgrade)
            .collect()
    }

    /// [`all_known`] minus `omit`, so the only possible incompatibility is that omission.
    fn all_known_except(omit: BranchId) -> Vec<ReportedUpgrade> {
        crate::network::NETWORK_UPGRADES
            .iter()
            .copied()
            .filter(|&branch| branch != omit)
            .filter_map(reported_upgrade)
            .collect()
    }

    #[test]
    fn upgrade_known_to_zallet_but_omitted_by_node_is_flagged() {
        let omitted = BranchId::Nu6_2;
        let result = detect(&all_known_except(omitted));
        assert_eq!(result.len(), 1);
        assert!(matches!(
            result[0],
            Incompatibility::ActivationHeightMismatch {
                branch_id,
                expected: Some(_),
                node: None,
                ..
            } if branch_id == u32::from(omitted)
        ));
        assert_eq!(result[0].divergence_height(), expected_height(omitted));
    }

    #[test]
    fn omitted_future_upgrade_defers_then_diverges() {
        let omitted = BranchId::Nu6_2;
        let height = expected_height(omitted);

        // Tip below the omitted upgrade's height: warn and defer to it.
        match decide(detect(&all_known_except(omitted)), height - 1) {
            Decision::Pending { height: h, .. } => assert_eq!(h, height),
            _ => panic!("expected Pending"),
        }
        // Tip at or above it: this build has already diverged.
        assert!(matches!(
            decide(detect(&all_known_except(omitted)), height),
            Decision::Diverged(_)
        ));
    }

    #[test]
    fn fully_reported_upgrades_are_compatible() {
        assert!(detect(&all_known()).is_empty());
    }

    /// The only activation height set in [`sparse_regtest`].
    const SPARSE_NU5_HEIGHT: u32 = 10;

    /// A regtest network that sets only NU5's activation height, leaving every earlier and
    /// later upgrade unset, unlike the schedules [`super::Network::from_type`] builds.
    fn sparse_regtest() -> super::Network {
        super::Network::RegTest(zcash_protocol::local_consensus::LocalNetwork {
            overwinter: None,
            sapling: None,
            blossom: None,
            heartwood: None,
            canopy: None,
            nu5: Some(BlockHeight::from_u32(SPARSE_NU5_HEIGHT)),
            nu6: None,
            nu6_1: None,
            nu6_2: None,
            nu6_3: None,
            nu7: None,
        })
    }

    #[test]
    fn unset_upgrades_are_implied_by_a_later_scheduled_one() {
        let params = sparse_regtest();
        for branch in [
            BranchId::Overwinter,
            BranchId::Sapling,
            BranchId::Blossom,
            BranchId::Heartwood,
            BranchId::Canopy,
            BranchId::Nu5,
        ] {
            assert_eq!(
                scheduled_activation_height(&params, branch),
                Some(SPARSE_NU5_HEIGHT),
                "{branch:?} is implied by NU5",
            );
        }
    }

    #[test]
    fn upgrades_after_the_last_scheduled_one_are_unscheduled() {
        let params = sparse_regtest();
        for branch in [
            BranchId::Nu6,
            BranchId::Nu6_1,
            BranchId::Nu6_2,
            BranchId::Nu6_3,
            BranchId::Nu7,
        ] {
            assert_eq!(
                scheduled_activation_height(&params, branch),
                None,
                "{branch:?}"
            );
        }
    }

    #[test]
    fn sprout_activates_with_the_first_scheduled_upgrade_not_at_genesis() {
        assert_eq!(
            scheduled_activation_height(&sparse_regtest(), BranchId::Sprout),
            Some(SPARSE_NU5_HEIGHT),
        );
    }

    #[test]
    fn branch_with_no_scheduled_upgrade_is_unscheduled() {
        let unscheduled = super::Network::from_type(NetworkType::Regtest, &[]);
        assert_eq!(
            scheduled_activation_height(&unscheduled, BranchId::Sprout),
            None
        );
        assert_eq!(
            scheduled_activation_height(&unscheduled, BranchId::Nu5),
            None
        );
    }

    /// The lowest regtest activation height the coincident-activation property tries: the
    /// first block after genesis, where the standard Z3 regtest configuration activates
    /// every upgrade.
    const FIRST_POST_GENESIS_HEIGHT: u32 = 1;

    /// An exclusive upper bound on the regtest activation heights tried, well above any
    /// height a regtest chain in practice reaches.
    const ACTIVATION_HEIGHT_BOUND: u32 = 1_000_000;

    proptest! {
        /// A regtest network that activates every upgrade at one height, as the standard
        /// Z3 regtest configuration does, agrees with a node reporting each of them active at
        /// that height. Every upgrade but the last then has an empty consensus epoch, which
        /// must not be mistaken for the upgrade being unscheduled.
        #[test]
        fn coincident_regtest_activations_are_compatible(
            height in FIRST_POST_GENESIS_HEIGHT..ACTIVATION_HEIGHT_BOUND,
        ) {
            let nuparams: Vec<RegTestNuParam> = crate::network::NETWORK_UPGRADES
                .iter()
                .map(|&branch| {
                    RegTestNuParam::try_from(format!("{:08x}:{height}", u32::from(branch)))
                        .expect("well-formed regtest nuparam")
                })
                .collect();
            let params = super::Network::from_type(NetworkType::Regtest, &nuparams);
            let reported: Vec<ReportedUpgrade> = crate::network::NETWORK_UPGRADES
                .iter()
                .map(|&branch| upgrade(u32::from(branch), height, UpgradeStatus::Active))
                .collect();

            prop_assert!(detect_incompatibilities(&params, &reported).is_empty());
        }
    }

    /// TCASH (PLAN-PHASE4 ZL3): the consensus check on TCASH networks (P11).
    mod tcash {
        use super::*;
        use zcash_protocol::consensus::TcashNetwork;

        /// TCASH's NU7 branch ID, as a TCASH zebrad from before PQ3 reported it.
        const TCASH_NU7: u32 = 0x7b5a_a02f;

        /// TCASH's PQ branch ID (PLAN-PQ3-SPEC §1), the only upgrade a TCASH zebrad reports.
        const TCASH_PQ: u32 = 0x63a2_5770;

        /// The TCASH networks, as Zallet holds them.
        fn tcash_networks() -> [super::super::Network; 3] {
            [
                TcashNetwork::Main,
                TcashNetwork::Test,
                TcashNetwork::Regtest,
            ]
            .map(super::super::Network::Tcash)
        }

        /// What a TCASH zebrad reports in `getblockchaininfo.upgrades` (P11, Z9): `TcashPq`,
        /// which activates with every earlier upgrade at height 1.
        fn tcash_report() -> Vec<ReportedUpgrade> {
            vec![upgrade(TCASH_PQ, 1, UpgradeStatus::Active)]
        }

        /// What a Zcash zebrad on Regtest with every upgrade at height 1 reports.
        fn zcash_regtest_report() -> Vec<ReportedUpgrade> {
            crate::network::NETWORK_UPGRADES
                .iter()
                .map(|&branch| upgrade(u32::from(branch), 1, UpgradeStatus::Active))
                .collect()
        }

        #[test]
        fn tcash_branch_id_constant_matches_librustzcash() {
            assert_eq!(u32::from(BranchId::TcashNu7), TCASH_NU7);
            assert_eq!(u32::from(BranchId::TcashPq), TCASH_PQ);
        }

        /// A TCASH node from before PQ3 (only TCASH's NU7) diverges at height 1: `TcashPq` is
        /// missing. A node listing TCASH's NU7 alongside `TcashPq`, both at 1, agrees with the
        /// schedule (NU7 is implied at 1).
        #[test]
        fn tcash_node_without_tcash_pq_diverges() {
            for params in tcash_networks() {
                let found = detect_incompatibilities(
                    &params,
                    &[upgrade(TCASH_NU7, 1, UpgradeStatus::Active)],
                );
                assert_eq!(found.len(), 1, "{params:?}");
                assert!(matches!(
                    found[0],
                    Incompatibility::ActivationHeightMismatch {
                        branch_id: TCASH_PQ,
                        expected: Some(1),
                        node: None,
                        ..
                    }
                ));
                let found = NonEmpty::from_vec(found).unwrap();
                assert!(matches!(classify(found, 1), Decision::Diverged(_)));

                assert!(
                    detect_incompatibilities(
                        &params,
                        &[
                            upgrade(TCASH_NU7, 1, UpgradeStatus::Active),
                            upgrade(TCASH_PQ, 1, UpgradeStatus::Active),
                        ],
                    )
                    .is_empty()
                );
            }
        }

        #[test]
        fn tcash_node_report_is_compatible() {
            for params in tcash_networks() {
                assert!(
                    detect_incompatibilities(&params, &tcash_report()).is_empty(),
                    "{params:?}"
                );
            }
        }

        #[test]
        fn zcash_node_report_against_a_tcash_wallet_diverges() {
            for params in tcash_networks() {
                let found = detect_incompatibilities(&params, &zcash_regtest_report());
                // `TcashPq` is missing, and every Zcash upgrade is unknown here.
                assert_eq!(found.len(), crate::network::NETWORK_UPGRADES.len() + 1);
                assert!(found.iter().any(|i| matches!(
                    i,
                    Incompatibility::ActivationHeightMismatch {
                        branch_id: TCASH_PQ,
                        expected: Some(1),
                        node: None,
                        ..
                    }
                )));
                let found = NonEmpty::from_vec(found).unwrap();
                assert!(matches!(classify(found, 1), Decision::Diverged(_)));
            }
        }

        /// A node that lists TCASH's NU7 but also Zcash's NU7 (or any other Zcash upgrade)
        /// is not a TCASH node.
        #[test]
        fn zcash_branch_ids_in_a_tcash_report_diverge() {
            for params in tcash_networks() {
                for branch in crate::network::NETWORK_UPGRADES {
                    let mut report = tcash_report();
                    report.push(upgrade(u32::from(*branch), 1, UpgradeStatus::Active));
                    let found = detect_incompatibilities(&params, &report);
                    assert_eq!(found.len(), 1, "{branch:?}");
                    assert!(matches!(
                        found[0],
                        Incompatibility::UnknownUpgrade { branch_id, activation_height: 1, .. }
                            if branch_id == u32::from(*branch)
                    ));
                }
                // Zcash's NU7 in place of TCASH's: both directions are flagged.
                let found = detect_incompatibilities(
                    &params,
                    &[upgrade(u32::from(BranchId::Nu7), 1, UpgradeStatus::Active)],
                );
                assert_eq!(found.len(), 2);
            }
        }

        /// `TcashPq` at another height, or missing, is a divergence.
        #[test]
        fn tcash_report_must_match_the_fixed_schedule() {
            for params in tcash_networks() {
                let found = detect_incompatibilities(
                    &params,
                    &[upgrade(TCASH_PQ, 2, UpgradeStatus::Active)],
                );
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].divergence_height(), 1);
                let found = detect_incompatibilities(&params, &[]);
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].divergence_height(), 1);
            }
        }

        /// A TCASH node's report is refused by a Zcash wallet, as before (`TcashPq` is an
        /// unknown upgrade there, and the Zcash upgrades are missing).
        #[test]
        fn tcash_node_report_against_a_zcash_wallet_diverges() {
            let regtest = super::super::Network::from_type(
                NetworkType::Regtest,
                &[RegTestNuParam::try_from("77190ad9:1".to_string()).unwrap()],
            );
            for params in [
                super::super::Network::Consensus(Network::MainNetwork),
                regtest,
            ] {
                let found = detect_incompatibilities(&params, &tcash_report());
                assert!(found.iter().any(|i| matches!(
                    i,
                    Incompatibility::UnknownUpgrade {
                        branch_id: TCASH_PQ,
                        ..
                    }
                )));
                let found = NonEmpty::from_vec(found).unwrap();
                assert!(matches!(classify(found, 3_000_000), Decision::Diverged(_)));
            }
        }

        /// FA-14: a TCASH wallet accepts only a node reporting its own chain name, for every
        /// combination of the three TCASH wallets and the six chain names; Zcash wallets do not
        /// check the name (upstream behaviour).
        #[tokio::test]
        async fn startup_check_requires_the_wallets_tcash_chain() {
            const CHAIN_NAMES: [&str; 6] = [
                "main",
                "test",
                "regtest",
                "tcash",
                "tcashtest",
                "tcashregtest",
            ];
            for (params, own) in
                tcash_networks()
                    .into_iter()
                    .zip(["tcash", "tcashtest", "tcashregtest"])
            {
                for node_chain in CHAIN_NAMES {
                    let chain =
                        MockChain::reporting_on(params, tcash_report(), 10).on_chain(node_chain);
                    let result = check_consensus_compatibility(&chain).await;
                    if node_chain == own {
                        assert_eq!(result.unwrap(), None, "{params:?} on {node_chain}");
                    } else {
                        let err = result.expect_err("another chain must be refused");
                        assert!(err.to_string().contains(node_chain), "{err}");
                    }
                }
            }
            for node_chain in CHAIN_NAMES {
                let chain = MockChain::reporting(all_known(), 3_000_000).on_chain(node_chain);
                assert_eq!(check_consensus_compatibility(&chain).await.unwrap(), None);
            }
        }

        /// WR1-5: a wallet refuses a node whose genesis block is not the one its parameters
        /// define (a wallet built before a network reset, against a node built after it), on
        /// every network, and names both hashes.
        #[tokio::test]
        async fn startup_check_requires_the_wallets_genesis_block() {
            let other = BlockHash([0x01; 32]);
            let mut chains = tcash_networks()
                .into_iter()
                .map(|params| MockChain::reporting_on(params, tcash_report(), 10))
                .collect::<Vec<_>>();
            chains.push(MockChain::reporting(all_known(), 3_000_000));
            for chain in chains {
                assert_eq!(check_consensus_compatibility(&chain).await.unwrap(), None);
                let err = check_consensus_compatibility(&chain.with_genesis(other))
                    .await
                    .expect_err("another genesis block must be refused");
                let message = err.to_string();
                assert!(message.contains(&other.to_string()), "{message}");
                assert!(message.contains(&MOCK_GENESIS.to_string()), "{message}");
            }
            // A backend that does not know the expected genesis block is not checked.
            let params = tcash_networks()[0];
            assert!(super::super::check_genesis(&params, None, other).is_ok());
            assert!(super::super::check_genesis(&params, Some(other), other).is_ok());
        }

        #[tokio::test]
        async fn startup_check_accepts_a_tcash_node_and_refuses_a_zcash_node() {
            for params in tcash_networks() {
                let chain = MockChain::reporting_on(params, tcash_report(), 10);
                assert_eq!(check_consensus_compatibility(&chain).await.unwrap(), None);
                let chain = MockChain::reporting_on(params, zcash_regtest_report(), 10);
                assert!(check_consensus_compatibility(&chain).await.is_err());
            }
        }
    }

    /// A minimal [`Chain`] that serves a fixed upgrade set and tip on mainnet.
    ///
    /// `params`, `reported_upgrades`, and `snapshot` support consensus checks. Operations
    /// outside that scope return a backend error, which also lets component tests exercise
    /// startup failure after accepting this chain.
    #[derive(Clone)]
    pub(crate) struct MockChain {
        params: super::Network,
        upgrades: Vec<ReportedUpgrade>,
        tip: BlockHeight,
        /// The chain name the mock node reports; the wallet's own network name by default.
        chain_name: String,
        /// A node accepting transactions, if any ([`MockChain::with_node`]).
        node: Option<Arc<MockNode>>,
        /// The node's genesis block hash; the one the wallet expects by default.
        genesis: BlockHash,
        /// The blocks the node's live best chain holds ([`Chain::node_tip_holding`]); none by
        /// default.
        live_blocks: Vec<ChainBlock>,
        /// The node's live tip height; the highest of `live_blocks` by default.
        live_tip: Option<BlockHeight>,
        /// The blocks the node serves, if any; none by default.
        blocks: Option<Arc<MockBlocks>>,
    }

    /// The genesis block hash a [`MockChain`] wallet expects.
    const MOCK_GENESIS: BlockHash = BlockHash([0x6e; 32]);

    /// The mempool and transaction submissions of a [`MockChain`]'s node.
    #[derive(Default)]
    pub(crate) struct MockNode {
        /// The transactions in the node's mempool.
        pub(crate) mempool: HashSet<TxId>,
        /// The transactions the node refuses when they are broadcast.
        pub(crate) rejected: HashSet<TxId>,
        /// Every transaction broadcast to the node, in order.
        pub(crate) broadcasts: Mutex<Vec<TxId>>,
        /// The best-chain status of transactions; others are not recognized.
        pub(crate) statuses: HashMap<TxId, TransactionStatus>,
        /// The tip heights the next snapshots see, in order (blocks arriving); once used up,
        /// snapshots see the chain's own tip.
        pub(crate) tips: Mutex<VecDeque<u32>>,
        /// Whether views serve a mempool stream that stays open (no tip change ends it);
        /// otherwise views serve none.
        pub(crate) open_mempool_stream: bool,
        /// Whether views fail to serve the blocks up to their tip (a transient error), so that
        /// a test sees what the wallet recorded before it fetched any block.
        pub(crate) blocks_unavailable: bool,
    }

    impl MockChain {
        pub(crate) fn reporting(upgrades: Vec<ReportedUpgrade>, tip: u32) -> Self {
            Self::reporting_on(
                super::Network::Consensus(Network::MainNetwork),
                upgrades,
                tip,
            )
        }

        /// As [`MockChain::reporting`], on `params`'s network.
        pub(crate) fn reporting_on(
            params: super::Network,
            upgrades: Vec<ReportedUpgrade>,
            tip: u32,
        ) -> Self {
            use zcash_protocol::consensus::Parameters as _;
            Self {
                chain_name: crate::network::kind::type_to_str(&params.network_type()).into(),
                params,
                upgrades,
                tip: BlockHeight::from_u32(tip),
                node: None,
                genesis: MOCK_GENESIS,
                live_blocks: Vec::new(),
                live_tip: None,
                blocks: None,
            }
        }

        /// This mock, whose node's live best chain holds `block` (its snapshots may lag it).
        pub(crate) fn with_live_block(mut self, block: ChainBlock) -> Self {
            self.live_blocks.push(block);
            self
        }

        /// This mock, whose node's live tip is at `height`.
        pub(crate) fn with_live_tip(mut self, height: BlockHeight) -> Self {
            self.live_tip = Some(height);
            self
        }

        /// This mock, reporting `genesis` as its node's genesis block hash.
        pub(crate) fn with_genesis(mut self, genesis: BlockHash) -> Self {
            self.genesis = genesis;
            self
        }

        /// This mock, with `node` accepting transactions and serving its mempool.
        pub(crate) fn with_node(mut self, node: Arc<MockNode>) -> Self {
            self.node = Some(node);
            self
        }

        /// This mock, serving `blocks` up to its tip (TCASH WR4).
        pub(crate) fn with_blocks(mut self, blocks: Arc<MockBlocks>) -> Self {
            self.blocks = Some(blocks);
            self
        }

        /// This mock, reporting `chain_name` as its chain.
        pub(crate) fn on_chain(mut self, chain_name: &str) -> Self {
            self.chain_name = chain_name.into();
            self
        }
    }

    impl Chain for MockChain {
        type View = MockChainView;

        fn params(&self) -> &super::Network {
            &self.params
        }

        async fn reported_upgrades(&self) -> Result<Vec<ReportedUpgrade>, Error> {
            Ok(self.upgrades.clone())
        }

        async fn reported_chain_name(&self) -> Result<String, Error> {
            Ok(self.chain_name.clone())
        }

        fn expected_genesis_hash(&self) -> Option<BlockHash> {
            Some(MOCK_GENESIS)
        }

        async fn reported_genesis_hash(&self) -> Result<BlockHash, Error> {
            Ok(self.genesis)
        }

        async fn broadcast_transaction(&self, tx: &Transaction) -> Result<(), ChainError> {
            match &self.node {
                Some(node) => {
                    node.broadcasts.lock().unwrap().push(tx.txid());
                    if node.rejected.contains(&tx.txid()) {
                        Err(ChainError::backend("mock node rejects this transaction"))
                    } else {
                        Ok(())
                    }
                }
                None => Err(ChainError::backend(
                    "mock chain does not broadcast transactions",
                )),
            }
        }

        async fn mempool_txids(&self) -> Result<HashSet<TxId>, ChainError> {
            match &self.node {
                Some(node) => Ok(node.mempool.clone()),
                None => Err(ChainError::backend("mock chain has no mempool")),
            }
        }

        async fn node_tip_holding(
            &self,
            block: ChainBlock,
        ) -> Result<Option<BlockHeight>, ChainError> {
            Ok(self.live_blocks.contains(&block).then(|| {
                self.live_tip.unwrap_or_else(|| {
                    self.live_blocks
                        .iter()
                        .map(ChainBlock::height)
                        .max()
                        .expect("holds `block`")
                })
            }))
        }

        async fn get_sapling_subtree_roots(
            &self,
        ) -> Result<Vec<CommitmentTreeRoot<sapling::Node>>, ChainError> {
            Err(ChainError::backend(
                "mock chain does not serve wallet subtree roots",
            ))
        }

        async fn get_orchard_subtree_roots(
            &self,
        ) -> Result<Vec<CommitmentTreeRoot<orchard::tree::MerkleHashOrchard>>, ChainError> {
            Err(ChainError::backend(
                "mock chain does not serve wallet subtree roots",
            ))
        }

        async fn get_ironwood_subtree_roots(
            &self,
        ) -> Result<Vec<CommitmentTreeRoot<orchard::tree::MerkleHashOrchard>>, ChainError> {
            Err(ChainError::backend(
                "mock chain does not serve wallet subtree roots",
            ))
        }

        async fn snapshot(&self) -> Result<Self::View, ChainError> {
            let next = self
                .node
                .as_ref()
                .and_then(|node| node.tips.lock().unwrap().pop_front());
            let height = next.map_or(self.tip, BlockHeight::from_u32);
            Ok(MockChainView {
                tip: ChainBlock {
                    height,
                    hash: self
                        .blocks
                        .as_ref()
                        .and_then(|blocks| blocks.hash(height))
                        .unwrap_or(BlockHash([0u8; 32])),
                },
                node: self.node.clone(),
                blocks: self.blocks.clone(),
            })
        }
    }

    /// A [`MockChain`] on mainnet reporting `upgrades`, with its tip at `tip`.
    fn mock_chain(upgrades: Vec<ReportedUpgrade>, tip: u32) -> MockChain {
        MockChain::reporting(upgrades, tip)
    }

    #[tokio::test]
    async fn check_reports_compatible_when_all_upgrades_match() {
        // Every scheduled mainnet upgrade reported at its expected height: no incompatibility,
        // so the check reports full compatibility and sets no shutdown height.
        let chain = mock_chain(all_known(), 3_000_000);
        assert_eq!(check_consensus_compatibility(&chain).await.unwrap(), None);
    }

    #[tokio::test]
    async fn check_refuses_start_when_an_incompatibility_has_already_activated() {
        // An unrecognized upgrade already active low on the chain has diverged by the tip, so
        // the wallet must refuse to start.
        let mut upgrades = all_known();
        upgrades.push(upgrade(UNKNOWN_BRANCH_ID, 1, UpgradeStatus::Active));
        let chain = mock_chain(upgrades, 3_000_000);
        assert!(check_consensus_compatibility(&chain).await.is_err());
    }

    #[tokio::test]
    async fn check_defers_shutdown_when_the_only_incompatibility_is_pending() {
        // An unrecognized upgrade scheduled above the tip: run now, but report the height at
        // which the wallet must shut down before the node's rules diverge from ours.
        let future = 9_000_000;
        let mut upgrades = all_known();
        upgrades.push(upgrade(UNKNOWN_BRANCH_ID, future, UpgradeStatus::Pending));
        let chain = mock_chain(upgrades, 3_000_000);
        assert_eq!(
            check_consensus_compatibility(&chain).await.unwrap(),
            Some(BlockHeight::from_u32(future)),
        );
    }

    mod empty_tree {
        use super::super::{TreePool, empty_tree_is_legitimate};
        use crate::network::Network as WalletNetwork;
        use zcash_protocol::consensus::{BlockHeight, NetworkType};

        fn mainnet() -> WalletNetwork {
            WalletNetwork::from_type(NetworkType::Main, &[])
        }

        fn h(height: u32) -> BlockHeight {
            BlockHeight::from_u32(height)
        }

        /// Mainnet activation heights, from `zcash_protocol`.
        const SAPLING: u32 = 419_200;
        const NU5: u32 = 1_687_104;
        const NU6_3: u32 = 3_428_143;

        #[test]
        fn absent_tree_is_empty_below_activation() {
            assert!(empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Ironwood,
                h(NU6_3 - 1)
            ));
            assert!(empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Orchard,
                h(NU5 - 1)
            ));
            assert!(empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Sapling,
                h(SAPLING - 1)
            ));
        }

        #[test]
        fn absent_tree_is_an_error_at_activation() {
            // The activation height itself is already "active": the pool's tree exists from
            // this block onward, so a validator reporting none is wrong.
            assert!(!empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Ironwood,
                h(NU6_3)
            ));
            assert!(!empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Orchard,
                h(NU5)
            ));
            assert!(!empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Sapling,
                h(SAPLING)
            ));
        }

        #[test]
        fn absent_ironwood_tree_is_an_error_at_the_reported_failure_height() {
            // The mainnet height from the beta.2 crash report: ~9.9k blocks past NU6.3, where
            // substituting an empty Ironwood frontier corrupted the wallet's shardtree.
            assert!(!empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Ironwood,
                h(3_438_008)
            ));
        }

        #[test]
        fn pools_are_judged_independently() {
            // Between NU5 and NU6.3, Orchard is active but Ironwood is not, so the same
            // height gives opposite answers per pool. A guard that ignored the pool would
            // either corrupt Orchard state or spuriously reject Ironwood reads.
            let between = h(NU6_3 - 1);
            assert!(!empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Orchard,
                between
            ));
            assert!(empty_tree_is_legitimate(
                &mainnet(),
                TreePool::Ironwood,
                between
            ));
        }

        #[test]
        fn absent_tree_is_empty_when_the_upgrade_is_not_scheduled() {
            // Regtest with no nuparams schedules nothing, so no pool ever activates and an
            // absent tree is always the empty tree. This is what keeps the guard from
            // firing on networks where Ironwood is simply not in play.
            let unscheduled = WalletNetwork::from_type(NetworkType::Regtest, &[]);
            assert!(empty_tree_is_legitimate(
                &unscheduled,
                TreePool::Ironwood,
                h(1_000_000)
            ));
        }

        /// TCASH (PLAN-PHASE4 ZL6): on every TCASH network all three pools activate at height
        /// 1, so only genesis may lack a tree. From height 1 a TCASH zebrad stores the Sapling
        /// and Orchard trees (present and empty, since TCASH never adds to them) and the live
        /// Ironwood tree, and a missing one is still an error, never an empty frontier.
        #[test]
        fn tcash_trees_are_required_from_height_one() {
            use zcash_protocol::consensus::TcashNetwork;

            for network in [
                TcashNetwork::Main,
                TcashNetwork::Test,
                TcashNetwork::Regtest,
            ] {
                let params = WalletNetwork::Tcash(network);
                for pool in [TreePool::Sapling, TreePool::Orchard, TreePool::Ironwood] {
                    assert!(
                        empty_tree_is_legitimate(&params, pool, h(0)),
                        "{network:?} {pool}"
                    );
                    for height in [1, 2, 1_000, 5_040_000] {
                        assert!(
                            !empty_tree_is_legitimate(&params, pool, h(height)),
                            "{network:?} {pool} {height}"
                        );
                    }
                }
            }
        }
    }
}
