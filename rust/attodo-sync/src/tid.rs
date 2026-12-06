//! TIDs: the clocks of registers (SPEC §5.2), and the revisions of repos.
//!
//! A TID is 13 characters of base32-sortable. Every string the atproto TID
//! regex accepts (`^[234567abcdefghij][234567abcdefghijklmnopqrstuvwxyz]{12}$`)
//! decodes to exactly one `u64` and back (proved in `proofs/tid.rs`), and the
//! encoding preserves order, so comparing TIDs as strings, as the spec says, is
//! the same as comparing these integers.
//!
//! Layout: `timestamp_micros << 10 | clock_id`. atproto requires the top bit to
//! be zero, but the regex (which is what validators check) admits it, so this
//! type covers the full `u64` range and readers accept whatever the regex
//! accepts.

use std::fmt;

const ALPHABET: &[u8; 32] = b"234567abcdefghijklmnopqrstuvwxyz";
pub const TID_LEN: usize = 13;
/// Number of distinct device clock ids (10 bits).
pub const CLOCK_IDS: u16 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Tid(pub u64);

/// Index of `c` in [`ALPHABET`], if it is in it.
#[inline]
fn sym(c: u8) -> Option<u64> {
    match c {
        b'2'..=b'7' => Some(u64::from(c - b'2')),
        b'a'..=b'z' => Some(u64::from(c - b'a') + 6),
        _ => None,
    }
}

impl Tid {
    pub const MAX: Tid = Tid(u64::MAX);

    /// `timestamp_micros` must fit in 54 bits and `clock_id` in 10.
    pub fn new(timestamp_micros: u64, clock_id: u16) -> Option<Tid> {
        if timestamp_micros >> 54 != 0 || clock_id >= CLOCK_IDS {
            return None;
        }
        Some(Tid(timestamp_micros << 10 | u64::from(clock_id)))
    }

    pub fn timestamp_micros(self) -> u64 {
        self.0 >> 10
    }

    pub fn clock_id(self) -> u16 {
        (self.0 & 0x3ff) as u16
    }

    /// Strict parse: exactly the strings the atproto TID regex accepts.
    pub fn parse(s: &str) -> Option<Tid> {
        Tid::parse_bytes(s.as_bytes())
    }

    pub fn parse_bytes(b: &[u8]) -> Option<Tid> {
        if b.len() != TID_LEN {
            return None;
        }
        let first = sym(b[0])?;
        if first > 15 {
            return None;
        }
        let mut v = first;
        let mut i = 1;
        while i < TID_LEN {
            v = v << 5 | sym(b[i])?;
            i += 1;
        }
        Some(Tid(v))
    }

    pub fn encode(self) -> [u8; TID_LEN] {
        let mut out = [0u8; TID_LEN];
        let mut i = 0;
        while i < TID_LEN {
            let shift = 5 * (TID_LEN - 1 - i);
            out[i] = ALPHABET[((self.0 >> shift) & 31) as usize];
            i += 1;
        }
        out
    }

    pub fn successor(self) -> Option<Tid> {
        self.0.checked_add(1).map(Tid)
    }
}

impl fmt::Display for Tid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = self.encode();
        // ALPHABET is ASCII, so this cannot fail.
        f.write_str(std::str::from_utf8(&bytes).map_err(|_| fmt::Error)?)
    }
}

/// No clock can be made greater than the one seen: someone wrote a TID at (or
/// next to) the very top of the range. The register can no longer be changed.
/// See VERIFICATION.md ("Clock poisoning").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockExhausted;

/// The clock for a new write (SPEC §5.2):
///
/// ```text
/// nextClock(seen) = makeTid( max(nowMicros(), timestampMicros(seen) + 1), deviceClockId )
/// ```
///
/// `seen` is the greatest clock the writer has seen for the register on that
/// object, from any author. The result is strictly greater than `seen`, and its
/// timestamp is at least `now_micros` (proved in `proofs/tid.rs`).
pub fn next_clock(seen: Option<Tid>, now_micros: u64, clock_id: u16) -> Result<Tid, ClockExhausted> {
    let floor = match seen {
        Some(t) => t.timestamp_micros().checked_add(1).ok_or(ClockExhausted)?,
        None => 0,
    };
    let ts = now_micros.max(floor);
    Tid::new(ts, clock_id % CLOCK_IDS).ok_or(ClockExhausted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_known_values() {
        let t = Tid::new(1_733_400_000_000_000, 0).unwrap();
        assert_eq!(t.to_string(), "3lckmlo3w2222");
        assert_eq!(Tid::parse("3lckmlo3w2222"), Some(t));
        assert_eq!(Tid::parse("jzzzzzzzzzzzz"), Some(Tid(u64::MAX)));
        assert_eq!(Tid::parse("kzzzzzzzzzzzz"), None);
        assert_eq!(Tid::parse("2222222222222"), Some(Tid(0)));
    }

    #[test]
    fn next_clock_rules() {
        let seen = Tid::new(100, 5).unwrap();
        // Device clock behind: bump past seen.
        let c = next_clock(Some(seen), 50, 7).unwrap();
        assert_eq!((c.timestamp_micros(), c.clock_id()), (101, 7));
        assert!(c > seen);
        // Device clock ahead: use it.
        let c = next_clock(Some(seen), 500, 7).unwrap();
        assert_eq!(c.timestamp_micros(), 500);
        // Exhausted.
        assert_eq!(next_clock(Some(Tid::MAX), 0, 0), Err(ClockExhausted));
    }
}
