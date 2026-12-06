//! DRISL integer and length heads: the shortest form, and decodable. The
//! last-writer-wins tie-break compares values by their encoding, so it relies
//! on the encoding being canonical and injective.

use crate::value::{encode_integer, head, MAX_SAFE_INTEGER};

/// A reference decoder for one head.
fn decode_head(b: &[u8]) -> Option<(u8, u64, usize)> {
    let first = *b.first()?;
    let (major, info) = (first >> 5, first & 31);
    let (n, len) = match info {
        0..=23 => (u64::from(info), 1),
        24 => (u64::from(*b.get(1)?), 2),
        25 => (u64::from(u16::from_be_bytes([*b.get(1)?, *b.get(2)?])), 3),
        26 => (u64::from(u32::from_be_bytes([*b.get(1)?, *b.get(2)?, *b.get(3)?, *b.get(4)?])), 5),
        27 => {
            let mut x = [0u8; 8];
            for (i, y) in x.iter_mut().enumerate() {
                *y = *b.get(1 + i)?;
            }
            (u64::from_be_bytes(x), 9)
        }
        _ => return None,
    };
    Some((major, n, len))
}

fn shortest(n: u64) -> usize {
    if n < 24 {
        1
    } else if n <= 0xff {
        2
    } else if n <= 0xffff {
        3
    } else if n <= 0xffff_ffff {
        5
    } else {
        9
    }
}

#[kani::proof]
fn heads_are_shortest_and_decode() {
    let major: u8 = kani::any_where(|m: &u8| *m < 8);
    let n: u64 = kani::any();
    let mut out = Vec::new();
    head(major, n, &mut out);
    assert_eq!(out.len(), shortest(n));
    assert_eq!(decode_head(&out), Some((major, n, out.len())));
}

/// Integers: major type 0 for `n >= 0`, 1 with `-1 - n` otherwise, in the
/// shortest form. The integer can be read back from its encoding, so
/// distinct integers have distinct encodings.
#[kani::proof]
fn integers_encode_canonically() {
    let i: i64 = kani::any_where(|i: &i64| i.unsigned_abs() <= MAX_SAFE_INTEGER as u64);
    let mut a = Vec::new();
    encode_integer(i, &mut a);
    let (major, n, len) = decode_head(&a).unwrap();
    assert_eq!(len, a.len());
    let back = if major == 0 { n as i64 } else { -1 - n as i64 };
    assert!(major <= 1);
    assert_eq!(back, i);
}
