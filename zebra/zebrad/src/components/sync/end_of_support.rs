//! End of support checking task.

use std::time::Duration;

use chrono::{DateTime, Utc};
use color_eyre::Report;

use zebra_chain::{
    block::Height,
    chain_tip::{ChainTip, NetworkChainTipHeightEstimator},
    parameters::{tcash::TcashKind, Network},
};

use crate::application::release_version;

/// The estimated height that this release will be published.
///
/// For 7.2.0 it is chosen so that the halt is Mainnet block 3,684,728, where 7.0.0 halts, so it
/// may only move by a whole number of days of blocks (3,456 a day), together with
/// `EOS_PANIC_AFTER`.
pub const ESTIMATED_RELEASE_HEIGHT: u32 = 3_629_432;

/// The maximum number of days after `ESTIMATED_RELEASE_HEIGHT` where a Zebra server will run
/// without halting.
///
/// Notes:
///
/// - Zebra will exit with a panic if the current tip height is bigger than the
///   `ESTIMATED_RELEASE_HEIGHT` plus this number of days.
/// - Currently set to 16 days, so 7.2.0 halts around 17 December 2026, after block 3,684,728.
///   That is the height where 7.0.0 halts, so `ESTIMATED_RELEASE_HEIGHT` is not rounded.
pub const EOS_PANIC_AFTER: u32 = 16;

/// The number of days after `ESTIMATED_RELEASE_HEIGHT` when Zebra starts displaying end of
/// support warnings.
///
/// Zebra warns for the last 4 days of the support window.
pub const EOS_WARN_AFTER: u32 = EOS_PANIC_AFTER - 4;

/// The estimated TCASH Mainnet height at which this release is published.
///
/// TCASH's equivalent of [`ESTIMATED_RELEASE_HEIGHT`], measured in TCASH Mainnet heights. It is
/// 0 until TCASH Mainnet launches, and is then updated for each release.
pub const TCASH_ESTIMATED_RELEASE_HEIGHT: u32 = 0;

/// The maximum number of days after [`TCASH_ESTIMATED_RELEASE_HEIGHT`] where a zebrad server
/// on TCASH Mainnet will run without halting.
///
/// Set to 16 weeks (PLAN P7). The halt height is estimated from TCASH Mainnet's target block
/// spacing, so it is about 387,000 blocks after the release height.
pub const TCASH_EOS_PANIC_AFTER: u32 = 16 * 7;

/// The number of days after [`TCASH_ESTIMATED_RELEASE_HEIGHT`] when zebrad starts displaying
/// end of support warnings on TCASH Mainnet.
///
/// zebrad warns for the last 14 days of the TCASH support window.
pub const TCASH_EOS_WARN_AFTER: u32 = TCASH_EOS_PANIC_AFTER - 14;

/// Where to download TCASH zebrad releases, shown when a release is close to or past its end of
/// support on TCASH Mainnet.
pub const TCASH_RELEASES_URL: &str = "https://github.com/tcash-coin/tcash-core/releases";

/// Where to download Zebra releases, shown when a release is close to or past its end of
/// support on Zcash Mainnet.
const ZEBRA_RELEASES_URL: &str = "https://github.com/ZcashFoundation/zebra/releases/latest";

/// A string which is part of the panic that will be displayed if Zebra halts.
pub const EOS_PANIC_MESSAGE_HEADER: &str = "Zebra refuses to run";

/// A string which is part of the warning that will be displayed if Zebra release is close to halting.
pub const EOS_WARN_MESSAGE_HEADER: &str = "Your Zebra release is too old and it will stop running";

/// The amount of time between end of support checks.
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Wait a few seconds at startup so `best_tip_height` is always `Some`.
const INITIAL_WAIT: Duration = Duration::from_secs(10);

/// The end of support parameters of a release on a network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SupportWindow {
    /// The estimated height on the network at which this release is published.
    release_height: u32,

    /// The number of days after the release height when the node halts.
    panic_after: u32,

    /// The number of days after the release height when the node starts warning.
    warn_after: u32,

    /// The name of the software, for the halt and warning messages.
    release_name: &'static str,

    /// Where to get the latest release, for the halt and warning messages.
    releases_url: &'static str,

    /// Where to report bugs, for the message while the release is supported.
    issues_url: &'static str,
}

/// Zebra's support window, in Zcash heights.
const ZCASH_SUPPORT_WINDOW: SupportWindow = SupportWindow {
    release_height: ESTIMATED_RELEASE_HEIGHT,
    panic_after: EOS_PANIC_AFTER,
    warn_after: EOS_WARN_AFTER,
    release_name: "Zebra",
    releases_url: ZEBRA_RELEASES_URL,
    issues_url: "https://github.com/ZcashFoundation/zebra/issues",
};

/// The TCASH support window, in TCASH Mainnet heights.
const TCASH_SUPPORT_WINDOW: SupportWindow = SupportWindow {
    release_height: TCASH_ESTIMATED_RELEASE_HEIGHT,
    panic_after: TCASH_EOS_PANIC_AFTER,
    warn_after: TCASH_EOS_WARN_AFTER,
    release_name: "TCASH zebrad",
    releases_url: TCASH_RELEASES_URL,
    issues_url: crate::application::TCASH_ISSUES_URL,
};

/// Returns the support window used for `network`'s heights.
///
/// This is also used on networks where end of support is not enforced, so the estimate helpers
/// work on every network.
fn support_window(network: &Network) -> SupportWindow {
    match network {
        Network::Mainnet | Network::Testnet(_) => ZCASH_SUPPORT_WINDOW,
        Network::Tcash(_) => TCASH_SUPPORT_WINDOW,
    }
}

/// Returns true if the end of support halt is enforced on `network`.
///
/// It is enforced on Zcash Mainnet and TCASH Mainnet (PLAN P7), and never on test networks.
pub fn is_end_of_support_enforced(network: &Network) -> bool {
    match network {
        Network::Mainnet => true,
        Network::Testnet(_) => false,
        Network::Tcash(params) => match params.kind() {
            TcashKind::Mainnet => true,
            TcashKind::Testnet | TcashKind::Regtest => false,
        },
    }
}

/// Start the end of support checking task for Mainnet and TCASH Mainnet.
pub async fn start(
    network: Network,
    latest_chain_tip: impl ChainTip + std::fmt::Debug,
) -> Result<(), Report> {
    info!("Starting end of support task");

    tokio::time::sleep(INITIAL_WAIT).await;

    loop {
        if is_end_of_support_enforced(&network) {
            if let Some(tip_height) = latest_chain_tip.best_tip_height() {
                check(tip_height, &network);
            }
        } else if network.is_tcash() {
            info!("Release always valid on {network}");
        } else {
            info!("Release always valid in Testnet");
        }
        tokio::time::sleep(CHECK_INTERVAL).await;
    }
}

/// Returns the estimated last supported height for this release, or `None` on networks where
/// end of support is not enforced.
///
/// The node runs up to and including this height, and halts with an end of support panic when
/// the tip goes past it. This matches zcashd, where `end_of_service.block_height` is also the
/// threshold rather than the first halted block.
pub fn end_of_support_height(network: &Network) -> Option<Height> {
    is_end_of_support_enforced(network)
        .then(|| estimated_height_after_release(network, support_window(network).panic_after))
}

/// Returns the estimated height `days` after the release height on `network`, following the
/// target block spacing in force at each height.
///
/// The release height is [`ESTIMATED_RELEASE_HEIGHT`] on Zcash networks, and
/// [`TCASH_ESTIMATED_RELEASE_HEIGHT`] on TCASH networks.
pub fn estimated_height_after_release(network: &Network, days: u32) -> Height {
    let release_height = Height(support_window(network).release_height);

    // Only the elapsed time matters, so any reference time works.
    let release_time = DateTime::<Utc>::UNIX_EPOCH;
    NetworkChainTipHeightEstimator::new(release_time, release_height, network)
        .estimate_height_at(release_time + chrono::Duration::days(days.into()))
}

/// Check if the current release is too old and panic if so.
///
/// Uses Zebra's support window on Zcash networks, and TCASH's on TCASH networks.
pub fn check(tip_height: Height, network: &Network) {
    info!("Checking if Zebra release is inside support range ...");

    let SupportWindow {
        release_height,
        panic_after,
        warn_after,
        release_name,
        releases_url,
        issues_url,
    } = support_window(network);

    let panic_height = estimated_height_after_release(network, panic_after);
    let warn_height = estimated_height_after_release(network, warn_after);

    if tip_height > panic_height {
        panic!(
            "{EOS_PANIC_MESSAGE_HEADER} if the release date is older than {panic_after} days. \
            \nRelease name: {}, Estimated release height: {release_height} \
            \nHint: Download and install the latest {release_name} release from: {releases_url}",
            release_version()
        );
    } else if tip_height > warn_height {
        warn!(
            "{EOS_WARN_MESSAGE_HEADER} at block {}. \
            \nRelease name: {}, Estimated release height: {release_height} \
            \nHint: Download and install the latest {release_name} release from: {releases_url}",
            panic_height.0,
            release_version()
        );
    } else {
        info!(
            "Zebra release is supported until block {}, please report bugs at {issues_url}",
            panic_height.0
        );
    }
}

#[cfg(test)]
mod tcash_tests {
    use zebra_chain::parameters::NetworkUpgrade;

    use super::*;

    /// The number of seconds in a day.
    const DAY: u32 = 24 * 60 * 60;

    /// Audit S19: TCASH networks send bug reports to TCASH's tracker; Zcash networks keep
    /// Zebra's.
    #[test]
    fn bug_reports_go_to_the_networks_own_tracker() {
        let tcash = "https://github.com/tcash-coin/tcash-core/issues";
        let zebra = "https://github.com/ZcashFoundation/zebra/issues";
        for network in [
            Network::new_tcash_mainnet(),
            Network::new_tcash_testnet(),
            Network::new_tcash_regtest(),
        ] {
            assert_eq!(support_window(&network).issues_url, tcash, "{network}");
        }
        for network in [Network::Mainnet, Network::new_default_testnet()] {
            assert_eq!(support_window(&network).issues_url, zebra, "{network}");
        }
        assert_eq!(crate::application::TCASH_ISSUES_URL, tcash);
        assert_eq!(
            crate::application::TCASH_NEW_ISSUE_URL,
            format!("{tcash}/new")
        );
    }

    /// The end-of-support halt is enforced on Zcash Mainnet and TCASH Mainnet only.
    #[test]
    fn end_of_support_is_enforced_on_mainnets_only() {
        let _init_guard = zebra_test::init();

        assert!(is_end_of_support_enforced(&Network::Mainnet));
        assert!(!is_end_of_support_enforced(&Network::new_default_testnet()));
        assert!(!is_end_of_support_enforced(&Network::new_regtest(
            Default::default()
        )));

        assert!(is_end_of_support_enforced(&Network::new_tcash_mainnet()));
        assert!(!is_end_of_support_enforced(&Network::new_tcash_testnet()));
        assert!(!is_end_of_support_enforced(&Network::new_tcash_regtest()));

        assert!(end_of_support_height(&Network::Mainnet).is_some());
        assert!(end_of_support_height(&Network::new_tcash_mainnet()).is_some());
        for network in [
            Network::new_default_testnet(),
            Network::new_regtest(Default::default()),
            Network::new_tcash_testnet(),
            Network::new_tcash_regtest(),
        ] {
            assert_eq!(end_of_support_height(&network), None, "{network}");
        }
    }

    /// Zcash Mainnet's halt height is unchanged by the TCASH support window: 7.2.0 halts after
    /// block 3,684,728, like 7.0.0.
    #[test]
    fn zcash_mainnet_halt_height_is_unchanged() {
        let _init_guard = zebra_test::init();

        assert_eq!(
            end_of_support_height(&Network::Mainnet),
            Some(Height(3_684_728))
        );
        assert_eq!(
            end_of_support_height(&Network::Mainnet),
            Some(estimated_height_after_release(
                &Network::Mainnet,
                EOS_PANIC_AFTER
            ))
        );
    }

    /// TCASH Mainnet halts 16 weeks of 25-second blocks after the TCASH release height.
    #[test]
    fn tcash_mainnet_halt_height() {
        let _init_guard = zebra_test::init();

        let network = Network::new_tcash_mainnet();

        assert_eq!(TCASH_ESTIMATED_RELEASE_HEIGHT, 0);
        assert_eq!(TCASH_EOS_PANIC_AFTER, 16 * 7);
        // zebrad warns for the last 14 days on TCASH Mainnet, and Zebra's 4 days on Zcash Mainnet.
        assert_eq!(TCASH_EOS_WARN_AFTER, 16 * 7 - 14);
        assert_eq!(EOS_PANIC_AFTER - EOS_WARN_AFTER, 4);

        // From height 0, every TCASH block takes 25 seconds: the first block after genesis is
        // already an NU7 block.
        assert_eq!(
            NetworkUpgrade::target_spacing_for_height(&network, Height(1)).num_seconds(),
            25
        );
        let halt = Height(TCASH_EOS_PANIC_AFTER * DAY / 25);
        assert_eq!(halt, Height(387_072));

        assert_eq!(end_of_support_height(&network), Some(halt));
        assert_eq!(
            estimated_height_after_release(&network, TCASH_EOS_PANIC_AFTER),
            halt
        );
        let warn = Height(TCASH_EOS_WARN_AFTER * DAY / 25);
        assert_eq!(warn, Height(338_688));
        assert_eq!(
            estimated_height_after_release(&network, TCASH_EOS_WARN_AFTER),
            warn
        );

        // The halt is the last block within 16 weeks of target block spacing.
        let release = Height(TCASH_ESTIMATED_RELEASE_HEIGHT);
        let window = chrono::Duration::days(TCASH_EOS_PANIC_AFTER.into());
        assert!(NetworkUpgrade::duration_between_heights(&network, release, halt) <= window);
        let next = (halt + 1).expect("far below Height::MAX");
        assert!(NetworkUpgrade::duration_between_heights(&network, release, next) > window);

        // TCASH Testnet and Regtest use the same heights for estimates, but never halt.
        for network in [Network::new_tcash_testnet(), Network::new_tcash_regtest()] {
            assert_eq!(
                estimated_height_after_release(&network, TCASH_EOS_PANIC_AFTER),
                halt,
                "{network}"
            );
        }
    }

    /// `check()` runs at the TCASH Mainnet halt height, and panics one block after it.
    #[test]
    fn tcash_mainnet_check_halts_after_the_halt_height() {
        let _init_guard = zebra_test::init();

        let network = Network::new_tcash_mainnet();
        let halt = end_of_support_height(&network).expect("enforced on TCASH Mainnet");

        check(halt, &network);

        let next = (halt + 1).expect("far below Height::MAX");
        let panic =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(next, &network)))
                .expect_err("TCASH Mainnet must halt after its end of support height");
        let message = panic
            .downcast_ref::<String>()
            .expect("the end of support panic has a formatted message");
        assert!(
            message.contains(&format!(
                "{EOS_PANIC_MESSAGE_HEADER} if the release date is older than 112 days"
            )),
            "unexpected panic: {message}"
        );
        assert!(
            message.contains("Estimated release height: 0"),
            "unexpected panic: {message}"
        );
        assert!(
            message.contains(
                "Download and install the latest TCASH zebrad release from: \
                 https://github.com/tcash-coin/tcash-core/releases"
            ),
            "unexpected panic: {message}"
        );
    }

    /// TCASH Mainnet warns from 14 days before the halt: not at the last block before the
    /// warning height, and from the block after it.
    #[test]
    #[tracing_test::traced_test]
    fn tcash_mainnet_warns_for_the_last_14_days() {
        let network = Network::new_tcash_mainnet();

        check(Height(338_688), &network);
        assert!(logs_contain(
            "Zebra release is supported until block 387072"
        ));
        assert!(!logs_contain(EOS_WARN_MESSAGE_HEADER));

        check(Height(338_689), &network);
        assert!(logs_contain(&format!(
            "{EOS_WARN_MESSAGE_HEADER} at block 387072"
        )));
    }

    /// Zcash Mainnet's halt and warning messages still point to Zebra's releases.
    #[test]
    fn zcash_mainnet_halt_message_is_unchanged() {
        let _init_guard = zebra_test::init();

        let halt = end_of_support_height(&Network::Mainnet).expect("enforced on Mainnet");
        let next = (halt + 1).expect("far below Height::MAX");
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check(next, &Network::Mainnet)
        }))
        .expect_err("Zcash Mainnet halts after its end of support height");
        let message = panic
            .downcast_ref::<String>()
            .expect("the end of support panic has a formatted message");
        assert_eq!(
            message,
            &format!(
                "{EOS_PANIC_MESSAGE_HEADER} if the release date is older than {EOS_PANIC_AFTER} days. \
                \nRelease name: {}, Estimated release height: {ESTIMATED_RELEASE_HEIGHT} \
                \nHint: Download and install the latest Zebra release from: https://github.com/ZcashFoundation/zebra/releases/latest",
                release_version()
            )
        );
    }
}
