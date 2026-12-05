//! Regression tests for secondary finalized-tip publication, and for the syncer's batched commits
//! (TCASH WR3-2).

use std::{sync::Arc, time::Duration};

use tokio::sync::{broadcast, watch, Notify};
use tower::{Service, ServiceExt};
use zebra_chain::{
    amount::DeferredPoolBalanceChange,
    block::{Block, Height},
    chain_tip::{mock::MockChainTip, ChainTip},
    parameters::Network::Mainnet,
    serialization::ZcashDeserializeInto,
};
use zebra_node_services::mempool::MempoolTxSubscriber;
use zebra_state::{
    arbitrary::Prepare, constants::STATE_DATABASE_KIND, state_database_format_version_in_code,
    write_state_database_format_version_to_disk, ChainTipSender, CheckpointVerifiedBlock, Config,
    DiskWriteBatch, FinalizedBlock, HashOrHeight, NonFinalizedBlocksListener, ReadRequest,
    ReadResponse, Request, Response, TransactionLocation, Treestate, WatchReceiver, WriteDisk,
    ZebraDb,
};
use zebra_test::mock_service::MockService;

use super::{update_finalized_chain_tip, IndexerClient};

tokio::task_local! {
    pub(super) static INCOMPLETE_TIP_READ: Arc<Notify>;
}

#[tokio::test]
async fn finalized_tip_retries_incomplete_body_without_another_notification() {
    let _init_guard = zebra_test::init();
    let cache = tempfile::tempdir().unwrap();
    let config = Config {
        cache_dir: cache.path().to_path_buf(),
        ..Config::default()
    };
    let version = state_database_format_version_in_code();
    let columns = [
        "hash_by_height",
        "height_by_hash",
        "block_header_by_height",
        "tx_by_loc",
        "hash_by_tx_loc",
        "tx_loc_by_hash",
        "utxo_loc_by_transparent_addr_loc",
    ];
    let primary = ZebraDb::new(
        &config,
        STATE_DATABASE_KIND,
        &version,
        &Mainnet,
        true,
        columns.map(str::to_owned),
        false,
    )
    .unwrap();
    write_state_database_format_version_to_disk(&config, &version, &Mainnet).unwrap();
    let block: Arc<Block> = zebra_test::vectors::BLOCK_MAINNET_GENESIS_BYTES
        .zcash_deserialize_into()
        .unwrap();
    let finalized = FinalizedBlock::from_checkpoint_verified(
        CheckpointVerifiedBlock::from(block.clone()),
        Treestate::default(),
        DeferredPoolBalanceChange::zero(),
    );
    let mut batch = DiskWriteBatch::new();
    batch.prepare_block_header_and_transaction_data_batch(primary.db(), &finalized);
    // Expose the tip header and index before its body, as secondary WAL catch-up can do.
    batch.zs_delete(
        &primary.cf_handle("tx_by_loc").unwrap(),
        TransactionLocation::min_for_height(Height::MIN),
    );
    primary.write_batch(batch).unwrap();
    primary.db().flush().unwrap();
    let secondary = ZebraDb::new(
        &config,
        STATE_DATABASE_KIND,
        &version,
        &Mainnet,
        true,
        columns.map(str::to_owned),
        true,
    )
    .unwrap();

    let (mut upstream_tip, upstream_sender) = MockChainTip::new();
    upstream_sender.send_best_tip_height(Height::MIN);
    upstream_tip.mark_best_tip_seen();
    // Leave exactly one unseen upstream notification for the subscription.
    upstream_sender.send_best_tip_hash(block.hash());
    let read_state: MockService<ReadRequest, ReadResponse, _, tower::BoxError> =
        MockService::build().for_unit_tests();
    let (mempool_sender, _) = broadcast::channel(1);
    let (server, address) = crate::indexer::server::init(
        "127.0.0.1:0".parse().unwrap(),
        read_state,
        upstream_tip,
        MempoolTxSubscriber::new(mempool_sender),
    )
    .await
    .unwrap();
    let endpoint = tonic::transport::Endpoint::new(format!("http://{address}"))
        .unwrap()
        .connect_timeout(Duration::from_secs(5));
    let client = IndexerClient::connect(endpoint).await.unwrap();
    let (tip_sender, latest_tip, mut tip_change) = ChainTipSender::new(None, &Mainnet);
    let (started_sender, started_receiver) = watch::channel(false);
    let incomplete_tip_read = Arc::new(Notify::new());
    let updater = tokio::spawn(INCOMPLETE_TIP_READ.scope(
        incomplete_tip_read.clone(),
        update_finalized_chain_tip(secondary, client, tip_sender, started_receiver),
    ));
    tokio::time::timeout(Duration::from_secs(30), incomplete_tip_read.notified())
        .await
        .expect("the consumed notification must attempt an incomplete tip read");
    assert_eq!(latest_tip.best_tip_height_and_hash(), None);

    let mut batch = DiskWriteBatch::new();
    batch.prepare_block_header_and_transaction_data_batch(primary.db(), &finalized);
    primary.write_batch(batch).unwrap();
    primary.db().flush().unwrap();
    tokio::time::timeout(Duration::from_secs(30), tip_change.wait_for_tip_change())
        .await
        .expect("the pending update must retry without a second upstream notification")
        .unwrap();
    assert_eq!(
        latest_tip.best_tip_height_and_hash(),
        Some((Height::MIN, block.hash()))
    );

    started_sender.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), updater)
        .await
        .expect("non-finalized sync handover must stop the updater")
        .unwrap();
    server.abort();
}

/// TCASH WR3-2: Mainnet test-vector blocks 0 to 10.
fn mainnet_blocks() -> Vec<Arc<Block>> {
    Mainnet
        .blockchain_map()
        .range(0..=10)
        .map(|(_height, bytes)| {
            bytes
                .zcash_deserialize_into()
                .map(Arc::new)
                .expect("test vectors deserialize")
        })
        .collect()
}

/// TCASH WR3-2: a primary state on disk at `config`, whose checkpoints end at `max_checkpoint`,
/// with `blocks` up to that height finalized and the rest committed to its non-finalized state.
async fn primary_state(
    config: &Config,
    blocks: &[Arc<Block>],
    max_checkpoint: usize,
) -> (
    tower::util::BoxService<Request, Response, tower::BoxError>,
    zebra_state::ReadStateService,
    zebra_state::LatestChainTip,
) {
    let max_checkpoint_height = Height(u32::try_from(max_checkpoint).expect("small height"));
    let (mut state, read_state, latest_chain_tip, _) =
        zebra_state::init(config.clone(), &Mainnet, max_checkpoint_height, 0).await;
    for (height, block) in blocks.iter().enumerate() {
        let request = if height <= max_checkpoint {
            Request::CommitCheckpointVerifiedBlock(CheckpointVerifiedBlock::from(block.clone()))
        } else {
            Request::CommitSemanticallyVerifiedBlock(block.clone().prepare())
        };
        commit_to(&mut state, request).await;
    }
    (state, read_state, latest_chain_tip)
}

/// TCASH WR3-2: commits a block to a primary state.
async fn commit_to(
    state: &mut tower::util::BoxService<Request, Response, tower::BoxError>,
    request: Request,
) {
    state
        .ready()
        .await
        .expect("the state is ready")
        .call(request)
        .await
        .expect("the test vector block commits");
}

/// TCASH WR3-2: the syncer publishes the blocks it commits once for each batch: none of a batch is
/// published before the batch ends, and then the whole batch is, as one-by-one commits would have
/// left it. Publishing with nothing new committed publishes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn committed_blocks_are_published_once_per_batch() {
    let _init_guard = zebra_test::init();
    let cache = tempfile::tempdir().unwrap();
    let config = Config {
        cache_dir: cache.path().to_path_buf(),
        ..Config::default()
    };
    let blocks = mainnet_blocks();
    let (_state, _read_state, _tip) = primary_state(&config, &blocks[..=1], 1).await;

    let (_secondary, db, non_finalized_state_sender) =
        zebra_state::spawn_init_read_only(config, &Mainnet)
            .await
            .unwrap()
            .unwrap();
    let mut published = non_finalized_state_sender.subscribe();
    let (chain_tip_sender, latest_tip, _tip_change) = ChainTipSender::new(None, &Mainnet);
    let channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
    let mut syncer = super::TrustedChainSync {
        indexer_rpc_client: IndexerClient::new(channel),
        db,
        non_finalized_state: zebra_state::NonFinalizedState::new(&Mainnet),
        chain_tip_sender,
        non_finalized_state_sender,
        started_sync_sender: watch::channel(false).0,
        unpublished_blocks: 0,
    };
    syncer.try_catch_up_with_primary().await;

    for block in &blocks[2..] {
        syncer
            .try_commit(block.clone().prepare())
            .await
            .expect("the test vector block commits");
    }
    assert!(
        !published.has_changed().unwrap(),
        "nothing is published before the batch ends"
    );
    assert_eq!(latest_tip.best_tip_height(), None);

    syncer.publish().await;
    let tip = blocks.last().unwrap();
    assert!(published.has_changed().unwrap());
    let state = published.borrow_and_update().clone();
    assert_eq!(
        state.best_tip(),
        Some((Height(10), tip.hash())),
        "the whole batch is published"
    );
    assert_eq!(state.best_chain_len(), Some(9));
    assert_eq!(
        latest_tip.best_tip_height_and_hash(),
        Some((Height(10), tip.hash()))
    );

    syncer.publish().await;
    assert!(!published.has_changed().unwrap(), "nothing new to publish");
}

/// TCASH WR3-2, WR3-3: a fake zebrad indexer, serving the non-finalized state it is sent on its
/// watch channel (as zebrad's does from its state service) and `blocks` by height or hash.
async fn fake_node(
    blocks: Vec<Arc<Block>>,
    node_state: watch::Receiver<zebra_state::NonFinalizedState>,
    chain_tip: zebra_state::LatestChainTip,
) -> (
    tokio::task::JoinHandle<Result<(), tower::BoxError>>,
    std::net::SocketAddr,
) {
    let read_state = tower::service_fn(move |request| {
        let node_state = node_state.clone();
        let blocks = blocks.clone();
        async move {
            match request {
                ReadRequest::NonFinalizedBlocksListener { known_chain_tips } => Ok(
                    ReadResponse::NonFinalizedBlocksListener(NonFinalizedBlocksListener::spawn(
                        WatchReceiver::new(node_state),
                        known_chain_tips,
                    )),
                ),
                ReadRequest::Block(hash_or_height) => Ok(ReadResponse::Block(
                    blocks
                        .iter()
                        .find(|block| match hash_or_height {
                            HashOrHeight::Hash(hash) => block.hash() == hash,
                            HashOrHeight::Height(height) => block.coinbase_height() == Some(height),
                        })
                        .cloned(),
                )),
                request => Err(tower::BoxError::from(format!(
                    "unexpected request {request:?}"
                ))),
            }
        }
    });
    let (mempool_sender, _) = broadcast::channel(1);
    let (server, address) = crate::indexer::server::init(
        "127.0.0.1:0".parse().unwrap(),
        read_state,
        chain_tip,
        MempoolTxSubscriber::new(mempool_sender),
    )
    .await
    .unwrap();
    (server, address)
}

/// TCASH WR3-2, WR3-3: waits until `latest_tip` is at `height`.
async fn reach(
    latest_tip: &zebra_state::LatestChainTip,
    tip_change: &mut zebra_state::ChainTipChange,
    height: Height,
) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while latest_tip.best_tip_height() != Some(height) {
            tip_change.wait_for_tip_change().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the syncer reaches {height:?} (it is at {:?})",
            latest_tip.best_tip_height()
        )
    });
}

/// TCASH WR3-2, WR3-3: asserts that `read_state` serves `blocks`.
async fn assert_serves(read_state: &zebra_state::ReadStateService, blocks: &[Arc<Block>]) {
    for block in blocks {
        let height = block.coinbase_height().unwrap();
        let ReadResponse::Block(served) = read_state
            .clone()
            .oneshot(ReadRequest::Block(height.into()))
            .await
            .unwrap()
        else {
            unreachable!("a block request gets a block response")
        };
        assert_eq!(
            served.as_ref(),
            Some(block),
            "the syncer serves block {height:?}"
        );
    }
}

/// TCASH WR3-2: a syncer started under a node with non-finalized blocks catches up with all of
/// them (as batches), serves them, and then follows a new block on its own.
#[tokio::test(flavor = "multi_thread")]
async fn syncer_catches_up_with_the_nodes_non_finalized_chain_and_follows_it() {
    let _init_guard = zebra_test::init();
    let cache = tempfile::tempdir().unwrap();
    let config = Config {
        cache_dir: cache.path().to_path_buf(),
        ..Config::default()
    };
    let blocks = mainnet_blocks();
    let (_state, _read_state, latest_chain_tip) = primary_state(&config, &blocks[..=1], 1).await;

    // The node's non-finalized chain: blocks 2 to 9 on its finalized blocks 0 and 1.
    let (_node_read_state, node_db, _) =
        zebra_state::spawn_init_read_only(config.clone(), &Mainnet)
            .await
            .unwrap()
            .unwrap();
    let mut node_state = zebra_state::NonFinalizedState::new(&Mainnet);
    node_state
        .commit_new_chain(blocks[2].clone().prepare(), &node_db)
        .unwrap();
    for block in &blocks[3..10] {
        node_state
            .commit_block(block.clone().prepare(), &node_db)
            .unwrap();
    }
    let (node_state_sender, node_state_receiver) = watch::channel(node_state.clone());
    let (server, address) = fake_node(blocks.clone(), node_state_receiver, latest_chain_tip).await;

    let (synced_read_state, latest_tip, mut tip_change, sync_task) =
        super::init_read_state_with_syncer(config, &Mainnet, address)
            .await
            .unwrap()
            .unwrap();

    reach(&latest_tip, &mut tip_change, Height(9)).await;
    assert_serves(&synced_read_state, &blocks[..10]).await;

    node_state
        .commit_block(blocks[10].clone().prepare(), &node_db)
        .unwrap();
    node_state_sender.send_replace(node_state);
    reach(&latest_tip, &mut tip_change, Height(10)).await;
    assert_eq!(
        latest_tip.best_tip_hash(),
        Some(blocks[10].hash()),
        "the syncer follows the node's new block"
    );

    sync_task.abort();
    server.abort();
}

/// TCASH WR3-3: when the node finalizes blocks faster than they are streamed (a node syncing
/// fast), the secondary can catch up past a block just committed, and pruning empties the
/// syncer's non-finalized state. The syncer publishes the finalized tip and keeps following the
/// node; upstream's syncer panicked ("unexpected empty non-finalized state"), freezing the view.
#[tokio::test(flavor = "multi_thread")]
async fn syncer_survives_the_node_finalizing_the_blocks_it_streams() {
    let _init_guard = zebra_test::init();
    let cache = tempfile::tempdir().unwrap();
    let config = Config {
        cache_dir: cache.path().to_path_buf(),
        ..Config::default()
    };
    let blocks = mainnet_blocks();
    // Checkpoints up to 5, so the primary can finalize blocks 2 to 5 later.
    let (mut state, _read_state, latest_chain_tip) = primary_state(&config, &blocks[..=1], 5).await;

    // The node's non-finalized chain grows 2..=3, 2..=5, then 2..=6.
    let (_node_read_state, node_db, _) =
        zebra_state::spawn_init_read_only(config.clone(), &Mainnet)
            .await
            .unwrap()
            .unwrap();
    let mut node_state = zebra_state::NonFinalizedState::new(&Mainnet);
    node_state
        .commit_new_chain(blocks[2].clone().prepare(), &node_db)
        .unwrap();
    node_state
        .commit_block(blocks[3].clone().prepare(), &node_db)
        .unwrap();
    let to_3 = node_state.clone();
    for block in &blocks[4..=5] {
        node_state
            .commit_block(block.clone().prepare(), &node_db)
            .unwrap();
    }
    let to_5 = node_state.clone();
    node_state
        .commit_block(blocks[6].clone().prepare(), &node_db)
        .unwrap();
    let to_6 = node_state;

    let (node_state_sender, node_state_receiver) = watch::channel(to_3);
    let (server, address) = fake_node(blocks.clone(), node_state_receiver, latest_chain_tip).await;
    let (synced_read_state, latest_tip, mut tip_change, sync_task) =
        super::init_read_state_with_syncer(config, &Mainnet, address)
            .await
            .unwrap()
            .unwrap();
    reach(&latest_tip, &mut tip_change, Height(3)).await;

    // The primary finalizes 2 to 5 before the syncer gets 4 and 5.
    for block in &blocks[2..=5] {
        commit_to(
            &mut state,
            Request::CommitCheckpointVerifiedBlock(CheckpointVerifiedBlock::from(block.clone())),
        )
        .await;
    }
    node_state_sender.send_replace(to_5);
    reach(&latest_tip, &mut tip_change, Height(5)).await;
    assert_serves(&synced_read_state, &blocks[..=5]).await;

    node_state_sender.send_replace(to_6);
    reach(&latest_tip, &mut tip_change, Height(6)).await;
    assert_serves(&synced_read_state, &blocks[..=6]).await;
    assert!(!sync_task.is_finished(), "the sync task keeps running");

    sync_task.abort();
    server.abort();
}

/// TCASH WR3-3: when the node has finalized and pruned blocks above the syncer's tip that the
/// syncer never received (it lagged a node syncing fast), the node streams only blocks above a
/// gap. The syncer fetches the missing blocks from the node and follows it; upstream's syncer
/// failed every block with `NotReadyToBeCommitted`, and its view of the node stalled for good.
#[tokio::test(flavor = "multi_thread")]
async fn syncer_bridges_blocks_the_node_pruned_before_streaming_them() {
    let _init_guard = zebra_test::init();
    let cache = tempfile::tempdir().unwrap();
    let config = Config {
        cache_dir: cache.path().to_path_buf(),
        ..Config::default()
    };
    let blocks = mainnet_blocks();
    let (_state, _read_state, latest_chain_tip) = primary_state(&config, &blocks[..=1], 1).await;

    // The node's non-finalized chain is 2..=3, then 6..=9: it has finalized (and pruned) 2 to 5,
    // though this test's primary database doesn't have them, as a secondary lagging its primary.
    let (_node_read_state, node_db, _) =
        zebra_state::spawn_init_read_only(config.clone(), &Mainnet)
            .await
            .unwrap()
            .unwrap();
    let mut node_state = zebra_state::NonFinalizedState::new(&Mainnet);
    node_state
        .commit_new_chain(blocks[2].clone().prepare(), &node_db)
        .unwrap();
    node_state
        .commit_block(blocks[3].clone().prepare(), &node_db)
        .unwrap();
    let to_3 = node_state.clone();
    for block in &blocks[4..=9] {
        node_state
            .commit_block(block.clone().prepare(), &node_db)
            .unwrap();
    }
    for _ in 2..=5 {
        node_state.finalize();
    }
    let from_6 = node_state;

    let (node_state_sender, node_state_receiver) = watch::channel(to_3);
    let (server, address) = fake_node(blocks.clone(), node_state_receiver, latest_chain_tip).await;
    let (synced_read_state, latest_tip, mut tip_change, sync_task) =
        super::init_read_state_with_syncer(config, &Mainnet, address)
            .await
            .unwrap()
            .unwrap();
    reach(&latest_tip, &mut tip_change, Height(3)).await;

    node_state_sender.send_replace(from_6);
    reach(&latest_tip, &mut tip_change, Height(9)).await;
    assert_serves(&synced_read_state, &blocks[..=9]).await;

    sync_task.abort();
    server.abort();
}

/// TCASH WR3-3, WR3-8: when the syncer's non-finalized blocks don't lead to the node's best chain
/// (it holds a block the node replaced), and the node has pruned the blocks in between, bridging
/// by height can't attach: the syncer drops its non-finalized blocks and resyncs from the
/// finalized tip, then follows the node.
#[tokio::test(flavor = "multi_thread")]
async fn syncer_resyncs_from_the_finalized_tip_when_its_blocks_dont_lead_to_the_nodes() {
    let _init_guard = zebra_test::init();
    let cache = tempfile::tempdir().unwrap();
    let config = Config {
        cache_dir: cache.path().to_path_buf(),
        ..Config::default()
    };
    let blocks = mainnet_blocks();
    let (_state, _read_state, latest_chain_tip) = primary_state(&config, &blocks[..=1], 1).await;

    // A block 3' that the node replaces: block 3 with a later time, so another hash.
    let mut fork = Arc::unwrap_or_clone(blocks[3].clone());
    let header = Arc::make_mut(&mut fork.header);
    header.time += chrono::Duration::seconds(1);
    let fork = Arc::new(fork);
    assert_ne!(fork.hash(), blocks[3].hash());

    // The node first has 2 and 3', then 6..=9 on 2..=5, having finalized and pruned 2 to 5.
    let (_node_read_state, node_db, _) =
        zebra_state::spawn_init_read_only(config.clone(), &Mainnet)
            .await
            .unwrap()
            .unwrap();
    let mut on_fork = zebra_state::NonFinalizedState::new(&Mainnet);
    on_fork
        .commit_new_chain(blocks[2].clone().prepare(), &node_db)
        .unwrap();
    on_fork
        .commit_block(fork.clone().prepare(), &node_db)
        .unwrap();
    let mut node_state = zebra_state::NonFinalizedState::new(&Mainnet);
    node_state
        .commit_new_chain(blocks[2].clone().prepare(), &node_db)
        .unwrap();
    for block in &blocks[3..=9] {
        node_state
            .commit_block(block.clone().prepare(), &node_db)
            .unwrap();
    }
    for _ in 2..=5 {
        node_state.finalize();
    }

    let (node_state_sender, node_state_receiver) = watch::channel(on_fork);
    let (server, address) = fake_node(blocks.clone(), node_state_receiver, latest_chain_tip).await;
    let (synced_read_state, latest_tip, mut tip_change, sync_task) =
        super::init_read_state_with_syncer(config, &Mainnet, address)
            .await
            .unwrap()
            .unwrap();
    reach(&latest_tip, &mut tip_change, Height(3)).await;
    assert_eq!(latest_tip.best_tip_hash(), Some(fork.hash()));

    node_state_sender.send_replace(node_state);
    reach(&latest_tip, &mut tip_change, Height(9)).await;
    assert_serves(&synced_read_state, &blocks[..=9]).await;

    sync_task.abort();
    server.abort();
}
