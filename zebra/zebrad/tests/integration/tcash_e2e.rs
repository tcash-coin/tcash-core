//! TCASH end-to-end tests (PLAN §6): a real `zebrad` on TCASH Regtest, driven over RPC.
//!
//! Transactions are built and signed with the librustzcash wallet builder, using the node's own
//! [`Network`] as the consensus parameters, so they carry TCASH's branch ID and real Halo2 proofs.
//! Ironwood notes are found by trial-decrypting the node's blocks, and their Merkle paths are
//! computed from every Ironwood note commitment on the chain.
//!
//! These tests create real Halo2 (and one Sapling) proofs, so run them in release mode:
//!
//! ```sh
//! cargo nextest run -p zebrad --release --locked tcash_e2e
//! ```
//!
//! - Suite "TCASH regtest": [`tcash_regtest_end_to_end`].
//! - Suite "Invalid-tx": [`tcash_invalid_transactions_are_rejected_by_mempool_and_blocks`] and
//!   [`tcash_miner_address_must_be_a_tcash_address`].
//! - Suite "Cross-chain isolation": [`tcash_and_zcash_regtest_nodes_are_isolated`].
//! - Suite "PQ3": [`tcash_pq3_end_to_end`].

use std::{sync::Arc, time::Duration};

use color_eyre::eyre::{eyre, Result};
use incrementalmerkletree::{Hashable, Level};
use orchard::{
    keys::{FullViewingKey, IncomingViewingKey, Scope, SpendAuthorizingKey, SpendingKey},
    tree::{MerkleHashOrchard, MerklePath},
    Anchor, Note,
};
use rand::{rand_core::UnwrapErr, rngs::SysRng};
use secp256k1::{PublicKey, SecretKey};
use tempfile::TempDir;
use zcash_address::unified::{self, Encoding as _};
use zcash_primitives::transaction::{
    builder::{BuildConfig, Builder, BundlePadding},
    fees::{fixed, zip317},
};
use zcash_protocol::{
    consensus::NetworkType,
    memo::MemoBytes,
    value::{ZatBalance, Zatoshis},
};
use zcash_transparent::{
    address::TransparentAddress,
    builder::TransparentSigningSet,
    bundle::{OutPoint, TxOut},
    pq,
};

use zebra_chain::{
    block::{merkle::AuthDataRoot, Block, ChainHistoryBlockTxAuthCommitmentHash, Height},
    parameters::{
        subsidy::block_subsidy, testnet::ConfiguredActivationHeights, testnet::RegtestParameters,
        Network, NetworkKind, NetworkUpgrade,
    },
    serialization::{BytesInDisplayOrder as _, ZcashDeserializeInto, ZcashSerialize},
    transaction::{LockTime, Transaction},
    transparent,
};
use zebra_node_services::rpc_client::RpcRequestClient;
use zebra_rpc::{
    client::{BlockProposalResponse, BlockTemplateResponse, SubmitBlockResponse},
    proposal_block_from_template,
    server::OPENED_RPC_ENDPOINT_MSG,
};
use zebra_test::{args, command::TestChild};

use crate::common::{
    config::{os_assigned_rpc_port_config, read_listen_addr_from_logs, testdir},
    launch::{wait_for_mempool_activation, ZebradTestDirExt},
    regtest::MiningRpcMethods,
};

/// TCASH's NU7 consensus branch ID (PLAN P2), as `getblockchaininfo` shows it.
/// TCASH's branch ID from height 1: TcashPq (NU7's rules plus post-quantum transparent).
const TCASH_BRANCH_ID: &str = "63a25770";

/// Transparent coinbase maturity, in blocks.
const COINBASE_MATURITY: u32 = 100;

// ---------------------------------------------------------------------------------------------
// Node fixture
// ---------------------------------------------------------------------------------------------

/// A running `zebrad` and an RPC client for it.
struct Node {
    child: TestChild<TempDir>,
    client: RpcRequestClient,
    network: Network,
}

impl Node {
    /// Starts a node on `network` with no peers, mining to `miner_address` by default.
    async fn start(network: &Network, miner_address: Option<String>) -> Result<Self> {
        let mut config = os_assigned_rpc_port_config(false, network)?;
        config.mempool.debug_enable_at_height = Some(0);
        config.mining.miner_address = miner_address.map(|a| a.parse()).transpose()?;

        let mut child = testdir()?
            .with_config(&mut config)?
            .spawn_child(args!["start"])?;
        let rpc_address = read_listen_addr_from_logs(&mut child, OPENED_RPC_ENDPOINT_MSG)?;
        let client = RpcRequestClient::new(rpc_address);
        wait_for_mempool_activation(&client).await?;

        Ok(Self {
            child,
            client,
            network: network.clone(),
        })
    }

    fn stop(mut self) -> Result<()> {
        self.child.kill(false)?;
        let output = self.child.wait_with_output()?;
        output.assert_failure()?.assert_was_killed()?;
        Ok(())
    }

    async fn json(&self, method: &str, params: impl AsRef<str>) -> Result<serde_json::Value> {
        self.client
            .json_result_from_call(method, params)
            .await
            .map_err(|err| eyre!(err))
    }

    async fn tip(&self) -> Result<u32> {
        let count = self.json("getblockcount", "[]").await?;
        Ok(u32::try_from(
            count.as_u64().ok_or_else(|| eyre!("{count}"))?,
        )?)
    }

    /// Mines `blocks` blocks paying the coinbase to `address`.
    async fn generate_to(&self, blocks: u32, address: &str) -> Result<()> {
        let hashes = self
            .json("generatetoaddress", format!(r#"[{blocks}, "{address}"]"#))
            .await?;
        assert_eq!(hashes.as_array().map(Vec::len), Some(blocks as usize));
        Ok(())
    }

    async fn block(&self, height: u32) -> Result<Arc<Block>> {
        self.client
            .get_block(i32::try_from(height)?)
            .await
            .map_err(|err| eyre!(err))?
            .ok_or_else(|| eyre!("block {height} is missing"))
    }

    /// Sends `tx` with `sendrawtransaction`, and returns the RPC error message if it is rejected.
    async fn send(&self, tx: &Transaction) -> Result<std::result::Result<(), String>> {
        let data = hex::encode(tx.zcash_serialize_to_vec()?);
        let response: serde_json::Value = serde_json::from_str(
            &self
                .client
                .text_from_call("sendrawtransaction", format!(r#"["{data}"]"#))
                .await?,
        )?;
        if response["error"].is_null() {
            assert_eq!(response["result"], tx.hash().to_string());
            Ok(Ok(()))
        } else {
            Ok(Err(response["error"].to_string()))
        }
    }

    /// Sends `tx`, which must be accepted, and waits until it is in the mempool.
    async fn send_ok(&self, tx: &Transaction) -> Result<()> {
        self.send(tx)
            .await?
            .map_err(|err| eyre!("transaction was rejected: {err}"))?;
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let mempool = self.json("getrawmempool", "[]").await?;
                if mempool
                    .as_array()
                    .is_some_and(|txs| txs.iter().any(|id| *id == tx.hash().to_string()))
                {
                    return Ok::<_, color_eyre::Report>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await?
    }

    /// Sends `tx`, which must be rejected, and returns the rejection message.
    async fn send_rejected(&self, tx: &Transaction) -> Result<String> {
        match self.send(tx).await? {
            Ok(()) => Err(eyre!("transaction {} was accepted", tx.hash())),
            Err(err) => Ok(err),
        }
    }

    async fn template(&self) -> Result<BlockTemplateResponse> {
        self.client
            .json_result_from_call("getblocktemplate", "[]")
            .await
            .map_err(|err| eyre!(err))
    }

    /// Returns a block on the current tip from a fresh template, with its coinbase replaced by
    /// `coinbase` (if given) and `extra` appended. The Merkle root and the block commitments are
    /// recomputed, so a block with valid transactions is a valid block.
    async fn block_with(
        &self,
        coinbase: Option<Transaction>,
        extra: Vec<Transaction>,
    ) -> Result<Block> {
        let template = self.template().await?;
        let mut block = proposal_block_from_template(&template, None, &self.network)?;
        if let Some(coinbase) = coinbase {
            block.transactions[0] = Arc::new(coinbase);
        }
        block.transactions.extend(extra.into_iter().map(Arc::new));

        let auth_data_root: AuthDataRoot = block.transactions.iter().collect();
        let commitments = ChainHistoryBlockTxAuthCommitmentHash::from_commitments(
            &template.default_roots().chain_history_root(),
            &auth_data_root,
        );
        let header = Arc::make_mut(&mut block.header);
        header.merkle_root = block.transactions.iter().collect();
        header.commitment_bytes = commitments.bytes_in_serialized_order().into();
        Ok(block)
    }

    /// Checks `block` with a `getblocktemplate` proposal, then submits it with `submitblock`.
    /// Returns `Ok(())` if both accept it, or the proposal's rejection reason if both reject it.
    async fn propose_and_submit(&self, block: &Block) -> Result<std::result::Result<(), String>> {
        let data = hex::encode(block.zcash_serialize_to_vec()?);
        let proposal: BlockProposalResponse = self
            .client
            .json_result_from_call(
                "getblocktemplate",
                format!(r#"[{{"mode":"proposal","data":"{data}"}}]"#),
            )
            .await
            .map_err(|err| eyre!(err))?;
        let tip = self.tip().await?;
        let submitted: SubmitBlockResponse = self
            .client
            .json_result_from_call("submitblock", format!(r#"["{data}"]"#))
            .await
            .map_err(|err| eyre!(err))?;

        match (proposal, submitted) {
            (BlockProposalResponse::Valid, SubmitBlockResponse::Accepted) => {
                assert_eq!(
                    self.tip().await?,
                    tip + 1,
                    "submitblock must extend the tip"
                );
                Ok(Ok(()))
            }
            (BlockProposalResponse::Rejected(reason), SubmitBlockResponse::ErrorResponse(_)) => {
                assert_eq!(
                    self.tip().await?,
                    tip,
                    "a rejected block must not be committed"
                );
                Ok(Err(reason))
            }
            (proposal, submitted) => Err(eyre!(
                "proposal and submitblock disagree: {proposal:?} / {submitted:?}"
            )),
        }
    }

    /// Checks that a block containing `extra` (and `coinbase`, if given) is rejected by both the
    /// proposal and `submitblock`, and returns the rejection reason.
    async fn block_rejected(
        &self,
        coinbase: Option<Transaction>,
        extra: Vec<Transaction>,
    ) -> Result<String> {
        let block = self.block_with(coinbase, extra).await?;
        match self.propose_and_submit(&block).await? {
            Ok(()) => Err(eyre!("block {} was accepted", block.hash())),
            Err(reason) => Ok(reason),
        }
    }

    async fn value_pool(&self, id: &str) -> Result<u64> {
        let info = self.json("getblockchaininfo", "[]").await?;
        let pool = info["valuePools"]
            .as_array()
            .and_then(|pools| pools.iter().find(|pool| pool["id"] == id))
            .ok_or_else(|| eyre!("no {id} pool in {info}"))?;
        pool["chainValueZat"]
            .as_u64()
            .ok_or_else(|| eyre!("no {id} value in {pool}"))
    }
}

// ---------------------------------------------------------------------------------------------
// Keys and addresses
// ---------------------------------------------------------------------------------------------

/// An Ironwood (Orchard-protocol) spending key.
struct ShieldedKey {
    fvk: FullViewingKey,
    sak: SpendAuthorizingKey,
    ivk: IncomingViewingKey,
    address: orchard::Address,
}

impl ShieldedKey {
    fn new(seed: u8) -> Self {
        let sk = Option::<SpendingKey>::from(SpendingKey::from_bytes([seed; 32]))
            .expect("this fixed seed is a valid spending key");
        let fvk = FullViewingKey::from(&sk);
        Self {
            sak: SpendAuthorizingKey::from(&sk),
            ivk: fvk.to_ivk(Scope::External),
            address: fvk.address_at(0u32, Scope::External),
            fvk,
        }
    }

    /// A unified address with only this key's Orchard receiver, which TCASH pays into Ironwood.
    fn unified_address(&self, network: NetworkType) -> String {
        unified::Address::try_from_items(
            unified::Revision::R0,
            vec![unified::Uitem::Data(unified::Receiver::Orchard(
                self.address.to_raw_address_bytes(),
            ))],
        )
        .expect("one Orchard receiver is a valid unified address")
        .encode(&network)
    }
}

/// A secp256k1 key that owns P2PKH outputs.
struct TransparentKey {
    secret: SecretKey,
    public: PublicKey,
}

impl TransparentKey {
    fn new(seed: u8) -> Self {
        let secret =
            SecretKey::from_secret_bytes([seed; 32]).expect("this fixed seed is a valid key");
        Self {
            public: PublicKey::from_secret_key(&secret),
            secret,
        }
    }

    fn address(&self) -> TransparentAddress {
        TransparentAddress::from_pubkey(&self.public)
    }

    fn zebra_address(&self, kind: NetworkKind) -> transparent::Address {
        match self.address() {
            TransparentAddress::PublicKeyHash(hash) => {
                transparent::Address::from_pub_key_hash(kind, hash)
            }
            TransparentAddress::ScriptHash(_) => unreachable!("a public key hashes to P2PKH"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Chain scanning
// ---------------------------------------------------------------------------------------------

/// An Ironwood note found on the chain.
#[derive(Clone)]
struct OwnedNote {
    note: Note,
    position: usize,
    height: u32,
}

impl OwnedNote {
    fn value(&self) -> u64 {
        self.note.value().inner()
    }
}

/// Every Ironwood note commitment on the chain, and the notes a key owns.
struct Scan {
    leaves: Vec<MerkleHashOrchard>,
    notes: Vec<OwnedNote>,
}

impl Scan {
    /// Scans blocks 1 to the tip of `node` for Ironwood outputs to `ivk`.
    async fn new(node: &Node, ivk: &IncomingViewingKey) -> Result<Self> {
        let mut scan = Scan {
            leaves: Vec::new(),
            notes: Vec::new(),
        };
        for height in 1..=node.tip().await? {
            let block = node.block(height).await?;
            for tx in &block.transactions {
                let Some(bundle) = tx.ironwood_bundle() else {
                    continue;
                };
                for (index, action) in bundle.actions().iter().enumerate() {
                    if let Some((note, _, _)) = bundle.decrypt_output_with_key(index, ivk) {
                        scan.notes.push(OwnedNote {
                            note,
                            position: scan.leaves.len(),
                            height,
                        });
                    }
                    scan.leaves.push(MerkleHashOrchard::from_cmx(action.cmx()));
                }
            }
        }
        Ok(scan)
    }

    /// The Ironwood note commitment tree root at the tip, and the Merkle path of `note` to it.
    fn witness(&self, note: &OwnedNote) -> (Anchor, MerklePath) {
        let mut nodes = self.leaves.clone();
        let mut index = note.position;
        let mut path = [MerkleHashOrchard::empty_leaf(); 32];
        for (level, sibling) in (0u8..32).zip(path.iter_mut()) {
            let level = Level::from(level);
            let empty = MerkleHashOrchard::empty_root(level);
            *sibling = nodes.get(index ^ 1).copied().unwrap_or(empty);
            nodes = nodes
                .chunks(2)
                .map(|pair| {
                    MerkleHashOrchard::combine(level, &pair[0], pair.get(1).unwrap_or(&empty))
                })
                .collect();
            index /= 2;
        }
        let position = u32::try_from(note.position).expect("test chains are small");
        (nodes[0].into(), MerklePath::from_parts(position, path))
    }
}

// ---------------------------------------------------------------------------------------------
// Transaction building
// ---------------------------------------------------------------------------------------------

/// A transaction output.
#[derive(Clone)]
enum Out {
    Transparent(TransparentAddress, u64),
    Ironwood(orchard::Address, u64),
    Sapling(sapling_crypto::PaymentAddress, u64),
    /// A TCASH PQ3 output to a key hash.
    Pq(pq::KeyHash, u64),
}

impl Out {
    fn value(&self) -> u64 {
        match self {
            Out::Transparent(_, value)
            | Out::Ironwood(_, value)
            | Out::Sapling(_, value)
            | Out::Pq(_, value) => *value,
        }
    }

    fn with_value(&self, value: u64) -> Self {
        match self.clone() {
            Out::Transparent(to, _) => Out::Transparent(to, value),
            Out::Ironwood(to, _) => Out::Ironwood(to, value),
            Out::Sapling(to, _) => Out::Sapling(to, value),
            Out::Pq(to, _) => Out::Pq(to, value),
        }
    }
}

/// The fee a transaction pays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fee {
    /// The ZIP 317 conventional fee, which the mempool requires.
    Conventional,
    /// No fee. Valid in a block, and keeps the template coinbase's fee claim correct.
    Zero,
    /// The conventional fee plus this many zatoshis, for cases that lower the fee on purpose and
    /// must still clear the mempool's fee rule (PQ-F1 made the conventional fee the exact minimum).
    ConventionalPlus(u64),
}

/// What a transaction spends and pays.
struct TxSpec<'a> {
    /// The consensus parameters to build and sign with.
    network: &'a Network,
    height: u32,
    /// P2PKH coins owned by `transparent_key`.
    transparent_inputs: Vec<(OutPoint, TxOut)>,
    transparent_key: Option<&'a TransparentKey>,
    /// TCASH PQ3 coins, each with the key that owns it.
    pq_inputs: Vec<(pq::SigningKey, OutPoint, pq::TxOut)>,
    /// Ironwood notes owned by `shielded_key`, with their witnesses.
    ironwood_spends: Vec<OwnedNote>,
    shielded_key: Option<&'a ShieldedKey>,
    scan: Option<&'a Scan>,
    outputs: Vec<Out>,
    /// Receives everything the inputs don't pay to `outputs` or the fee.
    change: Out,
    fee: Fee,
}

/// Adds `output` to `builder`. Coinbase outputs use the all-zero outgoing viewing key, so that
/// anyone can decrypt them (ZIP 213).
fn add_output(
    builder: &mut Builder<&Network, ()>,
    output: &Out,
    coinbase: bool,
) -> Result<(), zcash_primitives::transaction::builder::Error<std::convert::Infallible>> {
    let ovk = coinbase.then(|| orchard::keys::OutgoingViewingKey::from([0; 32]));
    let sapling_ovk = coinbase.then_some(sapling_crypto::keys::OutgoingViewingKey([0; 32]));
    match output {
        Out::Transparent(to, value) => builder
            .add_transparent_output(to, Zatoshis::from_u64(*value)?)
            .map_err(zcash_primitives::transaction::builder::Error::TransparentBuild),
        Out::Ironwood(to, value) => {
            builder.add_ironwood_output(ovk, *to, Zatoshis::from_u64(*value)?, MemoBytes::empty())
        }
        Out::Sapling(to, value) => builder.add_sapling_output(
            sapling_ovk,
            *to,
            Zatoshis::from_u64(*value)?,
            MemoBytes::empty(),
        ),
        Out::Pq(to, value) => {
            builder.add_pq_output(Zatoshis::from_u64(*value)?, pq::Alg::SlhDsaSha2_128s, *to)
        }
    }
}

impl TxSpec<'_> {
    fn builder(&self, change: u64) -> Result<Builder<&Network, ()>> {
        let has_sapling = self
            .outputs
            .iter()
            .chain([&self.change])
            .any(|output| matches!(output, Out::Sapling(..)));
        let ironwood_anchor = match (self.ironwood_spends.first(), self.scan) {
            (Some(note), Some(scan)) => scan.witness(note).0,
            _ => Anchor::empty_tree(),
        };

        let mut builder = Builder::new(
            self.network,
            Height(self.height).into(),
            BuildConfig::Standard {
                sapling_anchor: has_sapling.then(sapling_crypto::Anchor::empty_tree),
                // TCASH has no Orchard notes, and NU6.3 Orchard outputs need an Orchard spend.
                orchard_anchor: None,
                ironwood_anchor: Some(ironwood_anchor),
                orchard_padding: BundlePadding::DEFAULT,
                ironwood_padding: BundlePadding::DEFAULT,
            },
        );

        if let Some(key) = self.transparent_key {
            for (outpoint, coin) in &self.transparent_inputs {
                builder
                    .add_transparent_p2pkh_input(key.public, outpoint.clone(), coin.clone())
                    .map_err(|err| eyre!("{err:?}"))?;
            }
        }
        for (key, outpoint, coin) in &self.pq_inputs {
            builder
                .add_pq_input::<std::convert::Infallible>(
                    key.clone(),
                    outpoint.clone(),
                    coin.clone(),
                )
                .map_err(|err| eyre!("{err:?}"))?;
        }
        if let (Some(key), Some(scan)) = (self.shielded_key, self.scan) {
            for note in &self.ironwood_spends {
                let (anchor, path) = scan.witness(note);
                assert_eq!(anchor, ironwood_anchor);
                builder
                    .add_ironwood_spend::<std::convert::Infallible>(
                        key.fvk.clone(),
                        note.note,
                        path,
                    )
                    .map_err(|err| eyre!("{err:?}"))?;
            }
        }
        for output in self.outputs.iter().chain([&self.change.with_value(change)]) {
            add_output(&mut builder, output, false).map_err(|err| eyre!("{err:?}"))?;
        }
        Ok(builder)
    }

    /// Builds, proves and signs the transaction.
    fn build(&self) -> Result<Transaction> {
        let input_total: u64 = self
            .transparent_inputs
            .iter()
            .map(|(_, coin)| u64::from(coin.value()))
            .chain(
                self.pq_inputs
                    .iter()
                    .map(|(_, _, coin)| coin.value().into_u64()),
            )
            .chain(self.ironwood_spends.iter().map(OwnedNote::value))
            .sum();
        let output_total: u64 = self.outputs.iter().map(Out::value).sum();
        let fee = match self.fee {
            Fee::Conventional => self
                .builder(0)?
                .get_fee(&zip317::FeeRule::standard())
                .map_err(|err| eyre!("{err:?}"))?
                .into_u64(),
            Fee::Zero => 0,
            Fee::ConventionalPlus(extra) => {
                self.builder(0)?
                    .get_fee(&zip317::FeeRule::standard())
                    .map_err(|err| eyre!("{err:?}"))?
                    .into_u64()
                    + extra
            }
        };
        let change = input_total
            .checked_sub(output_total + fee)
            .ok_or_else(|| eyre!("inputs {input_total} can't pay {output_total} + {fee}"))?;

        let builder = self.builder(change)?;
        let mut signing_set = TransparentSigningSet::new();
        if let Some(key) = self.transparent_key {
            signing_set.add_key(key.secret);
        }
        let saks: Vec<_> = self
            .shielded_key
            .iter()
            .map(|key| key.sak.clone())
            .collect();
        let prover = zebra_consensus::sapling_prover();
        let rng = UnwrapErr(SysRng);
        let built = match self.fee {
            Fee::Conventional => builder
                .build(
                    &signing_set,
                    &[],
                    &saks,
                    rng,
                    prover,
                    prover,
                    &zip317::FeeRule::standard(),
                )
                .map_err(|err| eyre!("{err:?}"))?,
            Fee::ConventionalPlus(_) => builder
                .build(
                    &signing_set,
                    &[],
                    &saks,
                    rng,
                    prover,
                    prover,
                    &fixed::FeeRule::non_standard(
                        Zatoshis::from_u64(fee).map_err(|err| eyre!("{err:?}"))?,
                    ),
                )
                .map_err(|err| eyre!("{err:?}"))?,
            Fee::Zero => builder
                .build(
                    &signing_set,
                    &[],
                    &saks,
                    rng,
                    prover,
                    prover,
                    &fixed::FeeRule::non_standard(Zatoshis::ZERO),
                )
                .map_err(|err| eyre!("{err:?}"))?,
        };
        to_zebra(built.transaction())
    }
}

fn to_zebra(tx: &zcash_primitives::transaction::Transaction) -> Result<Transaction> {
    let mut bytes = Vec::new();
    tx.write(&mut bytes)?;
    Ok(bytes.zcash_deserialize_into()?)
}

/// Builds a coinbase transaction for `height` that pays `value` to `output` (whose own value is
/// ignored).
fn coinbase(network: &Network, height: u32, output: &Out, value: u64) -> Result<Transaction> {
    // Any data works; `zebrad` puts its own marker here.
    let miner_data = zcash_script::pv::push_value(b"TCASH E2E test coinbase");
    let mut builder = Builder::new(
        network,
        Height(height).into(),
        BuildConfig::Coinbase { miner_data },
    );
    if matches!(output, Out::Sapling(..)) {
        // The coinbase must not be empty, so a Sapling-only coinbase pays a transparent dust
        // output too. Only the Sapling output matters to the test.
        add_output(
            &mut builder,
            &Out::Transparent(TransparentKey::new(1).address(), 0),
            true,
        )
        .map_err(|err| eyre!("{err:?}"))?;
    }
    add_output(&mut builder, &output.with_value(value), true).map_err(|err| eyre!("{err:?}"))?;
    let prover = zebra_consensus::sapling_prover();
    let built = builder
        .build(
            &TransparentSigningSet::new(),
            &[],
            &[],
            UnwrapErr(SysRng),
            prover,
            prover,
            &fixed::FeeRule::non_standard(Zatoshis::ZERO),
        )
        .map_err(|err| eyre!("{err:?}"))?;
    to_zebra(built.transaction())
}

/// Returns `tx` with its Ironwood value balance changed by `delta` zatoshis, and everything else,
/// including the binding signature, unchanged.
fn with_ironwood_value_balance_delta(tx: &Transaction, delta: i64) -> Result<Transaction> {
    let mut bytes = Vec::new();
    zcash_primitives::transaction::Transaction::read(
        &tx.zcash_serialize_to_vec()?[..],
        tx.consensus_branch_id(),
    )?
    .into_data()
    .map_bundles::<zcash_primitives::transaction::Authorized>(
        |transparent| transparent,
        |sapling| sapling,
        |bundle| {
            bundle.map(|bundle| {
                bundle
                    .try_map_value_balance(|balance| {
                        (balance + ZatBalance::const_from_i64(delta)).ok_or(())
                    })
                    .expect("the changed balance is in range")
            })
        },
        |pq| pq,
    )
    .freeze()?
    .write(&mut bytes)?;
    Ok(bytes.zcash_deserialize_into()?)
}

/// The P2PKH coinbase output of the block at `height`, which must pay only `key`.
async fn coinbase_coin(node: &Node, height: u32) -> Result<(OutPoint, TxOut)> {
    let block = node.block(height).await?;
    let coinbase = &block.transactions[0];
    let outputs = coinbase.outputs();
    assert_eq!(outputs.len(), 1, "the coinbase at {height} has one output");
    Ok((
        OutPoint::new(coinbase.hash().0, 0),
        TxOut::new(
            Zatoshis::from_nonnegative_i64(outputs[0].value.into())?,
            zcash_transparent::address::Script(zcash_script::script::Code(
                outputs[0].lock_script.as_raw_bytes().to_vec(),
            )),
        ),
    ))
}

/// The miner's share of the block subsidy at `height` on TCASH: all of it (no funding streams).
fn subsidy(network: &Network, height: u32) -> Result<u64> {
    Ok(u64::from(block_subsidy(Height(height), network)?))
}

// ---------------------------------------------------------------------------------------------
// Suite "TCASH regtest" (PLAN §6)
// ---------------------------------------------------------------------------------------------

/// PLAN §6 "TCASH regtest": on a single TCASH Regtest node,
/// - `getblockchaininfo` reports TCASH, with NU7 (TCASH's branch ID) as the only upgrade, active
///   from height 1, and every height ≥ 1 is NU7;
/// - coinbase pays a transparent address and, through `generatetoaddress` with a unified address,
///   Ironwood;
/// - a transparent coinbase spend into Ironwood is rejected at 99 confirmations (mempool and
///   block) and accepted at 100;
/// - a matured transparent coinbase spend to a transparent output is rejected (P6);
/// - an Ironwood coinbase note is sent to another Ironwood address, which receives it and sends it
///   on to a transparent address;
/// - 300+ blocks are mined, and every coinbase carries TCASH's branch ID and pays the subsidy.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_regtest_end_to_end() -> Result<()> {
    let _init_guard = zebra_test::init();
    tokio::time::timeout(Duration::from_secs(1200), async {
        let network = Network::new_tcash_regtest();
        let kind = network.kind();
        let miner = TransparentKey::new(7);
        let miner_address = miner.zebra_address(kind).to_string();
        let alice = ShieldedKey::new(11);
        let bob = ShieldedKey::new(12);
        let carol = TransparentKey::new(13);

        let node = Node::start(&network, Some(miner_address.clone())).await?;

        // Network upgrades, before and after the first block.
        let info = node.json("getblockchaininfo", "[]").await?;
        assert_eq!(info["chain"], "tcashregtest");
        let upgrades = info["upgrades"]
            .as_object()
            .ok_or_else(|| eyre!("{info}"))?;
        assert_eq!(upgrades.keys().collect::<Vec<_>>(), [TCASH_BRANCH_ID]);
        assert_eq!(upgrades[TCASH_BRANCH_ID]["name"], "TcashPq");
        assert_eq!(upgrades[TCASH_BRANCH_ID]["activationheight"], 1);
        assert_eq!(info["consensus"]["nextblock"], TCASH_BRANCH_ID);

        // Block 1: transparent coinbase.
        node.generate_to(1, &miner_address).await?;
        let info = node.json("getblockchaininfo", "[]").await?;
        assert_eq!(upgrades.len(), 1);
        assert_eq!(info["upgrades"][TCASH_BRANCH_ID]["status"], "active");
        assert_eq!(info["consensus"]["chaintip"], TCASH_BRANCH_ID);
        let coin = coinbase_coin(&node, 1).await?;

        // Spends of block 1's transparent coinbase, built for `height`.
        let shield = |height: u32, fee: Fee| {
            TxSpec {
                network: &network,
                height,
                transparent_inputs: vec![coin.clone()],
                transparent_key: Some(&miner),
                pq_inputs: vec![],
                ironwood_spends: vec![],
                shielded_key: None,
                scan: None,
                outputs: vec![],
                change: Out::Ironwood(alice.address, 0),
                fee,
            }
            .build()
        };
        let unshielded = |height: u32, fee: Fee| {
            TxSpec {
                network: &network,
                height,
                transparent_inputs: vec![coin.clone()],
                transparent_key: Some(&miner),
                pq_inputs: vec![],
                ironwood_spends: vec![],
                shielded_key: None,
                scan: None,
                outputs: vec![],
                change: Out::Transparent(carol.address(), 0),
                fee,
            }
            .build()
        };

        // Immature at the next block (height 2) and at height 100 (99 confirmations).
        for tip in [1, COINBASE_MATURITY - 1] {
            if node.tip().await? < tip {
                node.generate_to(tip - node.tip().await?, &miner_address)
                    .await?;
            }
            let next = tip + 1;
            let err = node
                .send_rejected(&shield(next, Fee::Conventional)?)
                .await?;
            assert!(err.contains("immature"), "height {next}: {err}");
            let reason = node
                .block_rejected(None, vec![shield(next, Fee::Zero)?])
                .await?;
            assert!(reason.contains("immature"), "height {next}: {reason}");
            tracing::info!(
                "TCASH regtest | immature at height {next} | mempool: {err} | block: {reason}"
            );
        }

        // Matured at height 101: a transparent destination is rejected (P6), Ironwood accepted.
        node.generate_to(1, &miner_address).await?;
        let next = COINBASE_MATURITY + 1;
        let err = node
            .send_rejected(&unshielded(next, Fee::Conventional)?)
            .await?;
        assert!(err.contains("shielded"), "{err}");
        let reason = node
            .block_rejected(None, vec![unshielded(next, Fee::Zero)?])
            .await?;
        assert!(reason.contains("shielded"), "{reason}");
        tracing::info!(
            "TCASH regtest | unshielded coinbase spend | mempool: {err} | block: {reason}"
        );

        assert_eq!(node.value_pool("ironwood").await?, 0);
        let shielding = shield(next, Fee::Conventional)?;
        node.send_ok(&shielding).await?;
        node.generate_to(1, &miner_address).await?;
        let block = node.block(next).await?;
        assert!(block
            .transactions
            .iter()
            .any(|tx| tx.hash() == shielding.hash()));
        let shielded_value = u64::try_from(
            -shielding
                .ironwood_value_balance()
                .ironwood_amount()
                .zatoshis(),
        )?;
        assert_eq!(node.value_pool("ironwood").await?, shielded_value);

        // Ironwood coinbase, through a unified address with only an Orchard receiver.
        let alice_ua = alice.unified_address(NetworkType::TcashRegtest);
        node.generate_to(2, &alice_ua).await?;
        let tip = node.tip().await?;
        for height in tip - 1..=tip {
            let coinbase = node.block(height).await?.transactions[0].clone();
            assert!(
                coinbase.outputs().is_empty(),
                "no transparent coinbase output"
            );
            assert!(
                coinbase.orchard_bundle().is_none(),
                "no Orchard coinbase output"
            );
            assert_eq!(
                -coinbase
                    .ironwood_value_balance()
                    .ironwood_amount()
                    .zatoshis(),
                i64::try_from(subsidy(&network, height)?)?
            );
        }

        let scan = Scan::new(&node, &alice.ivk).await?;
        assert_eq!(
            scan.notes
                .iter()
                .map(|n| (n.height, n.value()))
                .collect::<Vec<_>>(),
            [
                (next, shielded_value),
                (tip - 1, subsidy(&network, tip - 1)?),
                (tip, subsidy(&network, tip)?),
            ]
        );

        // Ironwood send: Alice's coinbase note to Bob, with change to Alice.
        let to_bob = 100_000_000;
        let send = TxSpec {
            network: &network,
            height: tip + 1,
            transparent_inputs: vec![],
            transparent_key: None,
            pq_inputs: vec![],
            ironwood_spends: vec![scan.notes[1].clone()],
            shielded_key: Some(&alice),
            scan: Some(&scan),
            outputs: vec![Out::Ironwood(bob.address, to_bob)],
            change: Out::Ironwood(alice.address, 0),
            fee: Fee::Conventional,
        }
        .build()?;
        node.send_ok(&send).await?;
        node.generate_to(1, &miner_address).await?;

        // Ironwood receive: Bob finds the note and sends it to a transparent address.
        let bob_scan = Scan::new(&node, &bob.ivk).await?;
        assert_eq!(
            bob_scan
                .notes
                .iter()
                .map(|n| (n.height, n.value()))
                .collect::<Vec<_>>(),
            [(tip + 1, to_bob)]
        );
        let to_carol = 50_000_000;
        let unshield = TxSpec {
            network: &network,
            height: tip + 2,
            transparent_inputs: vec![],
            transparent_key: None,
            pq_inputs: vec![],
            ironwood_spends: vec![bob_scan.notes[0].clone()],
            shielded_key: Some(&bob),
            scan: Some(&bob_scan),
            outputs: vec![Out::Transparent(carol.address(), to_carol)],
            change: Out::Ironwood(bob.address, 0),
            fee: Fee::Conventional,
        }
        .build()?;
        node.send_ok(&unshield).await?;
        node.generate_to(1, &miner_address).await?;
        let carol_address = carol.zebra_address(kind).to_string();
        let balance = node
            .json(
                "getaddressbalance",
                format!(r#"[{{"addresses": ["{carol_address}"]}}]"#),
            )
            .await?;
        assert_eq!(balance["balance"], to_carol);

        // 300+ blocks.
        while node.tip().await? < 310 {
            node.generate_to(50, &miner_address).await?;
        }
        let tip = node.tip().await?;
        let info = node.json("getblockchaininfo", "[]").await?;
        tracing::info!("TCASH regtest | tip {tip} | {}", info["upgrades"]);
        assert_eq!(info["blocks"], tip);
        assert_eq!(info["consensus"]["chaintip"], TCASH_BRANCH_ID);
        assert_eq!(info["upgrades"][TCASH_BRANCH_ID]["status"], "active");

        let miner_script = miner.zebra_address(kind).script();
        for height in 1..=tip {
            assert_eq!(
                NetworkUpgrade::current(&network, Height(height)),
                NetworkUpgrade::TcashPq
            );
            let block = node.block(height).await?;
            let coinbase = &block.transactions[0];
            assert_eq!(
                coinbase
                    .embedded_branch_id()
                    .map(|id| format!("{:08x}", u32::from(id))),
                Some(TCASH_BRANCH_ID.to_string()),
                "height {height}"
            );
            if !coinbase.outputs().is_empty() {
                let outputs = coinbase.outputs();
                assert_eq!(outputs.len(), 1);
                assert_eq!(outputs[0].lock_script, miner_script, "height {height}");
                // Blocks without user transactions pay exactly the subsidy.
                if block.transactions.len() == 1 {
                    assert_eq!(
                        u64::from(outputs[0].value),
                        subsidy(&network, height)?,
                        "height {height}"
                    );
                }
            }
        }

        node.stop()
    })
    .await?
}

// ---------------------------------------------------------------------------------------------
// Suite "PQ3" (PQ-Z5, PLAN-PQ3-SPEC §13)
// ---------------------------------------------------------------------------------------------

/// Builds a coinbase transaction for `height` with `outputs` (their own values are used).
fn coinbase_with(network: &Network, height: u32, outputs: &[Out]) -> Result<Transaction> {
    let miner_data = zcash_script::pv::push_value(b"TCASH E2E test coinbase");
    let mut builder = Builder::new(
        network,
        Height(height).into(),
        BuildConfig::Coinbase { miner_data },
    );
    for output in outputs {
        add_output(&mut builder, output, true).map_err(|err| eyre!("{err:?}"))?;
    }
    let prover = zebra_consensus::sapling_prover();
    let built = builder
        .build(
            &TransparentSigningSet::new(),
            &[],
            &[],
            UnwrapErr(SysRng),
            prover,
            prover,
            &fixed::FeeRule::non_standard(Zatoshis::ZERO),
        )
        .map_err(|err| eyre!("{err:?}"))?;
    to_zebra(built.transaction())
}

/// What the address index RPCs say about one address.
#[derive(Debug)]
struct AddressIndex {
    /// `getaddressbalance`: balance and received, in zatoshis.
    balance: (u64, u64),
    /// `getaddressutxos`: txid, output index, value and height of each UTXO.
    utxos: Vec<(String, u64, u64, u32)>,
    /// `getaddresstxids` over the whole chain.
    tx_ids: Vec<String>,
}

/// Queries the address index RPCs for `address`, checking that each UTXO reports `address`.
async fn pq_address_index(node: &Node, address: &str) -> Result<AddressIndex> {
    let balance = node
        .json(
            "getaddressbalance",
            format!(r#"[{{"addresses": ["{address}"]}}]"#),
        )
        .await?;
    let utxos = node
        .json(
            "getaddressutxos",
            format!(r#"[{{"addresses": ["{address}"]}}]"#),
        )
        .await?;
    let tip = node.tip().await?;
    let tx_ids = node
        .json(
            "getaddresstxids",
            format!(r#"[{{"addresses": ["{address}"], "start": 1, "end": {tip}}}]"#),
        )
        .await?;
    let utxos = utxos
        .as_array()
        .ok_or_else(|| eyre!("getaddressutxos: {utxos}"))?
        .iter()
        .map(|utxo| {
            assert_eq!(utxo["address"], address, "{utxo}");
            (
                utxo["txid"].as_str().unwrap_or_default().to_string(),
                utxo["outputIndex"].as_u64().unwrap_or(u64::MAX),
                utxo["satoshis"].as_u64().unwrap_or(u64::MAX),
                utxo["height"]
                    .as_u64()
                    .and_then(|height| u32::try_from(height).ok())
                    .unwrap_or(u32::MAX),
            )
        })
        .collect();
    let tx_ids = tx_ids
        .as_array()
        .ok_or_else(|| eyre!("getaddresstxids: {tx_ids}"))?
        .iter()
        .map(|txid| txid.as_str().unwrap_or_default().to_string())
        .collect();
    Ok(AddressIndex {
        balance: (
            balance["balance"].as_u64().unwrap_or(u64::MAX),
            balance["received"].as_u64().unwrap_or(u64::MAX),
        ),
        utxos,
        tx_ids,
    })
}

/// The `tcpq…` address of `key` on `network`.
fn pq_address(network: NetworkType, key: &pq::SigningKey) -> String {
    use zcash_address::{ToAddress, ZcashAddress};

    let mut data = [0; 33];
    data[0] = key.alg().to_byte();
    data[1..].copy_from_slice(key.key_hash().as_bytes());
    ZcashAddress::from_pq_transparent(network, data)
        .expect("TCASH networks have PQ3 addresses")
        .encode()
}

/// Returns `tx` with the witness of its first PQ3 input replaced by `witness`. The txid and every
/// other signature are unchanged: PQ3 witnesses are outside the txid and the signature hashes.
fn with_pq_witness(tx: &Transaction, witness: pq::Witness) -> Transaction {
    tx.with_tcash_bundles_mapped(|_, pq_bundle| {
        let bundle = pq_bundle.take().expect("a PQ3 bundle");
        let mut vin = bundle.vin().to_vec();
        vin[0] = pq::TxIn::from_parts(
            vin[0].prevout().clone(),
            vin[0].sequence(),
            vin[0].alg(),
            witness,
        );
        *pq_bundle = pq::Bundle::from_parts(vin, bundle.vout().to_vec(), pq::Authorized);
    })
}

/// PQ-Z5 (PLAN-PQ3-SPEC §13): post-quantum transparent (PQ3) payments on a real TCASH Regtest
/// node, driven over RPC.
///
/// - a `tcpq` address derived from a seed (PQ-L2) validates with `validateaddress` and
///   `z_validateaddress`;
/// - the miner mines to a transparent address, shields a matured coinbase into Ironwood, sends
///   Ironwood → `tcpq`, and spends the `tcpq` output into Ironwood, where the recipient finds it;
///   `getrawtransaction` shows `vpqout` and `vpqin`;
/// - a spend signed with the wrong key, and one with a hash type other than `SIGHASH_ALL`, are
///   rejected by the mempool (`sendrawtransaction`) and in a block (proposal and `submitblock`);
/// - audit FA-02: a coinbase whose PQ3 output claims one zatoshi more or less than the allowed
///   reward is rejected; exactly the reward, PQ3-only or mixed with a legacy output, is accepted.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_pq3_end_to_end() -> Result<()> {
    let _init_guard = zebra_test::init();
    tokio::time::timeout(Duration::from_secs(1800), async {
        let network = Network::new_tcash_regtest();
        let kind = network.kind();
        let miner = TransparentKey::new(31);
        let miner_address = miner.zebra_address(kind).to_string();
        let alice = ShieldedKey::new(32);
        let bob = ShieldedKey::new(33);
        let seed: [u8; 32] = core::array::from_fn(|i| i as u8 ^ 0x5a);
        let pq_key = pq::SigningKey::from_seed(&seed, 1, 0, 0).map_err(|e| eyre!("{e:?}"))?;
        let other_key = pq::SigningKey::from_seed(&seed, 1, 0, 1).map_err(|e| eyre!("{e:?}"))?;

        let node = Node::start(&network, Some(miner_address.clone())).await?;

        // A `tcpq` address, valid on this node.
        let tcpq = pq_address(NetworkType::TcashRegtest, &pq_key);
        assert!(
            tcpq.starts_with("tcpqregtest1") && tcpq.len() == 71,
            "{tcpq}"
        );
        let valid = node
            .json("validateaddress", format!(r#"["{tcpq}"]"#))
            .await?;
        assert_eq!(valid["isvalid"], true, "{valid}");
        assert_eq!(valid["isscript"], false, "{valid}");
        let valid = node
            .json("z_validateaddress", format!(r#"["{tcpq}"]"#))
            .await?;
        assert_eq!(valid["isvalid"], true, "{valid}");
        assert_eq!(valid["address_type"], "pq3", "{valid}");
        let mainnet_tcpq = pq_address(NetworkType::TcashMain, &pq_key);
        let invalid = node
            .json("validateaddress", format!(r#"["{mainnet_tcpq}"]"#))
            .await?;
        assert_eq!(invalid["isvalid"], false, "{invalid}");
        tracing::info!("TCASH PQ3 | address {tcpq} validates");

        // Mine to transparent; shield block 1's matured coinbase into Ironwood.
        node.generate_to(COINBASE_MATURITY + 1, &miner_address)
            .await?;
        let coin = coinbase_coin(&node, 1).await?;
        let height = node.tip().await? + 1;
        let shielding = TxSpec {
            network: &network,
            height,
            transparent_inputs: vec![coin],
            transparent_key: Some(&miner),
            pq_inputs: vec![],
            ironwood_spends: vec![],
            shielded_key: None,
            scan: None,
            outputs: vec![],
            change: Out::Ironwood(alice.address, 0),
            fee: Fee::Conventional,
        }
        .build()?;
        node.send_ok(&shielding).await?;
        node.generate_to(1, &miner_address).await?;
        tracing::info!("TCASH PQ3 | shielded the miner's coinbase at height {height}");

        // Ironwood → tcpq.
        let scan = Scan::new(&node, &alice.ivk).await?;
        assert_eq!(scan.notes.len(), 1);
        let to_pq = 200_000_000;
        let height = node.tip().await? + 1;
        let to_tcpq = TxSpec {
            network: &network,
            height,
            transparent_inputs: vec![],
            transparent_key: None,
            pq_inputs: vec![],
            ironwood_spends: vec![scan.notes[0].clone()],
            shielded_key: Some(&alice),
            scan: Some(&scan),
            outputs: vec![Out::Pq(pq_key.key_hash(), to_pq)],
            change: Out::Ironwood(alice.address, 0),
            fee: Fee::Conventional,
        }
        .build()?;
        assert!(to_tcpq.has_pq_outputs());
        node.send_ok(&to_tcpq).await?;
        node.generate_to(1, &miner_address).await?;
        let verbose = node
            .json("getrawtransaction", format!(r#"["{}", 1]"#, to_tcpq.hash()))
            .await?;
        assert_eq!(verbose["vpqout"][0]["address"], tcpq, "{verbose}");
        assert_eq!(verbose["vpqout"][0]["valueZat"], to_pq, "{verbose}");
        tracing::info!("TCASH PQ3 | Ironwood → {tcpq}: {}", to_tcpq.hash());

        // PLAN P26 (3): the address index RPCs answer for the `tcpq` address (non-finalized).
        let to_tcpq_height = node.tip().await?;
        let index = pq_address_index(&node, &tcpq).await?;
        assert_eq!(index.balance, (to_pq, to_pq));
        assert_eq!(
            index.utxos,
            vec![(to_tcpq.hash().to_string(), 0, to_pq, to_tcpq_height)]
        );
        assert_eq!(index.tx_ids, vec![to_tcpq.hash().to_string()]);
        tracing::info!("TCASH PQ3 | address index for {tcpq}: {index:?}");

        // tcpq → Ironwood (Bob).
        let pq_coin = (
            OutPoint::new(to_tcpq.hash().0, 0),
            pq::TxOut::new(
                Zatoshis::from_u64(to_pq)?,
                pq::Alg::SlhDsaSha2_128s,
                pq_key.key_hash(),
            ),
        );
        let to_bob = 150_000_000;
        let spend_pq = |height: u32, fee: Fee| {
            TxSpec {
                network: &network,
                height,
                transparent_inputs: vec![],
                transparent_key: None,
                pq_inputs: vec![(pq_key.clone(), pq_coin.0.clone(), pq_coin.1.clone())],
                ironwood_spends: vec![],
                shielded_key: None,
                scan: None,
                outputs: vec![Out::Ironwood(bob.address, to_bob)],
                change: Out::Ironwood(bob.address, 0),
                fee,
            }
            .build()
        };
        let height = node.tip().await? + 1;
        let spend = spend_pq(height, Fee::Conventional)?;
        let block_spend = spend_pq(height, Fee::Zero)?;
        assert!(spend.has_pq_inputs());

        // Invalid PQ3 witnesses: the wrong key, and a hash type other than SIGHASH_ALL.
        let wrong_key = |tx: &Transaction| with_pq_witness(tx, other_key.sign(&[0; 32], &[1; 16]));
        let right_pk_wrong_signer = |tx: &Transaction| {
            let forged = other_key.sign(&[0; 32], &[1; 16]);
            with_pq_witness(
                tx,
                pq::Witness::from_parts(
                    pq_key.alg(),
                    pq_key.public_key(),
                    forged.signature().to_vec(),
                    pq::SIGHASH_ALL,
                )
                .expect("valid lengths"),
            )
        };
        let wrong_sighash_type = |tx: &Transaction| {
            let bundle = tx.pq_bundle().expect("a PQ3 bundle");
            let witness = bundle.vin()[0].witness();
            with_pq_witness(
                tx,
                pq::Witness::from_parts(
                    pq_key.alg(),
                    witness.public_key().to_vec(),
                    witness.signature().to_vec(),
                    0x02,
                )
                .expect("valid lengths"),
            )
        };
        for (what, mutate, expected) in [
            (
                "wrong key",
                &wrong_key as &dyn Fn(&Transaction) -> Transaction,
                ("public key does not match", "keyhashmismatch"),
            ),
            (
                "right public key, wrong signer",
                &right_pk_wrong_signer,
                ("signature is invalid", "invalidsignature"),
            ),
            (
                "sighash type 0x02",
                &wrong_sighash_type,
                ("hash type is not SIGHASH_ALL", "unsupportedsighashtype"),
            ),
        ] {
            let invalid = mutate(&spend);
            assert_eq!(
                invalid.hash(),
                spend.hash(),
                "{what}: the txid is unchanged"
            );
            let (in_mempool, in_block) = expected;
            let err = node.send_rejected(&invalid).await?;
            assert!(err.contains(in_mempool), "{what}: mempool: {err}");
            // Block rejection reasons are slugs, e.g. `…-pqspend-…-error-keyhashmismatch`.
            let reason = node
                .block_rejected(None, vec![mutate(&block_spend)])
                .await?;
            assert!(
                reason.contains("pqspend") && reason.contains(in_block),
                "{what}: block: {reason}"
            );
            tracing::info!("TCASH PQ3 | {what} | mempool: {err} | block: {reason}");
        }

        // The valid spend is accepted and mined; Bob receives it in Ironwood.
        node.send_ok(&spend).await?;
        node.generate_to(1, &miner_address).await?;
        let verbose = node
            .json("getrawtransaction", format!(r#"["{}", 1]"#, spend.hash()))
            .await?;
        assert_eq!(
            verbose["vpqin"][0]["txid"],
            to_tcpq.hash().to_string(),
            "{verbose}"
        );
        let bob_scan = Scan::new(&node, &bob.ivk).await?;
        assert!(
            bob_scan.notes.iter().any(|note| note.value() == to_bob),
            "Bob received {to_bob} zatoshis"
        );
        // The PQ3 output is spent: spending it again is rejected.
        let again = spend_pq(node.tip().await? + 1, Fee::Conventional)?;
        node.send_rejected(&again).await?;
        tracing::info!("TCASH PQ3 | {tcpq} → Ironwood: {}", spend.hash());

        // PLAN P26 (3): the spend shows in the `tcpq` address index, before and after both
        // transactions are finalized (more than 100 blocks deep).
        let expected_tx_ids = vec![to_tcpq.hash().to_string(), spend.hash().to_string()];
        for finalized in [false, true] {
            if finalized {
                let target = node.tip().await? + 101;
                while node.tip().await? < target {
                    node.generate_to(50, &miner_address).await?;
                }
            }
            let index = pq_address_index(&node, &tcpq).await?;
            assert_eq!(index.balance, (0, to_pq), "finalized: {finalized}");
            assert!(index.utxos.is_empty(), "finalized: {finalized}");
            assert_eq!(index.tx_ids, expected_tx_ids, "finalized: {finalized}");
            tracing::info!(
                "TCASH PQ3 | address index for {tcpq} (finalized: {finalized}): {index:?}"
            );
        }

        // FA-02: a coinbase paying a PQ3 output must claim exactly the allowed reward.
        let height = node.tip().await? + 1;
        let reward = subsidy(&network, height)?;
        let pq_to = pq_key.key_hash();
        for delta in [1i64, -1] {
            let value = u64::try_from(i64::try_from(reward)? + delta)?;
            let invalid = coinbase_with(&network, height, &[Out::Pq(pq_to, value)])?;
            let reason = node.block_rejected(Some(invalid), vec![]).await?;
            assert!(reason.contains("fee"), "PQ3 coinbase {delta:+}: {reason}");
            tracing::info!("TCASH PQ3 | FA-02 | PQ3 coinbase {delta:+} zatoshi: {reason}");
        }
        let legacy_part = reward / 3;
        let invalid_mixed = coinbase_with(
            &network,
            height,
            &[
                Out::Transparent(miner.address(), legacy_part),
                Out::Pq(pq_to, reward - legacy_part + 1),
            ],
        )?;
        let reason = node.block_rejected(Some(invalid_mixed), vec![]).await?;
        assert!(reason.contains("fee"), "mixed coinbase +1: {reason}");
        let exact = coinbase_with(&network, height, &[Out::Pq(pq_to, reward)])?;
        node.propose_and_submit(&node.block_with(Some(exact), vec![]).await?)
            .await?
            .map_err(|reason| eyre!("exact PQ3 coinbase rejected: {reason}"))?;
        let height = node.tip().await? + 1;
        let reward = subsidy(&network, height)?;
        let exact_mixed = coinbase_with(
            &network,
            height,
            &[
                Out::Transparent(miner.address(), reward / 3),
                Out::Pq(pq_to, reward - reward / 3),
            ],
        )?;
        node.propose_and_submit(&node.block_with(Some(exact_mixed), vec![]).await?)
            .await?
            .map_err(|reason| eyre!("exact mixed coinbase rejected: {reason}"))?;
        tracing::info!("TCASH PQ3 | FA-02 | exact PQ3-only and mixed coinbases accepted");

        node.stop()
    })
    .await?
}

// ---------------------------------------------------------------------------------------------
// Suite "Invalid-tx" (PLAN §6)
// ---------------------------------------------------------------------------------------------

/// PLAN §6 "Invalid-tx suite": each invalid transaction is rejected by `sendrawtransaction` and
/// inside a block (a `getblocktemplate` proposal and `submitblock`), on a TCASH Regtest node. A
/// valid control transaction or block is accepted for each block-building path, so the rejections
/// come from the invalid part.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_invalid_transactions_are_rejected_by_mempool_and_blocks() -> Result<()> {
    let _init_guard = zebra_test::init();
    tokio::time::timeout(Duration::from_secs(1200), async {
        let network = Network::new_tcash_regtest();
        let alice = ShieldedKey::new(21);
        let bob = ShieldedKey::new(22);
        let miner = TransparentKey::new(23);
        let alice_ua = alice.unified_address(NetworkType::TcashRegtest);
        let node = Node::start(&network, Some(alice_ua.clone())).await?;

        // Ironwood coinbase notes, spendable immediately (no shielded coinbase maturity).
        node.generate_to(4, &alice_ua).await?;

        // A non-coinbase transparent UTXO for the legacy-version cases, so the mempool finds
        // their input and reaches the version rules.
        let scan = Scan::new(&node, &alice.ivk).await?;
        assert_eq!(scan.notes.len(), 4);
        let unshield = TxSpec {
            network: &network,
            height: node.tip().await? + 1,
            transparent_inputs: vec![],
            transparent_key: None,
            pq_inputs: vec![],
            ironwood_spends: vec![scan.notes[3].clone()],
            shielded_key: Some(&alice),
            scan: Some(&scan),
            outputs: vec![Out::Transparent(miner.address(), 1_000_000)],
            change: Out::Ironwood(alice.address, 0),
            fee: Fee::Conventional,
        }
        .build()?;
        node.send_ok(&unshield).await?;
        node.generate_to(1, &alice_ua).await?;

        let scan = Scan::new(&node, &alice.ivk).await?;
        let next = node.tip().await? + 1;
        let spend = |notes: Vec<OwnedNote>, fee: Fee, outputs: Vec<Out>| TxSpec {
            network: &network,
            height: next,
            transparent_inputs: vec![],
            transparent_key: None,
            pq_inputs: vec![],
            ironwood_spends: notes,
            shielded_key: Some(&alice),
            scan: Some(&scan),
            outputs,
            change: Out::Ironwood(alice.address, 0),
            fee,
        };
        // The first three coinbase notes, which are unspent.
        let n = &scan.notes;
        assert!(n[..3].iter().all(|note| note.height <= 4));
        let mut results = Vec::new();
        // Records a case, and checks that the mempool and block rejections are for the expected
        // reasons.
        macro_rules! record {
            ($case:expr, $mempool:expr, $block:expr, $expect_mempool:expr, $expect_block:expr) => {{
                let (case, mempool, block): (String, String, String) =
                    ($case.to_string(), $mempool, $block);
                tracing::info!("TCASH invalid-tx | {case} | mempool: {mempool} | block: {block}");
                assert!(mempool.contains($expect_mempool), "{case}: {mempool}");
                assert!(block.contains($expect_block), "{case}: {block}");
                results.push(case);
            }};
        }

        // Control: a valid Ironwood transfer is a valid block.
        let control = spend(
            vec![n[0].clone()],
            Fee::Zero,
            vec![Out::Ironwood(bob.address, 1_000)],
        )
        .build()?;
        let block = node.block_with(None, vec![control.clone()]).await?;
        let data = hex::encode(block.zcash_serialize_to_vec()?);
        let proposal: BlockProposalResponse = node
            .client
            .json_result_from_call(
                "getblocktemplate",
                format!(r#"[{{"mode":"proposal","data":"{data}"}}]"#),
            )
            .await
            .map_err(|err| eyre!(err))?;
        assert_eq!(proposal, BlockProposalResponse::Valid, "control block");

        // Ironwood value balance off by ±1 zatoshi (the binding signature no longer matches).
        for delta in [1, -1] {
            let mempool_tx = with_ironwood_value_balance_delta(
                // One zatoshi above the minimum, so that the -1 case still clears the fee rule and
                // reaches the proof check this case is about.
                &spend(vec![n[0].clone()], Fee::ConventionalPlus(1), vec![]).build()?,
                delta,
            )?;
            let block_tx = with_ironwood_value_balance_delta(&control, delta)?;
            record!(
                format!("value balance {delta:+}"),
                node.send_rejected(&mempool_tx).await?,
                node.block_rejected(None, vec![block_tx]).await?,
                "Halo2 proof verification failed",
                "halo2verificationfailed"
            );
        }

        // A Sapling output (Z5).
        let sapling_address = sapling_crypto::zip32::ExtendedSpendingKey::master(&[24; 32])
            .expect("this fixed seed is a valid master key")
            .default_address()
            .1;
        let sapling = |fee| {
            spend(
                vec![n[0].clone()],
                fee,
                vec![Out::Sapling(sapling_address, 10_000)],
            )
            .build()
        };
        record!(
            "Sapling output".to_string(),
            node.send_rejected(&sapling(Fee::Conventional)?).await?,
            node.block_rejected(None, vec![sapling(Fee::Zero)?]).await?,
            "must not have Sapling spends or outputs",
            "saplingdisabled"
        );

        // Orchard-pool inflow (P4, I6: no new value enters the Orchard pool from NU6.3). The
        // wallet builder can't build one: NU6.3 Orchard bundles disable cross-address transfers,
        // so an Orchard output needs an Orchard spend, and TCASH has no Orchard notes. So an
        // Ironwood transfer that releases 10,000 zatoshis more than it needs gets a (fake) Orchard
        // bundle that takes those 10,000 zatoshis into the Orchard pool. The transaction's value
        // still balances, so the Orchard rule is what rejects it, before proofs and signatures.
        let orchard = |fee| -> Result<Transaction> {
            use zebra_chain::transaction::arbitrary::fake_orchard_bundle;
            let version = orchard::bundle::BundleVersion::orchard_v3();
            let tx = spend(
                vec![n[0].clone()],
                fee,
                vec![Out::Transparent(miner.address(), 10_000)],
            )
            .build()?
            .with_transparent_outputs(vec![]);
            Ok(tx.with_orchard_bundle(Some(fake_orchard_bundle(
                version.default_flags(),
                ZatBalance::const_from_i64(-10_000),
                1,
                0x7ca5,
                version,
            ))))
        };
        let tx = orchard(Fee::Conventional)?;
        assert!(tx.orchard_value_balance().orchard_amount().zatoshis() < 0);
        record!(
            "Orchard-pool inflow".to_string(),
            node.send_rejected(&tx).await?,
            node.block_rejected(None, vec![orchard(Fee::Zero)?]).await?,
            "Orchard value balance must be non-negative",
            "negativeorchardvaluebalance"
        );

        // A transaction signed for Zcash's NU7 branch ID (I11): the same Ironwood transfer,
        // built with Zcash Regtest parameters where NU7 is active.
        let zcash_regtest = Network::new_regtest(RegtestParameters {
            activation_heights: ConfiguredActivationHeights {
                canopy: Some(1),
                nu5: Some(1),
                nu6: Some(1),
                nu6_1: Some(1),
                nu6_2: Some(1),
                nu6_3: Some(1),
                nu7: Some(1),
                ..Default::default()
            },
            ..Default::default()
        });
        let zcash_signed = |fee| {
            TxSpec {
                network: &zcash_regtest,
                ..spend(vec![n[0].clone()], fee, vec![])
            }
            .build()
        };
        let tx = zcash_signed(Fee::Conventional)?;
        assert_eq!(tx.network_upgrade(), Some(NetworkUpgrade::Nu7));
        assert_ne!(
            tx.embedded_branch_id()
                .map(|id| format!("{:08x}", u32::from(id))),
            Some(TCASH_BRANCH_ID.to_string())
        );
        record!(
            "Zcash NU7 branch ID".to_string(),
            node.send_rejected(&tx).await?,
            node.block_rejected(None, vec![zcash_signed(Fee::Zero)?])
                .await?,
            "incorrect consensus branch id",
            "wrongtransactionconsensusbranchid"
        );

        // Legacy versions v1-v4 (I5), spending the transparent UTXO created above. Their
        // signature is a dummy too, but the version rules run first.
        let input = transparent::Input::PrevOut {
            outpoint: transparent::OutPoint {
                hash: unshield.hash(),
                index: 0,
            },
            // A standard P2PKH unlock script (a signature push and a public key push), with a
            // dummy signature.
            unlock_script: transparent::Script::new(
                &[
                    &[0x47][..],
                    &[0x30; 0x47],
                    &[0x21],
                    &miner.public.serialize(),
                ]
                .concat(),
            ),
            sequence: u32::MAX,
        };
        let output = transparent::Output::new(
            1_000u64.try_into()?,
            miner.zebra_address(network.kind()).script(),
        );
        for version in 1..=4 {
            let (inputs, outputs) = (vec![input.clone()], vec![output.clone()]);
            let tx = match version {
                1 => Transaction::test_v1(inputs, outputs, LockTime::unlocked()),
                2 => Transaction::test_v2(inputs, outputs, LockTime::unlocked()),
                3 => Transaction::test_v3(inputs, outputs, LockTime::unlocked(), Height(0)),
                _ => Transaction::test_v4(inputs, outputs, LockTime::unlocked(), Height(0)),
            };
            assert_eq!(tx.version(), version);
            record!(
                format!("v{version} transaction"),
                node.send_rejected(&tx).await?,
                node.block_rejected(None, vec![tx]).await?,
                if version < 4 {
                    "version number MUST be >= 4"
                } else {
                    "version 4 not supported by the network upgrade TcashPq"
                },
                if version < 4 {
                    "wrongversion"
                } else {
                    "unsupportedbynetworkupgrade-4-tcashpq"
                }
            );
        }

        // Duplicate nullifier in one transaction (I7).
        let twice = |fee| spend(vec![n[1].clone(), n[1].clone()], fee, vec![]).build();
        record!(
            "duplicate nullifier, same tx".to_string(),
            node.send_rejected(&twice(Fee::Conventional)?).await?,
            node.block_rejected(None, vec![twice(Fee::Zero)?]).await?,
            "ironwood double-spend: duplicate nullifier",
            "duplicateironwoodnullifier"
        );

        // Duplicate nullifier across two transactions: in the mempool, and in one block.
        let first = spend(vec![n[2].clone()], Fee::Conventional, vec![]).build()?;
        let second = spend(
            vec![n[2].clone()],
            Fee::Conventional,
            vec![Out::Ironwood(bob.address, 1_000)],
        )
        .build()?;
        assert_ne!(first.hash(), second.hash());
        node.send_ok(&first).await?;
        let mempool_err = node.send_rejected(&second).await?;
        let first_zero = spend(vec![n[2].clone()], Fee::Zero, vec![]).build()?;
        let second_zero = spend(
            vec![n[2].clone()],
            Fee::Zero,
            vec![Out::Ironwood(bob.address, 1_000)],
        )
        .build()?;
        // The template already contains `first` from the mempool, so the block below has the
        // nullifier in `first` and in each zero-fee copy.
        let block_reason = node
            .block_rejected(None, vec![first_zero.clone(), second_zero.clone()])
            .await?;
        record!(
            "duplicate nullifier, same block".to_string(),
            mempool_err,
            block_reason,
            "another transaction in the mempool has already spent some of its inputs",
            "duplicateironwoodnullifier"
        );

        // Duplicate nullifier against the chain: mine `first`, then spend its note again.
        node.generate_to(1, &alice_ua).await?;
        let mined = node.block(next).await?;
        assert!(mined
            .transactions
            .iter()
            .any(|tx| tx.hash() == first.hash()));
        record!(
            "duplicate nullifier, chained".to_string(),
            node.send_rejected(&second).await?,
            node.block_rejected(None, vec![second_zero]).await?,
            "ironwood double-spend: duplicate nullifier",
            "duplicateironwoodnullifier"
        );

        // Coinbase overclaim and underclaim by 1 zatoshi (I1), Ironwood and transparent; the
        // exact claim is a valid control. There are no transactions, so no fees.
        let height = node.tip().await? + 1;
        let exact = subsidy(&network, height)?;
        for output in [
            Out::Ironwood(alice.address, 0),
            Out::Transparent(miner.address(), 0),
        ] {
            let pool = match output {
                Out::Ironwood(..) => "Ironwood",
                _ => "transparent",
            };
            for value in [exact + 1, exact - 1] {
                let reason = node
                    .block_rejected(Some(coinbase(&network, height, &output, value)?), vec![])
                    .await?;
                record!(
                    format!(
                        "{pool} coinbase claims {:+}",
                        i64::try_from(value)? - i64::try_from(exact)?
                    ),
                    "n/a (coinbase)".to_string(),
                    reason,
                    "",
                    "subsidy-invalidminerfees"
                );
            }
            let valid = node
                .block_with(Some(coinbase(&network, height, &output, exact)?), vec![])
                .await?;
            let data = hex::encode(valid.zcash_serialize_to_vec()?);
            let proposal: BlockProposalResponse = node
                .client
                .json_result_from_call(
                    "getblocktemplate",
                    format!(r#"[{{"mode":"proposal","data":"{data}"}}]"#),
                )
                .await
                .map_err(|err| eyre!(err))?;
            assert_eq!(
                proposal,
                BlockProposalResponse::Valid,
                "{pool} exact coinbase"
            );
        }

        // A coinbase with a Sapling output (Z5).
        let reason = node
            .block_rejected(
                Some(coinbase(
                    &network,
                    height,
                    &Out::Sapling(sapling_address, 0),
                    exact,
                )?),
                vec![],
            )
            .await?;
        record!(
            "Sapling coinbase".to_string(),
            "n/a (coinbase)".to_string(),
            reason,
            "",
            "saplingdisabled"
        );

        assert_eq!(results.len(), 17, "every case ran: {results:?}");

        node.stop()
    })
    .await?
}

/// PLAN §6 "Invalid-tx suite", Zcash addresses in the miner config: a TCASH node configured with
/// a Zcash miner address refuses to start (Z13), and `generatetoaddress` refuses Zcash addresses.
/// A TCASH address works.
#[tokio::test(flavor = "multi_thread")]
async fn tcash_miner_address_must_be_a_tcash_address() -> Result<()> {
    let _init_guard = zebra_test::init();
    let network = Network::new_tcash_regtest();
    let key = TransparentKey::new(31);
    let shielded = ShieldedKey::new(32);
    let zcash_addresses = [
        key.zebra_address(NetworkKind::Regtest).to_string(),
        key.zebra_address(NetworkKind::Testnet).to_string(),
        key.zebra_address(NetworkKind::Mainnet).to_string(),
        shielded.unified_address(NetworkType::Regtest),
        shielded.unified_address(NetworkType::Main),
    ];

    for zcash_address in &zcash_addresses {
        let mut config = os_assigned_rpc_port_config(false, &network)?;
        config.mining.miner_address = Some(zcash_address.parse()?);
        let mut child = testdir()?
            .with_config(&mut config)?
            .spawn_child(args!["start"])?;
        // Z13: zebrad refuses the miner address before starting any component.
        let refused = child.expect_stderr_line_matches("mining.miner_address");
        child.kill(true)?;
        refused
            .map_err(|error| eyre!("{zcash_address}: zebrad did not refuse to start: {error}"))?;
        tracing::info!("TCASH miner address | config {zcash_address} | refused at startup");
    }

    let node = Node::start(&network, None).await?;
    for zcash_address in &zcash_addresses {
        let response = node
            .client
            .text_from_call("generatetoaddress", format!(r#"[1, "{zcash_address}"]"#))
            .await?;
        assert!(
            response.contains("\"error\""),
            "{zcash_address}: {response}"
        );
        tracing::info!("TCASH miner address | generatetoaddress {zcash_address} | {response}");
    }
    assert_eq!(node.tip().await?, 0);
    node.generate_to(1, &key.zebra_address(NetworkKind::TcashRegtest).to_string())
        .await?;
    assert_eq!(node.tip().await?, 1);
    node.stop()
}

// ---------------------------------------------------------------------------------------------
// Suite "Cross-chain isolation" (PLAN §6)
// ---------------------------------------------------------------------------------------------

/// PLAN §6 "Cross-chain isolation": a Zcash Regtest node and a TCASH Regtest node never become
/// peers, whichever side connects, because their network magics differ; two TCASH Regtest nodes
/// do (a control for the peer setup). Each node's `validateaddress` and `z_validateaddress` refuse
/// the other chain's addresses and accept their own. (The address-index RPCs behave differently:
/// see [`address_index_rpcs_answer_other_chain_addresses_with_empty_results`].)
#[tokio::test(flavor = "multi_thread")]
async fn tcash_and_zcash_regtest_nodes_are_isolated() -> Result<()> {
    /// How long two nodes on different chains are given to (fail to) connect.
    const ISOLATION_WAIT: Duration = Duration::from_secs(20);

    let _init_guard = zebra_test::init();
    let tcash = Network::new_tcash_regtest();
    let zcash = Network::new_regtest(Default::default());

    /// Starts a listening node; if `peer` is given, it is the node's only initial peer.
    async fn start(
        network: &Network,
        peer: Option<std::net::SocketAddr>,
    ) -> Result<(Node, std::net::SocketAddr)> {
        let mut config = os_assigned_rpc_port_config(false, network)?;
        config.network.listen_addr = "127.0.0.1:0".parse()?;
        config.network.initial_testnet_peers = peer.iter().map(ToString::to_string).collect();
        config.network.peerset_initial_target_size = 1;
        config.mempool.debug_enable_at_height = Some(0);
        let mut child = testdir()?
            .with_config(&mut config)?
            .spawn_child(args!["start"])?;
        let p2p = read_listen_addr_from_logs(&mut child, "Opened Zcash protocol endpoint at")?;
        let rpc = read_listen_addr_from_logs(&mut child, OPENED_RPC_ENDPOINT_MSG)?;
        let client = RpcRequestClient::new(rpc);
        wait_for_mempool_activation(&client).await?;
        Ok((
            Node {
                child,
                client,
                network: network.clone(),
            },
            p2p,
        ))
    }

    async fn peers(node: &Node) -> Result<usize> {
        Ok(node
            .json("getpeerinfo", "[]")
            .await?
            .as_array()
            .map_or(0, Vec::len))
    }

    // Control: a TCASH node connects to another TCASH node.
    let (listener, p2p) = start(&tcash, None).await?;
    let (dialer, _) = start(&tcash, Some(p2p)).await?;
    tokio::time::timeout(Duration::from_secs(60), async {
        while peers(&dialer).await? == 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok::<_, color_eyre::Report>(())
    })
    .await??;
    dialer.stop()?;
    listener.stop()?;

    // Each direction: the dialer's only peer is a node on the other chain.
    for (listen_on, dial_from) in [(&tcash, &zcash), (&zcash, &tcash)] {
        let (listener, p2p) = start(listen_on, None).await?;
        let (dialer, _) = start(dial_from, Some(p2p)).await?;
        let deadline = tokio::time::Instant::now() + ISOLATION_WAIT;
        while tokio::time::Instant::now() < deadline {
            assert_eq!(peers(&dialer).await?, 0, "{dial_from} -> {listen_on}");
            assert_eq!(peers(&listener).await?, 0, "{dial_from} -> {listen_on}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        dialer.stop()?;
        listener.stop()?;
    }

    // Address RPCs, with both nodes running.
    let tcash_node = Node::start(&tcash, None).await?;
    let zcash_node = Node::start(&zcash, None).await?;
    let key = TransparentKey::new(41);
    let shielded = ShieldedKey::new(42);
    for (node, own_kind, own_type, other_kind, other_type) in [
        (
            &tcash_node,
            NetworkKind::TcashRegtest,
            NetworkType::TcashRegtest,
            NetworkKind::Regtest,
            NetworkType::Regtest,
        ),
        (
            &zcash_node,
            NetworkKind::Regtest,
            NetworkType::Regtest,
            NetworkKind::TcashRegtest,
            NetworkType::TcashRegtest,
        ),
    ] {
        let network = &node.network;
        for (address, valid, is_transparent) in [
            (key.zebra_address(own_kind).to_string(), true, true),
            (shielded.unified_address(own_type), true, false),
            (key.zebra_address(other_kind).to_string(), false, true),
            (shielded.unified_address(other_type), false, false),
        ] {
            let response = node
                .json("z_validateaddress", format!(r#"["{address}"]"#))
                .await?;
            assert_eq!(
                response["isvalid"], valid,
                "{network} z_validateaddress {address}"
            );
            if is_transparent {
                let response = node
                    .json("validateaddress", format!(r#"["{address}"]"#))
                    .await?;
                assert_eq!(
                    response["isvalid"], valid,
                    "{network} validateaddress {address}"
                );
            }
        }
    }
    tcash_node.stop()?;
    zcash_node.stop()
}

/// PLAN §6 "Cross-chain isolation", address-index RPCs: `getaddressbalance`, `getaddresstxids` and
/// `getaddressutxos` on each chain answer the other chain's transparent addresses with an empty
/// result, not an error. The address index keys addresses by network kind, so nothing from the
/// other chain can ever match.
///
/// This is upstream Zebra's behaviour (it also answers a Testnet address on Mainnet), and the user
/// accepted it for TCASH (2026-12-03) rather than diverging; integrators must validate addresses
/// with `validateaddress`, which refuses the other chain's addresses. This test pins the accepted
/// behaviour so that any change to it is noticed.
#[tokio::test(flavor = "multi_thread")]
async fn address_index_rpcs_answer_other_chain_addresses_with_empty_results() -> Result<()> {
    let _init_guard = zebra_test::init();
    let key = TransparentKey::new(43);

    for (network, other_kinds) in [
        (
            Network::new_tcash_regtest(),
            [
                NetworkKind::Regtest,
                NetworkKind::Testnet,
                NetworkKind::Mainnet,
            ],
        ),
        (
            Network::new_regtest(Default::default()),
            [
                NetworkKind::TcashRegtest,
                NetworkKind::TcashTestnet,
                NetworkKind::TcashMainnet,
            ],
        ),
    ] {
        let node = Node::start(&network, None).await?;
        let own = key.zebra_address(network.kind()).to_string();
        for (address, _own_chain) in std::iter::once((own, true)).chain(
            other_kinds
                .iter()
                .map(|kind| (key.zebra_address(*kind).to_string(), false)),
        ) {
            let range = r#""start": 0, "end": 0"#;
            for (method, params) in [
                (
                    "getaddressbalance",
                    format!(r#"[{{"addresses": ["{address}"]}}]"#),
                ),
                (
                    "getaddresstxids",
                    format!(r#"[{{"addresses": ["{address}"], {range}}}]"#),
                ),
                (
                    "getaddressutxos",
                    format!(r#"[{{"addresses": ["{address}"]}}]"#),
                ),
            ] {
                let response = node.client.text_from_call(method, params).await?;
                assert!(
                    !response.contains("\"error\""),
                    "{network} {method} {address}: {response}"
                );
            }
        }
        node.stop()?;
    }
    Ok(())
}
