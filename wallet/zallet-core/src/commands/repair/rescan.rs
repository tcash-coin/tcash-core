//! TCASH (review of audit FC-06): `repair rescan`.

use std::ops::Range;

use abscissa_core::Runnable;
use nonempty::NonEmpty;
use zcash_client_backend::data_api::{WalletRead, scanning::ScanPriority};
use zcash_protocol::consensus::BlockHeight;

use crate::{
    cli::RescanCmd,
    commands::AsyncRunnable,
    components::database::Database,
    error::{Error, ErrorKind},
    prelude::*,
};

/// The blocks `repair rescan` queues: from `from_height` (default `birthday`) to the chain tip,
/// end exclusive; `None` when there is nothing to rescan (no tip, no accounts, or a start above
/// the tip).
fn rescan_range(
    from_height: Option<BlockHeight>,
    birthday: Option<BlockHeight>,
    tip: Option<BlockHeight>,
) -> Option<Range<BlockHeight>> {
    let start = from_height.or(birthday)?;
    let end = tip? + 1;
    (start < end).then_some(start..end)
}

impl AsyncRunnable for RescanCmd {
    async fn run(&self) -> Result<(), Error> {
        let config = APP.config();
        let _lock = config.lock_datadir()?;

        let db = Database::open(&config).await?;
        let mut wallet = db.handle().await?;

        let birthday = wallet
            .get_wallet_birthday()
            .map_err(|e| ErrorKind::Generic.context(e))?;
        let tip = wallet
            .chain_height()
            .map_err(|e| ErrorKind::Generic.context(e))?;
        match rescan_range(self.from_height.map(BlockHeight::from_u32), birthday, tip) {
            Some(range) => {
                println!("{}..{}", range.start, range.end);
                wallet
                    .queue_rescans(NonEmpty::new(range), ScanPriority::Historic)
                    .map_err(|e| ErrorKind::Generic.context(e))?;
                info!("Queued the range to be rescanned on the next sync");
            }
            None => info!("Nothing to rescan"),
        }
        Ok(())
    }
}

impl Runnable for RescanCmd {
    fn run(&self) {
        self.run_on_runtime();
    }
}

#[cfg(test)]
mod tests {
    use zcash_protocol::consensus::BlockHeight;

    use super::rescan_range;

    fn h(height: u32) -> BlockHeight {
        BlockHeight::from_u32(height)
    }

    /// From the given height, else the birthday, to the tip; nothing without a tip or a start,
    /// or with a start above the tip.
    #[test]
    fn rescan_range_runs_from_the_start_to_the_tip() {
        assert_eq!(
            rescan_range(None, Some(h(10)), Some(h(50))),
            Some(h(10)..h(51))
        );
        assert_eq!(
            rescan_range(Some(h(20)), Some(h(10)), Some(h(50))),
            Some(h(20)..h(51))
        );
        assert_eq!(rescan_range(None, None, Some(h(50))), None);
        assert_eq!(rescan_range(None, Some(h(10)), None), None);
        assert_eq!(rescan_range(Some(h(60)), Some(h(10)), Some(h(50))), None);
    }
}
