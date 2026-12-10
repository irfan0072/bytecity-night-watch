//! Dhaka (+06:00) time helpers. Timestamps are always `YYYY-MM-DDTHH:MM:SS+06:00`.

fn digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn valid_date(y: i64, m: i64, d: i64) -> bool {
    if !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
    };
    d <= dim
}

/// Strict `YYYY-MM-DD` to a day index, or `None`.
pub fn parse_date_days(s: &str) -> Option<i64> {
    if s.len() != 10 || !s.is_ascii() || &s[4..5] != "-" || &s[7..8] != "-" {
        return None;
    }
    let (y, m, d) = (digits(&s[0..4])?, digits(&s[5..7])?, digits(&s[8..10])?);
    if !valid_date(y, m, d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// Strict Dhaka timestamp to UTC epoch seconds, or `None`.
pub fn parse_dhaka_ts(s: &str) -> Option<i64> {
    if s.len() != 25 || !s.is_ascii() || !s.ends_with("+06:00") || &s[10..11] != "T" || &s[13..14] != ":" || &s[16..17] != ":" {
        return None;
    }
    let days = parse_date_days(&s[0..10])?;
    let (h, mi, se) = (digits(&s[11..13])?, digits(&s[14..16])?, digits(&s[17..19])?);
    if h > 23 || mi > 59 || se > 59 {
        return None;
    }
    Some(days * 86400 + h * 3600 + mi * 60 + se - 6 * 3600)
}

/// Dhaka clock hour 0..23 of a valid timestamp.
pub fn dhaka_hour(ts: &str) -> i64 {
    ts[11..13].parse().unwrap_or(0)
}

/// `"YYYY-MM-DD HH"` key used for hourly hold capacity.
pub fn dhaka_hour_key(ts: &str) -> String {
    format!("{} {}", &ts[0..10], &ts[11..13])
}

/// Calendar days in Dhaka from `first_seen` (YYYY-MM-DD) to the event's date.
pub fn calendar_days_diff(event_ts: &str, first_seen: &str) -> i64 {
    match (parse_date_days(&event_ts[0..10]), parse_date_days(first_seen)) {
        (Some(a), Some(b)) => a - b,
        _ => 0,
    }
}

/// Whole minutes, rounded down, between two epoch-second instants.
pub fn whole_minutes(earlier: i64, current: i64) -> i64 {
    (current - earlier).div_euclid(60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strict_timestamps() {
        assert_eq!(parse_dhaka_ts("1970-01-01T06:00:00+06:00"), Some(0));
        assert!(parse_dhaka_ts("2026-12-10T22:10:00Z").is_none());
        assert!(parse_dhaka_ts("2026-02-30T22:10:00+06:00").is_none());
        assert_eq!(dhaka_hour("2026-12-10T23:05:00+06:00"), 23);
        assert_eq!(calendar_days_diff("2026-12-10T00:30:00+06:00", "2026-12-08"), 2);
        assert_eq!(whole_minutes(0, 119), 1);
    }
}
