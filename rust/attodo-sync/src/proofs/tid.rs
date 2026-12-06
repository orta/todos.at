//! TIDs (SPEC §5.2): the string form is a bijection with `u64` that preserves
//! order, and `nextClock` always moves forward.

use crate::tid::{next_clock, ClockExhausted, Tid, CLOCK_IDS, TID_LEN};

const ALPHABET: &[u8] = b"234567abcdefghijklmnopqrstuvwxyz";

fn in_alphabet(c: u8, first: bool) -> bool {
    let n = if first { 16 } else { 32 };
    let mut i = 0;
    while i < n {
        if ALPHABET[i] == c {
            return true;
        }
        i += 1;
    }
    false
}

/// Every `u64` encodes to a string that parses back to it.
#[kani::proof]
fn encode_then_parse_is_identity() {
    let t = Tid(kani::any());
    assert_eq!(Tid::parse_bytes(&t.encode()), Some(t));
}

/// Parsing accepts exactly the strings the atproto TID regex accepts,
/// `^[234567abcdefghij][234567abcdefghijklmnopqrstuvwxyz]{12}$`, and each one
/// is the encoding of what it parses to: so there is one string per value.
#[kani::proof]
#[kani::unwind(33)]
fn parse_accepts_exactly_the_regex() {
    let b: [u8; TID_LEN] = kani::any();
    let mut regex = in_alphabet(b[0], true);
    let mut i = 1;
    while i < TID_LEN {
        regex &= in_alphabet(b[i], false);
        i += 1;
    }
    match Tid::parse_bytes(&b) {
        Some(t) => {
            assert!(regex);
            assert_eq!(t.encode(), b);
        }
        None => {
            assert!(!regex);
        }
    }
}

/// Other lengths are rejected.
#[kani::proof]
fn parse_rejects_other_lengths() {
    let b: [u8; 14] = kani::any();
    let n: usize = kani::any_where(|n: &usize| *n <= 14 && *n != TID_LEN);
    assert!(Tid::parse_bytes(&b[..n]).is_none());
}

/// Comparing encodings byte by byte (that is, as strings, which is what the
/// spec says to do) is the same as comparing the integers.
#[kani::proof]
fn encoding_preserves_order() {
    let a = Tid(kani::any());
    let b = Tid(kani::any());
    assert_eq!(a.encode().cmp(&b.encode()), a.cmp(&b));
}

/// `nextClock` is strictly greater than what was seen, is no earlier than
/// now, carries the device's clock id, and fails only when no such TID
/// exists (the 54-bit timestamp would overflow).
#[kani::proof]
fn next_clock_moves_forward() {
    let seen: Option<Tid> = if kani::any() { Some(Tid(kani::any())) } else { None };
    let now: u64 = kani::any();
    let id: u16 = kani::any();
    let floor = seen.map(|s| u128::from(s.timestamp_micros()) + 1).unwrap_or(0);
    let want = u128::from(now).max(floor);
    match next_clock(seen, now, id) {
        Ok(t) => {
            if let Some(s) = seen {
                assert!(t > s);
            }
            assert!(t.timestamp_micros() >= now);
            assert_eq!(u128::from(t.timestamp_micros()), want);
            assert_eq!(t.clock_id(), id % CLOCK_IDS);
        }
        Err(ClockExhausted) => {
            assert!(want >= 1 << 54);
        }
    }
}

/// An edit made after seeing another always wins over it, whatever the two
/// devices' clocks say: `nextClock(seen) > seen` for the greatest seen.
#[kani::proof]
fn causality() {
    let a = Tid(kani::any());
    let b = Tid(kani::any());
    let seen = a.max(b);
    if let Ok(t) = next_clock(Some(seen), kani::any(), kani::any()) {
        assert!(t > a && t > b);
    }
}
