//! Checks this crate's atproto primitives against vectors generated from the
//! official `@atproto` JavaScript libraries (`fixtures/gen-atproto-vectors.mjs`).

use attodo_sync::cid::Cid;
use attodo_sync::datetime::Timestamp;
use attodo_sync::lthash::{hex, LtHash};
use attodo_sync::syntax;
use attodo_sync::tid::Tid;
use attodo_sync::value::Value;
use serde_json::Value as J;

fn vectors() -> J {
    serde_json::from_str(include_str!("fixtures/atproto-vectors.json")).unwrap()
}

#[test]
fn lthash_matches_atproto_space() {
    let v = vectors();
    for case in v["lthash"].as_array().unwrap() {
        let mut h = LtHash::new();
        for e in case["add"].as_array().unwrap() {
            h.add(e.as_str().unwrap());
        }
        for e in case.get("remove").and_then(J::as_array).into_iter().flatten() {
            h.remove(e.as_str().unwrap());
        }
        assert_eq!(hex(&h.state()), case["state"].as_str().unwrap(), "state of {case}");
        assert_eq!(hex(&h.digest()), case["digest"].as_str().unwrap(), "digest of {case}");
        assert_eq!(LtHash::from_state(&h.state()).unwrap(), h);
    }
}

#[test]
fn drisl_and_cids_match_lex_cbor() {
    let v = vectors();
    for case in v["cids"].as_array().unwrap() {
        let value = Value::from_json(&case["value"]).unwrap();
        assert_eq!(hex(&value.to_cbor()), case["cbor"].as_str().unwrap(), "cbor of {}", case["value"]);
        assert_eq!(value.cid().to_string(), case["cid"].as_str().unwrap());
        assert_eq!(Cid::parse(case["cid"].as_str().unwrap()).unwrap(), value.cid());
        // JSON round trip.
        assert_eq!(Value::from_json(&value.to_json()).unwrap(), value);
    }
}

/// Request sizes (§8.6): a value's JSON text is as long as lex-client's.
#[test]
fn json_text_is_as_long_as_lex_stringify() {
    let v = vectors();
    for case in v["jsonText"].as_array().unwrap() {
        let value = Value::from_json(&case["value"]).unwrap();
        assert_eq!(value.to_json().to_string().len() as u64, case["bytes"].as_u64().unwrap(), "json of {}", case["value"]);
    }
}

#[test]
fn tids_match_common_web() {
    let v = vectors();
    for case in v["tids"].as_array().unwrap() {
        let t = Tid::new(case["timestamp"].as_u64().unwrap(), case["clockid"].as_u64().unwrap() as u16).unwrap();
        assert_eq!(t.to_string(), case["tid"].as_str().unwrap());
        assert_eq!(Tid::parse(case["tid"].as_str().unwrap()), Some(t));
    }
}

#[test]
fn datetimes_match_syntax() {
    let v = vectors();
    for case in v["datetimes"].as_array().unwrap() {
        let s = case["s"].as_str().unwrap();
        let parsed = Timestamp::parse(s);
        assert_eq!(parsed.is_some(), case["valid"].as_bool().unwrap(), "validity of {s}");
        if let Some(t) = parsed {
            assert_eq!(t.ms, case["ms"].as_i64().unwrap(), "instant of {s}");
        }
    }
}

#[test]
fn syntax_matches() {
    let v = vectors();
    let check = |kind: &str, f: fn(&str) -> bool| {
        for case in v["syntax"][kind].as_array().unwrap() {
            let s = case["s"].as_str().unwrap();
            assert_eq!(f(s), case["valid"].as_bool().unwrap(), "{kind} {s:?}");
        }
    };
    check("tid", syntax::is_valid_tid);
    check("recordKey", syntax::is_valid_record_key);
    check("nsid", syntax::is_valid_nsid);
    check("did", syntax::is_valid_did);
}

#[test]
fn repo_commit_digest() {
    let v = vectors();
    let rc = &v["repoCommit"];
    let mut h = LtHash::new();
    for r in rc["records"].as_array().unwrap() {
        let cid = Cid::parse(r["cid"].as_str().unwrap()).unwrap();
        h.add_record(r["collection"].as_str().unwrap(), r["rkey"].as_str().unwrap(), &cid);
    }
    assert_eq!(hex(&h.digest()), rc["digest"].as_str().unwrap());
}
