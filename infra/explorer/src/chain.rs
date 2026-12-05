//! Chain arithmetic the explorer needs without depending on Zebra crates: the work of a block from
//! its `bits`, zebrad's solution-rate estimate, and TCASH's halving schedule.
//!
//! Each function mirrors zebra-chain and is pinned by tests against values zebrad reports.

use crate::network::Network;

// The macro's expansion trips a clippy lint it can't avoid.
#[allow(clippy::manual_div_ceil)]
mod u256 {
    uint::construct_uint! {
        /// A 256-bit unsigned integer, for difficulty targets.
        pub struct U256(4);
    }
}
use u256::U256;

/// The work of a block with compact difficulty `bits` (zebra-chain `CompactDifficulty::to_work`):
/// `2^256 / (target + 1)`. `None` for an invalid `bits` or work above `u128::MAX`.
pub fn work_from_bits(bits: u32) -> Option<u128> {
    const SIGN_BIT: u32 = 1 << 23;
    if bits & SIGN_BIT != 0 {
        return None;
    }
    let mantissa = U256::from(bits & (SIGN_BIT - 1));
    let exponent = i32::try_from(bits >> 24).ok()? - 3;
    let target = if exponent >= 0 {
        if exponent >= 32 {
            return None;
        }
        let shift = 8 * exponent as usize;
        let shifted = mantissa << shift;
        // Overflowing bits that aren't zero make the value invalid.
        if (shifted >> shift) != mantissa {
            return None;
        }
        shifted
    } else {
        mantissa >> (8 * (-exponent) as usize)
    };
    if target.is_zero() {
        return None;
    }
    let work = (!target / (target + U256::one())) + U256::one();
    (work <= U256::from(u128::MAX)).then(|| work.as_u128())
}

/// Parses zebrad's hex `bits` (`"200f0f0f"`).
pub fn parse_bits(bits: &str) -> Option<u32> {
    u32::from_str_radix(bits, 16).ok()
}

/// The window zebrad's `getnetworksolps` uses by default.
pub const SOLUTION_RATE_WINDOW: usize = 120;

/// zebrad's solution-rate estimate (`zebra-state` `solution_rate`, `getnetworksolps`) for the
/// window ending at a block. `headers` are `(work, time)` from that block backwards: the block and
/// up to [`SOLUTION_RATE_WINDOW`] ancestors (one extra, whose work isn't counted). Returns 0 when
/// the timestamps span no time, as zebrad does.
pub fn solution_rate(headers: &[(u128, i64)]) -> u128 {
    let headers = &headers[..headers.len().min(SOLUTION_RATE_WINDOW + 1)];
    let Some(&(_, first_time)) = headers.first() else {
        return 0;
    };
    let (mut min_time, mut max_time) = (first_time, first_time);
    let mut total: u128 = 0;
    let mut last_work = 0;
    for &(work, time) in headers {
        min_time = min_time.min(time);
        max_time = max_time.max(time);
        total = total.saturating_add(work);
        last_work = work;
    }
    total -= last_work;
    let duration = max_time - min_time;
    if duration <= 0 {
        0
    } else {
        total / duration as u128
    }
}

/// The 21,000,000 TCSH cap, in zatoshi.
pub const MAX_SUPPLY_ZAT: i64 = 21_000_000 * 100_000_000;
/// The 25-second block target spacing (NU7 from height 1).
pub const TARGET_SPACING_S: i64 = 25;

/// TCASH's halving schedule (PLAN P9). Every TCASH network activates Blossom and NU7 at height 1
/// with no slow start, so zebra-chain's `halving()` is `(height + 5) / 5_040_000` from height 1:
/// the first halving is at 5,039,995 and later ones every 5,040,000 blocks. The scheduled subsidy
/// is `MAX_BLOCK_SUBSIDY / 2 / 3` (Blossom and NU7 spacing ratios), halved each era.
pub struct Schedule;

impl Schedule {
    pub const FIRST_HALVING: u32 = 5_039_995;
    pub const INTERVAL: u32 = 5_040_000;
    pub const ERA_0_SUBSIDY_ZAT: i64 = 1_250_000_000 / 2 / 3;

    /// The schedule of `network`: the same on every TCASH network (explicit arms).
    pub fn of(network: Network) -> Self {
        match network {
            Network::Mainnet | Network::Testnet | Network::Regtest => Schedule,
        }
    }

    /// Halvings that happened at or before `height`.
    pub fn halving_index(&self, height: u32) -> u32 {
        if height == 0 {
            0
        } else {
            ((u64::from(height) + 5) / u64::from(Self::INTERVAL)) as u32
        }
    }

    /// The first height of era `index` (era 0 starts at height 1: genesis creates no coins).
    pub fn era_start(&self, index: u32) -> u64 {
        if index == 0 {
            1
        } else {
            u64::from(index) * u64::from(Self::INTERVAL) - 5
        }
    }

    /// The first halving height above `height`.
    pub fn next_halving(&self, height: u32) -> u64 {
        self.era_start(self.halving_index(height) + 1)
    }

    /// The scheduled block subsidy of era `index` (without ZIP 237 reissuance).
    pub fn era_subsidy(&self, index: u32) -> i64 {
        if index >= 63 {
            0
        } else {
            Self::ERA_0_SUBSIDY_ZAT >> index
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_matches_zebra() {
        // TCASH Regtest's PoW limit (compact 200f0f0f): 2^24 / 0x0f0f0f = 17.
        assert_eq!(work_from_bits(0x200f0f0f), Some(17));
        // Zcash/Bitcoin's classic minimum: 0x1d00ffff → 2^32 / (1 - 2^-48)… = 4295032833.
        assert_eq!(work_from_bits(0x1d00ffff), Some(4_295_032_833));
        // TCASH Mainnet/Testnet PoW limit 2^251 - 1 is compact 0x2007ffff: work 32.
        assert_eq!(work_from_bits(0x2007ffff), Some(32));
        assert_eq!(work_from_bits(0x1d80ffff), None, "negative");
        assert_eq!(work_from_bits(0x00000000), None, "zero");
        assert_eq!(work_from_bits(0x22ffffff), None, "overflow");
        assert_eq!(parse_bits("200f0f0f"), Some(0x200f0f0f));
        assert_eq!(parse_bits("zz"), None);
    }

    #[test]
    fn solution_rate_like_zebrad() {
        assert_eq!(solution_rate(&[]), 0);
        assert_eq!(solution_rate(&[(16, 100)]), 0);
        // Newest first: the oldest header's work isn't counted.
        assert_eq!(solution_rate(&[(16, 150), (16, 125), (16, 100)]), 32 / 50);
        assert_eq!(
            solution_rate(&[(1000, 150), (1000, 125), (7, 100)]),
            2000 / 50
        );
        // Timestamps out of order: min and max over the window.
        assert_eq!(
            solution_rate(&[(100, 110), (100, 150), (100, 100)]),
            200 / 50
        );
        // Only 121 headers count.
        let many: Vec<(u128, i64)> = (0..200).map(|i| (10, 10_000 - i * 10)).collect();
        assert_eq!(solution_rate(&many), 1200 / 1200);
    }

    #[test]
    fn halving_schedule_is_p9() {
        let s = Schedule::of(Network::Testnet);
        assert_eq!(Schedule::ERA_0_SUBSIDY_ZAT, 208_333_333);
        assert_eq!(s.halving_index(0), 0);
        assert_eq!(s.halving_index(1), 0);
        assert_eq!(s.halving_index(5_039_994), 0);
        assert_eq!(s.halving_index(5_039_995), 1);
        assert_eq!(s.halving_index(10_079_994), 1);
        assert_eq!(s.halving_index(10_079_995), 2);
        assert_eq!(s.next_halving(0), 5_039_995);
        assert_eq!(s.next_halving(5_039_994), 5_039_995);
        assert_eq!(s.next_halving(5_039_995), 10_079_995);
        assert_eq!(s.era_start(0), 1);
        assert_eq!(s.era_subsidy(1), 104_166_666);
        assert_eq!(s.era_subsidy(63), 0);
    }
}
