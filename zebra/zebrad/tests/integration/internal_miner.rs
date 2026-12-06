//! Tests for Zebra's internal miner on TCASH networks (PLAN Z10).
//!
//! These tests need the `internal-miner` feature, and should run in release mode: the Equihash
//! solver is very slow in debug builds.

use std::time::Duration;

use color_eyre::eyre::{eyre, Result};
use orchard::keys::{FullViewingKey, Scope, SpendingKey};
use zcash_address::unified::{self, Encoding as _};
use zcash_protocol::consensus::NetworkType;

use zebra_chain::{
    block::Height,
    parameters::{subsidy::block_subsidy, Network, NetworkKind},
    transparent,
    work::difficulty::ParameterDifficulty as _,
};
use zebra_node_services::rpc_client::RpcRequestClient;
use zebra_rpc::{client::GetBlockchainInfoResponse, server::OPENED_RPC_ENDPOINT_MSG};
use zebra_test::{args, prelude::*};

use crate::common::{
    config::{os_assigned_rpc_port_config, parse_listen_addr, read_listen_addr_from_logs, testdir},
    launch::ZebradTestDirExt,
    regtest::MiningRpcMethods,
};

/// The number of blocks the internal miner must mine.
const BLOCKS: u32 = 3;

/// How long the test waits for the internal miner to mine [`BLOCKS`] blocks.
///
/// At the TCASH PoW limit about 1 in 32 Equihash solutions meets the target, so a block takes
/// a few dozen solver runs on one thread.
const MINING_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// A TCASH Testnet node with no peers, the internal miner enabled and a TCASH miner address
/// mines real-PoW blocks on top of the embedded genesis block, and its own verifiers accept them.
///
/// Each mined block's Equihash solution is valid on TCASH Testnet (with the `TcashPoW`
/// personalization) and invalid on every Zcash network. The first block's target is near the PoW
/// limit.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_testnet_internal_miner_mines_without_peers() -> Result<()> {
    let _init_guard = zebra_test::init();

    let network = Network::new_tcash_testnet();
    let mut config = os_assigned_rpc_port_config(false, &network)?;
    // A new chain from genesis, not the live one: TCASH Testnet's shipped checkpoints would
    // route its first blocks to the checkpoint verifier, which only accepts the live chain's
    // blocks (audit T5). Verify them in full instead, as a node past the checkpoints does.
    config.consensus.checkpoint_sync = false;
    // No peers: the default test config has no initial peers, and TCASH never uses Zcash seeders.
    assert!(config.network.initial_peer_hostnames().is_empty());
    config.mining.internal_miner = true;
    // A lone bootstrap node: mining with no peers needs the opt-in (PLAN P61 (2)).
    config.mining.tcash_testnet_solo_bootstrap = true;
    config.mining.miner_address = Some(
        transparent::Address::from_pub_key_hash(NetworkKind::TcashTestnet, [0x7d; 20])
            .to_string()
            .parse()?,
    );

    let mut zebrad = testdir()?
        .with_config(&mut config)?
        .spawn_child(args!["start"])?
        .with_timeout(MINING_TIMEOUT)?;

    let rpc_address = read_listen_addr_from_logs(&mut zebrad, OPENED_RPC_ENDPOINT_MSG)?;
    let client = RpcRequestClient::new(rpc_address);

    // Each block is mined by the internal miner (not by an RPC call from this test), and accepted
    // by the node's own block verifier through `submitblock`.
    for _ in 0..BLOCKS {
        zebrad.expect_stdout_line_matches("successfully mined a new block")?;
    }

    let info: GetBlockchainInfoResponse = client
        .json_result_from_call("getblockchaininfo", "[]")
        .await
        .map_err(|err| eyre!(err))?;
    assert!(
        info.blocks() >= Height(BLOCKS),
        "the chain tip must advance past height 1, got {:?}",
        info.blocks()
    );

    for height in 1..=BLOCKS {
        let block = client
            .get_block(i32::try_from(height)?)
            .await
            .map_err(|err| eyre!(err))?
            .ok_or_else(|| eyre!("block {height} must be committed"))?;
        let header = &block.header;

        assert!(
            header.solution.check(header, &network).is_ok(),
            "block {height} must have a valid TCASH Testnet Equihash solution"
        );
        for zcash_network in Network::iter() {
            assert!(
                header.solution.check(header, &zcash_network).is_err(),
                "block {height}'s Equihash solution must be invalid on {zcash_network}"
            );
        }

        let target = header
            .difficulty_threshold
            .to_expanded()
            .ok_or_else(|| eyre!("block {height} has an invalid difficulty threshold"))?;
        assert!(target <= network.target_difficulty_limit());
        assert!(
            header.hash() <= target,
            "block {height} must meet its difficulty target"
        );
    }

    // Difficulty starts at the PoW limit, adjusted once by `ActualTimespanBounded`.
    //
    // For the first `PoWAveragingWindow` blocks, Zebra's `ThresholdBits` (Zcash spec 7.7.3) uses
    // `MeanTarget = PoWLimit`, but still scales it by the bounded median timespan. With almost no
    // block history that timespan is at its lower bound, so block 1's target is the PoW limit
    // scaled by (100 - PoWMaxAdjustUp) / 100 = 84 / 100, then rounded down by the compact
    // encoding. That's the hardest it can be.
    let block_1 = client
        .get_block(1)
        .await
        .map_err(|err| eyre!(err))?
        .ok_or_else(|| eyre!("block 1 must be committed"))?;
    let limit = network.target_difficulty_limit();
    let block_1_target = block_1
        .header
        .difficulty_threshold
        .to_expanded()
        .ok_or_else(|| eyre!("block 1 has an invalid difficulty threshold"))?;
    assert!(block_1_target <= limit);
    assert!(
        block_1_target >= (limit / 100u64) * 83u64,
        "block 1's target must start near the PoW limit, got {block_1_target:?}"
    );

    zebrad.kill(false)?;
    let output = zebrad.wait_with_output()?;
    output.assert_failure()?.assert_was_killed()?;

    Ok(())
}

/// How long [`tcash_testnet_internal_miner_waits_for_peers`] watches a peerless miner.
const NO_MINING_WINDOW: Duration = Duration::from_secs(30);

/// TCASH (PLAN P61 (2)): without `mining.tcash_testnet_solo_bootstrap`, a TCASH Testnet node with
/// the internal miner and no peers waits for peers: it says so at startup, `getblocktemplate`
/// refuses because the node isn't synced, and it mines nothing.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_testnet_internal_miner_waits_for_peers() -> Result<()> {
    let _init_guard = zebra_test::init();

    let network = Network::new_tcash_testnet();
    let mut config = os_assigned_rpc_port_config(false, &network)?;
    assert!(config.network.initial_peer_hostnames().is_empty());
    config.mining.internal_miner = true;
    assert!(
        !config.mining.tcash_testnet_solo_bootstrap,
        "off by default"
    );
    config.mining.miner_address = Some(
        transparent::Address::from_pub_key_hash(NetworkKind::TcashTestnet, [0x7d; 20])
            .to_string()
            .parse()?,
    );

    let mut zebrad = testdir()?
        .with_config(&mut config)?
        .spawn_child(args!["start"])?
        .with_timeout(Duration::from_secs(120))?;

    zebrad.expect_stdout_line_matches("the internal miner waits for peers")?;
    let rpc_address = read_listen_addr_from_logs(&mut zebrad, OPENED_RPC_ENDPOINT_MSG)?;
    let client = RpcRequestClient::new(rpc_address);

    // The RPC server opens before the embedded genesis block is committed; with TCASH Testnet's
    // shipped checkpoints (audit T5) that commit can land after the first RPC call, and the
    // refusal under test is about a node that has a tip. Wait for genesis first.
    let genesis = network.genesis_hash().to_string();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let best = client
            .text_from_call("getbestblockhash", "[]")
            .await
            .map_err(|err| eyre!(err))?;
        if best.contains(&genesis) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "genesis must be committed on startup, got {best}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let response = client
        .text_from_call("getblocktemplate", "[]")
        .await
        .map_err(|err| eyre!(err))?;
    assert!(
        response.contains("not synced to the chain tip"),
        "getblocktemplate must refuse on a peerless node without the opt-in, got {response}"
    );

    tokio::time::sleep(NO_MINING_WINDOW).await;
    let info: GetBlockchainInfoResponse = client
        .json_result_from_call("getblockchaininfo", "[]")
        .await
        .map_err(|err| eyre!(err))?;
    assert_eq!(info.blocks(), Height(0), "a peerless node must not mine");

    zebrad.kill(false)?;
    let output = zebrad.wait_with_output()?;
    output.assert_failure()?.assert_was_killed()?;

    Ok(())
}

/// The chain tip height and the Ironwood pool's value, from one `getblockchaininfo` response.
async fn tip_and_ironwood_pool(client: &RpcRequestClient) -> Result<(u32, u64)> {
    let info: serde_json::Value = client
        .json_result_from_call("getblockchaininfo", "[]")
        .await
        .map_err(|err| eyre!(err))?;
    let tip = info["blocks"]
        .as_u64()
        .ok_or_else(|| eyre!("no tip height in {info}"))?;
    let pool = info["valuePools"]
        .as_array()
        .and_then(|pools| pools.iter().find(|pool| pool["id"] == "ironwood"))
        .ok_or_else(|| eyre!("no ironwood pool in {info}"))?;
    let value = pool["chainValueZat"]
        .as_u64()
        .ok_or_else(|| eyre!("no ironwood value in {pool}"))?;
    Ok((u32::try_from(tip)?, value))
}

/// TCASH (Z10 follow-up): the internal miner pays a shielded miner address into Ironwood.
///
/// A TCASH Testnet node with no peers, the internal miner enabled, and a TCASH Testnet unified
/// miner address whose only receiver is an Orchard receiver mines real-PoW blocks. Every mined
/// coinbase pays the whole block subsidy to one Ironwood note for that address: it has Ironwood
/// shielded data, no Orchard, Sapling or transparent outputs, and the note decrypts with the
/// address's incoming viewing key. `getblockchaininfo`'s Ironwood pool grows as blocks are mined,
/// and always equals the sum of the coinbases' Ironwood values.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_testnet_internal_miner_pays_ironwood() -> Result<()> {
    let _init_guard = zebra_test::init();

    let network = Network::new_tcash_testnet();
    let spending_key = Option::<SpendingKey>::from(SpendingKey::from_bytes([0x6e; 32]))
        .ok_or_else(|| eyre!("this fixed seed is a valid spending key"))?;
    let fvk = FullViewingKey::from(&spending_key);
    let ivk = fvk.to_ivk(Scope::External);
    let receiver = fvk.address_at(0u32, Scope::External);
    let miner_address = unified::Address::try_from_items(
        unified::Revision::R0,
        vec![unified::Uitem::Data(unified::Receiver::Orchard(
            receiver.to_raw_address_bytes(),
        ))],
    )?
    .encode(&NetworkType::TcashTest);

    let mut config = os_assigned_rpc_port_config(false, &network)?;
    // A new chain from genesis, not the live one: TCASH Testnet's shipped checkpoints would
    // route its first blocks to the checkpoint verifier, which only accepts the live chain's
    // blocks (audit T5). Verify them in full instead, as a node past the checkpoints does.
    config.consensus.checkpoint_sync = false;
    assert!(config.network.initial_peer_hostnames().is_empty());
    config.mining.internal_miner = true;
    // A lone bootstrap node: mining with no peers needs the opt-in (PLAN P61 (2)).
    config.mining.tcash_testnet_solo_bootstrap = true;
    config.mining.miner_address = Some(miner_address.parse()?);

    let mut zebrad = testdir()?
        .with_config(&mut config)?
        .spawn_child(args!["start"])?
        .with_timeout(MINING_TIMEOUT)?;

    let rpc_address = read_listen_addr_from_logs(&mut zebrad, OPENED_RPC_ENDPOINT_MSG)?;
    let client = RpcRequestClient::new(rpc_address);

    // Snapshots of (tip, Ironwood pool value): after the first mined block, and once the chain
    // has grown past that and has at least `BLOCKS` blocks.
    zebrad.expect_stdout_line_matches("successfully mined a new block")?;
    let first = tip_and_ironwood_pool(&client).await?;
    let mut last = first;
    while last.0 <= first.0 || last.0 < BLOCKS {
        zebrad.expect_stdout_line_matches("successfully mined a new block")?;
        last = tip_and_ironwood_pool(&client).await?;
    }
    let snapshots = [first, last];
    tracing::info!(?snapshots, "(tip, Ironwood pool value) snapshots");

    for &(tip, pool) in &snapshots {
        assert!(tip >= 1, "at least one block must be mined");

        let mut coinbase_total = 0;
        for height in 1..=tip {
            let block = client
                .get_block(i32::try_from(height)?)
                .await
                .map_err(|err| eyre!(err))?
                .ok_or_else(|| eyre!("block {height} must be committed"))?;
            let header = &block.header;
            assert!(
                header.solution.check(header, &network).is_ok(),
                "block {height} must have a valid TCASH Testnet Equihash solution"
            );

            let coinbase = &block.transactions[0];
            assert!(coinbase.is_coinbase());
            assert!(
                coinbase.has_ironwood_shielded_data(),
                "block {height}'s coinbase must pay into Ironwood"
            );
            assert!(
                !coinbase.has_orchard_shielded_data(),
                "block {height}'s coinbase must not pay into Orchard"
            );
            assert!(
                !coinbase.has_sapling_shielded_data(),
                "block {height}'s coinbase must not pay into Sapling"
            );
            assert!(
                coinbase.outputs().is_empty(),
                "block {height}'s coinbase must have no transparent outputs"
            );

            let value = u64::try_from(
                -coinbase
                    .ironwood_value_balance()
                    .ironwood_amount()
                    .zatoshis(),
            )?;
            // The miner's blocks have no other transactions, so no fees.
            assert_eq!(block.transactions.len(), 1);
            assert_eq!(
                value,
                u64::from(block_subsidy(Height(height), &network)?),
                "block {height}'s coinbase must pay the whole subsidy into Ironwood"
            );

            let bundle = coinbase
                .ironwood_bundle()
                .ok_or_else(|| eyre!("block {height}'s coinbase has no Ironwood bundle"))?;
            let notes: Vec<_> = (0..bundle.actions().len())
                .filter_map(|index| bundle.decrypt_output_with_key(index, &ivk))
                .map(|(note, address, _memo)| (note.value().inner(), address))
                .collect();
            assert_eq!(
                notes,
                [(value, receiver)],
                "block {height}'s coinbase must pay one Ironwood note to the miner address"
            );

            coinbase_total += value;
        }

        assert_eq!(
            pool, coinbase_total,
            "the Ironwood pool at height {tip} must hold every coinbase's Ironwood value"
        );
    }

    let [(first_tip, first_pool), (last_tip, last_pool)] = snapshots;
    assert!(first_pool > 0);
    assert!(last_tip > first_tip && last_tip >= BLOCKS);
    assert!(
        last_pool > first_pool,
        "the Ironwood pool must grow as blocks are mined"
    );

    zebrad.kill(false)?;
    let output = zebrad.wait_with_output()?;
    output.assert_failure()?.assert_was_killed()?;

    Ok(())
}

/// The number of blocks [`tcash_regtest_internal_miner_threads_never_fork`] mines.
const MULTI_THREAD_BLOCKS: usize = 20;

/// Returns a log `line` without its ANSI colour codes.
fn without_colours(line: &str) -> String {
    regex::Regex::new("\x1b\\[[0-9;]*m")
        .expect("valid regex")
        .replace_all(line, "")
        .into_owned()
}

/// Returns the block hash in the `field=block::Hash("…")` field of a log `line`, if any.
fn logged_hash(line: &str, field: &str) -> Option<String> {
    let regex = regex::Regex::new(&format!(r#"\b{field}=block::Hash\("([0-9a-f]{{64}})"\)"#))
        .expect("valid regex");
    Some(
        regex
            .captures(&without_colours(line))?
            .get(1)?
            .as_str()
            .to_string(),
    )
}

/// TB19: a TCASH Regtest node whose internal miner runs several solver threads never has two blocks
/// accepted on the same parent, and every block it mines is on its best chain: the solvers don't
/// fork their own chain.
///
/// TCASH Regtest's target is easy, so several solvers often find blocks on the same parent at
/// nearly the same time. Without TB19 the second one was submitted as a fork. (A rejected block
/// may be followed by another submission on its parent, so this checks accepted blocks.)
///
/// The miner runs at most one solver per core: the test needs at least 2 cores.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_regtest_internal_miner_threads_never_fork() -> Result<()> {
    let _init_guard = zebra_test::init();

    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    if cores < 2 {
        tracing::warn!(?cores, "skipping: the miner needs 2 cores to run 2 solvers");
        return Ok(());
    }
    let threads = cores.min(4);

    let network = Network::new_tcash_regtest();
    let mut config = os_assigned_rpc_port_config(false, &network)?;
    config.mining.internal_miner = true;
    config.mining.internal_miner_threads = threads;
    config.mining.miner_address = Some(
        transparent::Address::from_pub_key_hash(NetworkKind::TcashRegtest, [0x7d; 20])
            .to_string()
            .parse()?,
    );

    let mut zebrad = testdir()?
        .with_config(&mut config)?
        .spawn_child(args!["start"])?
        .with_timeout(MINING_TIMEOUT)?;

    // The RPC server and the miner start in either order.
    let lines = zebrad.expect_stdout_line_matches_all_unordered([
        OPENED_RPC_ENDPOINT_MSG,
        "launching mining tasks",
    ])?;
    let rpc_line = lines
        .iter()
        .find(|line| line.contains(OPENED_RPC_ENDPOINT_MSG))
        .ok_or_else(|| eyre!("no RPC endpoint line"))?;
    let client = RpcRequestClient::new(parse_listen_addr(rpc_line, OPENED_RPC_ENDPOINT_MSG)?);

    // The miner really runs several solvers.
    let line = lines
        .iter()
        .map(|line| without_colours(line))
        .find(|line| line.contains("launching mining tasks"))
        .ok_or_else(|| eyre!("no miner launch line"))?;
    assert!(
        line.contains(&format!("solver_count={threads}")),
        "the miner must run {threads} solvers: {line}"
    );

    // Every accepted block logs its hash and parent.
    let mut accepted_parents = std::collections::HashSet::new();
    let mut mined = Vec::new();
    while mined.len() < MULTI_THREAD_BLOCKS {
        let line = zebrad.expect_stdout_line_matches("successfully mined a new block")?;
        let parent = logged_hash(&line, "parent")
            .ok_or_else(|| eyre!("no parent in the mined block log: {line}"))?;
        assert!(
            accepted_parents.insert(parent.clone()),
            "two mined blocks were accepted on parent {parent}"
        );
        mined.push(
            logged_hash(&line, "hash")
                .ok_or_else(|| eyre!("no hash in the mined block log: {line}"))?,
        );
    }

    // Every mined block is in the best chain, one per height.
    let info: GetBlockchainInfoResponse = client
        .json_result_from_call("getblockchaininfo", "[]")
        .await
        .map_err(|err| eyre!(err))?;
    let mut chain = std::collections::HashSet::new();
    for height in 1..=info.blocks().0 {
        let block = client
            .get_block(i32::try_from(height)?)
            .await
            .map_err(|err| eyre!(err))?
            .ok_or_else(|| eyre!("block {height} must be committed"))?;
        chain.insert(block.hash().to_string());
    }
    for hash in &mined {
        assert!(
            chain.contains(hash),
            "mined block {hash} must be in the best chain"
        );
    }

    zebrad.kill(false)?;
    let output = zebrad.wait_with_output()?;
    output.assert_failure()?.assert_was_killed()?;

    Ok(())
}
