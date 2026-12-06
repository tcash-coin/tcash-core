//! Syncer chain tip status, based on recent block locator responses from peers.

use std::{fmt, sync::Arc, time::Duration};

use tokio::sync::watch;
use zebra_chain::{
    chain_sync_status::ChainSyncStatus,
    parameters::{tcash::TcashKind, Network},
};

use super::{RecentSyncLengths, SyncDiagnostics};

#[cfg(any(test, feature = "proptest-impl"))]
pub mod mock;
#[cfg(test)]
mod tests;

/// A helper type to determine if the synchronizer has likely reached the chain tip.
///
/// This type can be used as a handle, so cloning it is cheap.
#[derive(Clone, Debug)]
pub struct SyncStatus {
    latest_sync_length: watch::Receiver<Vec<usize>>,
    is_regtest: bool,
    diagnostics: watch::Receiver<SyncDiagnostics>,
    solo_mining_peers: Option<LivePeerCount>,
}

/// Counts the node's recently live peers, for TCASH Testnet solo mining.
///
/// See [`SyncStatus::with_tcash_testnet_solo_mining`].
#[derive(Clone)]
pub struct LivePeerCount(Arc<dyn Fn() -> usize + Send + Sync>);

impl LivePeerCount {
    /// Returns a peer counter that calls `count`.
    pub fn new(count: impl Fn() -> usize + Send + Sync + 'static) -> Self {
        Self(Arc::new(count))
    }

    /// Returns the current number of recently live peers.
    fn count(&self) -> usize {
        (self.0)()
    }
}

impl fmt::Debug for LivePeerCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LivePeerCount").field(&self.count()).finish()
    }
}

/// Returns true if a node on `network` may treat itself as being at the chain tip while it has
/// no peers, so its internal miner can extend the chain alone (TCASH, PLAN Z10).
///
/// This is only allowed on TCASH Testnet, only when the internal miner is enabled, and only when
/// the operator opted in with `mining.tcash_testnet_solo_bootstrap` (PLAN P61 (2)): the project's
/// bootstrap miners set it to start a fresh network. Any other node waits for peers, so a node
/// that can't reach the network doesn't mine a private chain from genesis.
///
/// It is never allowed on Zcash networks or TCASH Mainnet. (Zcash and TCASH Regtest are always
/// treated as being at the tip.)
pub fn tcash_testnet_solo_mining_allowed(
    network: &Network,
    internal_miner_enabled: bool,
    solo_bootstrap: bool,
) -> bool {
    let is_tcash_testnet = match network {
        Network::Mainnet | Network::Testnet(_) => false,
        Network::Tcash(params) => params.kind() == TcashKind::Testnet,
    };

    is_tcash_testnet && internal_miner_enabled && solo_bootstrap
}

impl SyncStatus {
    /// The threshold that determines if the synchronization is at the chain
    /// tip.
    ///
    /// This is based on the fact that sync lengths are around 2-20 blocks long
    /// once Zebra reaches the tip.
    const MIN_DIST_FROM_TIP: usize = 20;

    /// How often [`SyncStatus::wait_until_close_to_tip`] rechecks the peer count when TCASH
    /// Testnet solo mining is enabled.
    const SOLO_MINING_PEER_RECHECK_INTERVAL: Duration = Duration::from_secs(1);

    /// Create an instance of [`SyncStatus`] for a specific network.
    ///
    /// The status is determined based on the latest counts of synchronized blocks, observed
    /// through `latest_sync_length`. In regtest, [`ChainSyncStatus::is_close_to_tip`] always returns `true`.
    pub fn new_for_network(
        network: &zebra_chain::parameters::Network,
    ) -> (Self, RecentSyncLengths) {
        let (recent_sync_lengths, latest_sync_length) = RecentSyncLengths::new();
        let status = SyncStatus {
            latest_sync_length,
            is_regtest: network.is_regtest(),
            diagnostics: watch::channel(SyncDiagnostics::default()).1,
            solo_mining_peers: None,
        };

        (status, recent_sync_lengths)
    }

    /// Create an instance of [`SyncStatus`].
    ///
    /// The status is determined based on the latest counts of synchronized blocks, observed
    /// through `latest_sync_length`.
    pub fn new() -> (Self, RecentSyncLengths) {
        let (recent_sync_lengths, latest_sync_length) = RecentSyncLengths::new();
        let status = SyncStatus {
            latest_sync_length,
            is_regtest: false,
            diagnostics: watch::channel(SyncDiagnostics::default()).1,
            solo_mining_peers: None,
        };

        (status, recent_sync_lengths)
    }

    /// Reports the syncer state published on `diagnostics`.
    pub(super) fn with_diagnostics(self, diagnostics: watch::Receiver<SyncDiagnostics>) -> Self {
        Self {
            diagnostics,
            ..self
        }
    }

    /// TCASH Testnet solo mining (PLAN Z10, opt-in since P61 (2)): while `live_peers` counts zero
    /// recently live peers, [`ChainSyncStatus::is_close_to_tip`] returns `true`, so the mempool
    /// activates and `getblocktemplate` (and the internal miner) can extend the local chain tip.
    ///
    /// With no peers the syncer can't obtain any tips, so it never records a sync length, and a
    /// lone node would otherwise never be "close to the tip". Once the node has a peer, the
    /// usual sync length rule applies again.
    ///
    /// Returns `self` unchanged unless [`tcash_testnet_solo_mining_allowed`] is true for
    /// `network`, `internal_miner_enabled` and `solo_bootstrap`. In particular, Zcash networks,
    /// TCASH Mainnet, and TCASH Testnet nodes that didn't opt in are never affected.
    pub fn with_tcash_testnet_solo_mining(
        self,
        network: &Network,
        internal_miner_enabled: bool,
        solo_bootstrap: bool,
        live_peers: LivePeerCount,
    ) -> Self {
        if !tcash_testnet_solo_mining_allowed(network, internal_miner_enabled, solo_bootstrap) {
            return self;
        }

        Self {
            solo_mining_peers: Some(live_peers),
            ..self
        }
    }

    /// Returns true if TCASH Testnet solo mining is enabled and the node has no live peers.
    fn is_solo_mining_without_peers(&self) -> bool {
        self.solo_mining_peers
            .as_ref()
            .is_some_and(|live_peers| live_peers.count() == 0)
    }

    /// Returns the syncer state that explains a sync stall.
    pub(crate) fn diagnostics(&self) -> SyncDiagnostics {
        self.diagnostics.borrow().clone()
    }

    /// Wait until the synchronization is likely close to the tip.
    ///
    /// Returns an error if communication with the synchronizer is lost.
    pub async fn wait_until_close_to_tip(&mut self) -> Result<(), watch::error::RecvError> {
        while !self.is_close_to_tip() {
            if self.solo_mining_peers.is_some() {
                // The peer count isn't a watch channel, so also check it periodically.
                tokio::select! {
                    changed = self.latest_sync_length.changed() => changed?,
                    () = tokio::time::sleep(Self::SOLO_MINING_PEER_RECHECK_INTERVAL) => {}
                }
            } else {
                self.latest_sync_length.changed().await?;
            }
        }

        Ok(())
    }
}

impl ChainSyncStatus for SyncStatus {
    /// Check if the synchronization is likely close to the chain tip.
    fn is_close_to_tip(&self) -> bool {
        if self.is_regtest {
            return true;
        }

        if self.is_solo_mining_without_peers() {
            return true;
        }

        let sync_lengths = self.latest_sync_length.borrow();

        // Return early if sync_lengths is empty.
        if sync_lengths.is_empty() {
            return false;
        }

        // Compute the sum of the `sync_lengths`.
        // The sum is computed by saturating addition in order to avoid overflowing.
        let sum = sync_lengths
            .iter()
            .fold(0usize, |sum, rhs| sum.saturating_add(*rhs));

        // Compute the average sync length.
        // This value effectively represents a simple moving average.
        let avg = sum / sync_lengths.len();

        // The synchronization process is close to the chain tip once the
        // average sync length falls below the threshold.
        avg < Self::MIN_DIST_FROM_TIP
    }
}
