//! The atproto data model ("lex" values), its JSON form, and its DRISL
//! (deterministic DAG-CBOR) encoding.
//!
//! Records arrive as JSON and are verified against CIDs of their DRISL
//! encoding (SPEC §8.4). The conversion from JSON follows `@atproto/lex-json`'s
//! non-strict `jsonToLex`: `{"$link": …}` and `{"$bytes": …}` objects become
//! links and bytes only when they are well formed, and are otherwise ordinary
//! objects. Numbers that are not safe integers cannot be encoded, so a record
//! holding one fails verification.

use crate::cid::{encode_rfc4648, Alphabet, Cid};
use std::collections::BTreeMap;
use std::fmt;

/// `Number.MAX_SAFE_INTEGER`.
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// RFC 4648's standard base64 alphabet, which `$bytes` is written in.
pub(crate) static BASE64: Alphabet = Alphabet::new(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/");

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Value {
    Null,
    Bool(bool),
    /// Always within ±[`MAX_SAFE_INTEGER`].
    Integer(i64),
    String(String),
    Bytes(Vec<u8>),
    Link(Cid),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

pub type Object = BTreeMap<String, Value>;

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

/// A JSON value outside the atproto data model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataModelError(pub String);

impl Value {
    pub fn str(s: &str) -> Value {
        Value::String(s.to_owned())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }

    /// Converts parsed JSON, as `jsonToLex` does. Fails on numbers that are
    /// not safe integers, which the data model has no encoding for, and on a
    /// `__proto__` key, which `jsonToLex` refuses.
    pub fn from_json(j: &serde_json::Value) -> Result<Value, DataModelError> {
        use serde_json::Value as J;
        Ok(match j {
            J::Null => Value::Null,
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => Value::Integer(safe_integer(n)?),
            J::String(s) => Value::String(s.clone()),
            J::Array(a) => Value::Array(a.iter().map(Value::from_json).collect::<Result<_, _>>()?),
            J::Object(o) => {
                if let Some(v) = special_object(o) {
                    return Ok(v);
                }
                let mut out = BTreeMap::new();
                for (k, v) in o {
                    if k == "__proto__" {
                        return Err(DataModelError("invalid key: __proto__".into()));
                    }
                    out.insert(k.clone(), Value::from_json(v)?);
                }
                Value::Object(out)
            }
        })
    }

    /// Parses JSON text as `JSON.parse` then `jsonToLex` would, including
    /// lone surrogate escapes, which become U+FFFD (what JavaScript's UTF-8
    /// encoder turns them into). Nesting is limited to serde_json's 128
    /// levels, where JavaScript has no limit (VERIFICATION.md).
    pub fn parse_json(s: &str) -> Result<Value, DataModelError> {
        let j: serde_json::Value = serde_json::from_str(&json_lone_surrogates(s))
            .map_err(|e| DataModelError(format!("invalid JSON: {e}")))?;
        Value::from_json(&j)
    }

    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Value::Null => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Integer(i) => J::from(*i),
            Value::String(s) => J::String(s.clone()),
            Value::Bytes(b) => {
                let mut m = serde_json::Map::new();
                m.insert("$bytes".into(), J::String(encode_rfc4648(b, &BASE64, 6)));
                J::Object(m)
            }
            Value::Link(c) => {
                let mut m = serde_json::Map::new();
                m.insert("$link".into(), J::String(c.to_string()));
                J::Object(m)
            }
            Value::Array(a) => J::Array(a.iter().map(Value::to_json).collect()),
            Value::Object(o) => J::Object(o.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
        }
    }

    /// DRISL: deterministic DAG-CBOR. Map keys sort by encoded length, then
    /// bytes; integers use the shortest head; links are tag 42.
    pub fn to_cbor(&self) -> Vec<u8> {
        let mut out = Vec::new();
        encode(self, &mut out);
        out
    }

    pub fn cid(&self) -> Cid {
        Cid::for_cbor(&self.to_cbor())
    }
}

pub(crate) fn safe_integer(n: &serde_json::Number) -> Result<i64, DataModelError> {
    as_safe_integer(n).ok_or_else(|| DataModelError(format!("not a safe integer: {n}")))
}

/// The integer JavaScript reads `n` as, if it reads it as a safe one.
pub(crate) fn as_safe_integer(n: &serde_json::Number) -> Option<i64> {
    if let Some(i) = n.as_i64() {
        // `unsigned_abs`: `abs` overflows on i64::MIN.
        return (i.unsigned_abs() <= MAX_SAFE_INTEGER as u64).then_some(i);
    }
    if n.as_u64().is_some() {
        return None;
    }
    // JSON such as `1.0` or `1e3` is an integer to JavaScript.
    let f = n.as_f64()?;
    // `as` is exact here, and turns -0.0 into 0.
    (f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER as f64).then_some(f as i64)
}

fn special_object(o: &serde_json::Map<String, serde_json::Value>) -> Option<Value> {
    if o.len() != 1 {
        return None;
    }
    if let Some(serde_json::Value::String(s)) = o.get("$link") {
        return Cid::parse(s).map(Value::Link);
    }
    if let Some(serde_json::Value::String(s)) = o.get("$bytes") {
        return decode_base64(s).map(Value::Bytes);
    }
    None
}

/// `Uint8Array.fromBase64(s, { lastChunkHandling: "loose" })`, which
/// `@atproto/lex-data` uses where the runtime has it (Node 25 and later): the
/// standard alphabet; ASCII whitespace anywhere is skipped; a final chunk of
/// two or three characters may be unpadded, and its unused bits needn't be
/// zero; padding, when present, must be exactly right and come last.
pub fn decode_base64(s: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    fn chunk(vals: &[u32], out: &mut Vec<u8>) {
        let mut n = 0u32;
        for (i, v) in vals.iter().enumerate() {
            n |= v << (18 - 6 * i as u32);
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..vals.len() - 1]);
    }
    let ws = |c: u8| matches!(c, b'\t' | b'\n' | 0x0c | b'\r' | b' ');
    let b = s.as_bytes();
    let skip_ws = |mut i: usize| {
        while i < b.len() && ws(b[i]) {
            i += 1;
        }
        i
    };
    let mut out = Vec::with_capacity(b.len() * 3 / 4);
    let mut vals: Vec<u32> = Vec::with_capacity(4);
    let mut i = 0;
    loop {
        i = skip_ws(i);
        if i == b.len() {
            if vals.len() == 1 {
                return None;
            }
            if !vals.is_empty() {
                chunk(&vals, &mut out);
            }
            return Some(out);
        }
        let c = b[i];
        i += 1;
        if c == b'=' {
            if vals.len() < 2 {
                return None;
            }
            i = skip_ws(i);
            if vals.len() == 2 {
                if i == b.len() || b[i] != b'=' {
                    return None;
                }
                i = skip_ws(i + 1);
            }
            if i < b.len() {
                return None;
            }
            chunk(&vals, &mut out);
            return Some(out);
        }
        vals.push(value(c)?);
        if vals.len() == 4 {
            chunk(&vals, &mut out);
            vals.clear();
        }
    }
}

/// Rewrites JSON text so that every `\\u` escape of a lone surrogate is
/// `\\uFFFD`. `JSON.parse` keeps lone surrogates in strings, and encoding
/// them as UTF-8 turns each into U+FFFD; serde_json refuses them instead.
pub fn json_lone_surrogates(s: &str) -> std::borrow::Cow<'_, str> {
    fn hex4(b: &[u8]) -> Option<u32> {
        let h = std::str::from_utf8(b.get(..4)?).ok()?;
        u32::from_str_radix(h, 16).ok().filter(|_| h.bytes().all(|c| c.is_ascii_hexdigit()))
    }
    let b = s.as_bytes();
    if !s.contains("\\u") {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let (mut i, mut start, mut in_string) = (0, 0, false);
    while i < b.len() {
        match b[i] {
            b'"' => {
                in_string = !in_string;
                i += 1;
            }
            b'\\' if in_string => {
                if b.get(i + 1) != Some(&b'u') {
                    i += 2;
                    continue;
                }
                let Some(u) = hex4(&b[i + 2..]) else {
                    i += 2;
                    continue;
                };
                let paired = (0xd800..0xdc00).contains(&u)
                    && b.get(i + 6) == Some(&b'\\')
                    && b.get(i + 7) == Some(&b'u')
                    && hex4(&b[i + 8..]).is_some_and(|l| (0xdc00..0xe000).contains(&l));
                if paired {
                    i += 12;
                } else if (0xd800..0xe000).contains(&u) {
                    out.push_str(&s[start..i]);
                    out.push_str("\\uFFFD");
                    i += 6;
                    start = i;
                } else {
                    i += 6;
                }
            }
            _ => i += 1,
        }
    }
    out.push_str(&s[start..]);
    std::borrow::Cow::Owned(out)
}

pub(crate) fn head(major: u8, n: u64, out: &mut Vec<u8>) {
    let m = major << 5;
    if n < 24 {
        out.push(m | n as u8);
    } else if n < 0x100 {
        out.push(m | 24);
        out.push(n as u8);
    } else if n < 0x1_0000 {
        out.push(m | 25);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else if n < 0x1_0000_0000 {
        out.push(m | 26);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    } else {
        out.push(m | 27);
        out.extend_from_slice(&n.to_be_bytes());
    }
}

pub(crate) fn encode_integer(i: i64, out: &mut Vec<u8>) {
    if i >= 0 {
        head(0, i as u64, out);
    } else {
        // -1 - i without overflow, for every i64.
        head(1, !(i as u64), out);
    }
}

fn encode(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.push(0xf6),
        Value::Bool(false) => out.push(0xf4),
        Value::Bool(true) => out.push(0xf5),
        Value::Integer(i) => encode_integer(*i, out),
        Value::String(s) => {
            head(3, s.len() as u64, out);
            out.extend_from_slice(s.as_bytes());
        }
        Value::Bytes(b) => {
            head(2, b.len() as u64, out);
            out.extend_from_slice(b);
        }
        Value::Link(c) => {
            out.extend_from_slice(&[0xd8, 0x2a]);
            head(2, c.as_bytes().len() as u64 + 1, out);
            out.push(0);
            out.extend_from_slice(c.as_bytes());
        }
        Value::Array(a) => {
            head(4, a.len() as u64, out);
            for x in a {
                encode(x, out);
            }
        }
        Value::Object(o) => {
            head(5, o.len() as u64, out);
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.as_bytes().cmp(b.as_bytes())));
            for k in keys {
                head(3, k.len() as u64, out);
                out.extend_from_slice(k.as_bytes());
                encode(&o[k], out);
            }
        }
    }
}

/// Builds a [`Value::Object`] from pairs.
#[macro_export]
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut m = ::std::collections::BTreeMap::<String, $crate::value::Value>::new();
        $( m.insert(($k).to_string(), $v); )*
        $crate::value::Value::Object(m)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_follow_js() {
        assert_eq!(Value::parse_json("1.0").unwrap(), Value::Integer(1));
        assert_eq!(Value::parse_json("1e3").unwrap(), Value::Integer(1000));
        assert_eq!(Value::parse_json("-0").unwrap(), Value::Integer(0));
        assert!(Value::parse_json("1.5").is_err());
        assert!(Value::parse_json("9007199254740992").is_err());
        assert!(Value::parse_json("9007199254740991").is_ok());
    }

    #[test]
    fn malformed_specials_are_plain_objects() {
        let v = Value::parse_json(r#"{"$link": "nope"}"#).unwrap();
        assert!(matches!(v, Value::Object(_)));
        let v = Value::parse_json(r#"{"$bytes": "AA==", "x": 1}"#).unwrap();
        assert!(matches!(v, Value::Object(_)));
        let v = Value::parse_json(r#"{"$bytes": "AA=="}"#).unwrap();
        assert_eq!(v, Value::Bytes(vec![0]));
    }
}
