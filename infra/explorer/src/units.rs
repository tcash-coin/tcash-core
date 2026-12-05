//! Display units: TCSH with 8 decimals (PLAN P29; 1 TCSH = 10^8 zatoshi), and UTC times.

/// Formats zatoshi as TCSH with exactly 8 decimals, e.g. `2.08333333 TCSH`.
pub fn tcsh(zat: i64) -> String {
    format!("{} TCSH", tcsh_number(zat))
}

/// The number part of [`tcsh`], e.g. `-0.00010000`.
pub fn tcsh_number(zat: i64) -> String {
    let sign = if zat < 0 { "-" } else { "" };
    let abs = zat.unsigned_abs();
    format!("{sign}{}.{:08}", abs / 100_000_000, abs % 100_000_000)
}

/// Formats a Unix time as `YYYY-MM-DD HH:MM:SS UTC`.
pub fn utc(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// How long before `now` the Unix time `then` was, e.g. `12 s ago`, `3 min ago`, `5 h ago`,
/// `2 d ago` (rounded down; a time in the future counts as `0 s ago`).
pub fn ago(then: i64, now: i64) -> String {
    let s = now.saturating_sub(then).max(0);
    match s {
        0..60 => format!("{s} s ago"),
        60..3_600 => format!("{} min ago", s / 60),
        3_600..86_400 => format!("{} h ago", s / 3_600),
        _ => format!("{} d ago", s / 86_400),
    }
}

/// Days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcsh_has_eight_decimals() {
        assert_eq!(tcsh(0), "0.00000000 TCSH");
        assert_eq!(tcsh(1), "0.00000001 TCSH");
        assert_eq!(tcsh(208_333_333), "2.08333333 TCSH");
        assert_eq!(tcsh(100_000_000), "1.00000000 TCSH");
        assert_eq!(tcsh(-63_600), "-0.00063600 TCSH");
        assert_eq!(tcsh_number(i64::MIN), "-92233720368.54775808");
        assert_eq!(tcsh_number(i64::MAX), "92233720368.54775807");
    }

    #[test]
    fn ages() {
        assert_eq!(ago(100, 100), "0 s ago");
        assert_eq!(ago(100, 90), "0 s ago");
        assert_eq!(ago(100, 159), "59 s ago");
        assert_eq!(ago(100, 160), "1 min ago");
        assert_eq!(ago(0, 3_599), "59 min ago");
        assert_eq!(ago(0, 3_600), "1 h ago");
        assert_eq!(ago(0, 86_400 * 3 + 5), "3 d ago");
        assert_eq!(
            ago(i64::MIN, i64::MAX),
            format!("{} d ago", i64::MAX / 86_400)
        );
    }

    #[test]
    fn utc_times() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(utc(1_796_304_455), "2026-12-03 13:27:35 UTC");
        assert_eq!(utc(-1), "1969-12-31 23:59:59 UTC");
    }
}
