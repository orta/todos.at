//! Adoption (SPEC §5.7): before a departed writer's records are dropped, copy
//! into the user's own overlays every entry whose loss could change a merged
//! object.
//!
//! Because the merge depends only on the set of entries and not on who holds
//! them ([`crate::overlay::lww_cmp`]), a copied entry wins exactly where the
//! original did, so dropping the departed writer after adoption leaves every
//! merged object as it was. `tests/properties.rs` checks this function on
//! random spaces; `proofs/merge.rs` proves, for the register order alone and
//! on a model of one register, the fact it rests on (the order ignores who
//! holds an entry), and that draft 0's DID tie-break (§5.3) breaks it. It doesn't
//! run this function.

use crate::merge::merge_registers;
use crate::overlay::{parse_overlay, Overlay};
use crate::own;
use crate::replica::{RecordPath, Space};
use crate::schema::Collection;
use crate::value::Value;

/// A record to join into the user's own overlay of an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adoption {
    pub collection: Collection,
    pub rkey: String,
    pub record: Value,
}

/// What the user must copy from `departed` before dropping their repo: for
/// each of their overlays, every register entry that is the greatest anyone
/// holds and that nobody else holds, and their `createdAt` or `deleted` where
/// it is strictly the earliest.
///
/// This is decided per register, not by comparing merged objects: an object
/// whose creator's repo this replica hasn't pulled yet doesn't exist here
/// (§5.3), so its merge is the same with or without the departed writer,
/// and their edit would be dropped (audit finding 11). Copying an entry that
/// later turns out to be beaten changes nothing: it loses there as it would
/// have in the original.
pub fn plan_adoption(space: &Space, me: &str, departed: &str) -> Vec<Adoption> {
    let Some(writer) = space.writers.get(departed) else { return Vec::new() };
    let mut out = Vec::new();
    for (path, rec) in &writer.records {
        let Some(c) = Collection::from_nsid(&path.collection).filter(|c| c.is_object()) else { continue };
        let Some(theirs) = parse_overlay(c, &rec.value) else { continue };
        let all = space.overlays(me, c, &path.rkey);
        let others: Vec<&Overlay> = all.iter().filter(|(d, _)| d != departed).map(|(_, o)| o).collect();
        let with = merge_registers(all.iter().map(|(_, o)| o));
        let without = merge_registers(others.iter().copied());
        let mut record = own::skeleton(c);
        let mut any = false;
        for (name, entry) in &theirs.registers {
            if with.get(name) == Some(entry) && without.get(name) != Some(entry) {
                record = own::join(c, &record, &own::single(c, name, entry));
                any = true;
            }
        }
        if let Some(ca) = &theirs.created_at {
            if others.iter().filter_map(|o| o.created_at.as_ref()).min().is_none_or(|m| ca < m) {
                record = own::join(c, &record, &own::created(c, &ca.raw));
                any = true;
            }
        }
        if let Some(d) = &theirs.deleted {
            if others.iter().filter_map(|o| o.deleted.as_ref()).min().is_none_or(|m| d < m) {
                record = own::join(c, &record, &own::tombstone(c, &d.value));
                any = true;
            }
        }
        if any {
            out.push(Adoption { collection: c, rkey: path.rkey.clone(), record });
        }
    }
    out
}

/// Copies the departed writer's winning entries into the user's overlays and
/// drops the departed writer's records. Returns the paths it changed.
pub fn adopt(space: &mut Space, me: &str, departed: &str) -> Vec<RecordPath> {
    let adoptions = plan_adoption(space, me, departed);
    let mut changed = Vec::new();
    for a in adoptions {
        if space.join_own(me, a.collection, &a.rkey, &a.record, false) {
            changed.push(RecordPath::new(a.collection.nsid(), &a.rkey));
        }
    }
    space.writers.remove(departed);
    changed
}
