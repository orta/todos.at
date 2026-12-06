//! The register order (SPEC §5.3 as this crate implements it) and adoption
//! (§5.7).
//!
//! The claim is that `lww_cmp` is a total order on entries, equal only for
//! equal entries, and independent of who holds them. Then `lww_max` is a
//! semilattice join (commutative, associative, idempotent), so the merge and
//! the join of own copies don't depend on order, and adoption keeps the winner.
//!
//! **How.** One lemma, proved on the real code for every pair of entries in
//! the domain below: `lww_cmp` compares entries exactly as the standard
//! library compares the key `(clock, value encoded as DRISL)` (`None` for a
//! clear), and two entries have the same key only if they are equal. The
//! key's order is the standard lexicographic order on `(u64, Option<Vec<u8>>)`,
//! a total order. Pulling a total order back along an injective map gives a
//! total order, so `lww_cmp` is one, and equal only for equal entries. The
//! semilattice laws of `lww_max`, which is defined from `lww_cmp`, follow, and
//! the harnesses below also check them directly. Adoption keeping the winner
//! follows from the lemma too, and is checked exhaustively by the unit test
//! `overlay::tests::adoption_keeps_the_winner_however_the_entries_compare`:
//! a Kani harness for it compared entries through references CBMC couldn't
//! resolve, unrolled the derived equality through `Object`, and didn't
//! finish in 30 minutes.
//!
//! **Why pairs of kinds.** A `Value` whose variant is symbolic makes CBMC
//! unroll the recursive encoder and the derived equality through `Array` and
//! `Object` (a `BTreeMap`) even when the variant can't be one of those, and a
//! harness over two such values ran for over six hours without an answer. So
//! each harness fixes the *kind* of each value and leaves its contents
//! symbolic; the 21 harnesses cover every pair of the six kinds.
//!
//! **Domain.** Clocks: every `u64`. Values: a clear, null, both booleans,
//! every safe integer (every head length from 1 to 9 bytes), ASCII strings of
//! up to two bytes, byte strings of up to two bytes (every byte value).
//! Arrays, objects and links are outside it; their encodings start with a
//! head naming the type and length, like the rest (`proofs/cbor.rs`), and
//! `tests/properties.rs` runs the merge on records containing them.

use crate::overlay::{lww_cmp, lww_max, Entry};
use crate::tid::Tid;
use crate::value::{Value, MAX_SAFE_INTEGER};

fn clear() -> Option<Value> {
    None
}

fn null() -> Option<Value> {
    Some(Value::Null)
}

fn boolean() -> Option<Value> {
    Some(Value::Bool(kani::any()))
}

fn integer() -> Option<Value> {
    Some(Value::Integer(kani::any_where(|i: &i64| i.unsigned_abs() <= MAX_SAFE_INTEGER as u64)))
}

fn some_bytes() -> Vec<u8> {
    let n: usize = kani::any_where(|n: &usize| *n <= 2);
    let mut b = Vec::with_capacity(2);
    for _ in 0..n {
        b.push(kani::any::<u8>());
    }
    b
}

fn string() -> Option<Value> {
    let b = some_bytes();
    kani::assume(b.is_ascii());
    // SAFETY: ASCII is UTF-8. (`String::from_utf8` and `String::push` are
    // correct too, but their UTF-8 handling on symbolic bytes is what makes
    // CBMC slow: tens of gigabytes for this harness.)
    Some(Value::String(unsafe { String::from_utf8_unchecked(b) }))
}

fn bytes() -> Option<Value> {
    Some(Value::Bytes(some_bytes()))
}

fn entry(value: Option<Value>) -> Entry {
    Entry { clock: Tid(kani::any()), value }
}

fn key(e: &Entry) -> (Tid, Option<Vec<u8>>) {
    (e.clock, e.value.as_ref().map(Value::to_cbor))
}

/// The lemma, both ways round.
fn order_is_by_encoding(a: &Entry, b: &Entry) {
    let (ka, kb) = (key(a), key(b));
    assert_eq!(lww_cmp(a, b), ka.cmp(&kb));
    assert_eq!(lww_cmp(b, a), kb.cmp(&ka));
    assert_eq!(ka == kb, a == b);
}

macro_rules! order_by_encoding {
    ($($name:ident = $a:ident, $b:ident;)*) => {$(
        #[kani::proof]
        #[kani::unwind(10)]
        fn $name() {
            order_is_by_encoding(&entry($a()), &entry($b()));
        }
    )*};
}

/// `order_<kind>_<kind>`: the lemma for one pair of kinds.
mod order {
    use super::*;
    order_by_encoding! {
        clear_clear = clear, clear;
        clear_null = clear, null;
        clear_boolean = clear, boolean;
        clear_integer = clear, integer;
        clear_string = clear, string;
        clear_bytes = clear, bytes;
        null_null = null, null;
        null_boolean = null, boolean;
        null_integer = null, integer;
        null_string = null, string;
        null_bytes = null, bytes;
        boolean_boolean = boolean, boolean;
        boolean_integer = boolean, integer;
        boolean_string = boolean, string;
        boolean_bytes = boolean, bytes;
        integer_integer = integer, integer;
        integer_string = integer, string;
        integer_bytes = integer, bytes;
        string_string = string, string;
        string_bytes = string, bytes;
        bytes_bytes = bytes, bytes;
    }
}

/// The laws of `lww_max` checked on the code itself, for three entries whose
/// values are strings (the kind with the most ways to tie: the same length,
/// a prefix, the same first byte). The lemma gives them for every kind.
#[kani::proof]
#[kani::unwind(4)]
fn max_is_a_semilattice_join() {
    let (a, b, c) = (entry(string()), entry(string()), entry(string()));
    assert_eq!(lww_max(&a, &b), lww_max(&b, &a));
    assert_eq!(lww_max(&a, &a), &a);
    assert_eq!(lww_max(lww_max(&a, &b), &c), lww_max(&a, lww_max(&b, &c)));
}

/// Adoption under draft 0's order (SPEC §5.3), `(clock, authorDid)`, with
/// draft 0's adoption rule. Kani finds a counterexample, so this harness is
/// expected to fail: the departed writer's entry wins a clock tie over a
/// third member's on the strength of the departed's DID, the adopter copies
/// it under their own (smaller) DID, and once the departed writer is dropped
/// the third member's value wins instead. (A model of draft 0's rule: there
/// is no code implementing it.)
#[kani::proof]
#[kani::should_panic]
fn spec_tie_break_breaks_adoption() {
    // Authors, in DID order: 0 = me (the adopter), 1 = other, 2 = departed.
    #[derive(Clone, Copy, PartialEq)]
    struct E {
        clock: u8,
        value: u8,
        author: u8,
    }
    fn max(a: Option<E>, b: Option<E>) -> Option<E> {
        match (a, b) {
            (Some(x), Some(y)) => Some(if (x.clock, x.author) >= (y.clock, y.author) { x } else { y }),
            (x, y) => x.or(y),
        }
    }
    let mine = if kani::any() { Some(E { clock: kani::any(), value: kani::any(), author: 0 }) } else { None };
    let other = if kani::any() { Some(E { clock: kani::any(), value: kani::any(), author: 1 }) } else { None };
    let departed = E { clock: kani::any(), value: kani::any(), author: 2 };
    let with = max(max(mine, other), Some(departed)).unwrap();
    // §5.7: if mine.clock[r] is missing or d.clock[r] > mine.clock[r], copy.
    let adopted = match mine {
        Some(m) if departed.clock <= m.clock => Some(m),
        _ => Some(E { author: 0, ..departed }),
    };
    let after = max(adopted, other).unwrap();
    assert!(after.value == with.value && after.clock == with.clock);
}
