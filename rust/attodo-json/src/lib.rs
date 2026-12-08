//! What crosses between the engine and its bindings, as plain JSON: both
//! directions for everything a transport sends or receives, and the app's
//! views. TIDs, CIDs, space references and dates are strings; record values
//! are in the data model's JSON form (`$link`, `$bytes`), which
//! `@atproto/lex-json` converts to and from. The WebAssembly build
//! (`attodo-wasm`) and the C library (`attodo-ffi`) both use it, so a
//! transport answers in the same shapes in every language. They are the
//! TypeScript types in `attodo-wasm/src/lib.rs`.
//!
//! [`call`] is a device's methods, by name, for both: a method added there is
//! in every language's library.
//!
//! Nothing here touches JavaScript or C, so it's tested natively: each
//! reader takes back what its writer wrote.

mod args;
mod calls;

pub use args::Args;
pub use calls::{call, CallError};

use attodo_sync::cid::Cid;
use attodo_sync::device::{Device, FlushReport, PullReport, SyncError};
use attodo_sync::overlay::{parse_overlay, Entry, RegisterName};
use attodo_sync::plan::Subject;
use attodo_sync::pull::{Commit, OpEntry, OpsPage, PullError};
use attodo_sync::replica::{RecordPath, SpaceKind};
use attodo_sync::schema::Collection;
use attodo_sync::syntax::{parse_local_date, LocalDate, SpaceRef};
use attodo_sync::tid::Tid;
use attodo_sync::todos::{ObjectInfo, RejectedWrite, Row, SpaceInfo, State, When};
use attodo_sync::transport::{RateLimit, Snapshot, TResult, TransportError, Write, WriteOk, WriterEntry, WritersPage};
use attodo_sync::value::{json_lone_surrogates, Value};
use attodo_sync::views::{Listed, Lists, ObjectRef, Place};
use serde_json::{json, Map, Value as J};
use std::collections::BTreeMap;

pub type R<T> = Result<T, String>;

/// JSON text as `JSON.stringify` writes it, which may escape lone
/// surrogates; they become U+FFFD, as JavaScript's UTF-8 encoder makes them.
pub fn parse_text(s: &str) -> R<J> {
    serde_json::from_str(&json_lone_surrogates(s)).map_err(|e| format!("invalid JSON: {e}"))
}

// ------------------------------------------------------------------ reading

fn obj<'a>(j: &'a J, what: &str) -> R<&'a Map<String, J>> {
    j.as_object().ok_or_else(|| format!("{what} isn't an object"))
}

fn field<'a>(o: &'a Map<String, J>, k: &str) -> R<&'a J> {
    o.get(k).filter(|v| !v.is_null()).ok_or_else(|| format!("{k} is missing"))
}

/// A field that may be absent; `null` counts as absent, as JavaScript's
/// `undefined` does once stringified.
fn opt<'a>(o: &'a Map<String, J>, k: &str) -> Option<&'a J> {
    o.get(k).filter(|v| !v.is_null())
}

fn string<'a>(o: &'a Map<String, J>, k: &str) -> R<&'a str> {
    field(o, k)?.as_str().ok_or_else(|| format!("{k} isn't a string"))
}

fn opt_string(o: &Map<String, J>, k: &str) -> R<Option<String>> {
    opt(o, k).map(|v| v.as_str().map(str::to_owned).ok_or_else(|| format!("{k} isn't a string"))).transpose()
}

/// An integer. JavaScript has only doubles: a fraction is rounded up, as
/// for a wait, which is never shortened.
fn int(o: &Map<String, J>, k: &str) -> R<i64> {
    let n = field(o, k)?;
    if let Some(i) = n.as_i64() {
        return Ok(i);
    }
    n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.0e15).map(|f| f.ceil() as i64).ok_or_else(|| format!("{k} isn't an integer"))
}

fn ranged<T: TryFrom<i64>>(o: &Map<String, J>, k: &str) -> R<T> {
    T::try_from(int(o, k)?).map_err(|_| format!("{k} is out of range"))
}

pub fn tid(s: &str, what: &str) -> R<Tid> {
    Tid::parse(s).ok_or_else(|| format!("invalid {what}: {s}"))
}

pub fn space(s: &str) -> R<SpaceRef> {
    SpaceRef::parse(s).ok_or_else(|| format!("invalid space: {s}"))
}

pub fn date(s: &str) -> R<LocalDate> {
    parse_local_date(s).ok_or_else(|| format!("invalid date: {s}"))
}

pub fn when(s: &str) -> R<When> {
    When::parse(s).ok_or_else(|| format!("invalid when: {s}"))
}

pub fn state(s: &str) -> R<State> {
    State::parse(s).ok_or_else(|| format!("invalid state: {s}"))
}

pub fn space_kind(s: &str) -> R<SpaceKind> {
    match s {
        "personal" => Ok(SpaceKind::Personal),
        "shared" => Ok(SpaceKind::Shared),
        _ => Err(format!("invalid space kind: {s}")),
    }
}

fn cid(s: &str) -> R<Cid> {
    Cid::parse(s).ok_or_else(|| format!("invalid CID: {s}"))
}

pub fn value(j: &J) -> R<Value> {
    Value::from_json(j).map_err(|e| e.0)
}

pub fn path(j: &J) -> R<RecordPath> {
    let o = obj(j, "path")?;
    Ok(RecordPath::new(string(o, "collection")?, string(o, "rkey")?))
}

pub fn path_json(p: &RecordPath) -> J {
    json!({ "collection": p.collection, "rkey": p.rkey })
}

fn opt_tid(s: Option<&str>, what: &str) -> R<Option<Tid>> {
    s.map(|s| tid(s, what)).transpose()
}

// ------------------------------------------------------------------ errors

pub fn transport_error(j: &J) -> R<TransportError> {
    let o = obj(j, "error")?;
    let message = || opt_string(o, "message").map(Option::unwrap_or_default);
    Ok(match string(o, "kind")? {
        "network" => TransportError::Network(message()?),
        "server" => TransportError::Server { status: ranged(o, "status")?, message: message()? },
        "rateLimited" => TransportError::RateLimited { retry_after_ms: int(o, "retryAfterMs")?.max(0) },
        "xrpc" => TransportError::Xrpc { status: ranged(o, "status")?, error: string(o, "error")?.to_owned(), message: message()? },
        k => return Err(format!("unknown error kind {k}")),
    })
}

pub fn transport_error_json(e: &TransportError) -> J {
    match e {
        TransportError::Network(m) => json!({ "kind": "network", "message": m }),
        TransportError::Server { status, message } => json!({ "kind": "server", "status": status, "message": message }),
        TransportError::RateLimited { retry_after_ms } => json!({ "kind": "rateLimited", "retryAfterMs": retry_after_ms }),
        TransportError::Xrpc { status, error, message } => json!({ "kind": "xrpc", "status": status, "error": error, "message": message }),
    }
}

/// A transport's answer: `{ ok: true, value }` or `{ ok: false, error }`.
/// `value` is passed on as found, absent for a call that returns nothing.
pub fn result<T>(j: &J, read: impl FnOnce(Option<&J>) -> R<T>) -> R<TResult<T>> {
    let o = obj(j, "result")?;
    match field(o, "ok")?.as_bool() {
        Some(true) => read(opt(o, "value")).map(Ok),
        Some(false) => transport_error(field(o, "error")?).map(Err),
        None => Err("ok isn't a boolean".into()),
    }
}

pub fn result_json<T>(r: &TResult<T>, write: impl FnOnce(&T) -> J) -> J {
    match r {
        Ok(v) => {
            let v = write(v);
            if v.is_null() {
                json!({ "ok": true })
            } else {
                json!({ "ok": true, "value": v })
            }
        }
        Err(e) => json!({ "ok": false, "error": transport_error_json(e) }),
    }
}

pub fn required(j: Option<&J>) -> R<&J> {
    j.ok_or_else(|| "value is missing".to_owned())
}

// ------------------------------------------------------------------ transport

pub fn writers_page(j: &J) -> R<WritersPage> {
    let o = obj(j, "page")?;
    let entries = field(o, "entries")?
        .as_array()
        .ok_or("entries isn't an array")?
        .iter()
        .map(|e| {
            let e = obj(e, "entry")?;
            Ok(WriterEntry {
                repo: string(e, "repo")?.to_owned(),
                space_rev: tid(string(e, "spaceRev")?, "spaceRev")?,
                repo_rev: opt_tid(opt_string(e, "repoRev")?.as_deref(), "repoRev")?,
            })
        })
        .collect::<R<_>>()?;
    Ok(WritersPage { entries, cursor: opt_string(o, "cursor")? })
}

pub fn writers_page_json(p: &WritersPage) -> J {
    let entries: Vec<J> = p
        .entries
        .iter()
        .map(|e| {
            let mut m = Map::new();
            m.insert("repo".into(), J::String(e.repo.clone()));
            m.insert("spaceRev".into(), J::String(e.space_rev.to_string()));
            if let Some(r) = e.repo_rev {
                m.insert("repoRev".into(), J::String(r.to_string()));
            }
            J::Object(m)
        })
        .collect();
    with_cursor(json!({ "entries": entries }), &p.cursor)
}

fn with_cursor(mut j: J, cursor: &Option<String>) -> J {
    if let (Some(c), Some(o)) = (cursor, j.as_object_mut()) {
        o.insert("cursor".into(), J::String(c.clone()));
    }
    j
}

/// `com.atproto.space.defs#commit`, its `data` as `{ "$bytes": … }`.
pub fn commit(j: &J) -> R<Commit> {
    let o = obj(j, "commit")?;
    let data = match value(field(o, "data")?)? {
        Value::Bytes(b) => <[u8; 32]>::try_from(b.as_slice()).map_err(|_| "commit data isn't 32 bytes".to_owned())?,
        _ => return Err("commit data isn't bytes".into()),
    };
    Ok(Commit { ver: int(o, "ver")?, repo: string(o, "repo")?.to_owned(), space: space(string(o, "space")?)?, rev: tid(string(o, "rev")?, "commit rev")?, data })
}

pub fn commit_json(c: &Commit) -> J {
    json!({ "ver": c.ver, "repo": c.repo, "space": c.space.to_string(), "rev": c.rev.to_string(), "data": Value::Bytes(c.data.to_vec()).to_json() })
}

pub fn ops_page(j: &J) -> R<OpsPage> {
    let o = obj(j, "page")?;
    let ops = field(o, "ops")?
        .as_array()
        .ok_or("ops isn't an array")?
        .iter()
        .map(|e| {
            let e = obj(e, "op")?;
            Ok(OpEntry {
                rev: tid(string(e, "rev")?, "op rev")?,
                path: path(field(e, "path")?)?,
                cid: opt_string(e, "cid")?.as_deref().map(cid).transpose()?,
                prev: opt_string(e, "prev")?.as_deref().map(cid).transpose()?,
                value: opt(e, "value").map(value).transpose()?,
            })
        })
        .collect::<R<_>>()?;
    Ok(OpsPage { ops, commit: commit(field(o, "commit")?)?, cursor: opt_string(o, "cursor")? })
}

pub fn ops_page_json(p: &OpsPage) -> J {
    let ops: Vec<J> = p
        .ops
        .iter()
        .map(|e| {
            let mut m = Map::new();
            m.insert("rev".into(), J::String(e.rev.to_string()));
            m.insert("path".into(), path_json(&e.path));
            if let Some(c) = &e.cid {
                m.insert("cid".into(), J::String(c.to_string()));
            }
            if let Some(c) = &e.prev {
                m.insert("prev".into(), J::String(c.to_string()));
            }
            if let Some(v) = &e.value {
                m.insert("value".into(), v.to_json());
            }
            J::Object(m)
        })
        .collect();
    with_cursor(json!({ "ops": ops, "commit": commit_json(&p.commit) }), &p.cursor)
}

/// `getRecord`'s answer: absent for `RecordNotFound`.
pub fn record(j: Option<&J>) -> R<Option<(Cid, Value)>> {
    j.map(|j| {
        let o = obj(j, "record")?;
        Ok((cid(string(o, "cid")?)?, value(field(o, "value")?)?))
    })
    .transpose()
}

pub fn record_json(r: &Option<(Cid, Value)>) -> J {
    r.as_ref().map_or(J::Null, |(c, v)| json!({ "cid": c.to_string(), "value": v.to_json() }))
}

pub fn snapshot(j: &J) -> R<Snapshot> {
    let o = obj(j, "snapshot")?;
    let records = field(o, "records")?
        .as_array()
        .ok_or("records isn't an array")?
        .iter()
        .map(|r| {
            let r = obj(r, "record")?;
            Ok((path(field(r, "path")?)?, cid(string(r, "cid")?)?, value(field(r, "value")?)?))
        })
        .collect::<R<_>>()?;
    Ok(Snapshot { commit: commit(field(o, "commit")?)?, records })
}

pub fn snapshot_json(s: &Snapshot) -> J {
    let records: Vec<J> = s.records.iter().map(|(p, c, v)| json!({ "path": path_json(p), "cid": c.to_string(), "value": v.to_json() })).collect();
    json!({ "commit": commit_json(&s.commit), "records": records })
}

pub fn writes(j: &J) -> R<Vec<Write>> {
    j.as_array()
        .ok_or("writes isn't an array")?
        .iter()
        .map(|w| {
            let o = obj(w, "write")?;
            let path = path(field(o, "path")?)?;
            Ok(match string(o, "action")? {
                "create" => Write::Create { path, value: value(field(o, "value")?)? },
                "update" => Write::Update { path, value: value(field(o, "value")?)? },
                "delete" => Write::Delete { path },
                a => return Err(format!("unknown write action {a}")),
            })
        })
        .collect()
}

pub fn writes_json(ws: &[Write]) -> J {
    J::Array(
        ws.iter()
            .map(|w| match w {
                Write::Create { path, value } => json!({ "action": "create", "path": path_json(path), "value": value.to_json() }),
                Write::Update { path, value } => json!({ "action": "update", "path": path_json(path), "value": value.to_json() }),
                Write::Delete { path } => json!({ "action": "delete", "path": path_json(path) }),
            })
            .collect(),
    )
}

pub fn write_ok(j: Option<&J>) -> R<WriteOk> {
    let Some(j) = j else { return Ok(WriteOk::default()) };
    let o = obj(j, "writeOk")?;
    let rate_limit = opt(o, "rateLimit")
        .map(|r| {
            let r = obj(r, "rateLimit")?;
            Ok::<_, String>(RateLimit { limit: ranged(r, "limit")?, remaining: ranged(r, "remaining")?, reset_ms: int(r, "resetMs")? })
        })
        .transpose()?;
    Ok(WriteOk { rate_limit })
}

pub fn write_ok_json(w: &WriteOk) -> J {
    match w.rate_limit {
        Some(r) => json!({ "rateLimit": { "limit": r.limit, "remaining": r.remaining, "resetMs": r.reset_ms } }),
        None => json!({}),
    }
}

// ------------------------------------------------------------------ the app's views

pub fn object_ref_json(o: &ObjectRef) -> J {
    json!({ "space": o.space.to_string(), "collection": o.collection.nsid(), "id": o.id })
}

pub fn object_ref(j: &J) -> R<ObjectRef> {
    let o = obj(j, "ref")?;
    Ok(ObjectRef { space: space(string(o, "space")?)?, collection: object_collection(string(o, "collection")?)?, id: string(o, "id")?.to_owned() })
}

/// A collection of merged objects (§4.1). Plans, joins and space info have
/// rules of their own, so they can't be edited as objects.
pub fn object_collection(s: &str) -> R<Collection> {
    Collection::from_nsid(s).filter(|c| c.is_object()).ok_or_else(|| format!("not an object collection: {s}"))
}

/// What a plan is about: an object reference, or `{ space }` for a space.
pub fn subject(j: &J) -> R<Subject> {
    let s = Subject::from_value(&value(j)?).ok_or_else(|| format!("invalid subject: {j}"))?;
    match &s.object {
        Some((c, _)) if !c.is_object() => Err(format!("not an object collection: {}", c.nsid())),
        _ => Ok(s),
    }
}

/// A register the lexicon declares. The engine carries registers it doesn't
/// know, from later drafts, but an app that names one has made a typo, or
/// wants an extension (§4.10).
fn core_register(c: Collection, name: &str) -> R<RegisterName> {
    if c.registers().contains(&name) {
        Ok(RegisterName::core(name))
    } else {
        Err(format!("{} has no register {name}", c.nsid()))
    }
}

/// A register by name: one the lexicon declares, or `ext:` and an
/// extension's NSID, as [`Device::set_plan`] takes it.
pub fn register(c: Collection, name: &str) -> R<RegisterName> {
    match name.strip_prefix("ext:") {
        Some(key) => Ok(RegisterName::Ext(key.to_owned())),
        None => core_register(c, name),
    }
}

/// A new object's registers, shaped as in its record, with extensions under
/// `ext`. `null` counts as absent.
pub fn fields(c: Collection, j: &J) -> R<Vec<(RegisterName, Value)>> {
    let mut out = Vec::new();
    for (name, v) in obj(j, "fields")?.iter().filter(|(_, v)| !v.is_null()) {
        if name == "ext" {
            for (key, v) in obj(v, "ext")?.iter().filter(|(_, v)| !v.is_null()) {
                out.push((RegisterName::Ext(key.clone()), value(v)?));
            }
        } else {
            out.push((core_register(c, name)?, value(v)?));
        }
    }
    Ok(out)
}

/// Registers with a value, shaped as [`fields`] reads them.
fn fields_json(registers: &BTreeMap<RegisterName, Entry>) -> J {
    let (mut out, mut ext) = (Map::new(), Map::new());
    for (name, e) in registers {
        let Some(v) = &e.value else { continue };
        match name {
            RegisterName::Core(n) => out.insert(n.clone(), v.to_json()),
            RegisterName::Ext(k) => ext.insert(k.clone(), v.to_json()),
        };
    }
    if !ext.is_empty() {
        out.insert("ext".into(), J::Object(ext));
    }
    J::Object(out)
}

/// A JSON object of what's present.
fn present<const N: usize>(fields: [(&str, Option<&String>); N]) -> Map<String, J> {
    fields.into_iter().filter_map(|(k, v)| Some((k.to_owned(), J::String(v?.clone())))).collect()
}

fn place_json(p: &Place) -> J {
    let Place { area, project, heading, item, parent } = p;
    let fields = [("area", area), ("project", project), ("heading", heading), ("item", item), ("parent", parent)];
    J::Object(present(fields.map(|(k, v)| (k, v.as_ref()))))
}

pub fn object_info_json(i: &ObjectInfo) -> J {
    json!({
        "object": object_ref_json(&i.object),
        "createdAt": i.merged.created_at.raw,
        "fields": fields_json(&i.merged.registers),
        "place": place_json(&i.place),
        "trashed": i.trashed,
        "active": i.active,
    })
}

pub fn rejected_json(r: &RejectedWrite) -> J {
    let mut m = present([("error", Some(&r.error)), ("title", r.title.as_ref())]);
    m.insert("path".into(), path_json(&r.path));
    J::Object(m)
}

/// The fields of the user's plan for `s`. No plan is `{}`: a plan with every
/// register cleared means the same (§4.9).
pub fn plan_json(d: &Device, s: &Subject) -> J {
    d.plan(s)
        .filter(|v| v.get("subject").and_then(Subject::from_value).as_ref() == Some(s))
        .and_then(|v| parse_overlay(Collection::Plan, &v))
        .map_or_else(|| json!({}), |o| fields_json(&o.registers))
}

pub fn listed_json(l: &Listed) -> J {
    let mut m = Map::new();
    m.insert("object".into(), object_ref_json(&l.object));
    if let Some(d) = l.date {
        m.insert("date".into(), J::String(d.to_string()));
    }
    J::Object(m)
}

pub fn listed(j: &J) -> R<Vec<Listed>> {
    j.as_array()
        .ok_or("listed isn't an array")?
        .iter()
        .map(|l| {
            let o = obj(l, "listed")?;
            Ok(Listed { object: object_ref(field(o, "object")?)?, date: opt_string(o, "date")?.as_deref().map(date).transpose()? })
        })
        .collect()
}

pub fn listed_all_json(ls: &[Listed]) -> J {
    J::Array(ls.iter().map(listed_json).collect())
}

pub fn lists_json(l: &Lists) -> J {
    json!({
        "inbox": listed_all_json(&l.inbox),
        "today": listed_all_json(&l.today),
        "evening": listed_all_json(&l.evening),
        "upcoming": listed_all_json(&l.upcoming),
        "anytime": listed_all_json(&l.anytime),
        "someday": listed_all_json(&l.someday),
        "logbook": listed_all_json(&l.logbook),
        "trash": listed_all_json(&l.trash),
    })
}

pub fn row_json(r: &Row) -> J {
    let date = r.date.map(|d| d.to_string());
    let mut m = present([
        ("title", Some(&r.title)),
        ("notes", r.notes.as_ref()),
        ("state", Some(&r.state)),
        ("date", date.as_ref()),
        ("deadline", r.deadline.as_ref()),
        ("project", r.project.as_ref()),
        ("area", r.area.as_ref()),
        ("reminder", r.reminder.as_ref()),
        ("spaceTitle", r.space_title.as_ref()),
    ]);
    m.insert("object".into(), object_ref_json(&r.object));
    m.insert("evening".into(), J::Bool(r.evening));
    m.insert("trashed".into(), J::Bool(r.trashed));
    m.insert("tags".into(), json!(r.tags));
    m.insert("assignees".into(), json!(r.assignees));
    m.insert("repeats".into(), J::Bool(r.repeats));
    J::Object(m)
}

fn kind_name(k: SpaceKind) -> &'static str {
    match k {
        SpaceKind::Personal => "personal",
        SpaceKind::Shared => "shared",
    }
}

pub fn space_info_json(s: &SpaceInfo) -> J {
    json!({ "space": s.space.to_string(), "kind": kind_name(s.kind), "title": s.title, "readOnly": s.read_only, "joined": s.joined, "unlisted": s.unlisted })
}

/// `{ name, message }`: [`SyncError::name`] and its description.
pub fn sync_error_json(e: &SyncError) -> J {
    json!({ "name": e.name(), "message": e.to_string() })
}

fn pull_error_json(e: &PullError) -> J {
    json!({ "name": match e { PullError::Gap(_) => "Gap", PullError::Verification(_) => "Verification" }, "message": e.to_string() })
}

/// What one sync of a space did, with what the user needs to know about
/// each refused write: its error, and the title of what it was.
pub fn report_json(d: &Device, s: &SpaceRef, pull: &PullReport, flush: &FlushReport) -> J {
    let known = d.rejected(s);
    let refused = |p: &RecordPath| RejectedWrite { path: p.clone(), error: "refused".into(), title: None };
    let rejected: Vec<J> = flush.rejected.iter().map(|p| rejected_json(&known.iter().find(|r| r.path == *p).cloned().unwrap_or_else(|| refused(p)))).collect();
    let mut flush_j = Map::new();
    flush_j.insert("written".into(), json!(flush.written));
    flush_j.insert("rejected".into(), J::Array(rejected));
    flush_j.insert("oversized".into(), J::Array(flush.oversized.iter().map(path_json).collect()));
    flush_j.insert("deferred".into(), json!(flush.deferred));
    if let Some(e) = &flush.stopped {
        flush_j.insert("stopped".into(), sync_error_json(e));
    }
    json!({
        "pull": {
            "pulled": pull.pulled,
            "resynced": pull.resynced.iter().map(|(r, e)| json!({ "repo": r, "reason": pull_error_json(e) })).collect::<Vec<_>>(),
            "failed": pull.failed.iter().map(|(r, e)| json!({ "repo": r, "error": sync_error_json(e) })).collect::<Vec<_>>(),
        },
        "flush": flush_j,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use attodo_sync::obj;

    fn sp() -> SpaceRef {
        SpaceRef::parse("at:space/did:plc:group/at.todos.sharedSpace/kitchen").unwrap()
    }

    fn t(n: u64) -> Tid {
        Tid::new(1_765_000_000_000_000 + n, 3).unwrap()
    }

    fn v() -> Value {
        obj! {"title" => Value::str("milk \u{1F95B}"), "n" => Value::Integer(-7), "b" => Value::Bytes(vec![0, 255, 7]), "l" => Value::Array(vec![Value::Null, Value::Bool(true)])}
    }

    fn commit_of() -> Commit {
        let mut data = [0u8; 32];
        data.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8 * 7);
        Commit { ver: 1, repo: "did:plc:alice".into(), space: sp(), rev: t(9), data }
    }

    /// Through text, as it crosses.
    fn cross(j: J) -> J {
        parse_text(&serde_json::to_string(&j).unwrap()).unwrap()
    }

    #[test]
    fn transport_types_read_back_what_they_wrote() {
        let c = v().cid();
        let path = RecordPath::new("at.todos.item", "3mfa2xyzabc22");

        let page = WritersPage {
            entries: vec![
                WriterEntry { repo: "did:plc:alice".into(), space_rev: t(1), repo_rev: Some(t(2)) },
                WriterEntry { repo: "did:plc:bob".into(), space_rev: t(3), repo_rev: None },
            ],
            cursor: Some("next".into()),
        };
        assert_eq!(writers_page(&cross(writers_page_json(&page))).unwrap(), page);
        let last = WritersPage { entries: vec![], cursor: None };
        assert_eq!(writers_page(&cross(writers_page_json(&last))).unwrap(), last);

        let ops = OpsPage {
            ops: vec![
                OpEntry { rev: t(4), path: path.clone(), cid: Some(c.clone()), prev: None, value: Some(v()) },
                OpEntry { rev: t(5), path: path.clone(), cid: None, prev: Some(c.clone()), value: None },
            ],
            commit: commit_of(),
            cursor: None,
        };
        assert_eq!(ops_page(&cross(ops_page_json(&ops))).unwrap(), ops);

        let rec = Some((c.clone(), v()));
        assert_eq!(record(Some(&cross(record_json(&rec)))).unwrap(), rec);
        assert_eq!(record(None).unwrap(), None);

        let snap = Snapshot { commit: commit_of(), records: vec![(path.clone(), c, v())] };
        assert_eq!(snapshot(&cross(snapshot_json(&snap))).unwrap(), snap);

        let ws = vec![
            Write::Create { path: path.clone(), value: v() },
            Write::Update { path: path.clone(), value: Value::str("x") },
            Write::Delete { path },
        ];
        assert_eq!(writes(&cross(writes_json(&ws))).unwrap(), ws);

        for ok in [WriteOk { rate_limit: None }, WriteOk { rate_limit: Some(RateLimit { limit: 5000, remaining: 12, reset_ms: 1_765_003_600_000 }) }] {
            assert_eq!(write_ok(Some(&cross(write_ok_json(&ok)))).unwrap(), ok);
        }
        assert_eq!(write_ok(None).unwrap(), WriteOk::default());
    }

    #[test]
    fn results_and_errors_read_back() {
        let errors = [
            TransportError::Network("offline".into()),
            TransportError::Server { status: 502, message: "bad gateway".into() },
            TransportError::RateLimited { retry_after_ms: 1500 },
            TransportError::Xrpc { status: 400, error: "InvalidRecord".into(), message: "writes/0/value".into() },
        ];
        for e in errors {
            let r: TResult<Option<(Cid, Value)>> = Err(e);
            assert_eq!(result(&cross(result_json(&r, record_json)), record).unwrap(), r);
        }
        // A call that found nothing: `value` is absent.
        let none: TResult<Option<(Cid, Value)>> = Ok(None);
        assert_eq!(result_json(&none, record_json), json!({ "ok": true }));
        assert_eq!(result(&json!({ "ok": true }), record).unwrap(), none);
        // What JavaScript sends, loosely typed.
        let e = result(&json!({ "ok": false, "error": { "kind": "rateLimited", "retryAfterMs": 1.2 } }), record).unwrap();
        assert_eq!(e, Err(TransportError::RateLimited { retry_after_ms: 2 }));
        let e = result(&json!({ "ok": false, "error": { "kind": "network" } }), record).unwrap();
        assert_eq!(e, Err(TransportError::Network(String::new())));
    }

    #[test]
    fn malformed_answers_are_refused() {
        let good = cross(ops_page_json(&OpsPage { ops: vec![], commit: commit_of(), cursor: None }));
        for (k, bad) in [("rev", json!("not a tid")), ("data", json!({ "$bytes": "AAAA" })), ("space", json!("kitchen")), ("ver", json!("1"))] {
            let mut j = good.clone();
            j["commit"][k] = bad;
            assert!(ops_page(&j).is_err(), "{k}");
        }
        assert!(result(&json!({ "ok": "yes" }), record).is_err());
        assert!(result(&json!({ "ok": false, "error": { "kind": "gremlins" } }), record).is_err());
        assert!(writes(&json!([{ "action": "upsert", "path": { "collection": "a.b.c", "rkey": "x" } }])).is_err());
        // Floats aren't in the data model.
        assert!(record(Some(&json!({ "cid": v().cid().to_string(), "value": { "n": 1.5 } }))).is_err());
    }

    #[test]
    fn lone_surrogates_cross_as_javascript_encodes_them() {
        assert_eq!(parse_text(r#"{"t":"a\ud800b"}"#).unwrap(), json!({ "t": "a\u{FFFD}b" }));
    }

    #[test]
    fn listed_objects_read_back() {
        let ls = vec![
            Listed { object: ObjectRef { space: sp(), collection: Collection::Item, id: "3mfa2xyzabc22".into() }, date: LocalDate::new(2026, 12, 6) },
            Listed { object: ObjectRef { space: sp(), collection: Collection::Project, id: "p".into() }, date: None },
        ];
        assert_eq!(listed(&cross(listed_all_json(&ls))).unwrap(), ls);
        for c in ["at.todos.nope", "at.todos.plan", "at.todos.join", "at.todos.spaceInfo"] {
            assert!(object_ref(&json!({ "space": sp().to_string(), "collection": c, "id": "x" })).is_err(), "{c}");
        }
    }

    #[test]
    fn fields_read_back() {
        let now = 1_765_000_000_000_000;
        let mut d = Device::new("did:plc:alice", 1, 1);
        d.add_space(&sp(), SpaceKind::Shared);
        let j = json!({
            "title": "Ship v2",
            "deadline": "2026-12-24",
            "placement": { "area": "work", "position": "a0" },
            "ext": { "com.example.timer.estimate": { "minutes": 90 } },
        });
        let o = ObjectRef { space: sp(), collection: Collection::Item, id: "x".into() };
        d.create(&o.space, o.collection, &o.id, &fields(o.collection, &cross(j.clone())).unwrap(), now).unwrap();
        let written = |d: &Device| object_info_json(&d.info(&o).unwrap())["fields"].clone();
        assert_eq!(written(&d), j);
        // Cleared registers are left out, and `ext` with the last of them.
        for name in ["deadline", "ext:com.example.timer.estimate"] {
            d.set(&o.space, o.collection, &o.id, &register(o.collection, name).unwrap(), None, now + 1).unwrap();
        }
        assert_eq!(written(&d), json!({ "title": "Ship v2", "placement": { "area": "work", "position": "a0" } }));
        assert_eq!(fields(Collection::Item, &json!({ "notes": null, "ext": { "com.example.a": null } })).unwrap(), vec![]);
    }

    #[test]
    fn only_declared_registers_are_named() {
        for bad in ["deadlin", "createdAt", "deleted", "clock", "ext", "$type", "reminder"] {
            assert!(register(Collection::Item, bad).is_err(), "{bad}");
        }
        assert!(fields(Collection::Area, &json!({ "deadline": "2026-12-24" })).is_err());
        assert!(fields(Collection::Item, &json!({ "ext:com.example.a": 1 })).is_err());
        assert!(fields(Collection::Item, &json!({ "ext": { "com.example.a": 1.5 } })).is_err());
        assert!(register(Collection::Plan, "subject").is_err());
        assert!(register(Collection::Plan, "reminder").is_ok());
    }

    #[test]
    fn subjects_are_spaces_or_objects() {
        let space = sp().to_string();
        assert_eq!(subject(&json!({ "space": space })).unwrap(), Subject::space(&sp()));
        let item = json!({ "space": space, "collection": "at.todos.item", "id": "x" });
        assert_eq!(subject(&item).unwrap(), Subject::object(&sp(), Collection::Item, "x"));
        for bad in [json!({ "space": space, "id": "x" }), json!({ "space": "kitchen" }), json!({ "space": space, "collection": "at.todos.join", "id": "self" }), json!({ "space": space, "collection": "at.todos.item", "id": "a b" })] {
            assert!(subject(&bad).is_err(), "{bad}");
        }
    }
}
