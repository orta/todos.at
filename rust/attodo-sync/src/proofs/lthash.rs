//! LtHash lane arithmetic: adding then removing an element restores the
//! state, and the order of additions doesn't matter, so a repo's hash depends
//! only on its set of records. Lanes are independent, so four symbolic lanes
//! stand for all 1024.

use crate::lthash::{add_lanes, sub_lanes};

#[kani::proof]
fn remove_inverts_add() {
    let s: [u16; 4] = kani::any();
    let e: [u16; 4] = kani::any();
    let mut x = s;
    add_lanes(&mut x, &e);
    sub_lanes(&mut x, &e);
    assert_eq!(x, s);
}

#[kani::proof]
fn additions_commute() {
    let s: [u16; 4] = kani::any();
    let a: [u16; 4] = kani::any();
    let b: [u16; 4] = kani::any();
    let (mut x, mut y) = (s, s);
    add_lanes(&mut x, &a);
    add_lanes(&mut x, &b);
    add_lanes(&mut y, &b);
    add_lanes(&mut y, &a);
    assert_eq!(x, y);
}
