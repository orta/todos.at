//! CIDs: content identifiers of records (`dag-cbor`, SHA-256, CIDv1), and
//! the CID strings `$link` may hold, read as `multiformats` reads them.

use sha2::{Digest, Sha256};
use std::fmt;

pub const DAG_CBOR: u64 = 0x71;
pub const SHA2_256: u64 = 0x12;
/// `@atproto/lex-data` refuses CID strings longer than this.
pub const MAX_CID_STRING_LENGTH: usize = 128;

/// A CID, held as the binary form it encodes to (a CIDv0 as its bare multihash).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cid {
    bytes: Vec<u8>,
    v0: bool,
}

impl fmt::Debug for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cid({self})")
    }
}

pub(crate) fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v: u64 = 0;
    for shift in (0..63).step_by(7) {
        let byte = *b.get(*i)?;
        *i += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            // Reject non-minimal encodings (a trailing zero group).
            if byte == 0 && shift > 0 {
                return None;
            }
            return Some(v);
        }
    }
    None
}

pub(crate) fn write_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A varint as `multiformats` reads one: little-endian groups of seven bits,
/// any number of them, non-minimal encodings allowed. Values past 2^53 are
/// refused (JavaScript would read them inexactly).
pub(crate) fn read_varint_lenient(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *b.get(*i)?;
        *i += 1;
        let group = u64::from(byte & 0x7f);
        if group != 0 {
            if shift >= 53 || group > ((1u64 << 53) - 1) >> shift {
                return None;
            }
            v |= group << shift;
        }
        if byte & 0x80 == 0 {
            return (v < (1 << 53)).then_some(v);
        }
        shift += 7;
        // Only zero groups can follow past 2^53; bound the loop anyway.
        if shift > 7 * 64 {
            return None;
        }
    }
}

pub const DAG_PB: u64 = 0x70;

/// An alphabet's characters, and their values, tabulated at compile time so
/// that reading a character is one lookup.
pub(crate) struct Alphabet {
    pub(crate) chars: &'static [u8],
    values: [u8; 256],
}

impl Alphabet {
    pub(crate) const fn new(chars: &'static [u8]) -> Alphabet {
        assert!(chars.len() < 256);
        let mut values = [u8::MAX; 256];
        let mut i = 0;
        while i < chars.len() {
            assert!(values[chars[i] as usize] == u8::MAX, "a character appears twice");
            values[chars[i] as usize] = i as u8;
            i += 1;
        }
        Alphabet { chars, values }
    }

    /// The value of `c`, if it's one of the characters.
    pub(crate) fn value(&self, c: u8) -> Option<u32> {
        let v = self.values[usize::from(c)];
        (v != u8::MAX).then_some(u32::from(v))
    }
}

pub(crate) static BASE32: Alphabet = Alphabet::new(b"abcdefghijklmnopqrstuvwxyz234567");
pub(crate) static BASE36: Alphabet = Alphabet::new(b"0123456789abcdefghijklmnopqrstuvwxyz");
pub(crate) static BASE58: Alphabet = Alphabet::new(b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz");

/// `multiformats`' RFC 4648 decoder: trailing `=` are stripped, and the
/// leftover bits must be fewer than a character's and all zero.
pub(crate) fn decode_rfc4648(s: &[u8], alphabet: &Alphabet, bits_per_char: u32) -> Option<Vec<u8>> {
    let mut end = s.len();
    while end > 0 && s[end - 1] == b'=' {
        end -= 1;
    }
    let mut out = Vec::with_capacity(end * bits_per_char as usize / 8);
    let (mut bits, mut buffer) = (0u32, 0u32);
    for &c in &s[..end] {
        let v = alphabet.value(c)?;
        buffer = (buffer << bits_per_char) | v;
        bits += bits_per_char;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits >= bits_per_char || (buffer << (8 - bits)) & 0xff != 0 {
        return None;
    }
    Some(out)
}

/// RFC 4648 without padding, which `decode_rfc4648` inverts: the bytes as
/// one big-endian bit string, `bits_per_char` bits to a character, the
/// last character zero-filled. (Base32 here and base64 for `$bytes`; both
/// alphabets are ASCII.)
pub(crate) fn encode_rfc4648(bytes: &[u8], alphabet: &Alphabet, bits_per_char: u32) -> String {
    let mask = (1u32 << bits_per_char) - 1;
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(bits_per_char as usize));
    let (mut bits, mut buffer) = (0u32, 0u32);
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= bits_per_char {
            bits -= bits_per_char;
            out.push(char::from(alphabet.chars[((buffer >> bits) & mask) as usize]));
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(char::from(alphabet.chars[((buffer << (bits_per_char - bits)) & mask) as usize]));
    }
    out
}

/// `base-x` (base58btc, base36): leading "zero" characters become zero
/// bytes, the rest is a big-endian number. Leading or trailing spaces fail.
pub(crate) fn decode_base_x(s: &[u8], alphabet: &Alphabet) -> Option<Vec<u8>> {
    if s.is_empty() {
        return Some(Vec::new());
    }
    let base = alphabet.chars.len() as u32;
    let zeroes = s.iter().take_while(|&&c| c == alphabet.chars[0]).count();
    let mut num: Vec<u8> = Vec::new(); // big-endian, no leading zeros
    for &c in &s[zeroes..] {
        let mut carry = alphabet.value(c)?;
        for byte in num.iter_mut().rev() {
            carry += u32::from(*byte) * base;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            num.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    let mut out = vec![0u8; zeroes];
    out.extend(num.into_iter().skip_while(|&b| b == 0));
    Some(out)
}

pub(crate) fn encode_base58(bytes: &[u8]) -> String {
    let zeroes = bytes.iter().take_while(|&&b| b == 0).count();
    let mut digits: Vec<u8> = Vec::new(); // little-endian base 58
    for &b in &bytes[zeroes..] {
        let mut carry = u32::from(b);
        for d in digits.iter_mut() {
            carry += u32::from(*d) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let mut s = String::with_capacity(zeroes + digits.len());
    s.extend(std::iter::repeat_n('1', zeroes));
    s.extend(digits.iter().rev().map(|&d| BASE58.chars[d as usize] as char));
    s
}

impl Cid {
    /// The CID of a record: CIDv1, `dag-cbor`, SHA-256 of its DRISL encoding.
    pub fn for_cbor(cbor: &[u8]) -> Cid {
        let digest = Sha256::digest(cbor);
        let mut bytes = Vec::with_capacity(36);
        write_varint(1, &mut bytes);
        write_varint(DAG_CBOR, &mut bytes);
        write_varint(SHA2_256, &mut bytes);
        write_varint(32, &mut bytes);
        bytes.extend_from_slice(&digest);
        Cid { bytes, v0: false }
    }

    /// Reads a binary CID as `multiformats`' `CID.decode` does, and returns
    /// it in the form it encodes to: for CIDv1, the version and codec
    /// re-encoded minimally followed by the multihash as given; for CIDv0
    /// (bytes starting `0x12`, or an explicit version 0, whose codec
    /// `createV0` ignores), the multihash alone. The multihash's length must
    /// match what follows it.
    pub fn from_bytes(bytes: &[u8]) -> Option<Cid> {
        let mut i = 0;
        let first = read_varint_lenient(bytes, &mut i)?;
        let (version, codec) = if first == SHA2_256 {
            i = 0;
            (0, DAG_PB)
        } else {
            (first, read_varint_lenient(bytes, &mut i)?)
        };
        if version > 1 {
            return None;
        }
        let multihash_start = i;
        read_varint_lenient(bytes, &mut i)?; // hash function
        let len = usize::try_from(read_varint_lenient(bytes, &mut i)?).ok()?;
        if bytes.len().checked_sub(i)? != len {
            return None;
        }
        let multihash = &bytes[multihash_start..];
        if version == 0 {
            return Some(Cid { bytes: multihash.to_vec(), v0: true });
        }
        let mut out = Vec::with_capacity(bytes.len());
        write_varint(1, &mut out);
        write_varint(codec, &mut out);
        out.extend_from_slice(multihash);
        Some(Cid { bytes: out, v0: false })
    }

    /// Parses a CID string as `@atproto/lex-data`'s `parseCid` does (and so
    /// `jsonToLex` for `$link`): at most 128 characters; base58btc CIDv0
    /// (`Q…`), or multibase base58btc (`z`), base32 (`b`, lowercase) or base36
    /// (`k`, lowercase); a CIDv0 only without a multibase prefix.
    /// Non-canonical spellings are accepted, as there.
    pub fn parse(s: &str) -> Option<Cid> {
        if s.len() > MAX_CID_STRING_LENGTH || !s.is_ascii() {
            return None;
        }
        let b = s.as_bytes();
        let bytes = match *b.first()? {
            b'Q' => decode_base_x(b, &BASE58)?,
            b'z' => decode_base_x(&b[1..], &BASE58)?,
            b'b' => decode_rfc4648(&b[1..], &BASE32, 5)?,
            b'k' => decode_base_x(&b[1..], &BASE36)?,
            _ => return None,
        };
        let cid = Cid::from_bytes(&bytes)?;
        if cid.version() == 0 && b[0] != b'Q' {
            return None;
        }
        Some(cid)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// 0 for a CIDv0 (whose bytes are a bare multihash), else 1.
    pub fn version(&self) -> u64 {
        if self.v0 {
            0
        } else {
            1
        }
    }

    pub fn codec(&self) -> u64 {
        if self.v0 {
            return DAG_PB;
        }
        let mut i = 0;
        let _ = read_varint(&self.bytes, &mut i);
        read_varint(&self.bytes, &mut i).unwrap_or(0)
    }
}

impl fmt::Display for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.v0 {
            return write!(f, "{}", encode_base58(&self.bytes));
        }
        write!(f, "b{}", encode_rfc4648(&self.bytes, &BASE32, 5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_roundtrip() {
        let s = "bafyreie5737gdxlw5i64vzichcalba3z2v5n6icifvx5xytvske7mr3hpm";
        let c = Cid::parse(s).unwrap();
        assert_eq!(c.to_string(), s);
        assert_eq!(c.codec(), DAG_CBOR);
        assert!(Cid::parse(&s.to_uppercase()).is_none());
        assert!(Cid::parse(&s[..s.len() - 1]).is_none());
        // Padding is stripped, as multiformats does.
        assert_eq!(Cid::parse(&format!("{s}==")), Some(c.clone()));
        let v0 = "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG";
        let c0 = Cid::parse(v0).unwrap();
        assert_eq!((c0.version(), c0.codec(), c0.to_string()), (0, DAG_PB, v0.to_owned()));
        assert!(Cid::parse(&format!("z{v0}")).is_none(), "a CIDv0 can't carry a multibase prefix");
    }

    /// Calls `f` on every string of up to `max_len` characters from `chars`,
    /// and returns how many there were.
    fn each_string(max_len: usize, chars: &[u8], mut f: impl FnMut(&[u8])) -> usize {
        fn go(s: &mut Vec<u8>, max_len: usize, chars: &[u8], f: &mut dyn FnMut(&[u8])) -> usize {
            f(s);
            let mut n = 1;
            if s.len() < max_len {
                for &c in chars {
                    s.push(c);
                    n += go(s, max_len, chars, f);
                    s.pop();
                }
            }
            n
        }
        go(&mut Vec::with_capacity(max_len), max_len, chars, &mut f)
    }

    /// Every input of up to three bytes, all 16,843,009 of them: no decoder
    /// panics, and each decoder inverts its encoder, base64 padded or not.
    /// (Kani didn't finish these; see `proofs/codec.rs`.)
    #[test]
    fn short_inputs_decode_and_round_trip() {
        use crate::value::{decode_base64, BASE64};
        let all: Vec<u8> = (0..=255).collect();
        let n = each_string(3, &all, |s| {
            let _ = decode_base_x(s, &BASE58);
            let _ = decode_base_x(s, &BASE36);
            let _ = decode_rfc4648(s, &BASE32, 5);
            let _ = Cid::from_bytes(s);
            if let Ok(t) = std::str::from_utf8(s) {
                let _ = decode_base64(t);
                let _ = Cid::parse(t);
            }
            assert_eq!(decode_base_x(encode_base58(s).as_bytes(), &BASE58).as_deref(), Some(s));
            assert_eq!(decode_rfc4648(encode_rfc4648(s, &BASE32, 5).as_bytes(), &BASE32, 5).as_deref(), Some(s));
            let mut b64 = encode_rfc4648(s, &BASE64, 6);
            assert_eq!(decode_base64(&b64).as_deref(), Some(s));
            while b64.len() % 4 != 0 {
                b64.push('=');
            }
            assert_eq!(decode_base64(&b64).as_deref(), Some(s));
        });
        assert_eq!(n, 1 + 256 + 256 * 256 + 256 * 256 * 256);
    }

    /// Every binary CID of up to six bytes built from values that reach
    /// each branch of `from_bytes`: version and length 0, 1 and 2, the
    /// SHA-256 code that marks a CIDv0, both codecs, the largest one-byte
    /// group, and continuation bytes carrying a zero group (non-minimal),
    /// a small one and the largest. Reading never panics; a CIDv1 comes back
    /// canonical, reads back as itself, and prints as a string that parses
    /// back to it; a SHA-256 CIDv0 reads back as itself.
    #[test]
    fn short_cids_read_back_as_themselves() {
        let values = [0x00, 0x01, 0x02, 0x12, 0x20, 0x70, 0x71, 0x7f, 0x80, 0x81, 0xff];
        let (mut v0, mut v1) = (0, 0);
        let n = each_string(6, &values, |s| {
            let Some(c) = Cid::from_bytes(s) else { return };
            if c.version() == 1 {
                v1 += 1;
                // Canonical: the strict reader, which accepts only minimal
                // varints, reads the version and codec.
                let mut i = 0;
                assert_eq!(read_varint(c.as_bytes(), &mut i), Some(1));
                assert!(read_varint(c.as_bytes(), &mut i).is_some());
                assert_eq!(Cid::from_bytes(c.as_bytes()).as_ref(), Some(&c));
                assert_eq!(Cid::parse(&c.to_string()).as_ref(), Some(&c));
            } else if c.as_bytes()[0] == 0x12 {
                v0 += 1;
                assert_eq!(Cid::from_bytes(c.as_bytes()).as_ref(), Some(&c));
            }
        });
        assert_eq!(n, (11usize.pow(7) - 1) / 10);
        assert!(v1 > 1_000 && v0 > 10, "too few CIDs: {v1} CIDv1, {v0} CIDv0");
    }

    /// Every string of up to five characters from the multibase prefixes,
    /// digits from each alphabet, padding and a few characters none has:
    /// `parse` never panics.
    #[test]
    fn short_cid_strings_parse_without_panicking() {
        let n = each_string(5, b"Qzbk01aA7+=! ", |s| {
            let _ = Cid::parse(std::str::from_utf8(s).unwrap());
        });
        assert_eq!(n, (13usize.pow(6) - 1) / 12);
    }

    /// Our RFC 4648 encoder agrees with `data-encoding`'s, for every input of
    /// up to two bytes and a sample of longer ones, and the decoder inverts it.
    #[test]
    fn rfc4648_encoding_agrees_with_data_encoding() {
        use crate::value::BASE64;
        let check = |b: &[u8]| {
            let base32 = encode_rfc4648(b, &BASE32, 5);
            assert_eq!(base32, data_encoding::BASE32_NOPAD.encode(b).to_ascii_lowercase());
            assert_eq!(decode_rfc4648(base32.as_bytes(), &BASE32, 5).as_deref(), Some(b));
            let base64 = encode_rfc4648(b, &BASE64, 6);
            assert_eq!(base64, data_encoding::BASE64_NOPAD.encode(b));
            assert_eq!(decode_rfc4648(base64.as_bytes(), &BASE64, 6).as_deref(), Some(b));
        };
        check(&[]);
        for x in 0..=0xffff_u32 {
            check(&[x as u8]);
            check(&[(x >> 8) as u8, x as u8]);
        }
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        for _ in 0..20_000 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let len = (seed >> 58) as usize + 3; // 3..=66
            let bytes: Vec<u8> = (0..len)
                .map(|k| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    (seed >> (24 + k % 8)) as u8
                })
                .collect();
            check(&bytes);
        }
    }
}
