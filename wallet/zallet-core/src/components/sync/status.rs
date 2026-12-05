//! The sync engine's published status, and the gate that uses it.
//!
//! [`SyncStatus`] models the two conditions under which the wallet should not be used,
//! mirroring `zcashd`:
//!
//! - [`SyncStatus::CatchingUp`] — the wallet has not yet scanned up to the chain tip, so
//!   its balance is incomplete (analogous to initial block download).
//! - [`SyncStatus::Recovering`] — the sync engine detected that the wallet’s view had
//!   diverged from the chain (a reorg that occurred while Zallet was offline, or a live
//!   reorg) and is rolling back and rescanning (analogous to safe mode).
//! - [`SyncStatus::NodeBehind`] — the node's tip is below the wallet's on the same chain (a
//!   restarted node catching up, or one that lost its newest blocks), so the node may not
//!   have blocks the wallet's notes come from (TCASH WR2-11). Not when the node has the
//!   wallet's tip and only the backend's view of the node lags (TCASH WR3-1).
//!
//! The status is owned and published by the sync engine — the only component that can
//! observe a recovery in progress — and read by the JSON-RPC layer. It is published over
//! a [`watch`] channel, so reading it is a cheap, non-blocking borrow with no network
//! round-trip.

use std::sync::Arc;

use tokio::sync::watch;
use zcash_protocol::consensus::BlockHeight;

// `ensure_available` is only used by the wallet build’s balance and spend RPC methods.
#[cfg(zallet_build = "wallet")]
use {crate::components::json_rpc::server::LegacyCode, jsonrpsee::core::RpcResult};

/// Whether the wallet is usable, and if not, why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SyncStatus {
    /// The wallet has not yet scanned up to the chain tip; its balance is incomplete.
    CatchingUp {
        fully_synced: Option<BlockHeight>,
        tip: BlockHeight,
    },
    /// The wallet is synced to the chain tip and its view is trustworthy.
    Synced,
    /// A chain divergence was detected; the engine is rolling back and rescanning.
    Recovering { rolled_back_to: BlockHeight },
    /// TCASH WR2-11: the node's tip is below the wallet's on the same chain. The wallet waits
    /// for the node: a transaction spending notes from blocks the node lacks would be
    /// rejected, or would leave its inputs locked until it expired.
    NodeBehind {
        node_tip: BlockHeight,
        wallet_tip: BlockHeight,
    },
}

/// The raw signals the sync engine maintains, from which [`SyncStatus`] is derived.
#[derive(Clone, Debug)]
struct SyncSignals {
    /// The latest chain tip height observed from the indexer.
    tip: BlockHeight,
    /// The height to which the wallet is fully scanned (`block_fully_scanned`).
    fully_synced: Option<BlockHeight>,
    /// Whether the wallet had no accounts when `fully_synced` was published, so that it is the
    /// wallet's tip rather than a scanned height (see [`fully_synced_height`]). Stale as soon
    /// as an account is added, until the sync engine publishes again.
    without_accounts: bool,
    /// Whether steady-state sync has reached the chain tip at least once.
    tip_reached: bool,
    /// Set to the rollback target while a divergence is being repaired.
    recovering: Option<BlockHeight>,
    /// TCASH WR2-11: set to the node's and the wallet's tips while the node is behind the
    /// wallet on the same chain.
    node_behind: Option<(BlockHeight, BlockHeight)>,
}

impl SyncSignals {
    /// Derives the externally-visible status.
    ///
    /// `tolerance` is the maximum number of blocks the wallet may trail the tip while
    /// still counting as synced. A wallet that is still backfilling historical state has
    /// `fully_synced` far below the tip, so it derives [`SyncStatus::CatchingUp`].
    ///
    /// `has_accounts` says whether the wallet has accounts now; it is asked only when the
    /// published height assumed none. If accounts were added since, nothing is known to be
    /// scanned for them yet, so the wallet is catching up (TCASH WR1-13).
    fn status(&self, tolerance: u32, has_accounts: impl FnOnce() -> bool) -> SyncStatus {
        // A detected divergence takes priority: even if we happen to be near the tip, the
        // wallet's view is being repaired and must not be used.
        if let Some(rolled_back_to) = self.recovering {
            return SyncStatus::Recovering { rolled_back_to };
        }
        // Then a node behind the wallet: the wallet's own view is complete, but the node it
        // sends through lacks some of its blocks.
        if let Some((node_tip, wallet_tip)) = self.node_behind {
            return SyncStatus::NodeBehind {
                node_tip,
                wallet_tip,
            };
        }
        let fully_synced = if self.without_accounts && has_accounts() {
            None
        } else {
            self.fully_synced
        };
        let within_tip = fully_synced
            .is_some_and(|fs| u32::from(self.tip).saturating_sub(u32::from(fs)) <= tolerance);
        if self.tip_reached && within_tip {
            SyncStatus::Synced
        } else {
            SyncStatus::CatchingUp {
                fully_synced,
                tip: self.tip,
            }
        }
    }
}

/// The height to which the wallet counts as fully synced.
///
/// Normally the height to which it has scanned every block from its birthday
/// (`block_fully_scanned`). A wallet with no accounts has no birthday and nothing to scan,
/// so it is fully synced to its view of the chain tip (TCASH WR1; upstream reported none,
/// leaving a new wallet "catching up" forever).
pub(crate) fn fully_synced_height(
    block_fully_scanned: Option<BlockHeight>,
    has_accounts: bool,
    wallet_tip: Option<BlockHeight>,
) -> Option<BlockHeight> {
    match (block_fully_scanned, has_accounts) {
        (Some(height), _) => Some(height),
        (None, true) => None,
        (None, false) => wallet_tip,
    }
}

/// Writer half, held by the sync engine and shared across its tasks.
///
/// [`watch::Sender::send_modify`] takes `&self`, so the sync tasks can share this (via the
/// inner [`Arc`]) and update it concurrently; the channel serializes updates.
#[derive(Clone)]
pub(crate) struct SyncStatusWriter(Arc<watch::Sender<SyncSignals>>);

impl SyncStatusWriter {
    /// Records the latest observed chain tip height.
    pub(crate) fn set_tip(&self, tip: BlockHeight) {
        self.0.send_modify(|s| s.tip = tip);
    }

    /// Records the height to which the wallet is now fully scanned, and whether the wallet
    /// has no accounts (the height is then its tip; see [`fully_synced_height`]).
    pub(crate) fn set_fully_synced(
        &self,
        fully_synced: Option<BlockHeight>,
        without_accounts: bool,
    ) {
        self.0.send_modify(|s| {
            s.fully_synced = fully_synced;
            s.without_accounts = without_accounts;
        });
    }

    /// Marks that steady-state sync has reached the chain tip.
    pub(crate) fn mark_tip_reached(&self) {
        self.0.send_modify(|s| s.tip_reached = true);
    }

    /// Engages the recovering (safe-mode) state while a divergence is repaired.
    pub(crate) fn begin_recovery(&self, rolled_back_to: BlockHeight) {
        self.0.send_modify(|s| s.recovering = Some(rolled_back_to));
    }

    /// Clears the recovering state once the wallet has caught back up.
    pub(crate) fn end_recovery(&self) {
        self.0.send_modify(|s| s.recovering = None);
    }

    /// TCASH WR2-11: records that the node's tip `node_tip` is below the wallet's tip
    /// `wallet_tip` on the same chain, or with `None` that it no longer is.
    pub(crate) fn set_node_behind(&self, tips: Option<(BlockHeight, BlockHeight)>) {
        self.0.send_if_modified(|s| {
            let changed = s.node_behind != tips;
            s.node_behind = tips;
            changed
        });
    }
}

/// Reader half, held by the JSON-RPC layer.
#[derive(Clone)]
pub(crate) struct SyncStatusReader {
    rx: watch::Receiver<SyncSignals>,
    tolerance: u32,
}

impl SyncStatusReader {
    /// The current sync status. `has_accounts` says whether the wallet has accounts now; it
    /// is asked only while the published status assumes the wallet has none.
    pub(crate) fn status(&self, has_accounts: impl FnOnce() -> bool) -> SyncStatus {
        self.rx
            .borrow()
            .clone()
            .status(self.tolerance, has_accounts)
    }

    /// Returns an error if the wallet is not synced enough to be used.
    ///
    /// Used to gate balance and spend methods: catching up maps to the "still in initial
    /// download" error, and recovering to the "forbidden by safe mode" error.
    #[cfg(zallet_build = "wallet")]
    pub(crate) fn ensure_available(&self, has_accounts: impl FnOnce() -> bool) -> RpcResult<()> {
        match self.status(has_accounts) {
            SyncStatus::Synced => Ok(()),
            SyncStatus::CatchingUp { fully_synced, tip } => {
                let now = fully_synced.map_or_else(
                    || "no block fully synced yet".to_string(),
                    |fs| format!("now at {fs}"),
                );
                Err(LegacyCode::ClientInInitialDownload.with_message(format!(
                    "Wallet is still catching up: wait for the wallet to reach block {tip} \
                     ({now}); balance and spend operations are unavailable until it is synced"
                )))
            }
            SyncStatus::Recovering { rolled_back_to } => Err(LegacyCode::ForbiddenBySafeMode
                .with_message(format!(
                    "Wallet is recovering from a chain reorganization (rolled back to \
                     {rolled_back_to}); balance and spend operations are unavailable until \
                     it has resynced"
                ))),
            SyncStatus::NodeBehind {
                node_tip,
                wallet_tip,
            } => Err(LegacyCode::ClientInInitialDownload.with_message(format!(
                "The node is behind the wallet (node at block {node_tip}, wallet at block \
                 {wallet_tip}): wait for the node to catch up; balance and spend operations \
                 are unavailable until it does"
            ))),
        }
    }
}

/// Creates a linked writer/reader pair, initially [`SyncStatus::CatchingUp`].
///
/// `tolerance` is the maximum number of blocks the wallet may trail the chain tip while
/// still being considered synced (the `sync.lock_threshold` config option).
pub(crate) fn channel(tolerance: u32) -> (SyncStatusWriter, SyncStatusReader) {
    let (tx, rx) = watch::channel(SyncSignals {
        tip: BlockHeight::from_u32(0),
        fully_synced: None,
        without_accounts: false,
        tip_reached: false,
        recovering: None,
        node_behind: None,
    });
    (
        SyncStatusWriter(Arc::new(tx)),
        SyncStatusReader { rx, tolerance },
    )
}

#[cfg(test)]
mod tests {
    use zcash_protocol::consensus::BlockHeight;

    use super::{SyncSignals, SyncStatus, fully_synced_height};

    fn h(height: u32) -> BlockHeight {
        BlockHeight::from_u32(height)
    }

    fn signals() -> SyncSignals {
        SyncSignals {
            tip: h(1000),
            fully_synced: Some(h(1000)),
            without_accounts: false,
            tip_reached: true,
            recovering: None,
            node_behind: None,
        }
    }

    #[test]
    fn synced_when_at_tip_and_reached() {
        assert_eq!(signals().status(100, || unreachable!()), SyncStatus::Synced);
        // Within tolerance still counts as synced.
        let s = SyncSignals {
            fully_synced: Some(h(950)),
            ..signals()
        };
        assert_eq!(s.status(100, || unreachable!()), SyncStatus::Synced);
    }

    #[test]
    fn catching_up_before_tip_reached() {
        let s = SyncSignals {
            tip_reached: false,
            ..signals()
        };
        assert!(matches!(
            s.status(100, || unreachable!()),
            SyncStatus::CatchingUp { .. }
        ));
    }

    #[test]
    fn catching_up_when_backfilling_history() {
        // Tip reached, but historical state is unscanned, so `fully_synced` trails far
        // behind the tip.
        let s = SyncSignals {
            fully_synced: Some(h(200)),
            ..signals()
        };
        assert!(matches!(
            s.status(100, || unreachable!()),
            SyncStatus::CatchingUp { .. }
        ));
    }

    #[test]
    fn catching_up_when_never_synced() {
        let s = SyncSignals {
            fully_synced: None,
            ..signals()
        };
        assert!(matches!(
            s.status(100, || unreachable!()),
            SyncStatus::CatchingUp { .. }
        ));
    }

    #[test]
    fn recovering_takes_priority_over_being_at_tip() {
        let s = SyncSignals {
            recovering: Some(h(900)),
            ..signals()
        };
        assert_eq!(
            s.status(100, || unreachable!()),
            SyncStatus::Recovering {
                rolled_back_to: h(900)
            }
        );
    }

    #[test]
    fn synced_at_exact_tolerance_boundary_but_not_one_past() {
        // Trailing the tip by exactly `tolerance` still counts as synced (tip 1000,
        // fully_synced 900, tolerance 100).
        let at = SyncSignals {
            fully_synced: Some(h(900)),
            ..signals()
        };
        assert_eq!(at.status(100, || unreachable!()), SyncStatus::Synced);
        // One block further behind tips over into catching up.
        let past = SyncSignals {
            fully_synced: Some(h(899)),
            ..signals()
        };
        assert!(matches!(
            past.status(100, || unreachable!()),
            SyncStatus::CatchingUp { .. }
        ));
    }

    #[test]
    fn channel_starts_catching_up() {
        let (_writer, reader) = super::channel(100);
        assert!(matches!(
            reader.status(|| unreachable!()),
            SyncStatus::CatchingUp { .. }
        ));
    }

    #[test]
    fn writer_updates_flow_through_to_the_reader() {
        let (writer, reader) = super::channel(100);

        writer.set_tip(h(1000));
        writer.set_fully_synced(Some(h(1000)), false);
        writer.mark_tip_reached();
        assert_eq!(reader.status(|| unreachable!()), SyncStatus::Synced);

        // A recovery overrides the synced view until it is cleared.
        writer.begin_recovery(h(900));
        assert_eq!(
            reader.status(|| unreachable!()),
            SyncStatus::Recovering {
                rolled_back_to: h(900)
            }
        );

        writer.end_recovery();
        assert_eq!(reader.status(|| unreachable!()), SyncStatus::Synced);
    }

    #[test]
    fn a_wallet_without_accounts_is_synced_to_its_tip() {
        assert_eq!(
            fully_synced_height(Some(h(90)), true, Some(h(100))),
            Some(h(90))
        );
        assert_eq!(fully_synced_height(None, true, Some(h(100))), None);
        assert_eq!(fully_synced_height(None, false, Some(h(100))), Some(h(100)));
        assert_eq!(fully_synced_height(None, false, None), None);
    }

    #[cfg(zallet_build = "wallet")]
    #[test]
    fn catching_up_says_which_block_to_wait_for() {
        let (writer, reader) = super::channel(100);
        writer.set_tip(h(1000));
        assert_eq!(
            reader
                .ensure_available(|| unreachable!())
                .unwrap_err()
                .message(),
            "Wallet is still catching up: wait for the wallet to reach block 1000 (no block \
             fully synced yet); balance and spend operations are unavailable until it is synced"
        );
        writer.set_fully_synced(Some(h(700)), false);
        assert_eq!(
            reader
                .ensure_available(|| unreachable!())
                .unwrap_err()
                .message(),
            "Wallet is still catching up: wait for the wallet to reach block 1000 (now at 700); \
             balance and spend operations are unavailable until it is synced"
        );
    }

    #[cfg(zallet_build = "wallet")]
    #[test]
    fn ensure_available_maps_each_state_to_its_error_code() {
        let (writer, reader) = super::channel(100);

        // Initial state is catching up → `ClientInInitialDownload`.
        assert_eq!(
            reader
                .ensure_available(|| unreachable!())
                .unwrap_err()
                .code(),
            -10
        );

        // Synced → available.
        writer.set_tip(h(1000));
        writer.set_fully_synced(Some(h(1000)), false);
        writer.mark_tip_reached();
        assert!(reader.ensure_available(|| unreachable!()).is_ok());

        // Recovering → `ForbiddenBySafeMode`.
        writer.begin_recovery(h(900));
        assert_eq!(
            reader
                .ensure_available(|| unreachable!())
                .unwrap_err()
                .code(),
            -2
        );
    }

    /// A wallet without accounts is synced to its tip; once an account is added, it is
    /// catching up until the sync engine publishes the account's real scan progress.
    #[test]
    fn adding_the_first_account_waits_for_its_scan() {
        let (writer, reader) = super::channel(100);
        writer.set_tip(h(1000));
        writer.set_fully_synced(Some(h(1000)), true);
        writer.mark_tip_reached();
        assert_eq!(reader.status(|| false), SyncStatus::Synced);
        // An account was added: nothing is known to be scanned for it.
        assert_eq!(
            reader.status(|| true),
            SyncStatus::CatchingUp {
                fully_synced: None,
                tip: h(1000)
            }
        );
        #[cfg(zallet_build = "wallet")]
        assert_eq!(reader.ensure_available(|| true).unwrap_err().code(), -10);
        // The engine publishes its scan: not yet synced, then synced.
        writer.set_fully_synced(Some(h(700)), false);
        assert!(matches!(
            reader.status(|| unreachable!()),
            SyncStatus::CatchingUp { .. }
        ));
        writer.set_fully_synced(Some(h(1000)), false);
        assert_eq!(reader.status(|| unreachable!()), SyncStatus::Synced);
    }

    /// WR2-11: while the node is behind the wallet, the wallet is not synced and refuses
    /// balance and spend operations with a message saying why; a recovery still takes
    /// priority, and the wallet is synced again once the node has caught up.
    #[test]
    fn a_node_behind_the_wallet_locks_it_until_it_catches_up() {
        let (writer, reader) = super::channel(100);
        writer.set_tip(h(1000));
        writer.set_fully_synced(Some(h(1000)), false);
        writer.mark_tip_reached();
        assert_eq!(reader.status(|| unreachable!()), SyncStatus::Synced);

        writer.set_node_behind(Some((h(990), h(1000))));
        assert_eq!(
            reader.status(|| unreachable!()),
            SyncStatus::NodeBehind {
                node_tip: h(990),
                wallet_tip: h(1000)
            }
        );
        #[cfg(zallet_build = "wallet")]
        {
            let error = reader.ensure_available(|| unreachable!()).unwrap_err();
            assert_eq!(error.code(), -10);
            assert_eq!(
                error.message(),
                "The node is behind the wallet (node at block 990, wallet at block 1000): \
                 wait for the node to catch up; balance and spend operations are unavailable \
                 until it does"
            );
        }

        writer.begin_recovery(h(900));
        assert!(matches!(
            reader.status(|| unreachable!()),
            SyncStatus::Recovering { .. }
        ));
        writer.end_recovery();

        writer.set_node_behind(None);
        assert_eq!(reader.status(|| unreachable!()), SyncStatus::Synced);
    }
}
