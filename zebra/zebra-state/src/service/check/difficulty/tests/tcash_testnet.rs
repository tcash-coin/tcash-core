//! Regression tests for difficulty adjustment on a fresh TCASH chain (PLAN P13–P15).
//!
//! The first public TCASH Testnet stayed at the PoW limit (`0x2007ffff`) until height 121. That
//! is ZIP 218 working as specified: `MeanTarget` is the PoW limit through height 102, and until
//! height 121 the older median time of `ActualTimespan` came from the genesis block or from
//! catch-up blocks hours in the past, so the timespan factor was clamped at
//! `1 + PoWMaxAdjustDown` and the threshold was capped at the limit.

use zebra_chain::parameters::tcash::TcashKind;

use super::*;

/// The real TCASH Testnet headers, heights 0 to 139. See the file header for their source.
const TCASH_TESTNET_HEADERS: &str = include_str!("tcash_testnet_headers.txt");

/// The averaging window of every TCASH block, because NU7 is active from height 1.
const WINDOW: u32 = 102;

/// `(height, time, bits)` of one block header.
type Header = (u32, i64, CompactDifficulty);

/// Parses [`TCASH_TESTNET_HEADERS`], checking that the heights are contiguous from genesis.
fn tcash_testnet_headers() -> Vec<Header> {
    let headers: Vec<Header> = TCASH_TESTNET_HEADERS
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(fields.len(), 4, "height, time, bits, hash: {line}");
            (
                fields[0].parse().unwrap(),
                fields[1].parse().unwrap(),
                compact(u32::from_str_radix(fields[2], 16).unwrap()),
            )
        })
        .collect();

    for (index, (height, _, _)) in headers.iter().enumerate() {
        assert_eq!(
            usize::try_from(*height).unwrap(),
            index,
            "heights are contiguous"
        );
    }
    assert!(headers.len() >= 140, "the fixture covers heights 0 to 139");

    headers
}

/// Returns the difficulty adjustment for the block at `height` with `time`, on top of the first
/// `height` entries of `chain`.
fn adjustment_at(
    network: &Network,
    chain: &[Header],
    height: u32,
    time: i64,
) -> AdjustedDifficulty {
    let ancestors = &chain[..usize::try_from(height).unwrap()];
    AdjustedDifficulty::new_from_header_time(
        DateTime::from_timestamp(time, 0).unwrap(),
        block::Height(height - 1),
        network,
        ancestors
            .iter()
            .rev()
            .map(|(_, time, bits)| (*bits, DateTime::from_timestamp(*time, 0).unwrap())),
    )
}

fn tcash_networks() -> [Network; 2] {
    [
        Network::new_tcash(TcashKind::Testnet),
        Network::new_tcash(TcashKind::Mainnet),
    ]
}

fn compact(bits: u32) -> CompactDifficulty {
    use hex::FromHex as _;
    CompactDifficulty::from_hex(format!("{bits:08x}")).unwrap()
}

/// Replays every real TCASH Testnet header through `AdjustedDifficulty`. Every block's bits must
/// equal the expected threshold, on TCASH Testnet and on TCASH Mainnet parameters (the same PoW
/// limit, spacing and window).
#[test]
fn tcash_testnet_live_headers_replay() {
    let _init_guard = zebra_test::init();
    let headers = tcash_testnet_headers();
    let limit = compact(0x2007_ffff);
    let spec_block_1 = compact(0x2006_b851);

    // Pin the observed shape of the chain itself (P15: block 1 follows the spec formula).
    assert_eq!(headers[0].2, limit);
    assert_eq!(headers[1].2, spec_block_1);
    assert!(headers[2..=121].iter().all(|(_, _, bits)| *bits == limit));
    assert_eq!(headers[122].2, spec_block_1);
    for pair in headers[122..].windows(2) {
        assert!(
            pair[1].2.to_expanded().unwrap() < pair[0].2.to_expanded().unwrap(),
            "difficulty rises every block from height 122: {pair:?}"
        );
    }

    for network in tcash_networks() {
        assert_eq!(network.target_difficulty_limit().to_compact(), limit);

        for &(height, time, bits) in &headers[1..] {
            let adjustment = adjustment_at(&network, &headers, height, time);
            assert_eq!(
                adjustment.expected_difficulty_threshold(),
                bits,
                "{network} height {height}"
            );
        }

        // Height 121 is the last block whose older median time is a catch-up block (height 13),
        // so the timespan is far above the bound and the threshold is capped at the limit.
        let last_capped = adjustment_at(&network, &headers, 121, headers[121].1);
        assert_eq!(
            (last_capped.median_time_past() - last_capped.median_timespan()).timestamp(),
            headers[13].1
        );
        assert!(last_capped.median_timespan() > Duration::seconds(3_366));

        // Height 122 is the first whose older median time is a real-time block (height 14): the
        // timespan is short, and the threshold is `MeanTarget * (1 - PoWMaxAdjustUp)`.
        let first_adjusted = adjustment_at(&network, &headers, 122, headers[122].1);
        assert_eq!(
            (first_adjusted.median_time_past() - first_adjusted.median_timespan()).timestamp(),
            headers[14].1
        );
        assert_eq!(first_adjusted.median_timespan(), Duration::seconds(424));
        assert_eq!(
            first_adjusted.median_timespan_bounded(),
            Duration::seconds(2_550 * 84 / 100)
        );
    }
}

/// `MeanTarget` is the PoW limit through height 102 on TCASH, and the mean of the previous 102
/// thresholds from height 103.
#[test]
fn tcash_mean_target_is_limit_through_height_102() {
    let _init_guard = zebra_test::init();

    for network in tcash_networks() {
        let limit = network.target_difficulty_limit();
        let threshold = (limit / 4_u64).to_compact();
        let target = threshold.to_expanded().unwrap();

        assert_eq!(
            NetworkUpgrade::averaging_window_for_height(&network, block::Height(1)),
            usize::try_from(WINDOW).unwrap()
        );
        assert_eq!(
            NetworkUpgrade::averaging_window_timespan_for_height(&network, block::Height(1)),
            Duration::seconds(2_550)
        );

        for candidate_height in [1, WINDOW - 1, WINDOW, WINDOW + 1, WINDOW + 2] {
            let chain: Vec<Header> = (0..candidate_height)
                .map(|height| (height, PREVIOUS_TIME + i64::from(height) * 25, threshold))
                .collect();
            let adjustment = adjustment_at(
                &network,
                &chain,
                candidate_height,
                PREVIOUS_TIME + i64::from(candidate_height) * 25,
            );
            assert_eq!(
                adjustment.mean_target_difficulty(),
                if candidate_height <= WINDOW {
                    limit
                } else {
                    target
                },
                "{network} candidate height {candidate_height}"
            );
        }
    }
}

/// Builds a chain on `network` whose genesis is `genesis_age` seconds older than the start of
/// mining. Blocks are found every `spacing` seconds of real time, and each block's time is the
/// real time clamped to `[median-time-past + 1, median-time-past + 90 minutes]`, as
/// `getblocktemplate` does. Every block's bits are the expected threshold.
///
/// Returns the chain and the height of its first block stamped with real time.
fn simulated_chain(
    network: &Network,
    genesis_age: i64,
    spacing: i64,
    len: u32,
) -> (Vec<Header>, u32) {
    let genesis_time = PREVIOUS_TIME;
    let mut chain: Vec<Header> = vec![(
        0,
        genesis_time,
        network.target_difficulty_limit().to_compact(),
    )];
    let mut now = genesis_time + genesis_age;
    let mut first_real_time_height = None;

    for height in 1..len {
        let median_time_past = adjustment_at(network, &chain, height, now)
            .median_time_past()
            .timestamp();
        let time = now
            .max(median_time_past + 1)
            .min(median_time_past + i64::from(BLOCK_MAX_TIME_SINCE_MEDIAN));
        if time == now && first_real_time_height.is_none() {
            first_real_time_height = Some(height);
        }

        let bits = adjustment_at(network, &chain, height, time).expected_difficulty_threshold();
        chain.push((height, time, bits));
        now += spacing;
    }

    (
        chain,
        first_real_time_height.expect("the chain catches up with real time"),
    )
}

/// Returns the first height from 2 whose threshold is below the PoW limit. (Block 1 always gets
/// `0.84 * limit`: its `ActualTimespan` is zero, P15.)
fn first_adjusted_height(network: &Network, chain: &[Header]) -> u32 {
    let limit = network.target_difficulty_limit().to_compact();
    chain[2..]
        .iter()
        .find(|(_, _, bits)| *bits != limit)
        .expect("the difficulty adjusts")
        .0
}

/// A genesis hours older than the first mined block (catch-up blocks) keeps the threshold at the
/// limit until the older median time of `ActualTimespan` leaves the catch-up blocks, at
/// `first real-time height + 108` (`PoWAveragingWindow + 6`, the middle of the older median
/// span). With a genesis close to launch (P13), the threshold is `0.84 * limit` from height 1 and
/// starts falling at height 103.
#[test]
fn tcash_catch_up_timestamps_delay_adjustment() {
    let _init_guard = zebra_test::init();

    for network in tcash_networks() {
        let limit = network.target_difficulty_limit();
        let spec_early = compact(0x2006_b851);

        // Like the first public Testnet: genesis about 7 hours old, blocks every 4 seconds.
        let (chain, first_real_time) = simulated_chain(&network, 26_000, 4, 200);
        assert!(first_real_time > 1, "the chain needs catch-up blocks");
        let adjusted = first_adjusted_height(&network, &chain);
        assert_eq!(adjusted, first_real_time + WINDOW + 6, "{network}");
        assert!(chain[2..usize::try_from(adjusted).unwrap()]
            .iter()
            .all(|(_, _, bits)| *bits == limit.to_compact()));
        assert_eq!(chain[usize::try_from(adjusted).unwrap()].2, spec_early);

        // Genesis one minute before mining starts: no catch-up blocks, no capped blocks.
        let (chain, first_real_time) = simulated_chain(&network, 60, 4, 200);
        assert_eq!(first_real_time, 1);
        assert!(chain[1..=usize::try_from(WINDOW).unwrap()]
            .iter()
            .all(|(_, _, bits)| *bits == spec_early));
        for pair in chain[usize::try_from(WINDOW).unwrap()..].windows(2) {
            assert!(
                pair[1].2.to_expanded().unwrap() < pair[0].2.to_expanded().unwrap(),
                "{network}: fast blocks raise the difficulty every block from height 103: {pair:?}"
            );
        }
    }
}
