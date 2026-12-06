//! The decoders behind lex-json parity (audit finding 10): the safe-integer
//! check, `$bytes`' forgiving base64, and `$link`'s lenient varints. They
//! read text from other people's records, so each must never panic on any
//! input in its domain.
//!
//! The multibase decoders, the encoders they invert and CID reading are
//! checked exhaustively by unit tests in `cid.rs` instead. Kani didn't
//! finish them in half an hour, even with the input's length fixed at zero:
//! CBMC unrolled the loops over the buffers they build to the full unwind
//! bound anyway, and the solver didn't return. The harnesses here finish in
//! seconds to minutes.
//!
//! `safe_integer` is `as_safe_integer` plus an error message, and the
//! harnesses check the latter: formatting a symbolic float is more than the
//! solver can finish.

use crate::cid::{read_varint, read_varint_lenient};
use crate::value::{as_safe_integer, decode_base64, MAX_SAFE_INTEGER};

/// Up to `N` arbitrary bytes.
fn any_bytes<const N: usize>() -> ([u8; N], usize) {
    let b: [u8; N] = kani::any();
    let n: usize = kani::any_where(|n: &usize| *n <= N);
    (b, n)
}

/// JSON integers are numbers to JavaScript: exactly the safe range passes,
/// and the most negative `i64` doesn't overflow on the way (audit finding 8).
#[kani::proof]
fn safe_integers_are_exactly_the_safe_range() {
    let i: i64 = kani::any();
    let r = as_safe_integer(&serde_json::Number::from(i));
    assert_eq!(r.is_some(), (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&i));
    if let Some(v) = r {
        assert_eq!(v, i);
    }
    let u: u64 = kani::any();
    assert_eq!(as_safe_integer(&serde_json::Number::from(u)).is_some(), u <= MAX_SAFE_INTEGER as u64);
}

/// `1.0`, `1e3` and `-0.0` are integers to `JSON.parse`; `0.5`, `2^53` and
/// beyond aren't safe.
#[kani::proof]
fn integral_floats_are_their_integers() {
    let f: f64 = kani::any();
    let Some(n) = serde_json::Number::from_f64(f) else { return };
    match as_safe_integer(&n) {
        Some(i) => {
            assert!(i.unsigned_abs() <= MAX_SAFE_INTEGER as u64);
            assert!(i as f64 == f);
        }
        None => {
            assert!(f.fract() != 0.0 || f.abs() > MAX_SAFE_INTEGER as f64);
        }
    }
}

/// The lenient reader never panics, never returns more than `2^53 - 1`, and
/// on a minimal encoding agrees with the strict one, stopping at the same
/// byte.
#[kani::proof]
#[kani::unwind(11)]
fn lenient_varints_are_bounded_and_agree_with_strict() {
    let (b, n) = any_bytes::<10>();
    let (mut i, mut j) = (0, 0);
    let lenient = read_varint_lenient(&b[..n], &mut i);
    if let Some(v) = lenient {
        assert!(v <= MAX_SAFE_INTEGER as u64);
        assert!(i <= n);
    }
    if let Some(v) = read_varint(&b[..n], &mut j) {
        if v <= MAX_SAFE_INTEGER as u64 {
            assert_eq!(lenient, Some(v));
            assert_eq!(i, j);
        }
    }
}

/// Any short string, valid UTF-8 or not ASCII at all.
#[kani::proof]
#[kani::unwind(10)]
fn base64_decoding_never_panics() {
    let (b, n) = any_bytes::<8>();
    if let Ok(s) = std::str::from_utf8(&b[..n]) {
        let _ = decode_base64(s);
    }
}
