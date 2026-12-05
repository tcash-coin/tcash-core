//! Internal mining in Zebra.
//!
//! # TODO
//! - pause mining if we have no peers, like `zcashd` does,
//!   and add a developer config that mines regardless of how many peers we have.
//!   <https://github.com/zcash/zcash/blob/6fdd9f1b81d3b228326c9826fa10696fc516444b/src/miner.cpp#L865-L880>
//! - move common code into zebra-chain or zebra-node-services and remove the RPC dependency.

use std::{
    cmp::min,
    future::Future,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread::available_parallelism,
    time::Duration,
};

use chrono::{DateTime, Utc};
use color_eyre::Report;
use futures::{stream::FuturesUnordered, StreamExt};
use thread_priority::{ThreadBuilder, ThreadPriority};
use tokio::{
    select,
    sync::watch,
    task::JoinHandle,
    time::{sleep, Instant},
};
use tower::Service;
use tracing::{Instrument, Span};

use zebra_chain::{
    block::{self, Block},
    chain_sync_status::ChainSyncStatus,
    chain_tip::ChainTip,
    diagnostic::task::WaitForPanics,
    parameters::{tcash::TcashKind, Network},
    serialization::{AtLeastOne, DateTime32, ZcashSerialize},
    shutdown::is_shutting_down,
    work::equihash::{Solution, SolverCancelled},
};
use zebra_network::AddressBookPeers;
use zebra_node_services::mempool;
use zebra_rpc::{
    client::{
        BlockTemplateTimeSource,
        GetBlockTemplateCapability::{CoinbaseTxn, LongPoll},
        GetBlockTemplateParameters,
        GetBlockTemplateRequestMode::Template,
        HexData, SubmitBlockErrorResponse, SubmitBlockResponse, SUBMIT_BLOCK_VERIFY_TIMEOUT,
    },
    methods::{RpcImpl, RpcServer},
    proposal_block_from_template,
};
use zebra_state::WatchReceiver;

/// The amount of time we wait between block template retries.
pub const BLOCK_TEMPLATE_WAIT_TIME: Duration = Duration::from_secs(20);

/// A rate-limit for block template refreshes.
pub const BLOCK_TEMPLATE_REFRESH_LIMIT: Duration = Duration::from_secs(2);

/// How long the solvers keep off a parent after `submitblock` answered `accepted` or `duplicate`
/// for a block on it, while the best chain tip still hasn't moved past it (TB19).
///
/// An accepted block is already committed, so it normally becomes the new tip at once: this only
/// matters if it doesn't (then the solvers mine on that parent again after this long, rather than
/// stopping until the tip changes). A block still being verified after `submitblock` answered
/// `inconclusive` claims its parent for [`INCONCLUSIVE_CLAIM_TIMEOUT`] instead.
pub const CLAIMED_PARENT_TIMEOUT: Duration = BLOCK_TEMPLATE_WAIT_TIME;

/// How long the solvers keep off a parent after `submitblock` answered `inconclusive` for a block
/// on it, while the best chain tip still hasn't moved past it (TB19c).
///
/// `submitblock` answers `inconclusive` when a block isn't verified within its own timeout, and
/// keeps verifying it in the background for up to `SUBMIT_BLOCK_VERIFY_TIMEOUT` (8 minutes). The
/// block can be committed at any time until then, so mining another block on its parent then
/// would fork this miner's own chain.
pub const INCONCLUSIVE_CLAIM_TIMEOUT: Duration = SUBMIT_BLOCK_VERIFY_TIMEOUT;

/// The most solver threads the internal miner runs: each one has a different `u8` solver id, which
/// it puts in its nonces.
pub const MAX_SOLVER_THREADS: usize = u8::MAX as usize + 1;

/// A block template for the internal miner's solvers, and how they may change its header time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MiningTemplate {
    /// The block to mine, with the template's `curtime` as its header time.
    pub block: Arc<Block>,

    /// Whether the solvers refresh the header time while they solve.
    pub header_time: HeaderTimeRefresh,
}

/// How the internal miner's solvers set the header time while they solve a template (TB18c).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeaderTimeRefresh {
    /// Keep the template's `curtime` until the template changes (upstream Zebra).
    Fixed,

    /// Before each Equihash solver run (about every one to two seconds per thread), set the header
    /// time to the local clock, clamped to the template's `[min_time, max_time]`, never moving it
    /// backwards. Like zcashd's `UpdateTime`.
    ///
    /// `min_time` is the consensus minimum (median-time-past + 1) and `max_time` the template's
    /// maximum (the 90-minute rule and the 2-hour future limit), so every refreshed time is valid
    /// for the template's height. Nothing else in a TCASH block depends on the header time: its
    /// difficulty threshold comes from earlier blocks only (TCASH has no minimum-difficulty rule;
    /// ZIP 208/218 `ThresholdBits` uses the previous blocks' times), and no commitment in the block
    /// (block commitments, the history tree, transaction IDs or sighashes) includes it.
    Refresh {
        /// The template's minimum header time.
        min_time: DateTime32,
        /// The template's maximum header time.
        max_time: DateTime32,
    },
}

/// Returns how the internal miner sets the header time on `network`, for a template with
/// `min_time` and `max_time`.
///
/// - Zcash networks keep upstream's fixed template time. (On the Zcash Testnet, the template's
///   difficulty can depend on its time through the minimum-difficulty rule.)
/// - TCASH Mainnet and Testnet refresh the time while solving, so a block's header time is when it
///   was found, not when its template was made.
/// - TCASH Regtest keeps the template time: its templates deliberately use `min_time` (as Zcash
///   Regtest does, after zcashd), keeping test chains' timestamps just above median-time-past.
pub fn header_time_refresh(
    network: &Network,
    min_time: DateTime32,
    max_time: DateTime32,
) -> HeaderTimeRefresh {
    match network {
        Network::Mainnet | Network::Testnet(_) => HeaderTimeRefresh::Fixed,
        Network::Tcash(params) => match params.kind() {
            TcashKind::Mainnet | TcashKind::Testnet => {
                HeaderTimeRefresh::Refresh { min_time, max_time }
            }
            TcashKind::Regtest => HeaderTimeRefresh::Fixed,
        },
    }
}

/// Returns the refreshed header time for a header with time `current`, at local time `now`.
///
/// The result is `now` clamped to `[min_time, max_time]`, but never earlier than `current`, so the
/// time only moves forward. If `min_time > max_time` (never true for a valid template), `current`
/// is kept.
pub fn refreshed_header_time(
    current: DateTime<Utc>,
    min_time: DateTime32,
    max_time: DateTime32,
    now: DateTime32,
) -> DateTime<Utc> {
    if min_time > max_time {
        return current;
    }

    let refreshed: DateTime<Utc> = now.clamp(min_time, max_time).into();
    current.max(refreshed)
}

impl HeaderTimeRefresh {
    /// Updates the time in `header` for local time `now`, if this policy refreshes it.
    pub fn update(&self, header: &mut block::Header, now: DateTime32) {
        match *self {
            HeaderTimeRefresh::Fixed => {}
            HeaderTimeRefresh::Refresh { min_time, max_time } => {
                header.time = refreshed_header_time(header.time, min_time, max_time, now);
            }
        }
    }
}

/// Initialize the miner based on its config, and spawn a task for it.
///
/// This method is CPU and memory-intensive. It uses 144 MB of RAM and one CPU core per configured
/// mining thread.
///
/// See [`run_mining_solver()`] for more details.
pub fn spawn_init<Mempool, State, ReadState, Tip, AddressBook, BlockVerifierRouter, SyncStatus>(
    config: &zebra_rpc::config::mining::Config,
    rpc: RpcImpl<Mempool, State, ReadState, Tip, AddressBook, BlockVerifierRouter, SyncStatus>,
    latest_chain_tip: Tip,
) -> JoinHandle<Result<(), Report>>
// TODO: simplify or avoid repeating these generics (how?)
where
    Mempool: Service<
            mempool::Request,
            Response = mempool::Response,
            Error = zebra_node_services::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    Mempool::Future: Send,
    State: Service<
            zebra_state::Request,
            Response = zebra_state::Response,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <State as Service<zebra_state::Request>>::Future: Send,
    ReadState: Service<
            zebra_state::ReadRequest,
            Response = zebra_state::ReadResponse,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <ReadState as Service<zebra_state::ReadRequest>>::Future: Send,
    Tip: ChainTip + Clone + Send + Sync + 'static,
    BlockVerifierRouter: Service<zebra_consensus::Request, Response = block::Hash, Error = zebra_consensus::BoxError>
        + Clone
        + Send
        + Sync
        + 'static,
    <BlockVerifierRouter as Service<zebra_consensus::Request>>::Future: Send,
    SyncStatus: ChainSyncStatus + Clone + Send + Sync + 'static,
    AddressBook: AddressBookPeers + Clone + Send + Sync + 'static,
{
    // TODO: spawn an entirely new executor here, so mining is isolated from higher priority tasks.
    tokio::spawn(init(config.internal_miner_threads, rpc, latest_chain_tip).in_current_span())
}

/// Initialize the miner with `configured_threads` solver threads.
///
/// This method is CPU and memory-intensive. It uses 144 MB of RAM and one CPU core per configured
/// mining thread.
///
/// `latest_chain_tip` is the node's best chain tip: the solvers stop as soon as it changes.
///
/// See [`run_mining_solver()`] for more details.
pub async fn init<Mempool, State, ReadState, Tip, BlockVerifierRouter, SyncStatus, AddressBook>(
    configured_threads: usize,
    rpc: RpcImpl<Mempool, State, ReadState, Tip, AddressBook, BlockVerifierRouter, SyncStatus>,
    latest_chain_tip: Tip,
) -> Result<(), Report>
where
    Mempool: Service<
            mempool::Request,
            Response = mempool::Response,
            Error = zebra_node_services::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    Mempool::Future: Send,
    State: Service<
            zebra_state::Request,
            Response = zebra_state::Response,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <State as Service<zebra_state::Request>>::Future: Send,
    ReadState: Service<
            zebra_state::ReadRequest,
            Response = zebra_state::ReadResponse,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <ReadState as Service<zebra_state::ReadRequest>>::Future: Send,
    Tip: ChainTip + Clone + Send + Sync + 'static,
    BlockVerifierRouter: Service<zebra_consensus::Request, Response = block::Hash, Error = zebra_consensus::BoxError>
        + Clone
        + Send
        + Sync
        + 'static,
    <BlockVerifierRouter as Service<zebra_consensus::Request>>::Future: Send,
    SyncStatus: ChainSyncStatus + Clone + Send + Sync + 'static,
    AddressBook: AddressBookPeers + Clone + Send + Sync + 'static,
{
    // TCASH (TB19): the thread count is configurable, now that every solver stops as soon as the
    // best chain tip changes, or another solver has a block accepted (upstream #8797).
    let configured_threads = configured_threads.max(1);
    // If we can't detect the number of cores, use the configured number.
    let available_threads = available_parallelism()
        .map(usize::from)
        .unwrap_or(configured_threads);

    // Use the minimum of the configured and available threads, and give each a distinct id.
    let solver_count = min(
        min(configured_threads, available_threads),
        MAX_SOLVER_THREADS,
    );

    info!(
        ?solver_count,
        "launching mining tasks with parallel solvers"
    );

    let (template_sender, template_receiver) = watch::channel(None);
    let template_receiver = WatchReceiver::new(template_receiver);

    // Spawn these tasks, to avoid blocked cooperative futures, and improve shutdown responsiveness.
    // This is particularly important when there are a large number of solver threads.
    let mut abort_handles = Vec::new();

    let template_generator = tokio::task::spawn(
        generate_block_templates(rpc.clone(), template_sender, latest_chain_tip.clone())
            .in_current_span(),
    );
    abort_handles.push(template_generator.abort_handle());
    let template_generator = template_generator.wait_for_panics();

    let shared = SharedSolverState::default();
    let mut mining_solvers = FuturesUnordered::new();
    for solver_id in 0..solver_count {
        let solver_id = solver_id
            .try_into()
            .expect("solver_count is limited to MAX_SOLVER_THREADS");

        let solver = tokio::task::spawn(
            run_mining_solver(
                solver_id,
                template_receiver.clone(),
                rpc.clone(),
                latest_chain_tip.clone(),
                shared.clone(),
            )
            .in_current_span(),
        );
        abort_handles.push(solver.abort_handle());

        mining_solvers.push(solver.wait_for_panics());
    }

    // These tasks run forever unless there is a fatal error or shutdown.
    // When that happens, the first task to error returns, and the other JoinHandle futures are
    // cancelled.
    let first_result;
    select! {
        result = template_generator => { first_result = result; }
        result = mining_solvers.next() => {
            first_result = result
                .expect("stream never terminates because there is at least one solver task");
        }
    }

    // But the spawned async tasks keep running, so we need to abort them here.
    for abort_handle in abort_handles {
        abort_handle.abort();
    }

    // Any spawned blocking threads will keep running. When this task returns and drops the
    // `template_sender`, it cancels all the spawned miner threads. This works because we've
    // aborted the `template_generator` task, which owns the `template_sender`. (And it doesn't
    // spawn any blocking threads.)
    first_result
}

/// Generates block templates using `rpc`, and sends them to mining threads using `template_sender`.
///
/// Templates on a new parent block are sent as soon as `getblocktemplate` returns them. Templates
/// on the same parent (mempool changes) are rate-limited to one per
/// [`BLOCK_TEMPLATE_REFRESH_LIMIT`], but a change of `latest_chain_tip` ends that wait at once
/// (TB19), so a new tip is never missed while waiting.
#[instrument(skip(rpc, template_sender, latest_chain_tip))]
pub async fn generate_block_templates<
    Mempool,
    State,
    ReadState,
    Tip,
    BlockVerifierRouter,
    SyncStatus,
    AddressBook,
>(
    rpc: RpcImpl<Mempool, State, ReadState, Tip, AddressBook, BlockVerifierRouter, SyncStatus>,
    template_sender: watch::Sender<Option<MiningTemplate>>,
    latest_chain_tip: Tip,
) -> Result<(), Report>
where
    Mempool: Service<
            mempool::Request,
            Response = mempool::Response,
            Error = zebra_node_services::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    Mempool::Future: Send,
    State: Service<
            zebra_state::Request,
            Response = zebra_state::Response,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <State as Service<zebra_state::Request>>::Future: Send,
    ReadState: Service<
            zebra_state::ReadRequest,
            Response = zebra_state::ReadResponse,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <ReadState as Service<zebra_state::ReadRequest>>::Future: Send,
    Tip: ChainTip + Clone + Send + Sync + 'static,
    BlockVerifierRouter: Service<zebra_consensus::Request, Response = block::Hash, Error = zebra_consensus::BoxError>
        + Clone
        + Send
        + Sync
        + 'static,
    <BlockVerifierRouter as Service<zebra_consensus::Request>>::Future: Send,
    SyncStatus: ChainSyncStatus + Clone + Send + Sync + 'static,
    AddressBook: AddressBookPeers + Clone + Send + Sync + 'static,
{
    // Pass the correct arguments, even if Zebra currently ignores them.
    let parameters = Arc::new(std::sync::Mutex::new(GetBlockTemplateParameters::new(
        Template,
        None,
        vec![LongPoll, CoinbaseTxn],
        None,
        None,
    )));

    let next_template = move || {
        let rpc = rpc.clone();
        let parameters = parameters.clone();

        async move {
            let request = parameters.lock().expect("never poisoned").clone();
            let template: Result<_, _> = rpc.get_block_template(Some(request)).await;

            // Wait for the chain to sync so we get a valid template.
            let Ok(template) = template else {
                warn!(
                    ?BLOCK_TEMPLATE_WAIT_TIME,
                    ?template,
                    "waiting for a valid block template",
                );
                return Ok(None);
            };

            // Convert from RPC GetBlockTemplate to Block
            let template = template
                .try_into_template()
                .expect("invalid RPC response: proposal in response to a template request");

            info!(
                height = ?template.height(),
                transactions = ?template.transactions().len(),
                "mining with an updated block template",
            );

            // Tell the next get_block_template() call to wait until the template has changed.
            *parameters.lock().expect("never poisoned") = GetBlockTemplateParameters::new(
                Template,
                None,
                vec![LongPoll, CoinbaseTxn],
                Some(template.long_poll_id()),
                None,
            );

            let block = proposal_block_from_template(
                &template,
                BlockTemplateTimeSource::CurTime,
                rpc.network(),
            )?;
            let header_time =
                header_time_refresh(rpc.network(), template.min_time(), template.max_time());

            Ok(Some(MiningTemplate {
                block: Arc::new(block),
                header_time,
            }))
        }
    };

    publish_templates(next_template, template_sender, latest_chain_tip).await
}

/// Gets block templates from `next_template`, and sends them to mining threads using
/// `template_sender`, until all the receivers are dropped or Zebra shuts down.
///
/// `next_template` returns the next template (long-polling for a change), `Ok(None)` if there is
/// no valid template yet, or a fatal error. Templates on a new parent block are sent at once;
/// templates on the same parent are rate-limited to one per [`BLOCK_TEMPLATE_REFRESH_LIMIT`], and
/// a change of `latest_chain_tip` ends that wait at once (TB19).
pub async fn publish_templates<F, Fut, Tip>(
    mut next_template: F,
    template_sender: watch::Sender<Option<MiningTemplate>>,
    mut latest_chain_tip: Tip,
) -> Result<(), Report>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<MiningTemplate>, Report>>,
    Tip: ChainTip,
{
    // The parent block of the last template we got.
    let mut last_parent = None;

    // Shut down the task when all the template receivers are dropped, or Zebra shuts down.
    while !template_sender.is_closed() && !is_shutting_down() {
        // Any tip change from here on ends the rate-limit wait below.
        latest_chain_tip.mark_best_tip_seen();

        let Some(template) = next_template().await? else {
            // Skip the wait if we got an error because we are shutting down.
            if !is_shutting_down() {
                sleep(BLOCK_TEMPLATE_WAIT_TIME).await;
            }

            continue;
        };

        let parent = template.block.header.previous_block_hash;

        // If the template has actually changed, send an updated template.
        template_sender.send_if_modified(|old_template| {
            if old_template
                .as_ref()
                .map(|old| (*old.block.header, old.header_time))
                == Some((*template.block.header, template.header_time))
            {
                return false;
            }
            *old_template = Some(template);
            true
        });

        // If the mempool is changing rapidly, limit how often we'll update the template on the same
        // parent. But never delay a template on a new tip, and stop waiting as soon as the tip
        // changes (TB19). If we're shutting down, do that immediately.
        let same_parent = last_parent.replace(parent) == Some(parent);
        if same_parent && !template_sender.is_closed() && !is_shutting_down() {
            select! {
                _ = sleep(BLOCK_TEMPLATE_REFRESH_LIMIT) => {}
                _ = latest_chain_tip.best_tip_changed() => {}
            }
        }
    }

    Ok(())
}

/// Runs a single mining thread that gets blocks from the `template_receiver`, calculates equihash
/// solutions with nonces based on `solver_id`, and submits valid blocks to Zebra's block validator.
///
/// This method is CPU and memory-intensive. It uses 144 MB of RAM and one CPU core while running.
/// It can run for minutes or hours if the network difficulty is high. Mining uses a thread with
/// low CPU priority.
///
/// TB19: the solver only mines on a template whose parent is `latest_chain_tip`, and stops before
/// its next solver run when the tip changes, the template changes, or another solver sharing
/// `shared` has a block accepted. Blocks are submitted one at a time across all solvers, and a
/// solved block is dropped if its parent is no longer the tip or already has an accepted child,
/// so no two submitted blocks share a parent.
#[instrument(skip(template_receiver, rpc, latest_chain_tip, shared))]
pub async fn run_mining_solver<
    Mempool,
    State,
    ReadState,
    Tip,
    BlockVerifierRouter,
    SyncStatus,
    AddressBook,
>(
    solver_id: u8,
    template_receiver: WatchReceiver<Option<MiningTemplate>>,
    rpc: RpcImpl<Mempool, State, ReadState, Tip, AddressBook, BlockVerifierRouter, SyncStatus>,
    latest_chain_tip: Tip,
    shared: SharedSolverState,
) -> Result<(), Report>
where
    Mempool: Service<
            mempool::Request,
            Response = mempool::Response,
            Error = zebra_node_services::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    Mempool::Future: Send,
    State: Service<
            zebra_state::Request,
            Response = zebra_state::Response,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <State as Service<zebra_state::Request>>::Future: Send,
    ReadState: Service<
            zebra_state::ReadRequest,
            Response = zebra_state::ReadResponse,
            Error = zebra_state::BoxError,
        > + Clone
        + Send
        + Sync
        + 'static,
    <ReadState as Service<zebra_state::ReadRequest>>::Future: Send,
    Tip: ChainTip + Clone + Send + Sync + 'static,
    BlockVerifierRouter: Service<zebra_consensus::Request, Response = block::Hash, Error = zebra_consensus::BoxError>
        + Clone
        + Send
        + Sync
        + 'static,
    <BlockVerifierRouter as Service<zebra_consensus::Request>>::Future: Send,
    SyncStatus: ChainSyncStatus + Clone + Send + Sync + 'static,
    AddressBook: AddressBookPeers + Clone + Send + Sync + 'static,
{
    let network = rpc.network().clone();

    run_solver_loop(
        solver_id,
        template_receiver,
        latest_chain_tip,
        shared,
        move |template, header_time, mut cancel: SolverCancel<Tip>| {
            mine_a_block(
                solver_id,
                network.clone(),
                template,
                header_time,
                move || cancel.check(),
            )
        },
        move |block: Block| {
            let rpc = rpc.clone();
            async move {
                let data = block
                    .zcash_serialize_to_vec()
                    .expect("serializing to Vec never fails");
                match rpc.submit_block(HexData(data), None).await {
                    Ok(SubmitBlockResponse::Accepted) => SubmitOutcome::Accepted,
                    Ok(SubmitBlockResponse::ErrorResponse(error)) => match error {
                        SubmitBlockErrorResponse::Inconclusive => SubmitOutcome::Inconclusive,
                        SubmitBlockErrorResponse::Duplicate
                        | SubmitBlockErrorResponse::DuplicateInconclusive => {
                            SubmitOutcome::Duplicate
                        }
                        SubmitBlockErrorResponse::Rejected => {
                            SubmitOutcome::Rejected(format!("{error:?}"))
                        }
                    },
                    Err(error) => SubmitOutcome::Rejected(format!("{error:?}")),
                }
            }
        },
    )
    .await
}

/// The loop of [`run_mining_solver()`]: mines templates from `template_receiver` with `mine`, and
/// submits the solved blocks with `submit`.
///
/// `mine(template, header_time, cancel)` solves `template`, and returns early with
/// `Err(SolverCancelled)` once `cancel.check()` fails.
pub async fn run_solver_loop<Tip, M, MFut, S, SFut>(
    solver_id: u8,
    mut template_receiver: WatchReceiver<Option<MiningTemplate>>,
    mut latest_chain_tip: Tip,
    shared: SharedSolverState,
    mut mine: M,
    mut submit: S,
) -> Result<(), Report>
where
    Tip: ChainTip + Clone,
    M: FnMut(Arc<Block>, HeaderTimeRefresh, SolverCancel<Tip>) -> MFut,
    MFut: Future<Output = Result<AtLeastOne<Block>, SolverCancelled>>,
    S: FnMut(Block) -> SFut,
    SFut: Future<Output = SubmitOutcome>,
{
    // How many times this solver's blocks were all rejected. It goes into the nonce, so a solver
    // that mines the same template again after a rejection starts from different nonces, and
    // doesn't find and submit the same block again (TB19d).
    let mut rejections: u64 = 0;

    // Shut down the task when the template sender is dropped, or Zebra shuts down.
    while template_receiver.has_changed().is_ok() && !is_shutting_down() {
        // Get the latest block template, and mark the current value as seen.
        // We mark the value first to avoid missed updates.
        template_receiver.mark_as_seen();
        let template = template_receiver.cloned_watch_data();
        // Waits below end on tip changes from here on.
        latest_chain_tip.mark_best_tip_seen();

        let Some(template) = template else {
            if solver_id == 0 {
                info!(
                    ?solver_id,
                    ?BLOCK_TEMPLATE_WAIT_TIME,
                    "solver waiting for initial block template"
                );
            } else {
                debug!(
                    ?solver_id,
                    ?BLOCK_TEMPLATE_WAIT_TIME,
                    "solver waiting for initial block template"
                );
            }

            // Wait for the first template, but skip the wait if we are shutting down.
            if !is_shutting_down() {
                select! {
                    result = template_receiver.changed() => result?,
                    _ = sleep(BLOCK_TEMPLATE_WAIT_TIME) => {}
                }
            }

            continue;
        };

        let MiningTemplate {
            block: template,
            header_time,
        } = template;
        let height = template.coinbase_height().expect("template is valid");
        let parent = template.header.previous_block_hash;

        // Set up the cancellation conditions for the miner, before checking the parent, so an
        // accepted block from another solver after the check still cancels this one.
        let cancel = SolverCancel::new(
            template_receiver.clone(),
            latest_chain_tip.clone(),
            &shared,
            *template.header,
        );

        // Only mine on the best chain tip, and not on a parent that already has our block.
        // Otherwise, wait for a new template or tip.
        if !shared.may_mine_on(parent, &latest_chain_tip).await {
            debug!(
                ?height,
                ?parent,
                ?solver_id,
                tip = ?latest_chain_tip.best_tip_hash(),
                "solver waiting for a template on the best chain tip"
            );
            wait_for_new_work(&mut template_receiver, &mut latest_chain_tip).await?;
            continue;
        }

        // After a rejection, start from other nonces: with a fixed header time, the same nonces
        // would give the same rejected block. Bytes 1..9 are far from the bytes the solver
        // increments (from the end), and from the solver id (bytes 0 and 31).
        let template = if rejections == 0 {
            template
        } else {
            let mut block = (*template).clone();
            let mut header = *block.header;
            header.nonce[1..9].copy_from_slice(&rejections.to_be_bytes());
            block.header = Arc::new(header);
            Arc::new(block)
        };

        // Mine at least one block using the equihash solver.
        let Ok(blocks) = mine(template, header_time, cancel).await else {
            // If the solver was cancelled, we're either shutting down, or we have a new template
            // or tip. The template generator rate-limits same-parent templates, so we start on the
            // next template at once (or wait above for a template on the new tip).
            if solver_id == 0 {
                info!(
                    ?height,
                    ?solver_id,
                    new_template = ?template_receiver.has_changed(),
                    shutting_down = ?is_shutting_down(),
                    "solver cancelled: getting a new block template or shutting down"
                );
            } else {
                debug!(
                    ?height,
                    ?solver_id,
                    new_template = ?template_receiver.has_changed(),
                    shutting_down = ?is_shutting_down(),
                    "solver cancelled: getting a new block template or shutting down"
                );
            }

            continue;
        };

        // Submit the newly mined blocks to the verifiers, one at a time across all solvers, until
        // one is accepted.
        //
        // TODO: if there is a new template (`cancel_fn().is_err()`), and
        //       GetBlockTemplate.submit_old is false, return immediately, and skip submitting the
        //       blocks.
        let submission = shared
            .submit_solved_blocks(solver_id, parent, &latest_chain_tip, blocks, &mut submit)
            .await;

        // After an acceptance, the loop waits above for a template on the new tip. After a
        // rejection, it backs off until the template or tip changes, or for at most
        // `BLOCK_TEMPLATE_REFRESH_LIMIT`, then mines again from other nonces.
        if submission == Submission::Rejected {
            rejections = rejections.wrapping_add(1);
            wait_for_new_work(&mut template_receiver, &mut latest_chain_tip).await?;
        }
    }

    Ok(())
}

/// Waits until the template in `template_receiver` or the best tip in `latest_chain_tip` changes,
/// or for at most [`BLOCK_TEMPLATE_REFRESH_LIMIT`].
///
/// Returns an error if the template sender was dropped.
async fn wait_for_new_work<Tip: ChainTip>(
    template_receiver: &mut WatchReceiver<Option<MiningTemplate>>,
    latest_chain_tip: &mut Tip,
) -> Result<(), Report> {
    select! {
        result = template_receiver.changed() => result?,
        result = latest_chain_tip.best_tip_changed() => {
            // The state is shutting down or has failed: don't spin.
            if result.is_err() && !is_shutting_down() {
                sleep(BLOCK_TEMPLATE_REFRESH_LIMIT).await;
            }
        }
        _ = sleep(BLOCK_TEMPLATE_REFRESH_LIMIT) => {}
    }

    Ok(())
}

/// The result of submitting one solved block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmitOutcome {
    /// `submitblock` answered `accepted`: the block is committed.
    Accepted,

    /// `submitblock` answered `inconclusive`: the block is still being verified, and may be
    /// committed later.
    Inconclusive,

    /// `submitblock` answered `duplicate` or `duplicate-inconclusive`: the node already has, or is
    /// already verifying, this block.
    Duplicate,

    /// The block was rejected, or couldn't be submitted, so its parent is still free to mine on.
    Rejected(String),
}

impl SubmitOutcome {
    /// Returns how long this outcome keeps the solvers off the block's parent, or `None` if it
    /// leaves the parent free.
    pub fn claim_duration(&self) -> Option<Duration> {
        match self {
            SubmitOutcome::Accepted | SubmitOutcome::Duplicate => Some(CLAIMED_PARENT_TIMEOUT),
            SubmitOutcome::Inconclusive => Some(INCONCLUSIVE_CLAIM_TIMEOUT),
            SubmitOutcome::Rejected(_) => None,
        }
    }
}

/// What happened to a solver's solved blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Submission {
    /// A block was submitted and claimed its parent (see [`SubmitOutcome::claim_duration`]).
    Claimed(block::Hash),

    /// The blocks were dropped without being submitted (or after earlier ones were rejected),
    /// because their parent is no longer the tip, or already has a block from this miner.
    Dropped,

    /// Every block was submitted and rejected.
    Rejected,
}

/// State shared by all of the internal miner's solvers (TB19).
///
/// It makes the solvers act as one miner: when a solver's block is accepted, every other solver
/// stops, and nobody submits a second block on the same parent.
#[derive(Clone, Debug, Default)]
pub struct SharedSolverState {
    /// Increased each time a solver's block is accepted. Each solver's [`SolverCancel`] stops it as
    /// soon as this changes.
    generation: Arc<AtomicU64>,

    /// The parent of the last accepted block, and until when the solvers keep off it (see
    /// [`SubmitOutcome::claim_duration`]). Held while submitting, so submissions are one at a time.
    claimed_parent: Arc<tokio::sync::Mutex<Option<(block::Hash, Instant)>>>,
}

impl SharedSolverState {
    /// Returns the number of blocks the solvers have had accepted.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Returns `true` if a block on `parent` is worth mining or submitting: `parent` is the best
    /// tip in `latest_chain_tip`, and no solver has recently had a block accepted on it.
    pub async fn may_mine_on(&self, parent: block::Hash, latest_chain_tip: &impl ChainTip) -> bool {
        let claimed_parent = self.claimed_parent.lock().await;
        Self::is_minable(parent, latest_chain_tip, &claimed_parent)
    }

    fn is_minable(
        parent: block::Hash,
        latest_chain_tip: &impl ChainTip,
        claimed_parent: &Option<(block::Hash, Instant)>,
    ) -> bool {
        let claimed = claimed_parent
            .is_some_and(|(claimed, expires_at)| claimed == parent && Instant::now() < expires_at);

        latest_chain_tip.best_tip_hash() == Some(parent) && !claimed
    }

    /// Submits `blocks`, all solved by `solver_id` on `parent`, with `submit`, one at a time, until
    /// one is accepted, and returns what happened.
    ///
    /// Submissions from all solvers are serialized. Before each one, the block is dropped if its
    /// parent is no longer the best tip, or another solver already had a block accepted on it, so
    /// two blocks on the same parent are never submitted. When a block is accepted, every solver's
    /// [`SolverCancel`] stops it.
    pub async fn submit_solved_blocks<F, Fut>(
        &self,
        solver_id: u8,
        parent: block::Hash,
        latest_chain_tip: &impl ChainTip,
        blocks: AtLeastOne<Block>,
        mut submit: F,
    ) -> Submission
    where
        F: FnMut(Block) -> Fut,
        Fut: Future<Output = SubmitOutcome>,
    {
        let mut claimed_parent = self.claimed_parent.lock().await;

        for block in blocks {
            let height = block.coinbase_height();
            let hash = block.hash();
            let time = block.header.time;

            if !Self::is_minable(parent, latest_chain_tip, &claimed_parent) {
                info!(
                    ?height,
                    ?hash,
                    ?parent,
                    ?solver_id,
                    tip = ?latest_chain_tip.best_tip_hash(),
                    "dropping a mined block: its parent is no longer the tip, or already has a mined child",
                );
                return Submission::Dropped;
            }

            info!(
                ?height,
                ?hash,
                ?parent,
                ?solver_id,
                "submitting a mined block"
            );

            let outcome = submit(block).await;
            match outcome.claim_duration() {
                Some(claim_duration) => {
                    *claimed_parent = Some((parent, Instant::now() + claim_duration));
                    self.generation.fetch_add(1, Ordering::SeqCst);
                    let success = outcome;

                    info!(
                        ?height,
                        ?hash,
                        ?parent,
                        ?time,
                        ?solver_id,
                        ?success,
                        "successfully mined a new block",
                    );
                    return Submission::Claimed(hash);
                }
                None => info!(
                    ?height,
                    ?hash,
                    ?solver_id,
                    error = ?outcome,
                    "validating a newly mined block failed, trying again",
                ),
            }
        }

        Submission::Rejected
    }
}

/// When to cancel a solver that is mining a template (TB19).
///
/// [`SolverCancel::check`] is called before each Equihash solver run. It cancels the solver when:
/// - the template's header changes (upstream Zebra),
/// - the best chain tip is no longer the template's parent, for example because another node's
///   block arrived (TB19), or
/// - another solver had a block accepted (TB19).
#[derive(Debug)]
pub struct SolverCancel<Tip> {
    template_receiver: WatchReceiver<Option<MiningTemplate>>,
    latest_chain_tip: Tip,
    generation: Arc<AtomicU64>,
    start_generation: u64,
    old_header: block::Header,
}

impl<Tip: ChainTip> SolverCancel<Tip> {
    /// Returns the cancellation conditions for a solver mining a template with `old_header`.
    pub fn new(
        template_receiver: WatchReceiver<Option<MiningTemplate>>,
        latest_chain_tip: Tip,
        shared: &SharedSolverState,
        old_header: block::Header,
    ) -> Self {
        Self {
            template_receiver,
            latest_chain_tip,
            generation: shared.generation.clone(),
            start_generation: shared.generation(),
            old_header,
        }
    }

    /// Returns `Err(SolverCancelled)` if the solver should stop.
    pub fn check(&mut self) -> Result<(), SolverCancelled> {
        if self.generation.load(Ordering::SeqCst) != self.start_generation {
            return Err(SolverCancelled);
        }

        if self.latest_chain_tip.best_tip_hash() != Some(self.old_header.previous_block_hash) {
            return Err(SolverCancelled);
        }

        match self.template_receiver.has_changed() {
            // Guard against get_block_template() providing an identical header. This could happen
            // if something irrelevant to the block data changes, the time was within 1 second, or
            // there is a spurious channel change.
            Ok(has_changed) => {
                self.template_receiver.mark_as_seen();

                // We only need to check header equality, because the block data is bound to the
                // header.
                if has_changed
                    && Some(self.old_header)
                        != self
                            .template_receiver
                            .cloned_watch_data()
                            .map(|t| *t.block.header)
                {
                    Err(SolverCancelled)
                } else {
                    Ok(())
                }
            }
            // If the sender was dropped, we're likely shutting down, so cancel the solver.
            Err(_sender_dropped) => Err(SolverCancelled),
        }
    }
}

/// Mines one or more blocks for `network` based on `template`. Calculates equihash solutions,
/// checks difficulty, and returns as soon as it has at least one block. Uses a different nonce
/// range for each `solver_id`.
///
/// If `cancel_fn()` returns an error, returns early with `Err(SolverCancelled)`.
///
/// `header_time` says whether the header time is refreshed before each solver run (see
/// [`HeaderTimeRefresh`]); each returned block has the header time its solution was found for.
///
/// See [`run_mining_solver()`] for more details.
pub async fn mine_a_block<F>(
    solver_id: u8,
    network: Network,
    template: Arc<Block>,
    header_time: HeaderTimeRefresh,
    cancel_fn: F,
) -> Result<AtLeastOne<Block>, SolverCancelled>
where
    F: FnMut() -> Result<(), SolverCancelled> + Send + Sync + 'static,
{
    // TODO: Replace with Arc::unwrap_or_clone() when it stabilises:
    // https://github.com/rust-lang/rust/issues/93610
    let mut header = *template.header;

    // Use a different nonce for each solver thread.
    // Change both the first and last bytes, so we don't have to care if the nonces are incremented in
    // big-endian or little-endian order. And we can see the thread that mined a block from the nonce.
    *header.nonce.first_mut().unwrap() = solver_id;
    *header.nonce.last_mut().unwrap() = solver_id;

    // Mine one or more blocks using the solver, in a low-priority blocking thread.
    let span = Span::current();
    let solved_headers =
        tokio::task::spawn_blocking(move || span.in_scope(move || {
            let miner_thread_handle = ThreadBuilder::default().name("zebra-miner").priority(ThreadPriority::Min).spawn(move |priority_result| {
                if let Err(error) = priority_result {
                    info!(?error, "could not set miner to run at a low priority: running at default priority");
                }

                Solution::solve_with_header_update(header, &network, cancel_fn, |header| {
                    header_time.update(header, DateTime32::now())
                })
            }).expect("unable to spawn miner thread");

            miner_thread_handle.wait_for_panics()
        }))
        .wait_for_panics()
        .await?;

    // Modify the template into solved blocks.

    // TODO: Replace with Arc::unwrap_or_clone() when it stabilises
    let block = (*template).clone();

    let solved_blocks: Vec<Block> = solved_headers
        .into_iter()
        .map(|header| {
            let mut block = block.clone();
            block.header = Arc::new(header);
            block
        })
        .collect();

    Ok(solved_blocks
        .try_into()
        .expect("a 1:1 mapping of AtLeastOne produces at least one block"))
}

#[cfg(test)]
mod tests {
    use zebra_chain::{
        serialization::{Duration32, ZcashDeserializeInto},
        work::difficulty::ParameterDifficulty as _,
    };

    use super::*;

    fn t(seconds: u32) -> DateTime32 {
        DateTime32::from(seconds)
    }

    fn utc(seconds: u32) -> DateTime<Utc> {
        t(seconds).into()
    }

    /// The refreshed time follows the clock within `[min_time, max_time]` and never goes back.
    #[test]
    fn refreshed_header_time_follows_the_clock_within_the_template_bounds() {
        let (min_time, max_time) = (t(1_000), t(2_000));

        // A long solve: the clock moves on, and so does the header time.
        let mut time = utc(1_100);
        for now in [1_100, 1_105, 1_160, 1_500] {
            time = refreshed_header_time(time, min_time, max_time, t(now));
            assert_eq!(time, utc(now));
        }

        // Never above max_time, however far the clock moves.
        time = refreshed_header_time(time, min_time, max_time, t(5_000));
        assert_eq!(time, utc(2_000));

        // Never below min_time (median-time-past + 1), even with a clock behind it.
        assert_eq!(
            refreshed_header_time(utc(1_000), min_time, max_time, t(10)),
            utc(1_000)
        );

        // Never backwards, if the clock steps back.
        assert_eq!(
            refreshed_header_time(utc(1_500), min_time, max_time, t(1_200)),
            utc(1_500)
        );

        // An inconsistent range leaves the time alone.
        assert_eq!(
            refreshed_header_time(utc(1_500), t(2_000), t(1_000), t(1_800)),
            utc(1_500)
        );
    }

    /// Only TCASH Mainnet and Testnet refresh the header time.
    #[test]
    fn header_time_refresh_per_network() {
        let (min_time, max_time) = (t(1_000), t(2_000));
        let refresh = HeaderTimeRefresh::Refresh { min_time, max_time };

        for (network, expected) in [
            (Network::Mainnet, HeaderTimeRefresh::Fixed),
            (Network::new_default_testnet(), HeaderTimeRefresh::Fixed),
            (
                Network::new_regtest(Default::default()),
                HeaderTimeRefresh::Fixed,
            ),
            (Network::new_tcash_mainnet(), refresh),
            (Network::new_tcash_testnet(), refresh),
            (Network::new_tcash_regtest(), HeaderTimeRefresh::Fixed),
        ] {
            assert_eq!(
                header_time_refresh(&network, min_time, max_time),
                expected,
                "{network}"
            );
        }

        let block: Block = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
            .zcash_deserialize_into()
            .expect("block test vector is valid");
        let mut header = *block.header;
        header.time = utc(1_100);
        HeaderTimeRefresh::Fixed.update(&mut header, t(1_900));
        assert_eq!(header.time, utc(1_100));
        refresh.update(&mut header, t(1_900));
        assert_eq!(header.time, utc(1_900));
    }

    /// Returns a template block with a header time `age` seconds old, and the easiest target, so
    /// the solver needs only a few runs.
    fn stale_template(age: u32) -> (Arc<Block>, DateTime32) {
        let mut block: Block = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
            .zcash_deserialize_into()
            .expect("block test vector is valid");
        let now = DateTime32::now();
        let mut header = *block.header;
        header.time = now
            .checked_sub(Duration32::from_seconds(age))
            .expect("the clock is past the test age")
            .into();
        header.difficulty_threshold = Network::new_tcash_regtest()
            .target_difficulty_limit()
            .to_compact();
        block.header = Arc::new(header);
        (Arc::new(block), now)
    }

    /// TB18c: on TCASH Testnet, a block mined from a template whose `curtime` is 80 seconds old
    /// has a header time of when it was found, within the template's bounds, and its solution is
    /// valid for that time. With a fixed time, the stale time is kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn mined_block_time_is_refreshed_within_template_bounds() {
        let _init_guard = zebra_test::init();
        let network = Network::new_tcash_testnet();

        let (template, start) = stale_template(80);
        let stale_time = template.header.time;
        let min_time = DateTime32::try_from(stale_time).expect("valid time");
        let max_time = start
            .checked_add(Duration32::from_hours(1))
            .expect("in range");
        let blocks = mine_a_block(
            0,
            network.clone(),
            template.clone(),
            header_time_refresh(&network, min_time, max_time),
            || Ok(()),
        )
        .await
        .expect("never cancelled");
        let end: DateTime<Utc> = DateTime32::now().into();

        for block in blocks.iter() {
            let time = block.header.time;
            assert!(time >= start.into(), "{time} is refreshed past {start:?}");
            assert!(time <= end && time <= max_time.into());
            assert!(block.header.solution.check(&block.header, &network).is_ok());
            assert_eq!(block.transactions, template.transactions);
        }

        // The clock is past max_time: the time is clamped to it.
        let (template, start) = stale_template(80);
        let max_time = start
            .checked_sub(Duration32::from_seconds(30))
            .expect("in range");
        let blocks = mine_a_block(
            0,
            network.clone(),
            template.clone(),
            header_time_refresh(&network, min_time, max_time),
            || Ok(()),
        )
        .await
        .expect("never cancelled");
        for block in blocks.iter() {
            assert_eq!(block.header.time, DateTime::<Utc>::from(max_time));
        }

        // TCASH Regtest keeps the template's time.
        let blocks = mine_a_block(
            0,
            Network::new_tcash_regtest(),
            template.clone(),
            header_time_refresh(&Network::new_tcash_regtest(), min_time, max_time),
            || Ok(()),
        )
        .await
        .expect("never cancelled");
        for block in blocks.iter() {
            assert_eq!(block.header.time, template.header.time);
        }
    }

    /// Returns a TCASH Regtest template that no solver will ever solve, and a template receiver
    /// holding it (with its sender, to keep the channel open).
    fn unsolvable_template() -> (
        Arc<Block>,
        WatchReceiver<Option<MiningTemplate>>,
        watch::Sender<Option<MiningTemplate>>,
    ) {
        let mut block: Block = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
            .zcash_deserialize_into()
            .expect("block test vector is valid");
        let mut header = *block.header;
        // About 2^-190 of the hashes meet this target.
        header.difficulty_threshold = (Network::new_tcash_regtest().target_difficulty_limit()
            / u64::MAX
            / u64::MAX
            / u64::MAX)
            .to_compact();
        block.header = Arc::new(header);
        let block = Arc::new(block);

        let (sender, receiver) = watch::channel(Some(MiningTemplate {
            block: block.clone(),
            header_time: HeaderTimeRefresh::Fixed,
        }));
        (block, WatchReceiver::new(receiver), sender)
    }

    /// What stops the solvers in [`solvers_stop_within_one_solver_run`].
    #[derive(Clone, Copy, Debug)]
    enum Stop {
        /// Another node's block becomes the best tip.
        TipChange,
        /// Another solver's block is accepted.
        AcceptedBlock,
    }

    /// Runs several real solvers on a template they can't solve, stops them with `stop`, and checks
    /// that every solver is cancelled at its first cancellation check after the stop, so within one
    /// solver run.
    async fn solvers_stop_within_one_solver_run(stop: Stop) {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        use zebra_chain::chain_tip::mock::MockChainTip;

        const SOLVERS: u8 = 3;

        let network = Network::new_tcash_regtest();
        let (template, template_receiver, _template_sender) = unsolvable_template();
        let parent = template.header.previous_block_hash;
        let (tip, tip_sender) = MockChainTip::new();
        tip_sender.send_best_tip_hash(parent);
        let shared = SharedSolverState::default();

        let stopped = Arc::new(AtomicBool::new(false));
        let checks = Arc::new(AtomicUsize::new(0));
        let mut solvers = Vec::new();
        for solver_id in 0..SOLVERS {
            let mut cancel = SolverCancel::new(
                template_receiver.clone(),
                tip.clone(),
                &shared,
                *template.header,
            );
            let stopped = stopped.clone();
            let checks = checks.clone();
            let cancel_fn = move || {
                let result = cancel.check();
                if stopped.load(Ordering::SeqCst) {
                    // The stop happened before this check: it must cancel the solver.
                    assert_eq!(
                        result,
                        Err(SolverCancelled),
                        "solver {solver_id} kept solving"
                    );
                } else {
                    checks.fetch_add(1, Ordering::SeqCst);
                }
                result
            };
            solvers.push(tokio::spawn(mine_a_block(
                solver_id,
                network.clone(),
                template.clone(),
                HeaderTimeRefresh::Fixed,
                cancel_fn,
            )));
        }

        // Let every solver start solving.
        while checks.load(Ordering::SeqCst) < 2 * usize::from(SOLVERS) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let stop_time = Instant::now();
        match stop {
            Stop::TipChange => tip_sender.send_best_tip_hash(block::Hash([0x42; 32])),
            Stop::AcceptedBlock => {
                let blocks = AtLeastOne::try_from(vec![(*template).clone()]).expect("one block");
                let accepted = shared
                    .submit_solved_blocks(SOLVERS, parent, &tip, blocks, |_block| async {
                        SubmitOutcome::Accepted
                    })
                    .await;
                assert!(matches!(accepted, Submission::Claimed(_)));
            }
        }
        stopped.store(true, Ordering::SeqCst);

        for solver in solvers {
            let result = tokio::time::timeout(Duration::from_secs(120), solver)
                .await
                .expect("the solver stops after its current run")
                .expect("the solver doesn't panic");
            assert!(result.is_err(), "the solver must be cancelled, not solve");
        }
        tracing::info!(elapsed = ?stop_time.elapsed(), ?stop, "all solvers stopped");

        // Nothing mines on that parent again until the tip moves on or the claim times out.
        assert!(!shared.may_mine_on(parent, &tip).await);
    }

    /// TB19: a new best tip (for example another node's block) cancels every solver within one
    /// solver run, not only when a new template arrives.
    #[tokio::test(flavor = "multi_thread")]
    async fn tip_change_cancels_all_solvers_within_one_solver_run() {
        let _init_guard = zebra_test::init();
        solvers_stop_within_one_solver_run(Stop::TipChange).await;
    }

    /// TB19: a block accepted from one solver cancels every other solver within one solver run,
    /// even before the best tip changes.
    #[tokio::test(flavor = "multi_thread")]
    async fn accepted_block_cancels_all_solvers_within_one_solver_run() {
        let _init_guard = zebra_test::init();
        solvers_stop_within_one_solver_run(Stop::AcceptedBlock).await;
    }

    /// TB19: when several solvers solve blocks on the same parent at once, exactly one block is
    /// submitted; a rejected block doesn't claim the parent; and blocks on a parent that is no
    /// longer the tip are dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_solutions_on_one_parent_submit_one_block() {
        use std::sync::Mutex;

        use zebra_chain::chain_tip::mock::MockChainTip;

        let _init_guard = zebra_test::init();

        let (template, _receiver, _sender) = unsolvable_template();
        let parent = template.header.previous_block_hash;
        let two_blocks = || {
            let mut second = (*template).clone();
            let mut header = *second.header;
            *header.nonce.first_mut().expect("nonce has bytes") = 0xff;
            second.header = Arc::new(header);
            AtLeastOne::try_from(vec![(*template).clone(), second]).expect("two blocks")
        };

        for outcome in [
            SubmitOutcome::Accepted,
            SubmitOutcome::Rejected("Rejected".to_string()),
        ] {
            let (tip, tip_sender) = MockChainTip::new();
            tip_sender.send_best_tip_hash(parent);
            let shared = SharedSolverState::default();
            let submitted = Arc::new(Mutex::new(Vec::new()));

            let mut solvers = Vec::new();
            for solver_id in 0..8 {
                let (shared, tip, submitted, outcome) = (
                    shared.clone(),
                    tip.clone(),
                    submitted.clone(),
                    outcome.clone(),
                );
                let blocks = two_blocks();
                solvers.push(tokio::spawn(async move {
                    shared
                        .submit_solved_blocks(solver_id, parent, &tip, blocks, |block| {
                            let (submitted, outcome) = (submitted.clone(), outcome.clone());
                            async move {
                                submitted
                                    .lock()
                                    .expect("not poisoned")
                                    .push(block.header.previous_block_hash);
                                // Give the other solvers time to try to submit.
                                tokio::time::sleep(Duration::from_millis(10)).await;
                                outcome
                            }
                        })
                        .await
                }));
            }
            let mut accepted = 0;
            for solver in solvers {
                accepted += usize::from(matches!(
                    solver.await.expect("no panic"),
                    Submission::Claimed(_)
                ));
            }
            let submitted = submitted.lock().expect("not poisoned").len();

            match outcome {
                SubmitOutcome::Accepted => {
                    assert_eq!(accepted, 1);
                    assert_eq!(submitted, 1, "only one block on the parent is submitted");
                    assert_eq!(shared.generation(), 1);
                }
                _ => {
                    // Every solution is tried: the parent is still free.
                    assert_eq!(accepted, 0);
                    assert_eq!(submitted, 16);
                    assert_eq!(shared.generation(), 0);
                    assert!(shared.may_mine_on(parent, &tip).await);
                }
            }

            // A parent that is no longer the tip gets no blocks.
            tip_sender.send_best_tip_hash(block::Hash([0x42; 32]));
            let mut stale_submissions = 0;
            let accepted = shared
                .submit_solved_blocks(0, parent, &tip, two_blocks(), |_block| {
                    stale_submissions += 1;
                    async { SubmitOutcome::Accepted }
                })
                .await;
            assert_eq!((accepted, stale_submissions), (Submission::Dropped, 0));
        }
    }

    /// TB19: a claimed parent is skipped only until its claim expires, so a block whose
    /// verification failed after `submitblock` answered doesn't stop mining for good.
    #[test]
    fn claimed_parent_expires() {
        use zebra_chain::chain_tip::mock::MockChainTip;

        let parent = block::Hash([7; 32]);
        let (tip, tip_sender) = MockChainTip::new();
        tip_sender.send_best_tip_hash(parent);
        let later = Instant::now() + Duration::from_secs(60);
        let earlier = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .expect("the monotonic clock is past 1 second");

        assert!(SharedSolverState::is_minable(parent, &tip, &None));
        assert!(!SharedSolverState::is_minable(
            parent,
            &tip,
            &Some((parent, later))
        ));
        assert!(SharedSolverState::is_minable(
            parent,
            &tip,
            &Some((parent, earlier))
        ));
        assert!(SharedSolverState::is_minable(
            parent,
            &tip,
            &Some((block::Hash([8; 32]), later))
        ));

        // Never on a parent that isn't the tip.
        tip_sender.send_best_tip_hash(block::Hash([9; 32]));
        assert!(!SharedSolverState::is_minable(parent, &tip, &None));
    }

    /// TB19c: an `inconclusive` answer claims the block's parent for as long as `submitblock`
    /// keeps verifying the block in the background (8 minutes), so no sibling is mined meanwhile;
    /// `accepted` and `duplicate` claim it for [`CLAIMED_PARENT_TIMEOUT`]; `rejected` doesn't.
    #[tokio::test(start_paused = true)]
    async fn inconclusive_blocks_claim_their_parent_while_they_are_verified() {
        use zebra_chain::chain_tip::mock::MockChainTip;

        let _init_guard = zebra_test::init();

        assert_eq!(INCONCLUSIVE_CLAIM_TIMEOUT, Duration::from_secs(8 * 60));
        assert!(INCONCLUSIVE_CLAIM_TIMEOUT > CLAIMED_PARENT_TIMEOUT);

        let (template, _receiver, _sender) = unsolvable_template();
        let parent = template.header.previous_block_hash;
        let (tip, tip_sender) = MockChainTip::new();
        tip_sender.send_best_tip_hash(parent);

        for (outcome, claim) in [
            (SubmitOutcome::Accepted, Some(CLAIMED_PARENT_TIMEOUT)),
            (SubmitOutcome::Duplicate, Some(CLAIMED_PARENT_TIMEOUT)),
            (
                SubmitOutcome::Inconclusive,
                Some(INCONCLUSIVE_CLAIM_TIMEOUT),
            ),
            (SubmitOutcome::Rejected("rejected".to_string()), None),
        ] {
            assert_eq!(outcome.claim_duration(), claim);

            let shared = SharedSolverState::default();
            let blocks = AtLeastOne::try_from(vec![(*template).clone()]).expect("one block");
            let submitted = shared
                .submit_solved_blocks(0, parent, &tip, blocks, |_block| {
                    let outcome = outcome.clone();
                    async move { outcome }
                })
                .await;
            assert_eq!(
                matches!(submitted, Submission::Claimed(_)),
                claim.is_some(),
                "{outcome:?}"
            );

            let Some(claim) = claim else {
                assert!(shared.may_mine_on(parent, &tip).await);
                continue;
            };

            // Still claimed just before the claim ends, free just after.
            tokio::time::sleep(claim - Duration::from_secs(1)).await;
            assert!(!shared.may_mine_on(parent, &tip).await, "{outcome:?}");
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert!(shared.may_mine_on(parent, &tip).await, "{outcome:?}");
        }
    }

    /// Returns a template on `parent`, made distinct by its header `time`.
    fn template_on(parent: block::Hash, time: u32) -> MiningTemplate {
        let mut block: Block = zebra_test::vectors::BLOCK_MAINNET_1_BYTES
            .zcash_deserialize_into()
            .expect("block test vector is valid");
        let mut header = *block.header;
        header.previous_block_hash = parent;
        header.time = utc(time);
        block.header = Arc::new(header);
        MiningTemplate {
            block: Arc::new(block),
            header_time: HeaderTimeRefresh::Fixed,
        }
    }

    /// TB19: the template task rate-limits templates on the same parent (mempool changes) to one
    /// per [`BLOCK_TEMPLATE_REFRESH_LIMIT`], but a new tip ends that wait at once, so a template on
    /// the new tip reaches the solvers without delay. (Upstream slept the full limit after every
    /// template.)
    #[tokio::test(start_paused = true)]
    async fn same_parent_templates_are_rate_limited_but_a_new_tip_is_not() {
        use tokio::{sync::mpsc, time::Instant};
        use zebra_chain::chain_tip::mock::MockChainTip;

        let _init_guard = zebra_test::init();

        let (p, q) = (block::Hash([1; 32]), block::Hash([2; 32]));
        let (tip, tip_sender) = MockChainTip::new();
        tip_sender.send_best_tip_hash(p);

        // A long-polling template source: each call returns the next template the test sends.
        let (source, source_receiver) = mpsc::unbounded_channel::<MiningTemplate>();
        let source_receiver = Arc::new(tokio::sync::Mutex::new(source_receiver));
        let next_template = move || {
            let source_receiver = source_receiver.clone();
            async move { Ok(source_receiver.lock().await.recv().await) }
        };

        let (template_sender, mut templates) = watch::channel(None);
        let task = tokio::spawn(publish_templates(next_template, template_sender, tip));

        async fn next_published(
            templates: &mut watch::Receiver<Option<MiningTemplate>>,
        ) -> (Instant, DateTime<Utc>) {
            templates.changed().await.expect("the task is running");
            let time = templates
                .borrow_and_update()
                .as_ref()
                .expect("a template")
                .block
                .header
                .time;
            (Instant::now(), time)
        }

        // The first template, and a same-parent change right after it, are published at once.
        let start = Instant::now();
        source.send(template_on(p, 1)).expect("task is running");
        assert_eq!(next_published(&mut templates).await, (start, utc(1)));
        source.send(template_on(p, 2)).expect("task is running");
        assert_eq!(next_published(&mut templates).await, (start, utc(2)));

        // The next same-parent change waits for the rate limit.
        source.send(template_on(p, 3)).expect("task is running");
        let (published, time) = next_published(&mut templates).await;
        assert_eq!(time, utc(3));
        assert_eq!(published - start, BLOCK_TEMPLATE_REFRESH_LIMIT);

        // A new tip during the next rate-limit wait: its template is published at once.
        tokio::time::sleep(BLOCK_TEMPLATE_REFRESH_LIMIT / 4).await;
        tip_sender.send_best_tip_hash(q);
        let tip_changed = Instant::now();
        source.send(template_on(q, 4)).expect("task is running");
        assert_eq!(next_published(&mut templates).await, (tip_changed, utc(4)));

        task.abort();
    }

    /// TB19: when another node's block becomes the best tip, a solver stops within one solver run,
    /// waits without mining the stale template, and starts on the template for the new tip as soon
    /// as it arrives. (Upstream slept [`BLOCK_TEMPLATE_REFRESH_LIMIT`] after every cancellation.)
    #[tokio::test(start_paused = true)]
    async fn solver_starts_on_a_new_tip_template_at_once() {
        use tokio::{sync::mpsc, time::Instant};
        use zebra_chain::chain_tip::mock::MockChainTip;

        let _init_guard = zebra_test::init();

        /// How long a fake solver run takes.
        const SOLVER_RUN: Duration = Duration::from_secs(1);

        let (p, q) = (block::Hash([1; 32]), block::Hash([2; 32]));
        let (tip, tip_sender) = MockChainTip::new();
        tip_sender.send_best_tip_hash(p);
        let (template_sender, template_receiver) = watch::channel(Some(template_on(p, 1)));

        // A fake solver: templates on `q` are solved in the first run, others never are.
        let (cancelled, mut cancellations) = mpsc::unbounded_channel();
        let mine =
            move |template: Arc<Block>, _header_time, mut cancel: SolverCancel<MockChainTip>| {
                let cancelled = cancelled.clone();
                async move {
                    loop {
                        if let Err(error) = cancel.check() {
                            let _ = cancelled
                                .send((Instant::now(), template.header.previous_block_hash));
                            return Err(error);
                        }
                        if template.header.previous_block_hash == q {
                            return Ok(
                                AtLeastOne::try_from(vec![(*template).clone()]).expect("one block")
                            );
                        }
                        tokio::time::sleep(SOLVER_RUN).await;
                    }
                }
            };
        let (submitted, mut submissions) = mpsc::unbounded_channel();
        let submit = move |block: Block| {
            let _ = submitted.send((Instant::now(), block.header.previous_block_hash));
            async { SubmitOutcome::Accepted }
        };

        let task = tokio::spawn(run_solver_loop(
            0,
            WatchReceiver::new(template_receiver),
            tip.clone(),
            SharedSolverState::default(),
            mine,
            submit,
        ));

        // The solver is mining the template on `p` when another node's block `q` arrives.
        tokio::time::sleep(SOLVER_RUN + SOLVER_RUN / 2).await;
        tip_sender.send_best_tip_hash(q);
        let tip_changed = Instant::now();

        let (cancelled_at, parent) = cancellations.recv().await.expect("the solver is cancelled");
        assert_eq!(parent, p);
        assert!(
            cancelled_at - tip_changed <= SOLVER_RUN,
            "cancelled within one solver run"
        );

        // The template for `q` arrives a little later: the solver starts on it at once.
        tokio::time::sleep(SOLVER_RUN / 4).await;
        template_sender
            .send(Some(template_on(q, 2)))
            .expect("the solver is running");
        let published = Instant::now();

        let (submitted_at, parent) = submissions.recv().await.expect("a block is submitted");
        assert_eq!(parent, q);
        assert_eq!(
            submitted_at, published,
            "no wait before mining the new tip's template"
        );

        task.abort();
    }

    /// TB19d: after its block is rejected, a solver backs off (until the template or tip changes,
    /// or for at most [`BLOCK_TEMPLATE_REFRESH_LIMIT`]) and mines the same template again from
    /// other nonces, so it never submits the same rejected block twice.
    #[tokio::test(start_paused = true)]
    async fn rejected_blocks_are_not_resubmitted() {
        use std::collections::HashSet;

        use tokio::sync::mpsc;
        use zebra_chain::chain_tip::mock::MockChainTip;

        let _init_guard = zebra_test::init();

        let parent = block::Hash([1; 32]);
        let (tip, tip_sender) = MockChainTip::new();
        tip_sender.send_best_tip_hash(parent);
        let (_template_sender, template_receiver) = watch::channel(Some(template_on(parent, 1)));

        // A fake solver that solves every template at once, as it is.
        let mine = |template: Arc<Block>, _header_time, mut cancel: SolverCancel<MockChainTip>| async move {
            tokio::task::yield_now().await;
            cancel.check()?;
            Ok(AtLeastOne::try_from(vec![(*template).clone()]).expect("one block"))
        };
        let (submitted, mut submissions) = mpsc::unbounded_channel();
        let submit = move |block: Block| {
            let _ = submitted.send((Instant::now(), block.hash()));
            async { SubmitOutcome::Rejected("rejected".to_string()) }
        };

        let task = tokio::spawn(run_solver_loop(
            0,
            WatchReceiver::new(template_receiver),
            tip,
            SharedSolverState::default(),
            mine,
            submit,
        ));

        let mut hashes = HashSet::new();
        let mut last = None;
        for _ in 0..5 {
            let (at, hash) = submissions.recv().await.expect("the solver keeps mining");
            assert!(hashes.insert(hash), "block {hash:?} was submitted twice");
            if let Some(last) = last {
                assert_eq!(
                    at - last,
                    BLOCK_TEMPLATE_REFRESH_LIMIT,
                    "backs off after a rejection"
                );
            }
            last = Some(at);
        }

        task.abort();
    }
}
