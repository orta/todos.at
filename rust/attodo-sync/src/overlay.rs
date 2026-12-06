//! Overlays: one author's record for one object (SPEC §5.1), parsed into
//! registers with clocks (§5.2) and validated (§5.5).

use crate::datetime::Timestamp;
use crate::schema::{self, Collection};
use crate::syntax::is_valid_nsid;
use crate::tid::Tid;
use crate::value::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// A register: a top-level property, or one app extension under `ext` (§4.10).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RegisterName {
    Core(String),
    Ext(String),
}

impl RegisterName {
    pub fn core(s: &str) -> RegisterName {
        RegisterName::Core(s.to_owned())
    }
}

/// One author's write to one register: its clock, and its value, or `None`
/// when the author cleared the register at that clock.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub clock: Tid,
    pub value: Option<Value>,
}

/// The last-writer-wins order on entries: by clock, then, for equal clocks, by
/// the DRISL encoding of the value, with a cleared register lowest.
///
/// This is a total order on distinct entries (DRISL is injective), so "the
/// greatest entry" is well defined for any set of them, whoever holds them.
///
/// Draft 0 of SPEC §5.3 broke clock ties by author DID instead (draft 1
/// adopts this order). That made the merged value depend on *who* holds an
/// entry, which breaks two things the spec relies on: adoption (§5.7) copies another author's entry under the
/// adopter's DID, so after the departed author is dropped a third author's
/// different value at the same clock can win; and a user's own devices, which
/// share one DID, have nothing to break a tie between them. Equal clocks are
/// not hypothetical: `nextClock` bumps lagging devices to `seen + 1`, and
/// atproto's own TID generator draws clock ids from only 32 values. See
/// VERIFICATION.md ("Merge tie-break"); `proofs/merge.rs` has the
/// counterexample and the proof for this order.
pub fn lww_cmp(a: &Entry, b: &Entry) -> Ordering {
    a.clock.cmp(&b.clock).then_with(|| match (&a.value, &b.value) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => {
            if x == y {
                Ordering::Equal
            } else {
                x.to_cbor().cmp(&y.to_cbor())
            }
        }
    })
}

/// The greater of two entries under [`lww_cmp`].
pub fn lww_max<'a>(a: &'a Entry, b: &'a Entry) -> &'a Entry {
    if lww_cmp(a, b) == Ordering::Less {
        b
    } else {
        a
    }
}

/// `at.todos.defs#deletion`, ordered by `at` (as a [`Timestamp`]), then by the
/// encoding of the whole value, so the earliest is well defined.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Deletion {
    pub at: Timestamp,
    pub value: Value,
}

impl Deletion {
    pub fn parse(v: &Value) -> Option<Deletion> {
        if !schema::deletion(v) {
            return None;
        }
        let at = Timestamp::parse(v.get("at")?.as_str()?)?;
        Some(Deletion { at, value: v.clone() })
    }

    pub fn moved_to(&self) -> Option<&Value> {
        self.value.get("movedTo")
    }
}

impl Ord for Deletion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.at.cmp(&other.at).then_with(|| {
            if self.value == other.value {
                Ordering::Equal
            } else {
                self.value.to_cbor().cmp(&other.value.to_cbor())
            }
        })
    }
}

impl PartialOrd for Deletion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// An author's overlay as readers see it: only the parts that pass validation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Overlay {
    pub created_at: Option<Timestamp>,
    pub deleted: Option<Deletion>,
    pub registers: BTreeMap<RegisterName, Entry>,
}

/// Parses an overlay record of an object collection, or a plan.
///
/// Returns `None` when the record fails as a whole (§5.5): it is not an
/// object, its `$type` is not `collection`, its `clock` is not an object, or
/// (for plans) its `subject` is not a valid object reference. Otherwise:
///
/// - `createdAt` and `deleted` are kept if valid, and dropped on their own if
///   not (they are not registers);
/// - each `clock` entry that is a valid TID, for a property that isn't
///   reserved, is a register; its value is the property, validated against
///   the lexicon, and a register whose value fails is dropped as if it had no
///   clock entry; no property means the author cleared it;
/// - each `clock.ext` entry keyed by a valid NSID with a valid TID is an
///   extension register, with its value from `ext`; extension values are not
///   validated here (only an app that uses one can, §4.10);
/// - properties with no clock entry are ignored.
pub fn parse_overlay(collection: Collection, record: &Value) -> Option<Overlay> {
    let o = record.as_object()?;
    if o.get("$type").and_then(Value::as_str) != Some(collection.nsid()) {
        return None;
    }
    let clock = o.get("clock")?.as_object()?;
    if collection == Collection::Plan && !o.get("subject").is_some_and(schema::object_ref) {
        return None;
    }
    let mut overlay = Overlay::default();
    if collection != Collection::Plan {
        overlay.created_at = o.get("createdAt").and_then(Value::as_str).and_then(Timestamp::parse);
        overlay.deleted = o.get("deleted").and_then(Deletion::parse);
    }
    for (name, c) in clock {
        if name == "ext" || collection.is_reserved(name) {
            continue;
        }
        let Some(clock) = c.as_str().and_then(Tid::parse) else { continue };
        let value = o.get(name);
        if let Some(v) = value {
            if !schema::validate_register(collection, name, v) {
                continue;
            }
        }
        overlay
            .registers
            .insert(RegisterName::Core(name.clone()), Entry { clock, value: value.cloned() });
    }
    if let Some(ext_clock) = clock.get("ext").and_then(Value::as_object) {
        // An `ext` that isn't an object holds no values: each extension
        // entry is a clear, as `record.ext?.[key]` reads it. (Dropping the
        // entries instead would make a user's own record mean something else
        // once their device rewrites `ext` as an object; `own.rs`.)
        let ext = o.get("ext").and_then(Value::as_object);
        for (key, c) in ext_clock {
            if !is_valid_nsid(key) {
                continue;
            }
            let Some(clock) = c.as_str().and_then(Tid::parse) else { continue };
            let value = ext.and_then(|e| e.get(key)).cloned();
            overlay.registers.insert(RegisterName::Ext(key.clone()), Entry { clock, value });
        }
    }
    Some(overlay)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obj;

    fn tid(n: u64) -> Value {
        Value::String(Tid::new(1 << 50 | n, 0).unwrap().to_string())
    }

    /// The per-register rule of `adopt::plan_adoption` (departure 15),
    /// restated over `lww_max`: copy the departed writer's entry when it is
    /// the winner and nobody else holds it, joining it into the adopter's
    /// own. Then dropping the departed writer leaves the winner as it was.
    ///
    /// The rule and the claim use only maxima and equality under `lww_cmp`,
    /// a total order that is equal only for equal entries (Kani,
    /// `proofs::merge`). So whether the claim holds depends only on how the
    /// three entries compare, and clocks 1 to 3 on one value give every way
    /// three entries can compare (all 13 weak orders). With mine and the
    /// other member's each present or not, that is every case.
    /// `adoption_preserves_merged_objects` (proptest) runs `plan_adoption`
    /// itself on random spaces.
    #[test]
    fn adoption_keeps_the_winner_however_the_entries_compare() {
        fn max_of<'a>(entries: &[Option<&'a Entry>]) -> Option<&'a Entry> {
            entries.iter().flatten().fold(None, |best, e| Some(best.map_or(*e, |b| lww_max(b, e))))
        }
        let entry = |clock| Entry { clock: Tid(clock), value: Some(Value::Bool(true)) };
        let mut orders = std::collections::BTreeSet::new();
        for (cm, cd, co) in (1..=3).flat_map(|a| (1..=3).flat_map(move |b| (1..=3).map(move |c| (a, b, c)))) {
            orders.insert([cm.cmp(&cd), cm.cmp(&co), cd.cmp(&co)]);
            let (m, departed, o) = (entry(cm), entry(cd), entry(co));
            for (has_mine, has_other) in [(false, false), (false, true), (true, false), (true, true)] {
                let mine = has_mine.then_some(&m);
                let other = has_other.then_some(&o);
                let with = max_of(&[mine, Some(&departed), other]);
                let without = max_of(&[mine, other]);
                let adopted = if with == Some(&departed) && without != Some(&departed) {
                    Some(mine.map_or(&departed, |m| lww_max(m, &departed)))
                } else {
                    mine
                };
                assert_eq!(max_of(&[adopted, other]), with, "clocks {cm} {cd} {co}, mine {has_mine}, other {has_other}");
            }
        }
        assert_eq!(orders.len(), 13);
    }

    #[test]
    fn parses_registers_and_drops_invalid() {
        let rec = obj! {
            "$type" => Value::str("at.todos.item"),
            "createdAt" => Value::str("2026-12-05T10:00:00Z"),
            "title" => Value::str("hi"),
            "deadline" => Value::str("2026-02-30"),
            "notes" => Value::str("no clock: ignored"),
            "ext" => obj! {"com.example.x" => Value::Integer(1)},
            "clock" => obj! {
                "title" => tid(1),
                "deadline" => tid(2),
                "schedule" => tid(3),
                "createdAt" => tid(4),
                "status" => Value::str("not a tid"),
                "ext" => obj! {"com.example.x" => tid(5), "bad key" => tid(6)},
            },
        };
        let o = parse_overlay(Collection::Item, &rec).unwrap();
        assert!(o.created_at.is_some());
        let names: Vec<_> = o.registers.keys().cloned().collect();
        assert_eq!(
            names,
            vec![
                RegisterName::core("schedule"),
                RegisterName::core("title"),
                RegisterName::Ext("com.example.x".into())
            ]
        );
        // Cleared (clock, no property).
        assert_eq!(o.registers[&RegisterName::core("schedule")].value, None);
    }

    #[test]
    fn whole_overlay_failures() {
        let ok = obj! {"$type" => Value::str("at.todos.item"), "clock" => obj! {}};
        assert!(parse_overlay(Collection::Item, &ok).is_some());
        assert!(parse_overlay(Collection::Project, &ok).is_none());
        let no_clock = obj! {"$type" => Value::str("at.todos.item")};
        assert!(parse_overlay(Collection::Item, &no_clock).is_none());
        let plan = obj! {"$type" => Value::str("at.todos.plan"), "clock" => obj! {}};
        assert!(parse_overlay(Collection::Plan, &plan).is_none());
    }

    #[test]
    fn lww_ties_break_on_value() {
        let t = Tid(1 << 60);
        let a = Entry { clock: t, value: Some(Value::str("a")) };
        let b = Entry { clock: t, value: Some(Value::str("b")) };
        let cleared = Entry { clock: t, value: None };
        assert_eq!(lww_max(&a, &b), &b);
        assert_eq!(lww_max(&b, &a), &b);
        assert_eq!(lww_max(&cleared, &a), &a);
        let later = Entry { clock: Tid(t.0 + 1), value: None };
        assert_eq!(lww_max(&b, &later), &later);
    }
}
