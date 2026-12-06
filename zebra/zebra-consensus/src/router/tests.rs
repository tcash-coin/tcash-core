//! Tests for chain verification

#![allow(clippy::unwrap_in_result)]

use std::{sync::Arc, time::Duration};

use color_eyre::eyre::Report;
use once_cell::sync::Lazy;
use tower::{layer::Layer, timeout::TimeoutLayer};

use zebra_chain::{
    block::Block,
    serialization::{ZcashDeserialize, ZcashDeserializeInto},
};
use zebra_state as zs;
use zebra_test::transcript::{ExpectedTranscriptError, Transcript};

use super::*;

/// The timeout we apply to each verify future during testing.
///
/// The checkpoint verifier uses `tokio::sync::oneshot` channels as futures.
/// If the verifier doesn't send a message on the channel, any tests that
/// await the channel future will hang.
///
/// The block verifier waits for the previous block to reach the state service.
/// If that never happens, the test can hang.
///
/// This value is set to a large value, to avoid spurious failures due to
/// high system load.
const VERIFY_TIMEOUT_SECONDS: u64 = 10;

/// Startup stays responsive while its completion handle covers the actual table initializer.
#[test]
fn startup_preload_initializes_orchard_tree_tables_without_waiting() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(120), async {
            let (release, blocked) = std::sync::mpsc::channel();
            let (started, ready) = oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(120)).unwrap();
            });
            ready.await.unwrap();

            let state = tower::service_fn(|request| async move {
                Ok::<_, BoxError>(match request {
                    zs::Request::Tip => zs::Response::Tip(None),
                    zs::Request::BestChainBlockHash(_) => zs::Response::BlockHash(None),
                    _ => panic!("unexpected state request during initialization"),
                })
            });
            let (_router, _transaction, handles, _) = tokio::time::timeout(
                Duration::from_secs(VERIFY_TIMEOUT_SECONDS),
                init(
                    Config::default(),
                    &Network::Mainnet,
                    state,
                    oneshot::channel::<
                        Buffer<
                            BoxService<mempool::Request, mempool::Response, BoxError>,
                            mempool::Request,
                        >,
                    >()
                    .1,
                ),
            )
            .await
            .expect("router initialization must not await queued table construction");
            tokio::task::yield_now().await;
            assert!(
                !handles.state_checkpoint_verify_handle.is_finished(),
                "the startup handle must cover queued table construction"
            );

            release.send(()).unwrap();
            blocker.await.unwrap();
            handles.state_checkpoint_verify_handle.await.unwrap();
            let orchard_merkle = sinsemilla::HashDomain::new("z.cash:Orchard-MerkleCRH");
            assert!(orchard_merkle.precomputed_message_words() >= 52);
        })
        .await
    });
    runtime.shutdown_timeout(Duration::from_secs(5));
    result.expect("startup table preload must finish without delaying initialization");
}

/// Generate a block with no transactions (not even a coinbase transaction).
///
/// The generated block should fail validation.
pub fn block_no_transactions() -> Block {
    Block {
        header: zebra_test::vectors::DUMMY_HEADER[..]
            .zcash_deserialize_into()
            .unwrap(),
        transactions: Vec::new(),
    }
}

/// Return a new chain verifier and state service,
/// using the hard-coded checkpoint list for `network`.
async fn verifiers_from_network(
    network: Network,
) -> (
    Buffer<BoxService<Request, block::Hash, RouterError>, Request>,
    Buffer<BoxService<zs::Request, zs::Response, BoxError>, zs::Request>,
) {
    let state_service = zs::init_test(&network).await;
    let (
        block_verifier_router,
        _transaction_verifier,
        _groth16_download_handle,
        _max_checkpoint_height,
    ) = crate::router::init_test(Config::default(), &network, state_service.clone()).await;

    // We can drop the download task handle here, because:
    // - if the download task fails, the tests will panic, and
    // - if the download task hangs, the tests will hang.

    (block_verifier_router, state_service)
}

static BLOCK_VERIFY_TRANSCRIPT_GENESIS: Lazy<
    Vec<(Request, Result<block::Hash, ExpectedTranscriptError>)>,
> = Lazy::new(|| {
    let block: Arc<_> =
        Block::zcash_deserialize(&zebra_test::vectors::BLOCK_MAINNET_GENESIS_BYTES[..])
            .unwrap()
            .into();
    let hash = Ok(block.hash());

    vec![(Request::Commit(block), hash)]
});

static BLOCK_VERIFY_TRANSCRIPT_GENESIS_FAIL: Lazy<
    Vec<(Request, Result<block::Hash, ExpectedTranscriptError>)>,
> = Lazy::new(|| {
    let block: Arc<_> =
        Block::zcash_deserialize(&zebra_test::vectors::BLOCK_MAINNET_GENESIS_BYTES[..])
            .unwrap()
            .into();

    vec![(Request::Commit(block), Err(ExpectedTranscriptError::Any))]
});

static NO_COINBASE_TRANSCRIPT: Lazy<Vec<(Request, Result<block::Hash, ExpectedTranscriptError>)>> =
    Lazy::new(|| {
        let block = block_no_transactions();

        vec![(
            Request::Commit(Arc::new(block)),
            Err(ExpectedTranscriptError::Any),
        )]
    });

static NO_COINBASE_STATE_TRANSCRIPT: Lazy<
    Vec<(zs::Request, Result<zs::Response, ExpectedTranscriptError>)>,
> = Lazy::new(|| {
    let block = block_no_transactions();
    let hash = block.hash();

    vec![(
        zs::Request::Block(hash.into()),
        Ok(zs::Response::Block(None)),
    )]
});

static STATE_VERIFY_TRANSCRIPT_GENESIS: Lazy<
    Vec<(zs::Request, Result<zs::Response, ExpectedTranscriptError>)>,
> = Lazy::new(|| {
    let block: Arc<_> =
        Block::zcash_deserialize(&zebra_test::vectors::BLOCK_MAINNET_GENESIS_BYTES[..])
            .unwrap()
            .into();
    let hash = block.hash();

    vec![(
        zs::Request::Block(hash.into()),
        Ok(zs::Response::Block(Some(block))),
    )]
});

#[tokio::test(flavor = "multi_thread")]
async fn verify_checkpoint_test() -> Result<(), Report> {
    verify_checkpoint(Config {
        checkpoint_sync: true,
    })
    .await?;
    verify_checkpoint(Config {
        checkpoint_sync: false,
    })
    .await?;

    Ok(())
}

/// Test that checkpoint verifies work.
///
/// Also tests the `chain::init` function.
#[spandoc::spandoc]
async fn verify_checkpoint(config: Config) -> Result<(), Report> {
    let _init_guard = zebra_test::init();

    let network = Network::Mainnet;

    // Test that the chain::init function works. Most of the other tests use
    // init_from_verifiers.
    //
    // Download task panics and timeouts are propagated to the tests that use Groth16 verifiers.
    let (
        block_verifier_router,
        _transaction_verifier,
        _groth16_download_handle,
        _max_checkpoint_height,
    ) = super::init_test(config.clone(), &network, zs::init_test(&network).await).await;

    // Add a timeout layer
    let block_verifier_router =
        TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(block_verifier_router);

    let transcript = Transcript::from(BLOCK_VERIFY_TRANSCRIPT_GENESIS.iter().cloned());
    transcript.check(block_verifier_router).await.unwrap();

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_fail_no_coinbase_test() -> Result<(), Report> {
    verify_fail_no_coinbase().await
}

/// Test that blocks with no coinbase height are rejected by the BlockVerifierRouter
///
/// BlockVerifierRouter uses the block height to decide between the CheckpointVerifier
/// and SemanticBlockVerifier. This is the error case, where there is no height.
#[spandoc::spandoc]
async fn verify_fail_no_coinbase() -> Result<(), Report> {
    let _init_guard = zebra_test::init();

    let (router, state_service) = verifiers_from_network(Network::Mainnet).await;

    // Add a timeout layer
    let block_verifier_router =
        TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(router);

    let transcript = Transcript::from(NO_COINBASE_TRANSCRIPT.iter().cloned());
    transcript.check(block_verifier_router).await.unwrap();

    let transcript = Transcript::from(NO_COINBASE_STATE_TRANSCRIPT.iter().cloned());
    transcript.check(state_service).await.unwrap();

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn round_trip_checkpoint_test() -> Result<(), Report> {
    round_trip_checkpoint().await
}

/// Test that state updates work
#[spandoc::spandoc]
async fn round_trip_checkpoint() -> Result<(), Report> {
    let _init_guard = zebra_test::init();

    let (block_verifier_router, state_service) = verifiers_from_network(Network::Mainnet).await;

    // Add a timeout layer
    let block_verifier_router =
        TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(block_verifier_router);

    let transcript = Transcript::from(BLOCK_VERIFY_TRANSCRIPT_GENESIS.iter().cloned());
    transcript.check(block_verifier_router).await.unwrap();

    let transcript = Transcript::from(STATE_VERIFY_TRANSCRIPT_GENESIS.iter().cloned());
    transcript.check(state_service).await.unwrap();

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_fail_add_block_checkpoint_test() -> Result<(), Report> {
    verify_fail_add_block_checkpoint().await
}

/// Test that the state rejects duplicate block adds
#[spandoc::spandoc]
async fn verify_fail_add_block_checkpoint() -> Result<(), Report> {
    let _init_guard = zebra_test::init();

    let (block_verifier_router, state_service) = verifiers_from_network(Network::Mainnet).await;

    // Add a timeout layer
    let block_verifier_router =
        TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(block_verifier_router);

    let transcript = Transcript::from(BLOCK_VERIFY_TRANSCRIPT_GENESIS.iter().cloned());
    transcript
        .check(block_verifier_router.clone())
        .await
        .unwrap();

    let transcript = Transcript::from(STATE_VERIFY_TRANSCRIPT_GENESIS.iter().cloned());
    transcript.check(state_service.clone()).await.unwrap();

    let transcript = Transcript::from(BLOCK_VERIFY_TRANSCRIPT_GENESIS_FAIL.iter().cloned());
    transcript
        .check(block_verifier_router.clone())
        .await
        .unwrap();

    let transcript = Transcript::from(STATE_VERIFY_TRANSCRIPT_GENESIS.iter().cloned());
    transcript.check(state_service.clone()).await.unwrap();

    Ok(())
}

/// The embedded TCASH Testnet and Regtest genesis blocks pass the checkpoint verifier through the
/// router on a fresh state, as `zebrad start` commits them. After genesis, every chain value pool
/// is zero, the genesis output is not a UTXO, and the next block template builds on genesis at
/// height 1.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_genesis_blocks_commit_and_create_no_value() -> Result<(), Report> {
    use color_eyre::eyre::eyre;
    use tower::{Service, ServiceExt};
    use zebra_chain::{
        amount::{Amount, NonNegative},
        block::genesis::tcash::genesis_block,
        parameters::tcash::TcashKind,
        transparent::OutPoint,
        value_balance::ValueBalance,
    };

    let _init_guard = zebra_test::init();

    for kind in [TcashKind::Testnet, TcashKind::Regtest] {
        let network = Network::new_tcash(kind);
        let genesis = genesis_block(kind).expect("TCASH Testnet and Regtest have genesis blocks");

        let (state, mut read_state, _, _) = zs::init_test_services(&network).await;
        let (router, _, _, max_checkpoint_height) =
            crate::router::init_test(Config::default(), &network, state).await;
        // TCASH Testnet checkpoint-syncs through its shipped list (audit T5); Regtest's list is
        // genesis only.
        let expected_max_checkpoint_height = match kind {
            TcashKind::Testnet => network.checkpoint_list().max_height(),
            TcashKind::Regtest | TcashKind::Mainnet => Height(0),
        };
        assert_eq!(
            max_checkpoint_height, expected_max_checkpoint_height,
            "{network}"
        );

        let router = TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(router);
        let hash = router
            .oneshot(Request::Commit(genesis.clone()))
            .await
            .map_err(|error| eyre!("{network} genesis must verify: {error}"))?;
        assert_eq!(hash, network.genesis_hash(), "{network}");

        let zs::ReadResponse::TipPoolValues {
            tip_height,
            tip_hash,
            value_balance,
        } = read_state
            .ready()
            .await
            .map_err(|e| eyre!(e))?
            .call(zs::ReadRequest::TipPoolValues)
            .await
            .map_err(|e| eyre!(e))?
        else {
            unreachable!("wrong response to TipPoolValues");
        };
        assert_eq!((tip_height, tip_hash), (Height(0), hash), "{network}");
        assert_eq!(
            value_balance,
            ValueBalance::<NonNegative>::zero(),
            "{network}"
        );
        for (pool, amount) in [
            ("transparent", value_balance.transparent_amount()),
            ("Sprout", value_balance.sprout_amount()),
            ("Sapling", value_balance.sapling_amount()),
            ("Orchard", value_balance.orchard_amount()),
            ("Ironwood", value_balance.ironwood_amount()),
            ("deferred", value_balance.deferred_amount()),
            ("NSM", value_balance.nsm_amount()),
        ] {
            assert_eq!(
                amount,
                Amount::<NonNegative>::zero(),
                "{network} {pool} pool"
            );
        }

        // The zero-value `OP_RETURN` genesis output is not in the UTXO set.
        let genesis_output = OutPoint::from_usize(genesis.transactions[0].hash(), 0);
        let response = read_state
            .ready()
            .await
            .map_err(|e| eyre!(e))?
            .call(zs::ReadRequest::UnspentBestChainUtxo(genesis_output))
            .await
            .map_err(|e| eyre!(e))?;
        assert!(
            matches!(response, zs::ReadResponse::UnspentBestChainUtxo(None)),
            "{network}: {response:?}"
        );

        // A block template at height 1 builds on genesis.
        let zs::ReadResponse::ChainInfo(chain_info) = read_state
            .ready()
            .await
            .map_err(|e| eyre!(e))?
            .call(zs::ReadRequest::ChainInfo)
            .await
            .map_err(|e| eyre!(e))?
        else {
            unreachable!("wrong response to ChainInfo");
        };
        assert_eq!(chain_info.tip_hash, hash, "{network}");
        assert_eq!(chain_info.tip_height, Height(0), "{network}");
        assert_eq!(
            chain_info.chain_value_pools,
            ValueBalance::<NonNegative>::zero(),
            "{network}"
        );
    }

    Ok(())
}

/// Audit T5: with `checkpoint_sync` (the default), TCASH Testnet routes every block up to its last
/// shipped checkpoint to the checkpoint verifier, as upstream does for Zcash Mainnet and Testnet.
/// Without it, only the mandatory checkpoint (genesis on TCASH) is used. TCASH Mainnet and Regtest
/// are genesis only either way.
#[test]
fn tcash_max_checkpoint_heights() {
    use zebra_chain::parameters::tcash::TcashKind;

    let _init_guard = zebra_test::init();

    for kind in [TcashKind::Mainnet, TcashKind::Testnet, TcashKind::Regtest] {
        let network = Network::new_tcash(kind);
        let shipped = match kind {
            // Pinned in zebra-chain's `tcash_testnet_checkpoints_are_the_shipped_list`.
            TcashKind::Testnet => network.checkpoint_list().max_height(),
            TcashKind::Mainnet | TcashKind::Regtest => Height(0),
        };
        for (checkpoint_sync, expected) in [(true, shipped), (false, Height(0))] {
            let (list, max_checkpoint_height) =
                init_checkpoint_list(Config { checkpoint_sync }, &network);
            assert_eq!(list, network.checkpoint_list(), "{network}");
            assert_eq!(
                max_checkpoint_height, expected,
                "{network} checkpoint_sync = {checkpoint_sync}"
            );
        }
    }
}

/// A genesis block is only accepted on its own network.
#[tokio::test(flavor = "multi_thread")]
async fn genesis_blocks_are_rejected_on_other_networks() -> Result<(), Report> {
    use tower::ServiceExt;
    use zebra_chain::block::genesis::{regtest_genesis_block, tcash};

    let _init_guard = zebra_test::init();

    let candidates = [
        (
            Network::new_tcash_testnet(),
            tcash::tcash_testnet_genesis_block(),
        ),
        (
            Network::new_tcash_regtest(),
            tcash::tcash_regtest_genesis_block(),
        ),
        (
            Network::new_regtest(Default::default()),
            regtest_genesis_block(),
        ),
    ];

    for (network, _) in &candidates {
        for (block_network, block) in &candidates {
            if network == block_network {
                continue;
            }

            let (router, _state) = verifiers_from_network(network.clone()).await;
            let router =
                TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(router);
            let result = router.oneshot(Request::Commit(block.clone())).await;
            assert!(
                result.is_err(),
                "the {block_network} genesis block must be rejected on {network}"
            );
        }
    }

    Ok(())
}

/// TCASH (Z7): the TCASH genesis coinbase scripts parse as height 0 on every network. A Zcash
/// block at a later height whose coinbase carries one of them is still rejected, so recognising
/// these scripts while parsing creates no new valid Zcash block.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_genesis_coinbase_script_in_a_zcash_block_is_rejected() -> Result<(), Report> {
    use tower::ServiceExt;
    use zebra_chain::{
        block::genesis::tcash,
        serialization::{ZcashDeserializeInto, ZcashSerialize},
    };

    let _init_guard = zebra_test::init();

    let original: Block = zebra_test::vectors::BLOCK_MAINNET_1_BYTES.zcash_deserialize_into()?;
    let original_script = original.transactions[0].inputs()[0]
        .coinbase_script()
        .expect("block 1 has a coinbase script");

    for genesis in [
        tcash::tcash_testnet_genesis_block(),
        tcash::tcash_regtest_genesis_block(),
    ] {
        let tcash_script = genesis.transactions[0].inputs()[0]
            .coinbase_script()
            .expect("the TCASH genesis coinbase script is recognised");

        // Swap the length-prefixed coinbase script in the serialized block.
        let mut old = vec![u8::try_from(original_script.len()).expect("short script")];
        old.extend_from_slice(&original_script);
        let mut new = vec![u8::try_from(tcash_script.len()).expect("short script")];
        new.extend_from_slice(&tcash_script);
        let bytes = original.zcash_serialize_to_vec()?;
        let position = bytes
            .windows(old.len())
            .position(|window| window == old.as_slice())
            .expect("the coinbase script is in the block");
        let mut modified = bytes[..position].to_vec();
        modified.extend_from_slice(&new);
        modified.extend_from_slice(&bytes[position + old.len()..]);

        let block: Arc<Block> = Arc::new(modified.zcash_deserialize_into()?);
        assert_eq!(block.coinbase_height(), Some(block::Height(0)));

        let (router, _state) = verifiers_from_network(Network::Mainnet).await;
        let router = TimeoutLayer::new(Duration::from_secs(VERIFY_TIMEOUT_SECONDS)).layer(router);
        let result = router.oneshot(Request::Commit(block)).await;
        assert!(
            result.is_err(),
            "a Zcash block with a TCASH genesis coinbase script must be rejected"
        );
    }

    Ok(())
}
