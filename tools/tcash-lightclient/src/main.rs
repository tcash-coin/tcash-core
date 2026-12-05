//! A test light client for TCASH (PLAN-PHASE4 ZN4, E2E4).
//!
//! It talks to a lightwalletd-protocol server (Zaino) the way the mobile SDKs do: through
//! `zcash_client_backend`'s gRPC client and sync state machine, with a `zcash_client_sqlite`
//! wallet, all built from this repository's librustzcash. The end-to-end scripts use it to check
//! that compact blocks, tree states and subtree roots served for TCASH let a light client find
//! its Ironwood notes.
//!
//! Every command prints one JSON object on stdout.

use std::{
    num::NonZeroU32,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use clap::{Parser, Subcommand, ValueEnum};
use rand::{rand_core::UnwrapErr, rngs::SysRng};
use secrecy::SecretVec;
use serde_json::json;
use tonic::transport::Channel;
use zcash_address::{ToAddress, ZcashAddress};
use zcash_client_backend::{
    data_api::{
        AccountBirthday, AccountPurpose, WalletRead, WalletWrite,
        chain::{BlockCache, BlockSource, error as chain_error},
        scanning::ScanRange,
        wallet::{
            ConfirmationsPolicy, SpendingKeys, create_proposed_transactions,
            propose_standard_transfer_to_address,
        },
    },
    fees::StandardFeeRule,
    proto::{
        compact_formats::CompactBlock,
        service::{
            AddressList, BlockId, BlockRange, ChainSpec, Empty, GetAddressUtxosArg,
            GetMempoolTxRequest, GetSubtreeRootsArg, PoolType, RawTransaction, ShieldedProtocol,
            compact_tx_streamer_client::CompactTxStreamerClient,
        },
    },
    sync,
    wallet::OvkPolicy,
};
use zcash_client_sqlite::{WalletDb, util::SystemClock, wallet::init::init_wallet_db};
use zcash_keys::{
    address::Address,
    keys::{ReceiverRequirement, UnifiedAddressRequest, UnifiedFullViewingKey, UnifiedSpendingKey},
};
use zcash_protocol::{
    ShieldedPool,
    consensus::{BlockHeight, NetworkType, Parameters, TcashNetwork},
    value::Zatoshis,
};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum NetworkArg {
    Main,
    Test,
    Regtest,
}

impl From<NetworkArg> for TcashNetwork {
    fn from(network: NetworkArg) -> Self {
        match network {
            NetworkArg::Main => TcashNetwork::Main,
            NetworkArg::Test => TcashNetwork::Test,
            NetworkArg::Regtest => TcashNetwork::Regtest,
        }
    }
}

#[derive(Parser)]
#[command(name = "tcash-lightclient", about = "Test light client for TCASH")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Prints the Ironwood-only unified address (account 0, default diversifier) of a seed.
    Address {
        #[arg(long, value_enum)]
        network: NetworkArg,
        /// The ZIP 32 seed, hex-encoded (at least 32 bytes).
        #[arg(long)]
        seed: String,
    },
    /// Prints the server's `GetLightdInfo`, and the network `zcash_client_backend` maps its chain
    /// name to.
    Info {
        #[arg(long)]
        server: String,
    },
    /// Prints the height and hash of the server's own chain tip (`GetLatestBlock`).
    Latest {
        #[arg(long)]
        server: String,
    },
    /// Fetches the compact blocks `start..=end` with `GetBlockRange` and counts their Sapling
    /// outputs, Orchard actions, Ironwood actions and transparent inputs and outputs.
    Blocks {
        #[arg(long)]
        server: String,
        #[arg(long)]
        start: u64,
        #[arg(long)]
        end: u64,
        /// Pool types to request (repeatable); none requests the default (shielded) data.
        #[arg(long = "pool-type", value_enum)]
        pool_types: Vec<PoolArg>,
    },
    /// Prints the server's `GetTreeState` at a height.
    Treestate {
        #[arg(long)]
        server: String,
        #[arg(long)]
        height: u64,
    },
    /// Creates a wallet with a birthday — a spending account for a seed (account 0) and/or a
    /// view-only account per unified full viewing key — syncs it from the server with
    /// `zcash_client_backend::sync::run`, and prints its balances (all accounts summed).
    Sync {
        #[arg(long)]
        server: String,
        #[arg(long, value_enum)]
        network: NetworkArg,
        #[arg(long)]
        seed: Option<String>,
        /// A unified full viewing key to import as a view-only account (repeatable).
        #[arg(long)]
        ufvk: Vec<String>,
        /// The account birthday: the wallet scans from this height. The server's tree state at
        /// `birthday - 1` is the starting point.
        #[arg(long)]
        birthday: u64,
        /// Path of the wallet database to create.
        #[arg(long)]
        wallet: PathBuf,
    },
    /// Creates and syncs a wallet for a seed as `sync` does, then sends `amount` zatoshis to
    /// `to` (ZIP 317 fee, change to Ironwood) through the server's `SendTransaction`, and
    /// prints the txids.
    Send {
        #[arg(long)]
        server: String,
        #[arg(long, value_enum)]
        network: NetworkArg,
        #[arg(long)]
        seed: String,
        #[arg(long)]
        birthday: u64,
        #[arg(long)]
        wallet: PathBuf,
        #[arg(long)]
        to: String,
        #[arg(long)]
        amount: u64,
    },
    /// Prints an address of `kind` on `net` whose key hash is `byte` repeated (no key is
    /// known for it): for mining to, and for refusal checks.
    Encode {
        #[arg(long, value_enum)]
        kind: AddressKindArg,
        #[arg(long, value_enum)]
        net: NetArg,
        #[arg(long)]
        byte: u8,
    },
    /// `GetTaddressBalance` for the addresses (or the gRPC error code).
    Taddress {
        #[arg(long)]
        server: String,
        #[arg(long)]
        address: Vec<String>,
    },
    /// `GetAddressUtxos` for the addresses: count and total (or the gRPC error code).
    Utxos {
        #[arg(long)]
        server: String,
        #[arg(long)]
        address: Vec<String>,
    },
    /// The txids (display order) of `GetMempoolTx`, with their Ironwood action counts.
    Mempool {
        #[arg(long)]
        server: String,
    },
    /// `GetSubtreeRoots` for a shielded protocol from index 0: the number of completed subtrees.
    Subtrees {
        #[arg(long)]
        server: String,
        #[arg(long, value_enum)]
        protocol: ProtocolArg,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum AddressKindArg {
    P2pkh,
    Tcpq,
    /// A unified address with a PQ3 receiver and a fixed Sapling receiver (a unified address
    /// needs a shielded item; TCASH never pays Sapling), so zebrad mines PQ3 coinbase to it.
    UaPq,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum NetArg {
    TcashMain,
    TcashTest,
    TcashRegtest,
    ZcashMain,
    ZcashTest,
}

impl From<NetArg> for NetworkType {
    fn from(net: NetArg) -> Self {
        match net {
            NetArg::TcashMain => NetworkType::TcashMain,
            NetArg::TcashTest => NetworkType::TcashTest,
            NetArg::TcashRegtest => NetworkType::TcashRegtest,
            NetArg::ZcashMain => NetworkType::Main,
            NetArg::ZcashTest => NetworkType::Test,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ProtocolArg {
    Sapling,
    Orchard,
    Ironwood,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum PoolArg {
    Transparent,
    Sapling,
    Orchard,
    Ironwood,
}

impl From<PoolArg> for PoolType {
    fn from(pool: PoolArg) -> Self {
        match pool {
            PoolArg::Transparent => PoolType::Transparent,
            PoolArg::Sapling => PoolType::Sapling,
            PoolArg::Orchard => PoolType::Orchard,
            PoolArg::Ironwood => PoolType::Ironwood,
        }
    }
}

/// A valid Sapling receiver (from a Zcash Regtest test vector), for [`AddressKindArg::UaPq`].
fn sapling_receiver() -> Result<[u8; 43], Error> {
    struct Sapling([u8; 43]);
    impl zcash_address::TryFromAddress for Sapling {
        type Error = std::convert::Infallible;
        fn try_from_sapling(
            _net: NetworkType,
            data: [u8; 43],
        ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
            Ok(Sapling(data))
        }
    }
    const VECTOR: &str = "zregtestsapling1jalqhycwumq3unfxlzyzcktq3n478n82k2wacvl8gwfxk6ahshkxmtp2034qj28n7gl92ka5wca";
    let Sapling(data) = VECTOR
        .parse::<ZcashAddress>()?
        .convert::<Sapling>()
        .map_err(|e| format!("{e}"))?;
    Ok(data)
}

/// The JSON for a gRPC error: its code, for the scripts to check.
fn grpc_error(status: tonic::Status) -> serde_json::Value {
    json!({ "error_code": format!("{:?}", status.code()), "message": status.message() })
}

/// The address of `kind` on `net` with key hash `byte` repeated.
fn encode_address(kind: AddressKindArg, net: NetArg, byte: u8) -> Result<String, Error> {
    let net = NetworkType::from(net);
    Ok(match kind {
        AddressKindArg::P2pkh => ZcashAddress::from_transparent_p2pkh(net, [byte; 20]).encode(),
        AddressKindArg::Tcpq => {
            let mut data = [byte; zcash_address::tcash_pq::DATA_LEN];
            data[0] = zcash_address::tcash_pq::ALG_SLH_DSA_SHA2_128S;
            ZcashAddress::from_pq_transparent(net, data)
                .ok_or("PQ3 addresses exist on the TCASH networks only")?
                .encode()
        }
        AddressKindArg::UaPq => {
            use zcash_address::unified::{self, Encoding as _};
            if net.chain() != zcash_protocol::consensus::Chain::Tcash {
                return Err("PQ3 receivers exist on the TCASH networks only".into());
            }
            let mut data = vec![byte; zcash_address::tcash_pq::DATA_LEN];
            data[0] = zcash_address::tcash_pq::ALG_SLH_DSA_SHA2_128S;
            let ua = unified::Address::try_from_items(
                unified::Revision::R0,
                vec![
                    unified::Uitem::Data(unified::Receiver::Sapling(sapling_receiver()?)),
                    unified::Uitem::Data(unified::Receiver::Unknown {
                        typecode: zcash_address::tcash_pq::RECEIVER_TYPECODE,
                        data,
                    }),
                ],
            )
            .map_err(|e| format!("cannot build a PQ3-only unified address: {e}"))?;
            ZcashAddress::from_unified(net, ua).encode()
        }
    })
}

type Error = Box<dyn std::error::Error + Send + Sync>;

async fn connect(server: &str) -> Result<CompactTxStreamerClient<Channel>, Error> {
    let channel = Channel::from_shared(server.to_string())?.connect().await?;
    Ok(CompactTxStreamerClient::new(channel))
}

fn seed_bytes(seed: &str) -> Result<Vec<u8>, Error> {
    let seed = hex::decode(seed)?;
    if seed.len() < 32 {
        return Err("the seed must be at least 32 bytes".into());
    }
    Ok(seed)
}

fn ironwood_only() -> UnifiedAddressRequest {
    UnifiedAddressRequest::custom(
        ReceiverRequirement::Require,
        ReceiverRequirement::Omit,
        ReceiverRequirement::Omit,
    )
    .expect("an Orchard-only request is valid")
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let output = match Cli::parse().command {
        Command::Address { network, seed } => {
            let params = TcashNetwork::from(network);
            let usk = UnifiedSpendingKey::from_seed(
                &params,
                &seed_bytes(&seed)?,
                zip32::AccountId::ZERO,
            )?;
            let (ua, _) = usk
                .to_unified_full_viewing_key()
                .default_address(ironwood_only())?;
            json!({ "address": ua.encode(&params) })
        }
        Command::Info { server } => {
            let info = connect(&server)
                .await?
                .get_lightd_info(Empty {})
                .await?
                .into_inner();
            json!({
                "chain_name": info.chain_name,
                "network_type": info.chain_name().map(|network| format!("{network:?}")),
                "consensus_branch_id": info.consensus_branch_id,
                "sapling_activation_height": info.sapling_activation_height,
                "upgrade_name": info.upgrade_name,
                "upgrade_height": info.upgrade_height,
                "block_height": info.block_height,
                "vendor": info.vendor,
                "taddr_support": info.taddr_support,
            })
        }
        Command::Latest { server } => {
            let tip = connect(&server)
                .await?
                .get_latest_block(ChainSpec {})
                .await?
                .into_inner();
            json!({ "height": tip.height, "hash": hex::encode(tip.hash) })
        }
        Command::Blocks {
            server,
            start,
            end,
            pool_types,
        } => {
            let mut stream = connect(&server)
                .await?
                .get_block_range(BlockRange {
                    start: Some(BlockId {
                        height: start,
                        hash: vec![],
                    }),
                    end: Some(BlockId {
                        height: end,
                        hash: vec![],
                    }),
                    pool_types: pool_types
                        .into_iter()
                        .map(|pool| PoolType::from(pool) as i32)
                        .collect(),
                })
                .await?
                .into_inner();
            let (mut blocks, mut txs, mut sapling_outputs, mut orchard_actions) = (0, 0, 0, 0);
            let (mut ironwood_actions, mut vin, mut vout) = (0, 0, 0);
            let mut heights_with_ironwood = vec![];
            while let Some(block) = stream.message().await? {
                blocks += 1;
                let mut block_ironwood = 0;
                for tx in &block.vtx {
                    txs += 1;
                    sapling_outputs += tx.outputs.len();
                    orchard_actions += tx.actions.len();
                    block_ironwood += tx.ironwood_actions.len();
                    vin += tx.vin.len();
                    vout += tx.vout.len();
                }
                ironwood_actions += block_ironwood;
                if block_ironwood > 0 {
                    heights_with_ironwood.push(block.height);
                }
            }
            json!({
                "blocks": blocks,
                "txs": txs,
                "sapling_outputs": sapling_outputs,
                "orchard_actions": orchard_actions,
                "ironwood_actions": ironwood_actions,
                "heights_with_ironwood": heights_with_ironwood,
                "transparent_inputs": vin,
                "transparent_outputs": vout,
            })
        }
        Command::Treestate { server, height } => {
            let state = connect(&server)
                .await?
                .get_tree_state(BlockId {
                    height,
                    hash: vec![],
                })
                .await?
                .into_inner();
            json!({
                "network": state.network,
                "height": state.height,
                "hash": state.hash,
                "time": state.time,
                "sapling_tree": state.sapling_tree,
                "orchard_tree": state.orchard_tree,
                "ironwood_tree": state.ironwood_tree,
            })
        }
        Command::Sync {
            server,
            network,
            seed,
            ufvk,
            birthday,
            wallet,
        } => {
            let seed = seed.as_deref().map(seed_bytes).transpose()?;
            let (db, _) = sync_wallet(
                &server,
                network.into(),
                seed.as_deref(),
                &ufvk,
                birthday,
                wallet,
            )
            .await?;
            summary(&db)?
        }
        Command::Send {
            server,
            network,
            seed,
            birthday,
            wallet,
            to,
            amount,
        } => {
            send(
                &server,
                network.into(),
                &seed_bytes(&seed)?,
                birthday,
                wallet,
                &to,
                amount,
            )
            .await?
        }
        Command::Encode { kind, net, byte } => {
            json!({ "address": encode_address(kind, net, byte)? })
        }
        Command::Taddress { server, address } => {
            match connect(&server)
                .await?
                .get_taddress_balance(AddressList { addresses: address })
                .await
            {
                Ok(balance) => json!({ "value_zat": balance.into_inner().value_zat }),
                Err(status) => grpc_error(status),
            }
        }
        Command::Utxos { server, address } => {
            match connect(&server)
                .await?
                .get_address_utxos(GetAddressUtxosArg {
                    addresses: address,
                    start_height: 0,
                    max_entries: 0,
                })
                .await
            {
                Ok(reply) => {
                    let utxos = reply.into_inner().address_utxos;
                    json!({
                        "count": utxos.len(),
                        "total": utxos.iter().map(|utxo| utxo.value_zat).sum::<i64>(),
                        // Each UTXO, txid in display (RPC) byte order, for comparison with
                        // zebrad's `getrawtransaction`/`getblock` (ZN7).
                        "utxos": utxos
                            .iter()
                            .map(|utxo| {
                                let mut txid = utxo.txid.clone();
                                txid.reverse();
                                json!({
                                    "address": utxo.address,
                                    "txid": hex::encode(txid),
                                    "index": utxo.index,
                                    "value_zat": utxo.value_zat,
                                    "height": utxo.height,
                                    "script": hex::encode(&utxo.script),
                                })
                            })
                            .collect::<Vec<_>>(),
                    })
                }
                Err(status) => grpc_error(status),
            }
        }
        Command::Mempool { server } => {
            let mut stream = connect(&server)
                .await?
                .get_mempool_tx(GetMempoolTxRequest {
                    exclude_txid_suffixes: vec![],
                    pool_types: vec![],
                })
                .await?
                .into_inner();
            let mut txs = vec![];
            while let Some(tx) = stream.message().await? {
                let mut txid = tx.txid.clone();
                txid.reverse();
                txs.push(json!({
                    "txid": hex::encode(txid),
                    "ironwood_actions": tx.ironwood_actions.len(),
                }));
            }
            json!({ "txs": txs })
        }
        Command::Subtrees { server, protocol } => {
            let protocol = match protocol {
                ProtocolArg::Sapling => ShieldedProtocol::Sapling,
                ProtocolArg::Orchard => ShieldedProtocol::Orchard,
                ProtocolArg::Ironwood => ShieldedProtocol::Ironwood,
            };
            let mut stream = connect(&server)
                .await?
                .get_subtree_roots(GetSubtreeRootsArg {
                    start_index: 0,
                    shielded_protocol: protocol as i32,
                    max_entries: 0,
                })
                .await?
                .into_inner();
            let mut count = 0;
            while stream.message().await?.is_some() {
                count += 1;
            }
            json!({ "subtrees": count })
        }
    };
    println!("{output}");
    Ok(())
}

async fn sync_wallet(
    server: &str,
    params: TcashNetwork,
    seed: Option<&[u8]>,
    ufvks: &[String],
    birthday: u64,
    wallet: PathBuf,
) -> Result<(Db, CompactTxStreamerClient<Channel>), Error> {
    let mut client = connect(server).await?;
    let info = client.get_lightd_info(Empty {}).await?.into_inner();
    if info.chain_name() != Some(params.network_type()) {
        return Err(format!(
            "the server follows {:?} ({:?}), not {:?}",
            info.chain_name,
            info.chain_name(),
            params.network_type()
        )
        .into());
    }
    if seed.is_none() && ufvks.is_empty() {
        return Err("give a seed or at least one unified full viewing key".into());
    }

    let mut db = WalletDb::for_path(&wallet, params, SystemClock, UnwrapErr(SysRng))?;
    init_wallet_db(&mut db, None)?;

    let prior = birthday
        .checked_sub(1)
        .ok_or("the birthday must be at least 1")?;
    let treestate = client
        .get_tree_state(BlockId {
            height: prior,
            hash: vec![],
        })
        .await?
        .into_inner();
    let birthday = AccountBirthday::from_treestate(treestate, None)
        .map_err(|e| format!("cannot use the server's tree state at {prior}: {e:?}"))?;
    if let Some(seed) = seed {
        let seed = SecretVec::new(seed.to_vec());
        db.import_account_hd(
            "light client",
            &seed,
            zip32::AccountId::ZERO,
            &birthday,
            None,
        )?;
    }
    for (index, ufvk) in ufvks.iter().enumerate() {
        let ufvk = UnifiedFullViewingKey::decode(&params, ufvk)
            .map_err(|e| format!("not a unified full viewing key for {params:?}: {e}"))?;
        db.import_account_ufvk(
            &format!("viewing key {index}"),
            &ufvk,
            &birthday,
            AccountPurpose::ViewOnly,
            None,
        )?;
    }

    let cache = MemoryBlockCache::default();
    sync::run(&mut client, &params, &cache, &mut db, 100)
        .await
        .map_err(|e| format!("sync failed: {e}"))?;
    Ok((db, client))
}

type Db = WalletDb<rusqlite::Connection, TcashNetwork, SystemClock, UnwrapErr<SysRng>>;

/// The wallet's balances, summed over its accounts.
fn summary(db: &Db) -> Result<serde_json::Value, Error> {
    let summary = db
        .get_wallet_summary(ConfirmationsPolicy::new_symmetrical(NonZeroU32::MIN))?
        .ok_or("the wallet has no summary after syncing")?;
    let (mut ironwood, mut orchard, mut sapling, mut unshielded) = (0, 0, 0, 0);
    for balance in summary.account_balances().values() {
        ironwood += u64::from(balance.ironwood_balance().total());
        orchard += u64::from(balance.orchard_balance().total());
        sapling += u64::from(balance.sapling_balance().total());
        unshielded += u64::from(balance.unshielded_balance().total());
    }
    Ok(json!({
        "accounts": summary.account_balances().len(),
        "chain_tip_height": u32::from(summary.chain_tip_height()),
        "fully_scanned_height": u32::from(summary.fully_scanned_height()),
        "ironwood_total": ironwood,
        "orchard_total": orchard,
        "sapling_total": sapling,
        "unshielded_total": unshielded,
    }))
}

async fn send(
    server: &str,
    params: TcashNetwork,
    seed: &[u8],
    birthday: u64,
    wallet: PathBuf,
    to: &str,
    amount: u64,
) -> Result<serde_json::Value, Error> {
    let (mut db, mut client) =
        sync_wallet(server, params, Some(seed), &[], birthday, wallet).await?;
    let account = db
        .get_account_ids()?
        .first()
        .copied()
        .ok_or("the wallet has no account")?;
    let to =
        Address::decode(&params, to).ok_or_else(|| format!("not a {params:?} address: {to}"))?;
    let proposal = propose_standard_transfer_to_address::<_, _, std::convert::Infallible>(
        &mut db,
        &params,
        StandardFeeRule::Zip317,
        account,
        ConfirmationsPolicy::new_symmetrical(NonZeroU32::MIN),
        &to,
        Zatoshis::from_u64(amount).map_err(|_| "amount out of range")?,
        None,
        None,
        ShieldedPool::Ironwood,
        None,
        None,
    )
    .map_err(|e| format!("cannot propose the transfer: {e}"))?;
    let usk = UnifiedSpendingKey::from_seed(&params, seed, zip32::AccountId::ZERO)?;
    let prover = zcash_proofs::prover::LocalTxProver::bundled();
    let txids = create_proposed_transactions::<
        _,
        _,
        std::convert::Infallible,
        _,
        std::convert::Infallible,
        _,
    >(
        &mut db,
        &params,
        &SystemClock,
        &mut UnwrapErr(SysRng),
        &prover,
        &prover,
        &SpendingKeys::from_unified_spending_key(usk),
        OvkPolicy::Sender,
        &proposal,
        None,
    )
    .map_err(|e| format!("cannot create the transaction: {e}"))?;

    let mut sent = vec![];
    for txid in txids {
        let tx = db
            .get_transaction(txid)?
            .ok_or("the created transaction is not in the wallet")?;
        let mut data = vec![];
        tx.write(&mut data)?;
        let response = client
            .send_transaction(RawTransaction { data, height: 0 })
            .await?
            .into_inner();
        if response.error_code != 0 {
            return Err(format!(
                "SendTransaction refused {txid}: {} {}",
                response.error_code, response.error_message
            )
            .into());
        }
        sent.push(json!({
            "txid": txid.to_string(),
            "fee": u64::from(proposal.steps().first().balance().fee_required()),
            "ironwood_actions": tx.ironwood_bundle().map_or(0, |bundle| bundle.actions().len()),
            "version_group_id": format!("{:08x}", tx.version().version_group_id()),
        }));
    }
    Ok(json!({ "sent": sent }))
}

/// An in-memory compact block cache, as in `zcash_client_backend`'s `BlockCache` example.
#[derive(Default)]
struct MemoryBlockCache {
    blocks: Arc<Mutex<Vec<CompactBlock>>>,
}

impl MemoryBlockCache {
    fn in_range(&self, range: Option<&ScanRange>) -> Vec<CompactBlock> {
        let blocks = self.blocks.lock().expect("not poisoned");
        blocks
            .iter()
            .filter(|block| {
                range.is_none_or(|range| {
                    range
                        .block_range()
                        .contains(&BlockHeight::from_u32(block.height as u32))
                })
            })
            .cloned()
            .collect()
    }
}

#[derive(Debug)]
struct CacheError(String);

impl std::fmt::Display for CacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CacheError {}

impl BlockSource for MemoryBlockCache {
    type Error = CacheError;

    fn with_blocks<F, WalletErrT>(
        &self,
        from_height: Option<BlockHeight>,
        limit: Option<usize>,
        mut with_block: F,
    ) -> Result<(), chain_error::Error<WalletErrT, Self::Error>>
    where
        F: FnMut(CompactBlock) -> Result<(), chain_error::Error<WalletErrT, Self::Error>>,
    {
        let mut blocks = self.in_range(None);
        blocks.sort_by_key(|block| block.height);
        for block in blocks
            .into_iter()
            .filter(|block| from_height.is_none_or(|h| block.height >= u64::from(u32::from(h))))
            .take(limit.unwrap_or(usize::MAX))
        {
            with_block(block)?;
        }
        Ok(())
    }
}

#[async_trait]
impl BlockCache for MemoryBlockCache {
    fn get_tip_height(&self, range: Option<&ScanRange>) -> Result<Option<BlockHeight>, CacheError> {
        Ok(self
            .in_range(range)
            .iter()
            .map(|block| BlockHeight::from_u32(block.height as u32))
            .max())
    }

    async fn read(&self, range: &ScanRange) -> Result<Vec<CompactBlock>, CacheError> {
        let mut blocks = self.in_range(Some(range));
        blocks.sort_by_key(|block| block.height);
        Ok(blocks)
    }

    async fn insert(&self, mut compact_blocks: Vec<CompactBlock>) -> Result<(), CacheError> {
        self.blocks
            .lock()
            .expect("not poisoned")
            .append(&mut compact_blocks);
        Ok(())
    }

    async fn delete(&self, range: ScanRange) -> Result<(), CacheError> {
        self.blocks.lock().expect("not poisoned").retain(|block| {
            !range
                .block_range()
                .contains(&BlockHeight::from_u32(block.height as u32))
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The miner address is an Ironwood-only (Orchard-receiver) unified address of the chosen
    /// TCASH network, and is the same address the synced wallet derives.
    #[test]
    fn address_is_an_ironwood_only_tcash_ua() {
        let seed = [0x42; 32];
        for (network, hrp) in [
            (TcashNetwork::Main, "tcu1"),
            (TcashNetwork::Test, "tcutest1"),
            (TcashNetwork::Regtest, "tcuregtest1"),
        ] {
            let usk =
                UnifiedSpendingKey::from_seed(&network, &seed, zip32::AccountId::ZERO).unwrap();
            let (ua, _) = usk
                .to_unified_full_viewing_key()
                .default_address(ironwood_only())
                .unwrap();
            assert!(ua.orchard().is_some());
            assert!(ua.sapling().is_none() && ua.transparent().is_none());
            assert!(ua.encode(&network).starts_with(hrp));
        }
    }

    /// `encode` gives TCASH and Zcash P2PKH addresses and TCASH PQ3 addresses by key hash, and
    /// refuses a PQ3 address on Zcash.
    #[test]
    fn encode_gives_addresses_by_key_hash() {
        for (kind, net, prefix) in [
            (AddressKindArg::P2pkh, NetArg::TcashMain, "T1"),
            (AddressKindArg::P2pkh, NetArg::TcashRegtest, "Tm"),
            (AddressKindArg::P2pkh, NetArg::ZcashMain, "t1"),
            (AddressKindArg::P2pkh, NetArg::ZcashTest, "tm"),
            (AddressKindArg::Tcpq, NetArg::TcashMain, "tcpq1"),
            (AddressKindArg::Tcpq, NetArg::TcashRegtest, "tcpqregtest1"),
            (AddressKindArg::UaPq, NetArg::TcashRegtest, "tcuregtest1"),
        ] {
            let address = encode_address(kind, net, 9).unwrap();
            assert!(address.starts_with(prefix), "{address}");
            assert!(address.parse::<ZcashAddress>().is_ok(), "{address}");
        }
        assert!(encode_address(AddressKindArg::Tcpq, NetArg::ZcashTest, 9).is_err());
    }

    #[tokio::test]
    async fn memory_cache_reads_ranges_in_order() {
        let cache = MemoryBlockCache::default();
        let block = |height| CompactBlock {
            height,
            ..Default::default()
        };
        cache
            .insert(vec![block(3), block(1), block(2)])
            .await
            .unwrap();
        let range = ScanRange::from_parts(
            BlockHeight::from_u32(1)..BlockHeight::from_u32(3),
            zcash_client_backend::data_api::scanning::ScanPriority::Historic,
        );
        let heights: Vec<_> = cache
            .read(&range)
            .await
            .unwrap()
            .iter()
            .map(|b| b.height)
            .collect();
        assert_eq!(heights, vec![1, 2]);
        assert_eq!(
            cache.get_tip_height(None).unwrap(),
            Some(BlockHeight::from_u32(3))
        );
        cache.truncate(BlockHeight::from_u32(1)).await.unwrap();
        assert_eq!(
            cache.get_tip_height(None).unwrap(),
            Some(BlockHeight::from_u32(1))
        );
    }
}
