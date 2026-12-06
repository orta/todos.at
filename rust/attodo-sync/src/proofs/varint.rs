//! Unsigned varints, as used in CIDs: reading inverts writing, and reading
//! accepts only the minimal encoding, so a CID's bytes are canonical.

use crate::cid::{read_varint, write_varint};

#[kani::proof]
#[kani::unwind(11)]
fn read_inverts_write() {
    let v: u64 = kani::any_where(|v: &u64| *v < 1 << 63);
    let mut out = Vec::new();
    write_varint(v, &mut out);
    let mut i = 0;
    assert_eq!(read_varint(&out, &mut i), Some(v));
    assert_eq!(i, out.len());
}

#[kani::proof]
#[kani::unwind(11)]
fn read_accepts_only_minimal_encodings() {
    let b: [u8; 10] = kani::any();
    let mut i = 0;
    if let Some(v) = read_varint(&b, &mut i) {
        let mut out = Vec::new();
        write_varint(v, &mut out);
        assert_eq!(&b[..i], &out[..]);
    }
}
