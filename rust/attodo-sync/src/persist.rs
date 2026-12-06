//! A device's state as JSON, for keeping it between runs: the replica (every
//! writer's records with their verified heads, the user's high-water copies,
//! the writer-set cursor), the rate-limit budget and the generator's state.
//! Record values are in the data model's JSON form; TIDs and CIDs are
//! strings; LtHash states are base64. `Config` isn't kept: it's the app's.
//!
//! The format is the one the Node CLI has saved devices in since its first
//! version (`format: 1`); `tests/persist.rs` loads a device it saved.

use crate::cid::{encode_rfc4648, Cid};
use crate::device::Device;
use crate::lthash::LtHash;
use crate::replica::{Access, Own, OwnState, RecordPath, Rejected, RepoHead, SpaceKind, StoredRecord, Writer, WriterStatus};
use crate::syntax::SpaceRef;
use crate::tid::Tid;
use crate::transport::RateLimit;
use crate::value::{decode_base64, Value, BASE64};
use serde_json::{json, Map, Value as J};
use std::fmt;

/// The version of the format [`Device::to_json`] writes.
pub const FORMAT: u64 = 1;

/// Saved state that isn't a device in this format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistError(pub String);

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "saved device: {}", self.0)
    }
}

impl std::error::Error for PersistError {}

type R<T> = Result<T, PersistError>;

fn bad<T>(what: impl Into<String>) -> R<T> {
    Err(PersistError(what.into()))
}

fn base64(bytes: &[u8]) -> String {
    let mut s = encode_rfc4648(bytes, &BASE64, 6);
    while s.len() % 4 != 0 {
        s.push('=');
    }
    s
}

fn own_state_json(s: &OwnState) -> J {
    match s {
        OwnState::Record(v) => json!({ "record": v.to_json() }),
        OwnState::Exact(v) => json!({ "exact": v.to_json() }),
        OwnState::Delete => json!("delete"),
    }
}

fn writer_json(w: &Writer) -> J {
    let mut o = Map::new();
    o.insert(
        "status".into(),
        match w.status {
            WriterStatus::Active => json!("active"),
            WriterStatus::Removed { adopt_after_ms } => json!({ "removed": { "adoptAfterMs": adopt_after_ms } }),
        },
    );
    if let Some(r) = w.listed_rev {
        o.insert("listedRev".into(), J::String(r.to_string()));
    }
    if let Some(h) = &w.head {
        o.insert("head".into(), json!({ "rev": h.rev.to_string(), "state": base64(&h.state.state()) }));
    }
    let records: Map<String, J> =
        w.records.iter().map(|(p, r)| (p.to_string(), json!({ "cid": r.cid.to_string(), "value": r.value.to_json() }))).collect();
    o.insert("records".into(), J::Object(records));
    if let Some(i) = &w.inactive {
        o.insert("inactive".into(), J::String(i.clone()));
    }
    J::Object(o)
}

impl Device {
    /// The device as JSON, in [`FORMAT`].
    pub fn to_json(&self) -> J {
        let mut budget = Map::new();
        budget.insert("blockedUntilMs".into(), json!(self.budget.blocked_until_ms));
        if let Some(r) = self.budget.last {
            budget.insert("last".into(), json!({ "limit": r.limit, "remaining": r.remaining, "resetMs": r.reset_ms }));
        }
        let spaces: Vec<J> = self
            .replica
            .spaces
            .values()
            .map(|s| {
                let mut o = Map::new();
                o.insert("space".into(), J::String(s.space.to_string()));
                o.insert(
                    "kind".into(),
                    json!(match s.kind {
                        SpaceKind::Personal => "personal",
                        SpaceKind::Shared => "shared",
                    }),
                );
                if let Some(r) = s.space_rev {
                    o.insert("spaceRev".into(), J::String(r.to_string()));
                }
                o.insert(
                    "access".into(),
                    match &s.access {
                        Access::ReadWrite => json!("readWrite"),
                        Access::Lost { reason, retry_at_ms } => json!({ "lost": { "reason": reason, "retryAtMs": retry_at_ms } }),
                    },
                );
                o.insert("unlisted".into(), J::Bool(s.unlisted));
                o.insert("writers".into(), J::Object(s.writers.iter().map(|(d, w)| (d.clone(), writer_json(w))).collect()));
                o.insert(
                    "own".into(),
                    J::Object(
                        s.own.iter().map(|(p, o)| (p.to_string(), json!({ "state": own_state_json(&o.state), "userEdit": o.user_edit }))).collect(),
                    ),
                );
                o.insert(
                    "rejected".into(),
                    J::Object(
                        s.rejected.iter().map(|(p, r)| (p.to_string(), json!({ "state": own_state_json(&r.state), "error": r.error }))).collect(),
                    ),
                );
                J::Object(o)
            })
            .collect();
        json!({
            "format": FORMAT,
            "me": self.me(),
            "clockId": self.clock_id,
            "seed": self.rng.to_string(),
            "budget": budget,
            "spaces": spaces,
        })
    }

    /// Reads a device [`to_json`](Self::to_json) wrote. Anything that doesn't
    /// read back exactly is refused, rather than half-loaded.
    pub fn from_json(j: &J) -> R<Device> {
        let o = obj(j, "device")?;
        if o.get("format").and_then(J::as_u64) != Some(FORMAT) {
            return bad(format!("unknown format {}", o.get("format").unwrap_or(&J::Null)));
        }
        let me = string(o, "me")?;
        let clock_id = o.get("clockId").and_then(J::as_u64).filter(|c| *c < 1024).ok_or_else(|| PersistError("bad clockId".into()))?;
        let seed: u64 = string(o, "seed")?.parse().map_err(|_| PersistError("bad seed".into()))?;
        let mut d = Device::new(me, clock_id as u16, seed);
        let budget = obj(field(o, "budget")?, "budget")?;
        d.budget.blocked_until_ms = int(budget, "blockedUntilMs")?;
        if let Some(last) = budget.get("last") {
            let l = obj(last, "budget.last")?;
            let n = |k: &str| l.get(k).and_then(J::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| PersistError(format!("bad budget.last.{k}")));
            d.budget.last = Some(RateLimit { limit: n("limit")?, remaining: n("remaining")?, reset_ms: int(l, "resetMs")? });
        }
        for sj in array(field(o, "spaces")?, "spaces")? {
            let so = obj(sj, "space")?;
            let space = SpaceRef::parse(string(so, "space")?).ok_or_else(|| PersistError("bad space".into()))?;
            let kind = match string(so, "kind")? {
                "personal" => SpaceKind::Personal,
                "shared" => SpaceKind::Shared,
                k => return bad(format!("bad space kind {k}")),
            };
            if d.replica.space(&space).is_some() {
                return bad(format!("{space} appears twice"));
            }
            d.add_space(&space, kind);
            let s = d.replica.space_mut(&space).expect("just added");
            s.space_rev = so.get("spaceRev").map(tid).transpose()?;
            s.access = match field(so, "access")? {
                J::String(a) if a == "readWrite" => Access::ReadWrite,
                a => {
                    let lost = obj(field(obj(a, "access")?, "lost")?, "access.lost")?;
                    Access::Lost { reason: string(lost, "reason")?.to_owned(), retry_at_ms: int(lost, "retryAtMs")? }
                }
            };
            s.unlisted = field(so, "unlisted")?.as_bool().ok_or_else(|| PersistError("bad unlisted".into()))?;
            for (did, wj) in obj(field(so, "writers")?, "writers")? {
                s.writers.insert(did.clone(), writer(wj)?);
            }
            for (key, oj) in obj(field(so, "own")?, "own")? {
                let oo = obj(oj, "own")?;
                let user_edit = field(oo, "userEdit")?.as_bool().ok_or_else(|| PersistError("bad userEdit".into()))?;
                s.own.insert(path(key)?, Own { state: own_state(field(oo, "state")?)?, user_edit });
            }
            for (key, rj) in obj(field(so, "rejected")?, "rejected")? {
                let ro = obj(rj, "rejected")?;
                s.rejected.insert(path(key)?, Rejected { state: own_state(field(ro, "state")?)?, error: string(ro, "error")?.to_owned() });
            }
        }
        Ok(d)
    }
}

fn obj<'a>(j: &'a J, what: &str) -> R<&'a Map<String, J>> {
    j.as_object().ok_or_else(|| PersistError(format!("{what} isn't an object")))
}

fn array<'a>(j: &'a J, what: &str) -> R<&'a Vec<J>> {
    j.as_array().ok_or_else(|| PersistError(format!("{what} isn't an array")))
}

fn field<'a>(o: &'a Map<String, J>, k: &str) -> R<&'a J> {
    o.get(k).ok_or_else(|| PersistError(format!("{k} is missing")))
}

fn string<'a>(o: &'a Map<String, J>, k: &str) -> R<&'a str> {
    field(o, k)?.as_str().ok_or_else(|| PersistError(format!("{k} isn't a string")))
}

fn int(o: &Map<String, J>, k: &str) -> R<i64> {
    field(o, k)?.as_i64().ok_or_else(|| PersistError(format!("{k} isn't an integer")))
}

fn tid(j: &J) -> R<Tid> {
    j.as_str().and_then(Tid::parse).ok_or_else(|| PersistError(format!("bad TID {j}")))
}

fn value(j: &J) -> R<Value> {
    Value::from_json(j).map_err(|e| PersistError(e.0))
}

fn path(key: &str) -> R<RecordPath> {
    let (collection, rkey) = key.split_once('/').ok_or_else(|| PersistError(format!("bad record path {key}")))?;
    Ok(RecordPath::new(collection, rkey))
}

fn own_state(j: &J) -> R<OwnState> {
    if j.as_str() == Some("delete") {
        return Ok(OwnState::Delete);
    }
    let o = obj(j, "state")?;
    match (o.get("record"), o.get("exact"), o.len()) {
        (Some(v), None, 1) => Ok(OwnState::Record(value(v)?)),
        (None, Some(v), 1) => Ok(OwnState::Exact(value(v)?)),
        _ => bad("bad own state"),
    }
}

fn writer(j: &J) -> R<Writer> {
    let o = obj(j, "writer")?;
    let status = match field(o, "status")? {
        J::String(s) if s == "active" => WriterStatus::Active,
        s => {
            let removed = obj(field(obj(s, "status")?, "removed")?, "status.removed")?;
            WriterStatus::Removed { adopt_after_ms: int(removed, "adoptAfterMs")? }
        }
    };
    let head = match o.get("head") {
        None => None,
        Some(h) => {
            let ho = obj(h, "head")?;
            let state = decode_base64(string(ho, "state")?).and_then(|b| LtHash::from_state(&b)).ok_or_else(|| PersistError("bad head state".into()))?;
            Some(RepoHead { rev: tid(field(ho, "rev")?)?, state })
        }
    };
    let mut records = std::collections::BTreeMap::new();
    for (key, rj) in obj(field(o, "records")?, "records")? {
        let ro = obj(rj, "record")?;
        let cid = Cid::parse(string(ro, "cid")?).ok_or_else(|| PersistError("bad CID".into()))?;
        records.insert(path(key)?, StoredRecord { cid, value: value(field(ro, "value")?)? });
    }
    Ok(Writer {
        status,
        listed_rev: o.get("listedRev").map(tid).transpose()?,
        head,
        records,
        inactive: o.get("inactive").map(|i| i.as_str().map(str::to_owned).ok_or_else(|| PersistError("bad inactive".into()))).transpose()?,
    })
}
