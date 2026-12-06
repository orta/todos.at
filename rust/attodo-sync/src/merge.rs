//! Merging overlays into objects (SPEC §5.3). Pure.
//!
//! ```text
//! merge(overlays):
//!   if no overlay has createdAt: the object does not exist (yet)
//!   createdAt = the earliest createdAt
//!   deleted   = the earliest deletion, if any overlay has one
//!   for each register r named in any overlay:
//!     result[r] = the greatest entry for r under lww_cmp (absent if it is a clear)
//! ```
//!
//! Every step takes a minimum or maximum over a total order, so the result
//! depends only on the *set* of overlays: it is the same whatever order they
//! are given in, and adding an overlay twice changes nothing
//! (`proofs/merge.rs`, `tests/properties.rs`). Who wrote each overlay plays no
//! part, which is what lets adoption copy entries between authors (§5.7).

use crate::datetime::Timestamp;
use crate::overlay::{lww_max, Deletion, Entry, Overlay, RegisterName};
use crate::value::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Merged {
    pub created_at: Timestamp,
    pub deleted: Option<Deletion>,
    /// The winning entry of every register any overlay names. A winning clear
    /// is kept (with `value: None`) so callers can see the clock.
    pub registers: BTreeMap<RegisterName, Entry>,
}

impl Merged {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.registers.get(&RegisterName::Core(name.to_owned()))?.value.as_ref()
    }

    pub fn ext(&self, key: &str) -> Option<&Value> {
        self.registers.get(&RegisterName::Ext(key.to_owned()))?.value.as_ref()
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted.is_some()
    }
}

/// Merges the registers of a set of overlays.
pub fn merge_registers<'a>(
    overlays: impl IntoIterator<Item = &'a Overlay>,
) -> BTreeMap<RegisterName, Entry> {
    let mut out: BTreeMap<RegisterName, Entry> = BTreeMap::new();
    for o in overlays {
        for (name, entry) in &o.registers {
            match out.get_mut(name) {
                Some(cur) => {
                    if !std::ptr::eq(lww_max(cur, entry), cur) {
                        *cur = entry.clone();
                    }
                }
                None => {
                    out.insert(name.clone(), entry.clone());
                }
            }
        }
    }
    out
}

/// Merges every valid overlay of one object. `None` if the object does not
/// exist (no overlay has a valid `createdAt`).
///
/// A deleted object is only its `createdAt` and `deleted`: deletion is
/// permanent (§5.6), and dropping the registers makes the result independent
/// of which copies of the tombstone happen to survive (minimal tombstones
/// carry no clocks), so compaction and adoption can't change a merge.
pub fn merge<'a>(overlays: impl IntoIterator<Item = &'a Overlay> + Clone) -> Option<Merged> {
    let created_at = overlays.clone().into_iter().filter_map(|o| o.created_at.as_ref()).min()?.clone();
    let deleted = overlays.clone().into_iter().filter_map(|o| o.deleted.as_ref()).min().cloned();
    let registers = if deleted.is_some() { BTreeMap::new() } else { merge_registers(overlays) };
    Some(Merged { created_at, deleted, registers })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tid::Tid;

    fn e(clock: u64, v: Option<&str>) -> Entry {
        Entry { clock: Tid(clock), value: v.map(Value::str) }
    }

    fn ov(created: Option<&str>, regs: &[(&str, Entry)]) -> Overlay {
        Overlay {
            created_at: created.and_then(Timestamp::parse),
            deleted: None,
            registers: regs.iter().map(|(n, e)| (RegisterName::core(n), e.clone())).collect(),
        }
    }

    /// SPEC §5.3's example: Bob's tick survives Alice's later rename.
    #[test]
    fn spec_example() {
        let alice1 = ov(Some("2026-12-05T10:00:00Z"), &[("title", e(1, Some("Ship v2"))), ("status", e(1, Some("open")))]);
        let bob = ov(None, &[("status", e(2, Some("completed")))]);
        let alice2 = ov(Some("2026-12-05T10:00:00Z"), &[("title", e(3, Some("Ship v2.0"))), ("status", e(1, Some("open")))]);
        let m = merge([&alice2, &bob]).unwrap();
        assert_eq!(m.get("title"), Some(&Value::str("Ship v2.0")));
        assert_eq!(m.get("status"), Some(&Value::str("completed")));
        assert!(merge([&bob]).is_none(), "no createdAt: does not exist yet");
        let _ = alice1;
    }

    #[test]
    fn earliest_created_at_and_clears() {
        let a = ov(Some("2026-12-05T11:00:00+01:00"), &[("deadline", e(5, None))]);
        let b = ov(Some("2026-12-05T10:00:00.500Z"), &[("deadline", e(4, Some("2026-12-24")))]);
        let m = merge([&a, &b]).unwrap();
        assert_eq!(m.created_at.raw, "2026-12-05T11:00:00+01:00");
        assert_eq!(m.get("deadline"), None, "the later clear wins");
    }
}
