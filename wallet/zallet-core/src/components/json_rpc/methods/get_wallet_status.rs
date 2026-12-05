use documented::Documented;
use jsonrpsee::core::RpcResult;
use schemars::JsonSchema;
use serde::Serialize;
use zcash_client_backend::data_api::{
    BlockMetadata, WalletRead, WalletSummary, scanning::ScanRange, wallet::ConfirmationsPolicy,
};
use zcash_client_sqlite::{AccountUuid, WalletDb, error::SqliteClientError, util::SystemClock};

use crate::{
    components::{
        chain::{Chain, ChainView},
        database::{DbConnection, WalletRng},
        json_rpc::server::LegacyCode,
        sync::{SyncStatus, SyncStatusReader, fully_synced_height},
    },
    network::Network,
};

/// Response to a `getwalletstatus` RPC request.
pub(crate) type Response = RpcResult<ResultType>;
pub(crate) type ResultType = GetWalletStatus;

/// The wallet status information.
#[derive(Clone, Debug, Serialize, Documented, JsonSchema)]
pub(crate) struct GetWalletStatus {
    /// The backing full node's view of the chain tip.
    node_tip: ChainTip,

    /// The wallet's view of the chain tip.
    ///
    /// This should only diverge from `node_tip` for very short periods of time.
    ///
    /// Omitted if the wallet has just been started for the first time and has not yet
    /// begun syncing.
    #[serde(skip_serializing_if = "Option::is_none")]
    wallet_tip: Option<ChainTip>,

    /// The height to which the wallet is fully synced.
    ///
    /// The wallet only has a partial view of chain data above this height.
    ///
    /// A wallet without accounts has nothing to scan, so this is its tip height.
    ///
    /// Omitted if the wallet birthday itself has not yet been synced. This occurs when a
    /// recovered wallet first starts and is scanning the chain tip region.
    #[serde(skip_serializing_if = "Option::is_none")]
    fully_synced_height: Option<u32>,

    /// The height up to which the wallet has full information.
    ///
    /// Omitted if the wallet is fully synced (which requires that `fully_synced_height`
    /// is equal to `wallet_tip.height`).
    #[serde(skip_serializing_if = "Option::is_none")]
    sync_work_remaining: Option<SyncWorkRemaining>,

    /// Whether the wallet is currently locked because it is not synced with the chain.
    ///
    /// While locked, the balance and spend JSON-RPC methods return an error instead of
    /// operating on an incomplete or untrustworthy view of the chain. This is the case
    /// both while the wallet is still catching up to the chain tip and while it is
    /// recovering from a detected chain reorganization. It is also locked
    /// while the node's tip (`node_tip`) is below the wallet's (`wallet_tip`) on the same
    /// chain, until the node catches up, unless the node already has the wallet's tip block
    /// and only the wallet's view of the node (`node_tip`) still lags it, as for a while after
    /// the wallet starts.
    locked: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
struct ChainTip {
    /// The hash of the block at the chain tip.
    blockhash: String,

    /// The height of the block in the chain.
    height: u32,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
struct SyncWorkRemaining {
    /// The number of blocks within the wallet's view of the chain that have not yet been
    /// scanned.
    unscanned_blocks: u32,

    /// Approximate sync progress, as a `numerator / denominator` fraction.
    ///
    /// This is currently derived from scanned block ranges. Once the wallet always tracks
    /// the note commitment tree sizes (zcash/zallet#237), this will be refined to an exact
    /// count of the unscanned note commitments.
    progress: Progress,
}

/// A sync-progress fraction.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct Progress {
    numerator: u64,
    denominator: u64,
}

pub(crate) async fn call<C: Chain>(
    wallet: &DbConnection,
    chain: C,
    sync_status: SyncStatusReader,
) -> Response {
    let node_tip = chain
        .snapshot()
        .await
        // A failure to read the chain state means the indexer is not yet ready.
        .map_err(|e| LegacyCode::InWarmup.with_message(e.to_string()))?
        .tip()
        .await
        .map_err(|e| LegacyCode::InWarmup.with_message(e.to_string()))?;

    let wallet_data = wallet
        .with(status_data)
        .map_err(|e| LegacyCode::Database.with_message(e.to_string()))?;

    // The wallet is locked whenever the sync engine reports it is not fully synced
    // (catching up to the tip, or recovering from a detected divergence).
    let locked = !matches!(
        sync_status.status(|| super::has_accounts(wallet)),
        SyncStatus::Synced
    );

    Ok(GetWalletStatus {
        node_tip: ChainTip {
            blockhash: node_tip.hash().to_string(),
            height: node_tip.height().into(),
        },
        wallet_tip: wallet_data.as_ref().map(|d| d.chain_tip()),
        fully_synced_height: wallet_data.as_ref().and_then(|d| d.fully_synced_height()),
        sync_work_remaining: wallet_data.as_ref().and_then(|d| d.sync_work_remaining()),
        locked,
    })
}

/// Fetches status data from the wallet.
fn status_data(
    wallet: WalletDb<&rusqlite::Connection, Network, SystemClock, WalletRng>,
) -> Result<Option<WalletData>, SqliteClientError> {
    let tip_height = wallet.chain_height()?;
    let tip_metadata = if let Some(block_height) = tip_height {
        wallet.block_metadata(block_height)?
    } else {
        None
    };

    if let Some(tip_metadata) = tip_metadata {
        let block_fully_scanned = wallet.block_fully_scanned()?;
        let scan_ranges = wallet.suggest_scan_ranges()?;
        let summary = wallet.get_wallet_summary(ConfirmationsPolicy::MIN)?;
        let has_accounts = wallet.get_wallet_birthday()?.is_some();

        Ok(Some(WalletData {
            tip_metadata,
            block_fully_scanned,
            has_accounts,
            scan_ranges,
            summary,
        }))
    } else {
        Ok(None)
    }
}

struct WalletData {
    tip_metadata: BlockMetadata,
    block_fully_scanned: Option<BlockMetadata>,
    /// Whether the wallet has any account (and so a birthday to scan from).
    has_accounts: bool,
    scan_ranges: Vec<ScanRange>,
    summary: Option<WalletSummary<AccountUuid>>,
}

impl WalletData {
    fn chain_tip(&self) -> ChainTip {
        ChainTip {
            blockhash: self.tip_metadata.block_hash().to_string(),
            height: self.tip_metadata.block_height().into(),
        }
    }

    fn fully_synced_height(&self) -> Option<u32> {
        fully_synced_height(
            self.block_fully_scanned.map(|b| b.block_height()),
            self.has_accounts,
            Some(self.tip_metadata.block_height()),
        )
        .map(u32::from)
    }

    fn sync_work_remaining(&self) -> Option<SyncWorkRemaining> {
        self.summary.as_ref().and_then(|s| {
            let unscanned_blocks = self
                .scan_ranges
                .iter()
                .map(|r| r.block_range().end - r.block_range().start)
                .sum::<u32>();

            let (progress_numerator, progress_denominator) =
                if let Some(recovery) = s.progress().recovery() {
                    (
                        s.progress().scan().numerator() + recovery.numerator(),
                        s.progress().scan().denominator() + recovery.denominator(),
                    )
                } else {
                    (
                        *s.progress().scan().numerator(),
                        *s.progress().scan().denominator(),
                    )
                };

            if unscanned_blocks == 0 && progress_numerator == progress_denominator {
                None
            } else {
                Some(SyncWorkRemaining {
                    unscanned_blocks,
                    progress: Progress {
                        numerator: progress_numerator,
                        denominator: progress_denominator,
                    },
                })
            }
        })
    }
}
