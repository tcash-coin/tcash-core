//! Tests for syncer status.

use std::{env, sync::Arc, time::Duration};

use futures::{select, FutureExt};
use proptest::prelude::*;
use tokio::{sync::Semaphore, time::timeout};
use zebra_chain::chain_sync_status::ChainSyncStatus;

use super::{super::RecentSyncLengths, SyncStatus};

/// The default number of test cases to run.
const DEFAULT_ASYNC_SYNCHRONIZED_TASKS_PROPTEST_CASES: u32 = 32;

/// The maximum time one test instance should run.
///
/// If the test exceeds this time it is considered to have failed.
const MAX_TEST_EXECUTION: Duration = Duration::from_secs(10);

/// The maximum time to wait for an event to be received.
///
/// If an event is not received in this time, it is considered that it will never be received.
const EVENT_TIMEOUT: Duration = Duration::from_millis(5);

proptest! {
    #![proptest_config(
        proptest::test_runner::Config::with_cases(env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_ASYNC_SYNCHRONIZED_TASKS_PROPTEST_CASES))
    )]

    /// Test if the [`SyncStatus`] correctly waits until the chain tip is reached.
    ///
    /// This is an asynchronous test with two concurrent tasks. The main task mocks chain sync
    /// length updates and verifies if the other task was awakened by the update.
    #[test]
    fn waits_until_close_to_tip(sync_lengths in any::<Vec<usize>>()) {
        let (runtime, _init_guard) = zebra_test::init_async();

        runtime.block_on(async {
            // Only in-process watch channels and semaphores are used, so absence windows can
            // elapse on the runtime's virtual clock without dropping any update scenarios.
            tokio::time::pause();
            timeout(MAX_TEST_EXECUTION, root_task(sync_lengths)).await
        })??;

        /// The root task that the runtime executes.
        ///
        /// Spawns the two concurrent tasks, and sets up the synchronization channels between them.
        async fn root_task(sync_lengths: Vec<usize>) -> Result<(), TestCaseError> {
            let update_events = Arc::new(Semaphore::new(0));
            let wake_events = Arc::new(Semaphore::new(0));

            let (status, recent_sync_lengths) = SyncStatus::new();

            let mut wait_task_handle = tokio::spawn(wait_task(
                status.clone(),
                update_events.clone(),
                wake_events.clone(),
            ))
            .fuse();

            let mut main_task_handle = tokio::spawn(main_task(
                sync_lengths,
                status,
                recent_sync_lengths,
                update_events,
                wake_events,
            ))
            .fuse();

            select! {
                result = main_task_handle => result.expect("Failed to wait for main test task"),
                result = wait_task_handle => result.expect("Failed to wait for wait test task"),
            }
        }

        /// The main task.
        ///
        /// 1. Applies each chain sync length update from the `sync_lengths` parameter.
        /// 2. If necessary, notify the other task that an update was applied. This is to avoid
        ///    having the other task enter an infinite loop while it thinks it has reached the
        ///    chain tip.
        /// 3. Waits to see if the other task sends a wake event, meaning that it awoke because it
        ///    was notified that it has reached the chain tip.
        /// 4. Compares to see if the there was an awake event and if it was expected or not based
        ///    on whether the [`SyncStatus`] says that it's close to the tip.
        async fn main_task(
            sync_lengths: Vec<usize>,
            status: SyncStatus,
            mut recent_sync_lengths: RecentSyncLengths,
            update_events: Arc<Semaphore>,
            wake_events: Arc<Semaphore>,
        ) -> Result<(), TestCaseError> {
            let mut needs_update_event = true;

            for length in sync_lengths {
                recent_sync_lengths.push_extend_tips_length(length);

                if needs_update_event {
                    update_events.add_permits(1);
                }

                let awoke = match timeout(EVENT_TIMEOUT, wake_events.acquire()).await {
                    Ok(permit) => {
                        permit.expect("Semaphore closed prematurely").forget();
                        true
                    }
                    Err(_) => false,
                };

                needs_update_event = awoke;

                assert_eq!(status.is_close_to_tip(), awoke);
            }

            Ok(())
        }

        /// The helper task that repeatedly waits until the chain tip is close.
        ///
        /// 1. Waits for an update event granting permission to run an iteration. This avoids
        ///    looping repeatedly while [`SyncStatus`] reports that it is close to the chain tip.
        /// 2. Waits until [`SyncStatus`] reports that it is close to the chain tip.
        /// 3. Notifies the main task that it awoke, i.e., that the [`SyncStatus`] has finished
        ///    waiting until it was close to the chain tip.
        async fn wait_task(
            mut status: SyncStatus,
            update_events: Arc<Semaphore>,
            wake_events: Arc<Semaphore>,
        ) -> Result<(), TestCaseError> {
            loop {
                update_events.acquire().await.expect("Semaphore closed prematurely").forget();

                // The refactor suggested by clippy is harder to read and understand.
                #[allow(clippy::question_mark)]
                if status.wait_until_close_to_tip().await.is_err() {
                    return Ok(());
                }

                wake_events.add_permits(1);
            }
        }
    }
}

/// Test if totally empty sync lengths array is not near tip.
#[test]
fn empty_sync_lengths() {
    let (status, _recent_sync_lengths) = SyncStatus::new();

    assert!(!status.is_close_to_tip());
}

/// Test if sync lengths array with all zeroes is near tip.
#[test]
fn zero_sync_lengths() {
    let (status, mut recent_sync_lengths) = SyncStatus::new();

    for _ in 0..RecentSyncLengths::MAX_RECENT_LENGTHS {
        recent_sync_lengths.push_extend_tips_length(0);
    }

    assert!(status.is_close_to_tip());
}

/// Test if sync lengths array with high values is not near tip.
#[test]
fn high_sync_lengths() {
    let (status, mut recent_sync_lengths) = SyncStatus::new();

    // The value 500 is based on the fact that sync lengths are around 500
    // blocks long when Zebra is syncing.
    for _ in 0..RecentSyncLengths::MAX_RECENT_LENGTHS {
        recent_sync_lengths.push_extend_tips_length(500);
    }

    assert!(!status.is_close_to_tip());
}

/// TCASH (PLAN Z10, P61 (2)): solo mining without peers is only allowed on TCASH Testnet, only
/// with the internal miner enabled, and only with `mining.tcash_testnet_solo_bootstrap` set.
///
/// The whole truth table, on every network.
#[test]
fn tcash_testnet_solo_mining_is_only_allowed_on_tcash_testnet() {
    use zebra_chain::parameters::{tcash::TcashKind, Network};

    use super::tcash_testnet_solo_mining_allowed;

    let _init_guard = zebra_test::init();

    let mut networks: Vec<Network> = Network::iter().chain(Network::iter_tcash()).collect();
    // Configured Zcash Testnets and Regtest are never allowed either.
    networks.push(Network::new_regtest(Default::default()));

    for network in networks {
        let is_tcash_testnet =
            matches!(&network, Network::Tcash(params) if params.kind() == TcashKind::Testnet);
        for internal_miner in [false, true] {
            for solo_bootstrap in [false, true] {
                assert_eq!(
                    tcash_testnet_solo_mining_allowed(&network, internal_miner, solo_bootstrap),
                    is_tcash_testnet && internal_miner && solo_bootstrap,
                    "{network} internal_miner={internal_miner} solo_bootstrap={solo_bootstrap}"
                );
            }
        }
    }
}

/// TCASH (P61 (2)): the solo bootstrap opt-in is off by default, so a TCASH Testnet node with the
/// internal miner and no peers waits for peers instead of mining a chain of its own.
#[test]
fn tcash_testnet_solo_bootstrap_is_off_by_default() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use zebra_chain::parameters::Network;

    use super::{tcash_testnet_solo_mining_allowed, LivePeerCount};

    let _init_guard = zebra_test::init();

    let mining = zebra_rpc::config::mining::Config::default();
    assert!(!mining.tcash_testnet_solo_bootstrap);

    let network = Network::new_tcash_testnet();
    assert!(!tcash_testnet_solo_mining_allowed(
        &network,
        true,
        mining.tcash_testnet_solo_bootstrap
    ));

    let peers = Arc::new(AtomicUsize::new(0));
    let live_peers = {
        let peers = peers.clone();
        LivePeerCount::new(move || peers.load(Ordering::SeqCst))
    };
    let (status, _recent_sync_lengths) = SyncStatus::new_for_network(&network);
    let status = status.with_tcash_testnet_solo_mining(
        &network,
        true,
        mining.tcash_testnet_solo_bootstrap,
        live_peers,
    );
    assert!(
        !status.is_close_to_tip(),
        "a TCASH Testnet miner with no peers and no opt-in is not at the tip"
    );
}

/// TCASH (PLAN Z10): with solo mining enabled, a TCASH Testnet node is close to the tip while it
/// has no peers, and follows the usual sync length rule as soon as it has a peer. On every other
/// network, and without the internal miner, the peer count is ignored.
#[test]
fn tcash_testnet_solo_mining_sync_status() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use zebra_chain::parameters::Network;

    use super::LivePeerCount;

    let _init_guard = zebra_test::init();

    let peers = Arc::new(AtomicUsize::new(0));
    let live_peers = {
        let peers = peers.clone();
        LivePeerCount::new(move || peers.load(Ordering::SeqCst))
    };

    let tcash_testnet = Network::new_tcash_testnet();
    let (status, mut recent_sync_lengths) = SyncStatus::new_for_network(&tcash_testnet);
    let status =
        status.with_tcash_testnet_solo_mining(&tcash_testnet, true, true, live_peers.clone());

    // No peers: close to the tip, even with no sync lengths.
    assert!(status.is_close_to_tip());

    // A peer: the usual rule, and there are no sync lengths yet.
    peers.store(1, Ordering::SeqCst);
    assert!(!status.is_close_to_tip());
    for _ in 0..RecentSyncLengths::MAX_RECENT_LENGTHS {
        recent_sync_lengths.push_extend_tips_length(500);
    }
    assert!(!status.is_close_to_tip());
    for _ in 0..RecentSyncLengths::MAX_RECENT_LENGTHS {
        recent_sync_lengths.push_extend_tips_length(0);
    }
    assert!(status.is_close_to_tip());

    // Without peers again, even far from the tip by sync lengths.
    for _ in 0..RecentSyncLengths::MAX_RECENT_LENGTHS {
        recent_sync_lengths.push_extend_tips_length(500);
    }
    peers.store(0, Ordering::SeqCst);
    assert!(status.is_close_to_tip());

    // Every other network and TCASH Testnet without the internal miner: no peers and no sync
    // lengths is not close to the tip (Regtest is always close, as upstream).
    let mut others: Vec<(Network, bool)> = Network::iter()
        .chain(Network::iter_tcash())
        .map(|network| (network, true))
        .collect();
    others.push((tcash_testnet.clone(), false));

    for (network, internal_miner) in others {
        if network.is_regtest() || (network == tcash_testnet && internal_miner) {
            continue;
        }
        let (status, _recent_sync_lengths) = SyncStatus::new_for_network(&network);
        let status = status.with_tcash_testnet_solo_mining(
            &network,
            internal_miner,
            true,
            live_peers.clone(),
        );
        assert!(!status.is_close_to_tip(), "{network} {internal_miner}");
    }
}

/// TCASH (PLAN Z10): `wait_until_close_to_tip` returns when a solo-mining TCASH Testnet node loses
/// its peers, even if no sync length changes.
#[tokio::test]
async fn tcash_testnet_solo_mining_wakes_waiters_without_peers() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use zebra_chain::parameters::Network;

    use super::LivePeerCount;

    let _init_guard = zebra_test::init();

    let peers = Arc::new(AtomicUsize::new(1));
    let live_peers = {
        let peers = peers.clone();
        LivePeerCount::new(move || peers.load(Ordering::SeqCst))
    };

    let network = Network::new_tcash_testnet();
    let (status, _recent_sync_lengths) = SyncStatus::new_for_network(&network);
    let mut status = status.with_tcash_testnet_solo_mining(&network, true, true, live_peers);

    assert!(
        timeout(
            Duration::from_millis(1500),
            status.wait_until_close_to_tip()
        )
        .await
        .is_err(),
        "a node with a peer and no sync lengths is not close to the tip"
    );

    peers.store(0, Ordering::SeqCst);
    timeout(Duration::from_secs(5), status.wait_until_close_to_tip())
        .await
        .expect("waiter wakes up after the peers are gone")
        .expect("sync length sender is still alive");
}
