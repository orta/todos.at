//! atproto string formats, validated byte by byte.
//!
//! Each validator matches the behaviour of `@atproto/syntax` (checked against
//! vectors generated from it, `tests/fixtures/atproto-vectors.json`). They are
//! written without regexes so that Kani can check them for panics and for the
//! properties in `proofs/syntax.rs`.

use std::fmt;

/// `did`: `^did:[a-z]+:[a-zA-Z0-9._:%-]*[a-zA-Z0-9._-]$`, at most 2048 bytes.
pub fn is_valid_did(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() > 2048 || b.len() < 7 || !b.starts_with(b"did:") {
        return false;
    }
    let rest = &b[4..];
    let mut i = 0;
    while i < rest.len() && rest[i].is_ascii_lowercase() {
        i += 1;
    }
    if i == 0 || i >= rest.len() || rest[i] != b':' {
        return false;
    }
    let id = &rest[i + 1..];
    let Some((&last, body)) = id.split_last() else {
        return false;
    };
    let body_ok = body
        .iter()
        .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'%' | b'-'));
    body_ok && (last.is_ascii_alphanumeric() || matches!(last, b'.' | b'_' | b'-'))
}

/// `nsid`, as `isValidNsid` (the regex form) accepts it: at least three
/// segments separated by `.`, each 1 to 63 bytes. The first segment starts
/// with a letter, the middle ones with a letter or digit; both end with one,
/// and may contain `-`. The last segment is a letter, then letters and
/// digits.
///
/// One pass over the bytes, with no splitting: Kani proves it never panics
/// in about a minute, where a version that split the string into segments
/// took hours (`proofs/syntax.rs`).
pub fn is_valid_nsid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() > 253 + 1 + 63 || b.len() < 5 {
        return false;
    }
    let last = b.iter().filter(|&&c| c == b'.').count();
    if last < 2 {
        return false;
    }
    // The current segment, its length so far, and the byte before this one.
    let (mut seg, mut len, mut prev) = (0, 0, b'.');
    for &c in b {
        if c == b'.' {
            // The segment ends: it must be non-empty and end in a letter or digit.
            if len == 0 || !prev.is_ascii_alphanumeric() {
                return false;
            }
            seg += 1;
            len = 0;
        } else {
            let ok = match (len, seg == 0 || seg == last) {
                (0, true) => c.is_ascii_alphabetic(),
                (0, false) => c.is_ascii_alphanumeric(),
                _ if seg == last => c.is_ascii_alphanumeric(),
                _ => c.is_ascii_alphanumeric() || c == b'-',
            };
            len += 1;
            if !ok || len > 63 {
                return false;
            }
        }
        prev = c;
    }
    // The last segment is letters and digits, so it ends in one.
    len > 0
}

/// `record-key`: `^[a-zA-Z0-9_~.:-]{1,512}$`, and not `.` or `..`.
pub fn is_valid_record_key(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 512
        && b != b"."
        && b != b".."
        && b
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'~' | b'.' | b':' | b'-'))
}

/// `tid`: `^[234567abcdefghij][234567abcdefghijklmnopqrstuvwxyz]{12}$`.
pub fn is_valid_tid(s: &str) -> bool {
    crate::tid::Tid::parse(s).is_some()
}

/// A floating calendar date, `YYYY-MM-DD` (SPEC §4.2).
///
/// The lexicon only bounds the length, so attodo pins the rest down here: ASCII
/// digits, a month of 01–12 and a day that exists in that month of the
/// proleptic Gregorian calendar. Every implementation must agree on this,
/// because a register whose value fails validation is dropped (§5.5).
pub fn parse_local_date(s: &str) -> Option<LocalDate> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = digits(&b[0..4])?;
    let month = digits(&b[5..7])?;
    let day = digits(&b[8..10])?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some(LocalDate { year: year as u16, month: month as u8, day: day as u8 })
}

/// A floating wall-clock time, `HH:MM`, 24-hour.
pub fn parse_local_time(s: &str) -> Option<(u8, u8)> {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return None;
    }
    let h = digits(&b[0..2])?;
    let m = digits(&b[3..5])?;
    (h < 24 && m < 60).then_some((h as u8, m as u8))
}

fn digits(b: &[u8]) -> Option<u32> {
    let mut n: u32 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + u32::from(c - b'0');
    }
    Some(n)
}

pub fn is_leap_year(y: u32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// A floating calendar date. Orders chronologically.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl LocalDate {
    pub fn new(year: u16, month: u8, day: u8) -> Option<LocalDate> {
        parse_local_date(&format!("{year:04}-{month:02}-{day:02}"))
    }

    /// Days since 1970-01-01 (negative before it).
    pub fn days_from_epoch(self) -> i64 {
        days_from_civil(i64::from(self.year), i64::from(self.month), i64::from(self.day))
    }

    pub fn from_days(days: i64) -> Option<LocalDate> {
        let (y, m, d) = civil_from_days(days);
        if !(0..=9999).contains(&y) {
            return None;
        }
        Some(LocalDate { year: y as u16, month: m as u8, day: d as u8 })
    }

    pub fn add_days(self, n: i64) -> Option<LocalDate> {
        LocalDate::from_days(self.days_from_epoch().checked_add(n)?)
    }
}

impl fmt::Display for LocalDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Howard Hinnant's `days_from_civil`, valid for every year this crate accepts
/// (0..=10000), with `m` in 1..=12 and any `d` (out-of-range days roll over, as
/// JavaScript's `Date` does).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `at:space/{authority}/{spaceType}/{skey}` (SpaceRef in `@atproto/syntax`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceRef {
    pub authority: String,
    pub space_type: String,
    pub skey: String,
}

impl SpaceRef {
    pub fn new(authority: &str, space_type: &str, skey: &str) -> Option<SpaceRef> {
        (is_valid_did(authority) && is_valid_nsid(space_type) && is_valid_record_key(skey)).then(
            || SpaceRef {
                authority: authority.to_owned(),
                space_type: space_type.to_owned(),
                skey: skey.to_owned(),
            },
        )
    }

    /// Parses the three-part form only: a URI naming a record is not a space ref.
    pub fn parse(s: &str) -> Option<SpaceRef> {
        let rest = s.strip_prefix("at:space/")?;
        let mut parts = rest.split('/');
        let (a, t, k) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        SpaceRef::new(a, t, k)
    }
}

impl fmt::Display for SpaceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at:space/{}/{}/{}", self.authority, self.space_type, self.skey)
    }
}

/// Number of extended grapheme clusters, for lexicon `maxGraphemes`.
///
/// Implementations on different Unicode versions can disagree on a few
/// sequences; see VERIFICATION.md ("Grapheme limits").
pub fn grapheme_len(s: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    s.graphemes(true).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every date from 0000-01-01 to 9999-12-31, in calendar order: each is
    /// one day after the one before, by `days_from_epoch` and by the derived
    /// order, so the two orders agree on every pair (by transitivity). This
    /// is the exhaustive form of `proofs/syntax.rs`'s
    /// `local_date_order_is_chronological`, which takes Kani 15 minutes.
    #[test]
    fn local_date_order_is_chronological_everywhere() {
        let mut prev: Option<LocalDate> = None;
        let mut count = 0u32;
        for year in 0..=9999u32 {
            for month in 1..=12u32 {
                for day in 1..=days_in_month(year, month) {
                    let d = LocalDate { year: year as u16, month: month as u8, day: day as u8 };
                    if let Some(p) = prev {
                        assert!(p < d, "{p} < {d}");
                        assert_eq!(p.days_from_epoch() + 1, d.days_from_epoch(), "{p} then {d}");
                    }
                    assert_eq!(LocalDate::from_days(d.days_from_epoch()), Some(d));
                    prev = Some(d);
                    count += 1;
                }
            }
        }
        assert_eq!(count, 3_652_425);
    }

    /// The earlier, segment-splitting form of `is_valid_nsid`.
    fn nsid_by_segments(s: &str) -> bool {
        let b = s.as_bytes();
        if b.len() > 253 + 1 + 63 || b.len() < 5 {
            return false;
        }
        // Counted rather than collected: no allocation, so the Kani harness
        // needs no bound on `Vec` growth.
        let last = b.iter().filter(|&&c| c == b'.').count();
        if last < 2 {
            return false;
        }
        for (i, seg) in b.split(|&c| c == b'.').enumerate() {
            if seg.is_empty() || seg.len() > 63 {
                return false;
            }
            let first = seg[0];
            let end = seg[seg.len() - 1];
            if i == 0 {
                if !first.is_ascii_alphabetic() || !end.is_ascii_alphanumeric() {
                    return false;
                }
                if !seg.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'-') {
                    return false;
                }
            } else if i == last {
                if !first.is_ascii_alphabetic() || !seg.iter().all(|c| c.is_ascii_alphanumeric()) {
                    return false;
                }
            } else if !first.is_ascii_alphanumeric()
                || !end.is_ascii_alphanumeric()
                || !seg.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'-')
            {
                return false;
            }
        }
        true
    }

    /// The one-pass validator agrees with the segment-splitting one on every
    /// string of up to 8 bytes over an alphabet of each kind of byte the rules
    /// distinguish (lower and upper case, digits, `-`, `.`, and one that's
    /// never allowed), and on random longer ones around the 63-byte limit.
    #[test]
    fn nsid_one_pass_agrees_with_segments() {
        let alphabet = b"aZ1-._";
        let mut buf = Vec::new();
        let mut checked = 0u32;
        for len in 0..=8u32 {
            for mut i in 0..alphabet.len().pow(len) {
                buf.clear();
                for _ in 0..len {
                    buf.push(alphabet[i % alphabet.len()]);
                    i /= alphabet.len();
                }
                let s = std::str::from_utf8(&buf).unwrap();
                assert_eq!(is_valid_nsid(s), nsid_by_segments(s), "{s:?}");
                checked += 1;
            }
        }
        assert_eq!(checked, 2_015_539);
        let mut x: u64 = 7;
        for _ in 0..200_000 {
            buf.clear();
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let segs = 2 + (x >> 60) as usize % 3;
            for k in 0..segs {
                if k > 0 {
                    buf.push(b'.');
                }
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let n = 60 + (x >> 59) as usize % 6;
                for _ in 0..n {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    buf.push(b"abc1-"[(x >> 61) as usize % 5]);
                }
            }
            let s = std::str::from_utf8(&buf).unwrap();
            assert_eq!(is_valid_nsid(s), nsid_by_segments(s), "{s:?}");
        }
    }

    #[test]
    fn local_dates() {
        assert!(parse_local_date("2024-02-29").is_some());
        assert!(parse_local_date("2023-02-29").is_none());
        assert!(parse_local_date("2026-04-31").is_none());
        assert!(parse_local_date("2026-12-00").is_none());
        assert!(parse_local_date("2026-13-01").is_none());
        assert!(parse_local_date("2026-1-01").is_none());
        assert!(parse_local_date("+026-01-01").is_none());
        assert!(parse_local_date("0000-01-01").is_some());
        let d = parse_local_date("2026-12-05").unwrap();
        assert_eq!(d.to_string(), "2026-12-05");
        assert_eq!(LocalDate::from_days(d.days_from_epoch()), Some(d));
        assert_eq!(parse_local_date("1970-01-01").unwrap().days_from_epoch(), 0);
    }

    #[test]
    fn local_times() {
        assert_eq!(parse_local_time("09:30"), Some((9, 30)));
        assert_eq!(parse_local_time("23:59"), Some((23, 59)));
        assert_eq!(parse_local_time("24:00"), None);
        assert_eq!(parse_local_time("9:30"), None);
        assert_eq!(parse_local_time("09:60"), None);
    }

    #[test]
    fn space_refs() {
        let s = "at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22";
        assert_eq!(SpaceRef::parse(s).unwrap().to_string(), s);
        assert!(SpaceRef::parse("at:space/did:plc:abc/at.todos.sharedSpace").is_none());
        assert!(SpaceRef::parse(&format!("{s}/did:plc:x/at.todos.item/abc")).is_none());
        assert!(SpaceRef::parse("at://did:plc:abc/at.todos.sharedSpace/x").is_none());
    }
}
