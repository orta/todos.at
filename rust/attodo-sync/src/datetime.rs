//! atproto `datetime` strings: validation and ordering.
//!
//! attodo orders datetimes in two places: the merged `createdAt` is the
//! earliest one, and the merged `deleted` is the one with the earliest `.at`
//! (SPEC §5.3). Comparing them as strings would be wrong (`…T11:00:00+01:00`
//! and `…T10:00:00Z` are the same instant), and comparing instants alone leaves
//! ties between different strings. So a [`Timestamp`] orders by
//! `(epoch milliseconds, raw string)`: a total order, determined by the
//! string, that every implementation can reproduce.
//!
//! Validity follows `@atproto/syntax`'s `isDatetimeString`, including its
//! reliance on JavaScript's `Date`: a day past the end of the month rolls over
//! (`2024-02-30` is 1 March), a leap second is rejected, fractions are
//! truncated to milliseconds, and the instant must fall in years 0000–9999.
//! `tests/vectors.rs` checks this against vectors generated from the library.

use crate::syntax::{civil_from_days, days_from_civil};
use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Timestamp {
    /// Milliseconds since the Unix epoch, as JavaScript's `Date` computes it.
    pub ms: i64,
    pub raw: String,
}

impl Ord for Timestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        self.ms.cmp(&other.ms).then_with(|| self.raw.cmp(&other.raw))
    }
}

impl PartialOrd for Timestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl Timestamp {
    pub fn parse(s: &str) -> Option<Timestamp> {
        parse_datetime_ms(s.as_bytes()).map(|ms| Timestamp { ms, raw: s.to_owned() })
    }

    /// The canonical `YYYY-MM-DDTHH:MM:SS.sssZ` form of an instant, as
    /// `Date.prototype.toISOString` writes it. `ms` must be in years 0000–9999.
    pub fn from_ms(ms: i64) -> Option<Timestamp> {
        let days = ms.div_euclid(86_400_000);
        let rem = ms.rem_euclid(86_400_000);
        let (y, m, d) = civil_from_days(days);
        if !(0..=9999).contains(&y) {
            return None;
        }
        let raw = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            y,
            m,
            d,
            rem / 3_600_000,
            rem / 60_000 % 60,
            rem / 1000 % 60,
            rem % 1000
        );
        Some(Timestamp { ms, raw })
    }
}

fn num(b: &[u8]) -> Option<i64> {
    let mut n = 0i64;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + i64::from(c - b'0');
    }
    Some(n)
}

/// Validates an atproto datetime and returns its instant in epoch
/// milliseconds, or `None` if `isDatetimeString` would reject it.
pub fn parse_datetime_ms(b: &[u8]) -> Option<i64> {
    // Cheap checks first, in the library's order.
    if b.len() > 64 || b.ends_with(b"-00:00") || b.len() < 20 {
        return None;
    }
    // YYYY-MM-DDTHH:MM:SS
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year = num(&b[0..4])?;
    let month = num(&b[5..7])?;
    let day = num(&b[8..10])?;
    let hour = num(&b[11..13])?;
    let minute = num(&b[14..16])?;
    let second = num(&b[17..19])?;
    // The regex: month 01-12, day 00-31, hour 00-23, minute 00-59, second 00-60.
    // JavaScript's Date then rejects day 00 and second 60.
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut i = 19;
    let mut millis = 0i64;
    if b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            // Date keeps the first three digits and drops the rest.
            if i - start < 3 {
                millis = millis * 10 + i64::from(b[i] - b'0');
            }
            i += 1;
        }
        let n = i - start;
        if n == 0 {
            return None;
        }
        for _ in n..3 {
            millis *= 10;
        }
    }
    let offset_minutes = match &b[i..] {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let oh = num(&[*h1, *h2])?;
            let om = num(&[*m1, *m2])?;
            if oh > 23 || om > 59 {
                return None;
            }
            let v = oh * 60 + om;
            if *sign == b'-' {
                -v
            } else {
                v
            }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let ms = days * 86_400_000 + ((hour * 60 + minute) * 60 + second) * 1000 + millis
        - offset_minutes * 60_000;
    // getUTCFullYear() must be within 0..=9999.
    let (utc_year, _, _) = civil_from_days(ms.div_euclid(86_400_000));
    (0..=9999).contains(&utc_year).then_some(ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering_is_by_instant_then_string() {
        let a = Timestamp::parse("2026-12-05T11:00:00+01:00").unwrap();
        let b = Timestamp::parse("2026-12-05T10:00:00Z").unwrap();
        let c = Timestamp::parse("2026-12-05T10:00:00.001Z").unwrap();
        assert_eq!(a.ms, b.ms);
        // Same instant, so the raw strings decide: "…T10…" < "…T11…".
        assert!(b < a);
        assert!(a < c && b < c);
    }

    #[test]
    fn canonical_form() {
        let t = Timestamp::from_ms(1_796_464_800_123).unwrap();
        assert_eq!(t.raw, "2026-12-05T10:00:00.123Z");
        assert_eq!(Timestamp::parse(&t.raw).unwrap().ms, t.ms);
        assert_eq!(Timestamp::from_ms(-1).unwrap().raw, "1969-12-31T23:59:59.999Z");
    }
}
