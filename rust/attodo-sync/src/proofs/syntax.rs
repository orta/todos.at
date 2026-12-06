//! Calendar arithmetic and string validators.
//!
//! The date functions turn `createdAt`, `deleted.at` and floating dates into
//! numbers that get compared, so they must be exact: a bijection between
//! valid dates and a run of consecutive day numbers, with out-of-range days
//! rolling over the way JavaScript's `Date` does. The validators decide
//! whether a register is dropped (§5.5), so they must never panic.

use crate::datetime::parse_datetime_ms;
use crate::syntax::{
    civil_from_days, LocalDate, days_from_civil, days_in_month, is_valid_did, is_valid_nsid, is_valid_record_key,
    parse_local_date,
};

fn any_valid_date(max_year: i64) -> (i64, i64, i64) {
    let y: i64 = kani::any_where(|y: &i64| (0..=max_year).contains(y));
    let m: i64 = kani::any_where(|m: &i64| (1..=12).contains(m));
    let d: i64 = kani::any_where(|d: &i64| *d >= 1 && *d <= i64::from(days_in_month(y as u32, m as u32)));
    (y, m, d)
}

fn next_day((y, m, d): (i64, i64, i64)) -> (i64, i64, i64) {
    if d < i64::from(days_in_month(y as u32, m as u32)) {
        (y, m, d + 1)
    } else if m < 12 {
        (y, m + 1, 1)
    } else {
        (y + 1, 1, 1)
    }
}

/// Day numbers and dates convert back and forth exactly, for every year
/// attodo accepts.
#[kani::proof]
fn civil_round_trip() {
    let (y, m, d) = any_valid_date(10_000);
    assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
}

/// The day after a date is numbered one more: no gaps and no repeats.
#[kani::proof]
fn consecutive_days_are_consecutive_numbers() {
    let date = any_valid_date(9_999);
    let (y, m, d) = date;
    let (ny, nm, nd) = next_day(date);
    assert_eq!(days_from_civil(ny, nm, nd), days_from_civil(y, m, d) + 1);
}

/// `LocalDate`'s derived (year, month, day) order is the order of day
/// numbers, for every pair of real dates: dates compare chronologically.
/// About 15 minutes; `syntax.rs` also checks every date in turn, in
/// `local_date_order_is_chronological_everywhere`, in a second.
#[kani::proof]
fn local_date_order_is_chronological() {
    let (ay, am, ad) = any_valid_date(9_999);
    let (by, bm, bd) = any_valid_date(9_999);
    let a = LocalDate { year: ay as u16, month: am as u8, day: ad as u8 };
    let b = LocalDate { year: by as u16, month: bm as u8, day: bd as u8 };
    assert_eq!(a.cmp(&b), a.days_from_epoch().cmp(&b.days_from_epoch()));
}

/// A day past the end of the month is that many days into the next month, as
/// JavaScript's `Date` (and so `@atproto/syntax`) reads `2024-02-30`.
#[kani::proof]
fn day_overflow_rolls_over() {
    let y: i64 = kani::any_where(|y: &i64| (0..=9_999).contains(y));
    let m: i64 = kani::any_where(|m: &i64| (1..=12).contains(m));
    let dim = i64::from(days_in_month(y as u32, m as u32));
    let d: i64 = kani::any_where(|d: &i64| *d > dim && *d <= 31);
    let (ny, nm) = if m < 12 { (y, m + 1) } else { (y + 1, 1) };
    assert_eq!(days_from_civil(y, m, d), days_from_civil(ny, nm, d - dim));
}

/// Whatever ten bytes it is given, the date parser doesn't panic, and what
/// it accepts is a date that exists.
#[kani::proof]
#[kani::unwind(11)]
fn local_dates_are_real_dates() {
    let b: [u8; 10] = kani::any();
    kani::assume(b.iter().all(|c| c.is_ascii()));
    let s = std::str::from_utf8(&b).unwrap();
    if let Some(d) = parse_local_date(s) {
        assert!((1..=12).contains(&d.month));
        assert!(d.day >= 1 && u32::from(d.day) <= days_in_month(u32::from(d.year), u32::from(d.month)));
        assert_eq!(civil_from_days(d.days_from_epoch()), (i64::from(d.year), i64::from(d.month), i64::from(d.day)));
    }
}

/// The datetime parser never panics or overflows, on any input up to 30
/// bytes (which covers every accepted shape: the fixed part is 20 bytes, an
/// offset adds 5, and longer fractions only repeat the digit loop), and what
/// it accepts lies in years 0000–9999.
#[kani::proof]
#[kani::unwind(32)]
fn datetimes_never_panic() {
    let b: [u8; 30] = kani::any();
    let n: usize = kani::any_where(|n: &usize| *n <= 30);
    if let Some(ms) = parse_datetime_ms(&b[..n]) {
        let lo = days_from_civil(0, 1, 1) * 86_400_000;
        let hi = days_from_civil(10_000, 1, 1) * 86_400_000;
        assert!(lo <= ms && ms < hi);
    }
}

fn any_ascii<const N: usize>() -> ([u8; N], usize) {
    let b: [u8; N] = kani::any();
    kani::assume(b.iter().all(|c| c.is_ascii()));
    let n: usize = kani::any_where(|n: &usize| *n <= N);
    (b, n)
}

#[kani::proof]
#[kani::unwind(14)]
fn did_validator_never_panics() {
    let (b, n) = any_ascii::<12>();
    let _ = is_valid_did(std::str::from_utf8(&b[..n]).unwrap());
}

#[kani::proof]
#[kani::unwind(14)]
fn nsid_validator_never_panics() {
    let (b, n) = any_ascii::<12>();
    let _ = is_valid_nsid(std::str::from_utf8(&b[..n]).unwrap());
}

#[kani::proof]
#[kani::unwind(14)]
fn record_key_validator_never_panics() {
    let (b, n) = any_ascii::<12>();
    let ok = is_valid_record_key(std::str::from_utf8(&b[..n]).unwrap());
    // "." and ".." are never record keys.
    if n <= 2 && b[..n].iter().all(|c| *c == b'.') {
        assert!(!ok);
    }
}
