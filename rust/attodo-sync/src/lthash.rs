//! LtHash: the homomorphic set hash that space repo commits are built on
//! (`@atproto/space`, `lthash.ts`).
//!
//! Each element expands with BLAKE3 in XOF mode to 1024 little-endian `u16`
//! lanes, which are added to (or subtracted from) the state mod 2^16. The state
//! therefore depends only on the multiset of elements, not on the order they
//! were added in. A repo commit's `data` is SHA-256 of the 2048-byte state.

use crate::cid::Cid;
use sha2::{Digest, Sha256};

pub const LANES: usize = 1024;
pub const STATE_BYTES: usize = LANES * 2;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct LtHash {
    lanes: Box<[u16; LANES]>,
}

impl std::fmt::Debug for LtHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LtHash({})", hex(&self.digest()[..8]))
    }
}

impl Default for LtHash {
    fn default() -> Self {
        LtHash { lanes: Box::new([0; LANES]) }
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The element a record contributes: `{collection}/{rkey}/{cid}`.
pub fn element(collection: &str, rkey: &str, cid: &Cid) -> String {
    format!("{collection}/{rkey}/{cid}")
}

fn expand(element: &str) -> [u16; LANES] {
    let mut bytes = [0u8; STATE_BYTES];
    let mut hasher = blake3::Hasher::new();
    hasher.update(element.as_bytes());
    hasher.finalize_xof().fill(&mut bytes);
    let mut lanes = [0u16; LANES];
    for (i, lane) in lanes.iter_mut().enumerate() {
        *lane = u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]);
    }
    lanes
}

/// Lane-wise `a += b` mod 2^16.
pub fn add_lanes(a: &mut [u16], b: &[u16]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x = x.wrapping_add(*y);
    }
}

/// Lane-wise `a -= b` mod 2^16.
pub fn sub_lanes(a: &mut [u16], b: &[u16]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x = x.wrapping_sub(*y);
    }
}

impl LtHash {
    pub fn new() -> LtHash {
        LtHash::default()
    }

    pub fn from_state(state: &[u8]) -> Option<LtHash> {
        if state.len() != STATE_BYTES {
            return None;
        }
        let mut h = LtHash::new();
        for (i, lane) in h.lanes.iter_mut().enumerate() {
            *lane = u16::from_le_bytes([state[2 * i], state[2 * i + 1]]);
        }
        Some(h)
    }

    pub fn add(&mut self, element: &str) -> &mut Self {
        add_lanes(&mut self.lanes[..], &expand(element));
        self
    }

    pub fn remove(&mut self, element: &str) -> &mut Self {
        sub_lanes(&mut self.lanes[..], &expand(element));
        self
    }

    pub fn add_record(&mut self, collection: &str, rkey: &str, cid: &Cid) {
        self.add(&element(collection, rkey, cid));
    }

    pub fn remove_record(&mut self, collection: &str, rkey: &str, cid: &Cid) {
        self.remove(&element(collection, rkey, cid));
    }

    pub fn state(&self) -> Vec<u8> {
        self.lanes.iter().flat_map(|l| l.to_le_bytes()).collect()
    }

    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.state()).into()
    }

    pub fn is_empty(&self) -> bool {
        self.lanes.iter().all(|&l| l == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_digest() {
        // From @atproto/space lthash.test.ts.
        let mut h = LtHash::new();
        h.add("one").add("two");
        assert_eq!(hex(&h.digest()), "ae05cb6d224379d9710c290c8529945c5b0e0fde9ead30b9699057ce701c63e7");
    }

    #[test]
    fn add_remove_is_identity_and_order_free() {
        let mut a = LtHash::new();
        a.add("a").add("b").remove("a");
        let mut b = LtHash::new();
        b.add("b");
        assert_eq!(a, b);
        let mut c = LtHash::new();
        c.add("a").add("a").remove("a");
        assert_eq!(c.state(), { let mut d = LtHash::new(); d.add("a"); d.state() });
    }
}
