//! The user's own overlays, and how copies of one are joined.
//!
//! A device never forgets what it has written. For each of the user's own
//! records it keeps the *high-water copy*: the join of every version it has
//! written or pulled. The record is dirty while the copy on the server is not
//! that join, and flushing writes the join.
//!
//! Draft 0 of SPEC §5.4 instead kept a change in the outbox "until sync shows
//! that register at its clock or newer", then forgot it (draft 1 adopts the
//! high-water copy). That loses edits: device
//! A's write is confirmed and dropped from its outbox, then device B's racing
//! write (prepared before A's landed, and replacing the whole record) erases
//! it from the server, and no device still has it. `attodo-model` finds this
//! in a handful of steps. With the high-water copy, A sees its register go
//! backwards on its next pull and writes it again. See VERIFICATION.md ("Lost
//! updates between a user's own devices").
//!
//! [`join`] is a join-semilattice operation (commutative, associative,
//! idempotent; `tests/properties.rs`), so the order in which a device learns
//! about versions never matters:
//!
//! - each register (core or extension) takes the greater entry under
//!   [`lww_cmp`](crate::overlay::lww_cmp);
//! - `createdAt` takes the earliest;
//! - for an object, a valid `deleted` absorbs everything else: the join is
//!   the minimal tombstone `{ $type, createdAt?, deleted, clock: {} }` with
//!   the earliest deletion (§5.6). It keeps `createdAt`, which draft 0's
//!   `{ deleted, clock: {} }` (§5.6) dropped: without it, a creator deleting their
//!   object makes it stop *existing* (§5.3) rather than be *deleted*, so other
//!   members never compact their overlays, and a repeat instance with a
//!   deterministic id (§7) looks unmaterialized (VERIFICATION.md). A plan has
//!   no `deleted`: there it is a property like any other;
//! - everything the join doesn't understand (properties without clocks, clock
//!   entries that aren't TIDs, extension values without clocks) is kept, so
//!   a device never erases another app's data (§5.4); where both copies
//!   have a different such value, the greater DRISL encoding is kept;
//! - an `ext`, `clock` or `clock.ext` that isn't an object, which the lexicon
//!   doesn't allow, is kept too, until a copy with an object there joins in
//!   (see `Shape`). So a copy that isn't an overlay becomes one when this
//!   app joins anything into it, adoption included.
//!
//! That last rule makes the join a semilattice, but it would also stop
//! another app from ever *changing* such a value: the device would join the
//! old one back and rewrite it on every flush. So when a device takes in the
//! server's copy of its record it uses [`rebase`] instead: registers,
//! `createdAt` and `deleted` join as above, and everything else is the
//! server's. This app never writes those parts, so the server's copy is the
//! newest it has seen.

use crate::datetime::Timestamp;
use crate::overlay::{lww_max, Deletion, Entry, RegisterName};
use crate::schema::Collection;
use crate::tid::Tid;
use crate::value::{Object, Value};
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
struct Parts {
    created_at: Option<Value>,
    deleted: Option<Deletion>,
    shape: Shape,
    regs: BTreeMap<String, Entry>,
    ext_regs: BTreeMap<String, Entry>,
    /// What the join doesn't understand, kept as it is.
    opaque: Opaque,
}

/// Which of `clock`, `clock.ext` and `ext` are objects, as the lexicon
/// requires (an object `clock` is what makes the record an overlay, §5.3).
/// Anything else in one of those places is kept as it is (audit finding 12)
/// until a copy with an object there joins in; while `ext` isn't an object,
/// readers drop the record's extension entries as invalid, so keeping it
/// keeps what the record means.
///
/// The join "or"s these bits, and they only turn on: the outcome doesn't
/// depend on the order copies are joined in. (Deciding instead by whether
/// the composed object would hold anything isn't associative: an extension
/// whose value is later cleared would bring a dropped non-object `ext` back
/// in one order and not the other.) So that a bit survives being written,
/// an empty object is written out rather than left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Shape {
    clock: bool,
    clock_ext: bool,
    ext: bool,
}

impl Shape {
    fn or(self, o: Shape) -> Shape {
        Shape { clock: self.clock || o.clock, clock_ext: self.clock_ext || o.clock_ext, ext: self.ext || o.ext }
    }

    /// What holding these entries requires: every entry is in `clock`, an
    /// extension's in `clock.ext`, and an extension's value in `ext`.
    fn implied(regs: &BTreeMap<String, Entry>, ext_regs: &BTreeMap<String, Entry>) -> Shape {
        Shape {
            clock: !regs.is_empty() || !ext_regs.is_empty(),
            clock_ext: !ext_regs.is_empty(),
            ext: ext_regs.values().any(|e| e.value.is_some()),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Opaque {
    props: BTreeMap<String, Value>,
    clock_extra: BTreeMap<String, Value>,
    ext_extra: BTreeMap<String, Value>,
    clock_ext_extra: BTreeMap<String, Value>,
    /// `clock`, `ext` or `clock.ext` when present but not an object.
    clock: Option<Value>,
    ext: Option<Value>,
    clock_ext: Option<Value>,
}

impl Opaque {
    /// The semilattice join: per key, the greater DRISL encoding.
    fn join(a: Opaque, b: Opaque) -> Opaque {
        let one = |x: Option<Value>, y: Option<Value>| match (x, y) {
            (Some(x), Some(y)) => Some(cbor_max(x, y)),
            (x, y) => x.or(y),
        };
        Opaque {
            props: join_opaque(a.props, b.props),
            clock_extra: join_opaque(a.clock_extra, b.clock_extra),
            ext_extra: join_opaque(a.ext_extra, b.ext_extra),
            clock_ext_extra: join_opaque(a.clock_ext_extra, b.clock_ext_extra),
            clock: one(a.clock, b.clock),
            ext: one(a.ext, b.ext),
            clock_ext: one(a.clock_ext, b.clock_ext),
        }
    }

    /// Drops what has become a register, and what isn't an object where
    /// `shape` says there is one.
    fn retain(mut self, shape: Shape, regs: &BTreeMap<String, Entry>, ext_regs: &BTreeMap<String, Entry>) -> Opaque {
        self.props.retain(|k, _| !regs.contains_key(k));
        self.clock_extra.retain(|k, _| !regs.contains_key(k));
        self.clock_ext_extra.retain(|k, _| !ext_regs.contains_key(k));
        self.ext_extra.retain(|k, _| !ext_regs.contains_key(k));
        if shape.clock {
            self.clock = None;
        }
        if shape.clock_ext {
            self.clock_ext = None;
        }
        if shape.ext {
            self.ext = None;
        }
        self
    }
}

fn cbor_max(a: Value, b: Value) -> Value {
    if a == b || a.to_cbor() > b.to_cbor() {
        a
    } else {
        b
    }
}

/// Earliest valid timestamp first; invalid values after every valid one.
fn created_at_cmp(a: &Value, b: &Value) -> Ordering {
    let key = |v: &Value| v.as_str().and_then(Timestamp::parse);
    match (key(a), key(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.to_cbor().cmp(&b.to_cbor()),
    }
}

fn decompose(c: Collection, v: &Value) -> Parts {
    let mut p = Parts::default();
    let Some(o) = v.as_object() else { return p };
    let empty = Object::new();
    let object_or = |v: Option<&Value>, slot: &mut Option<Value>| -> Object {
        match v {
            Some(Value::Object(m)) => m.clone(),
            Some(other) => {
                *slot = Some(other.clone());
                empty.clone()
            }
            None => empty.clone(),
        }
    };
    let clock = object_or(o.get("clock"), &mut p.opaque.clock);
    let ext = object_or(o.get("ext"), &mut p.opaque.ext);
    let clock_ext = object_or(clock.get("ext"), &mut p.opaque.clock_ext);
    p.shape = Shape {
        clock: matches!(o.get("clock"), Some(Value::Object(_))),
        clock_ext: matches!(clock.get("ext"), Some(Value::Object(_))),
        ext: matches!(o.get("ext"), Some(Value::Object(_))),
    };

    for (name, cv) in &clock {
        if name == "ext" {
            continue;
        }
        match cv.as_str().and_then(Tid::parse) {
            Some(t) if !c.is_reserved(name) => {
                p.regs.insert(name.clone(), Entry { clock: t, value: o.get(name).cloned() });
            }
            _ => {
                p.opaque.clock_extra.insert(name.clone(), cv.clone());
            }
        }
    }
    for (key, cv) in &clock_ext {
        match cv.as_str().and_then(Tid::parse) {
            Some(t) => {
                p.ext_regs.insert(key.clone(), Entry { clock: t, value: ext.get(key).cloned() });
            }
            None => {
                p.opaque.clock_ext_extra.insert(key.clone(), cv.clone());
            }
        }
    }
    for (key, ev) in &ext {
        if !p.ext_regs.contains_key(key) {
            p.opaque.ext_extra.insert(key.clone(), ev.clone());
        }
    }
    for (k, val) in o {
        match k.as_str() {
            "$type" | "clock" | "ext" => {}
            "createdAt" => p.created_at = Some(val.clone()),
            // Only objects are deleted (§5.6); on a plan it's a property.
            "deleted" if c.is_object() => match Deletion::parse(val) {
                Some(d) => p.deleted = Some(d),
                None => {
                    p.opaque.props.insert(k.clone(), val.clone());
                }
            },
            _ if p.regs.contains_key(k) => {}
            _ => {
                p.opaque.props.insert(k.clone(), val.clone());
            }
        }
    }
    p
}

fn join_regs(a: BTreeMap<String, Entry>, b: BTreeMap<String, Entry>) -> BTreeMap<String, Entry> {
    let mut out = a;
    for (k, e) in b {
        match out.get(&k) {
            Some(cur) if std::ptr::eq(lww_max(cur, &e), cur) => {}
            _ => {
                out.insert(k, e);
            }
        }
    }
    out
}

fn join_opaque(a: BTreeMap<String, Value>, b: BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let mut out = a;
    for (k, v) in b {
        let joined = match out.remove(&k) {
            Some(cur) => cbor_max(cur, v),
            None => v,
        };
        out.insert(k, joined);
    }
    out
}

/// The minimal tombstone for a deletion: `{ $type, deleted, clock: {} }`.
/// Joined with an overlay holding `createdAt`, it keeps it.
pub fn tombstone(c: Collection, deletion: &Value) -> Value {
    crate::obj! {
        "$type" => Value::str(c.nsid()),
        "deleted" => deletion.clone(),
        "clock" => Value::Object(Object::new()),
    }
}

/// An empty overlay: `{ $type, clock: {} }`.
pub fn skeleton(c: Collection) -> Value {
    crate::obj! { "$type" => Value::str(c.nsid()), "clock" => Value::Object(Object::new()) }
}

fn compose(c: Collection, p: Parts) -> Value {
    if let Some(d) = p.deleted {
        let mut t = tombstone(c, &d.value);
        if let (Some(ca), Some(o)) = (p.created_at, t.as_object_mut()) {
            o.insert("createdAt".into(), ca);
        }
        return t;
    }
    let q = p.opaque;
    let mut o: Object = q.props;
    // A property that is a register on either side is a register.
    for k in p.regs.keys() {
        o.remove(k);
    }
    o.insert("$type".into(), Value::str(c.nsid()));
    if let Some(ca) = p.created_at {
        o.insert("createdAt".into(), ca);
    }
    let mut clock: Object = q.clock_extra;
    for (k, e) in &p.regs {
        clock.insert(k.clone(), Value::String(e.clock.to_string()));
        if let Some(v) = &e.value {
            o.insert(k.clone(), v.clone());
        }
    }
    let mut ext: Object = q.ext_extra;
    let mut clock_ext: Object = q.clock_ext_extra;
    for (k, e) in &p.ext_regs {
        ext.remove(k);
        clock_ext.insert(k.clone(), Value::String(e.clock.to_string()));
        if let Some(v) = &e.value {
            ext.insert(k.clone(), v.clone());
        }
    }
    // Each of `clock.ext`, `ext` and `clock`: an object if `shape` says so,
    // else what was there (or nothing). Entries come only from objects, so
    // there are none to lose in the second case.
    let slot = |object: bool, m: Object, other: Option<Value>| -> Option<Value> {
        if object {
            Some(Value::Object(m))
        } else {
            debug_assert!(m.is_empty(), "entries come only from objects");
            other
        }
    };
    if let Some(x) = slot(p.shape.clock_ext, clock_ext, q.clock_ext) {
        clock.insert("ext".into(), x);
    }
    if let Some(x) = slot(p.shape.ext, ext, q.ext) {
        o.insert("ext".into(), x);
    }
    // A record with no `clock`, or one that isn't an object, isn't an
    // overlay (§5.3), and stays one that isn't until a copy that is joins it.
    if let Some(x) = slot(p.shape.clock, clock, q.clock) {
        o.insert("clock".into(), x);
    }
    Value::Object(o)
}

/// Joins `pa` and `pb`; with `rebase`, takes what isn't understood from `pb`.
fn join_parts(c: Collection, pa: Parts, pb: Parts, rebase: bool) -> Value {
    let deleted = match (pa.deleted, pb.deleted) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    let created_at = match (pa.created_at, pb.created_at) {
        (Some(x), Some(y)) => Some(if created_at_cmp(&x, &y) == Ordering::Greater { y } else { x }),
        (x, y) => x.or(y),
    };
    let regs = join_regs(pa.regs, pb.regs);
    let ext_regs = join_regs(pa.ext_regs, pb.ext_regs);
    let implied = Shape::implied(&regs, &ext_regs);
    let (shape, opaque) = if rebase {
        (pb.shape.or(implied), pb.opaque)
    } else {
        (pa.shape.or(pb.shape).or(implied), Opaque::join(pa.opaque, pb.opaque))
    };
    let opaque = opaque.retain(shape, &regs, &ext_regs);
    compose(c, Parts { created_at, deleted, shape, regs, ext_regs, opaque })
}

/// Joins two copies of the user's own record of collection `c`.
pub fn join(c: Collection, a: &Value, b: &Value) -> Value {
    join_parts(c, decompose(c, a), decompose(c, b), false)
}

/// Takes the server's copy of the user's record into the high-water copy
/// `local`: [`join`] for registers, `createdAt` and `deleted`, and the
/// server's copy for everything else (see the module docs).
pub fn rebase(c: Collection, local: &Value, server: &Value) -> Value {
    join_parts(c, decompose(c, local), decompose(c, server), true)
}

/// The canonical form of a record: what [`join`] of it with itself gives.
pub fn normalize(c: Collection, v: &Value) -> Value {
    join(c, v, v)
}

/// A record holding just one register entry.
pub fn single(c: Collection, name: &RegisterName, entry: &Entry) -> Value {
    let mut p = Parts::default();
    match name {
        RegisterName::Core(n) => {
            p.regs.insert(n.clone(), entry.clone());
        }
        RegisterName::Ext(n) => {
            p.ext_regs.insert(n.clone(), entry.clone());
        }
    }
    p.shape = Shape::implied(&p.regs, &p.ext_regs);
    compose(c, p)
}

/// A record holding just a `createdAt`.
pub fn created(c: Collection, created_at: &str) -> Value {
    let shape = Shape { clock: true, ..Shape::default() };
    compose(c, Parts { created_at: Some(Value::str(created_at)), shape, ..Parts::default() })
}

/// The register entries of an own record, read syntactically (no lexicon
/// validation): the clocks a writer has "seen" in it.
pub fn entries(c: Collection, v: &Value) -> BTreeMap<RegisterName, Entry> {
    let p = decompose(c, v);
    p.regs
        .into_iter()
        .map(|(k, e)| (RegisterName::Core(k), e))
        .chain(p.ext_regs.into_iter().map(|(k, e)| (RegisterName::Ext(k), e)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obj;

    fn t(n: u64) -> Value {
        Value::String(Tid(1 << 60 | n).to_string())
    }

    #[test]
    fn join_keeps_both_devices_registers_and_unknowns() {
        let a = obj! {
            "$type" => Value::str("at.todos.item"),
            "createdAt" => Value::str("2026-12-05T10:00:00Z"),
            "title" => Value::str("A"),
            "futureField" => Value::Integer(7),
            "ext" => obj! {"com.example.timer.estimate" => Value::Integer(90)},
            "clock" => obj! {"title" => t(1), "futureField" => t(1), "ext" => obj! {"com.example.timer.estimate" => t(2)}},
        };
        let b = obj! {
            "$type" => Value::str("at.todos.item"),
            "createdAt" => Value::str("2026-12-05T10:00:00Z"),
            "title" => Value::str("B"),
            "notes" => Value::str("n"),
            "clock" => obj! {"title" => t(3), "notes" => t(3)},
        };
        let j = join(Collection::Item, &a, &b);
        assert_eq!(j, join(Collection::Item, &b, &a));
        assert_eq!(j.get("title"), Some(&Value::str("B")));
        assert_eq!(j.get("notes"), Some(&Value::str("n")));
        assert_eq!(j.get("futureField"), Some(&Value::Integer(7)));
        assert_eq!(j.get("ext").unwrap().get("com.example.timer.estimate"), Some(&Value::Integer(90)));
        assert_eq!(join(Collection::Item, &j, &a), j);
    }

    /// Audit finding 12a: another app lowers a property this app doesn't know.
    #[test]
    fn rebase_takes_the_servers_unknowns() {
        let mine = obj! {
            "$type" => Value::str("at.todos.item"), "futureFlag" => Value::Integer(1),
            "title" => Value::str("mine"), "clock" => obj! {"title" => t(5)},
        };
        let theirs = obj! {
            "$type" => Value::str("at.todos.item"), "futureFlag" => Value::Integer(0),
            "title" => Value::str("old"), "clock" => obj! {"title" => t(1)},
        };
        let r = rebase(Collection::Item, &mine, &theirs);
        assert_eq!(r.get("futureFlag"), Some(&Value::Integer(0)), "the server's unknowns");
        assert_eq!(r.get("title"), Some(&Value::str("mine")), "the join's registers");
        // And it settles: taking the same server copy in again changes nothing.
        assert_eq!(rebase(Collection::Item, &r, &theirs), r);
        // A property the other app removed is removed.
        let gone = obj! {"$type" => Value::str("at.todos.item"), "clock" => obj! {}};
        assert_eq!(rebase(Collection::Item, &mine, &gone).get("futureFlag"), None);
    }

    /// Audit finding 12b: malformed `ext`, `clock.ext` and `clock` survive.
    #[test]
    fn keeps_what_it_does_not_understand() {
        let rec = obj! {"$type" => Value::str("at.todos.item"), "ext" => Value::str("v2 format"), "clock" => obj! {"ext" => Value::str("v2 format")}};
        assert_eq!(normalize(Collection::Item, &rec), rec);
        let rec = obj! {"$type" => Value::str("at.todos.item"), "clock" => Value::Integer(3)};
        assert_eq!(normalize(Collection::Item, &rec), rec);
        // A register on the other side replaces what isn't understood.
        let with = obj! {"$type" => Value::str("at.todos.item"), "title" => Value::str("x"), "clock" => obj! {"title" => t(1)}};
        let j = join(Collection::Item, &rec, &with);
        assert_eq!(j.get("clock").and_then(|c| c.get("title")), Some(&t(1)));
        // So does any overlay, even one with no entries: adopting a
        // `createdAt` into a copy that isn't an overlay makes it one.
        let j = join(Collection::Item, &rec, &created(Collection::Item, "2026-12-05T10:00:00Z"));
        assert_eq!(j.get("clock"), Some(&Value::Object(Object::new())));
        // An `ext` that isn't an object, beside extension clocks: readers
        // drop those entries as invalid. Joining in a core register keeps it
        // so, rather than turning them into clears; an `ext` object replaces
        // it, and an emptied one is still written, so the order of joins
        // doesn't matter.
        let odd = obj! {"$type" => Value::str("at.todos.item"), "ext" => Value::str("x"), "clock" => obj! {"ext" => obj! {"com.example.x" => t(2)}}};
        let title = single(Collection::Item, &RegisterName::Core("title".into()), &Entry { clock: Tid(1 << 60 | 1), value: Some(Value::str("t")) });
        assert_eq!(join(Collection::Item, &odd, &title).get("ext"), Some(&Value::str("x")));
        let set = single(Collection::Item, &RegisterName::Ext("com.example.x".into()), &Entry { clock: Tid(1 << 60 | 1), value: Some(Value::Integer(1)) });
        let j = join(Collection::Item, &odd, &set);
        assert_eq!(j.get("ext"), Some(&Value::Object(Object::new())), "x's newer clear wins, in an object");
        assert_eq!(join(Collection::Item, &j, &odd), j);
        // A record with no clock at all keeps having none.
        let bare = obj! {"$type" => Value::str("at.todos.item"), "x" => Value::Integer(1)};
        assert_eq!(normalize(Collection::Item, &bare), bare);
    }

    /// Audit finding 12c: `deleted` on a plan is just a property.
    #[test]
    fn plans_have_no_deletion() {
        let plan = obj! {
            "$type" => Value::str("at.todos.plan"),
            "subject" => obj! {"space" => Value::str("at:space/did:plc:abc/at.todos.sharedSpace/x")},
            "deleted" => obj! {"at" => Value::str("2026-12-05T10:00:00Z")},
            "include" => Value::str("none"), "clock" => obj! {"include" => t(1)},
        };
        assert_eq!(normalize(Collection::Plan, &plan), plan);
    }

    #[test]
    fn deletion_absorbs() {
        let a = obj! {"$type" => Value::str("at.todos.item"), "title" => Value::str("x"), "clock" => obj! {"title" => t(9)}};
        let d = obj! {"at" => Value::str("2026-12-05T10:00:00Z")};
        let j = join(Collection::Item, &a, &tombstone(Collection::Item, &d));
        assert_eq!(j, tombstone(Collection::Item, &d));
        let created = join(Collection::Item, &a, &created(Collection::Item, "2026-12-05T09:00:00Z"));
        let j = join(Collection::Item, &created, &tombstone(Collection::Item, &d));
        assert_eq!(j.get("createdAt"), Some(&Value::str("2026-12-05T09:00:00Z")));
        assert_eq!(j.get("title"), None);
    }
}
