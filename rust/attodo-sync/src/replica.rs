//! The replica (SPEC §8.1, §8.3): every record of every writer of every space
//! the user syncs, plus the high-water copies of the user's own records
//! (see [`crate::own`]).
//!
//! Everything here is plain data with deterministic (`BTreeMap`) iteration, so
//! a replica can be compared, hashed and cloned by the model checker.

use crate::cid::Cid;
use crate::lthash::LtHash;
use crate::merge::{merge, Merged};
use crate::overlay::{parse_overlay, Entry, Overlay, RegisterName};
use crate::own;
use crate::schema::Collection;
use crate::syntax::SpaceRef;
use crate::tid::Tid;
use crate::value::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordPath {
    pub collection: String,
    pub rkey: String,
}

impl RecordPath {
    pub fn new(collection: &str, rkey: &str) -> RecordPath {
        RecordPath { collection: collection.to_owned(), rkey: rkey.to_owned() }
    }
}

impl std::fmt::Display for RecordPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.collection, self.rkey)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StoredRecord {
    pub cid: Cid,
    pub value: Value,
}

/// A syncer's verified state of a repo: the revision of the commit it matches,
/// and the LtHash state of its records.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoHead {
    pub rev: Tid,
    pub state: LtHash,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WriterStatus {
    Active,
    /// Removed from the writer set. The writer's records stay in the replica
    /// and in views until adoption (§5.7) has run, not before `adopt_after`.
    Removed { adopt_after_ms: i64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Writer {
    pub status: WriterStatus,
    /// The latest revision the space host listed for this repo.
    pub listed_rev: Option<Tid>,
    pub head: Option<RepoHead>,
    pub records: BTreeMap<RecordPath, StoredRecord>,
    /// The repo's host last said it is taken down, suspended or deactivated
    /// (the error name). The records already held are kept meanwhile.
    pub inactive: Option<String>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer { status: WriterStatus::Active, listed_rev: None, head: None, records: BTreeMap::new(), inactive: None }
    }

    /// Whether the space host has listed a revision this replica hasn't synced.
    pub fn is_behind(&self) -> bool {
        match (&self.listed_rev, &self.head) {
            (Some(l), Some(h)) => *l > h.rev,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

impl Default for Writer {
    fn default() -> Self {
        Writer::new()
    }
}

/// What the user wants their own record at a path to be.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OwnState {
    /// The high-water copy: the join of every version written or pulled.
    Record(Value),
    /// A record that isn't an overlay (`at.todos.join`): written exactly as is.
    Exact(Value),
    /// The record should not exist: a plan whose subject is gone (§4.9), or a
    /// `join` record when leaving a list (§3.3). Overlays are never deleted.
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Own {
    pub state: OwnState,
    /// A user edit hasn't reached the server yet. Such records are written
    /// before background work (§8.6).
    pub user_edit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpaceKind {
    Personal,
    Shared,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    ReadWrite,
    /// The space host answered `AccountNotAuthorized`, `SpaceDeleted`…: the
    /// local copy is kept, read-only, and the space isn't synced (§3.3, §8.7)
    /// except to ask again, no sooner than `retry_at_ms`.
    Lost { reason: String, retry_at_ms: i64 },
}

/// A write of the user's the host refused as invalid (§8.5): what the device
/// wanted the record to be, kept for the user, and the host's error. The
/// high-water copy goes back to the server's copy so the rest can sync.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Rejected {
    pub state: OwnState,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Space {
    pub space: SpaceRef,
    pub kind: SpaceKind,
    /// The listWriters cursor: the greatest space revision processed.
    pub space_rev: Option<Tid>,
    pub writers: BTreeMap<String, Writer>,
    pub own: BTreeMap<RecordPath, Own>,
    pub access: Access,
    /// The space host took the user's repo out of the writer set
    /// (`repoRemoved`), so other members drop their records. That isn't the
    /// loss of write access: if the space's policy still lets the user
    /// write, their next write puts the repo back (`removeWriter`), so it is
    /// shown, not acted on (audit finding 6). A member who may no longer
    /// write is one the space host no longer lets read: `Access::Lost`.
    pub unlisted: bool,
    /// Writes the host refused, by path (the latest refusal of each).
    pub rejected: BTreeMap<RecordPath, Rejected>,
}

/// A change to one record found by a pull, verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: RecordPath,
    /// After the pull; `None` if deleted.
    pub cid: Option<Cid>,
    /// Before the pull; `None` if created.
    pub prev: Option<Cid>,
    pub value: Option<Value>,
}

/// The verified result of pulling one repo (see [`crate::pull`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoUpdate {
    Changes { head: RepoHead, changes: Vec<Change> },
    Snapshot { head: RepoHead, records: BTreeMap<RecordPath, StoredRecord> },
    /// The host doesn't have the repo: any copy of it is dropped.
    Empty,
}

impl Space {
    pub fn new(space: SpaceRef, kind: SpaceKind) -> Space {
        Space {
            space,
            kind,
            space_rev: None,
            writers: BTreeMap::new(),
            own: BTreeMap::new(),
            access: Access::ReadWrite,
            unlisted: false,
            rejected: BTreeMap::new(),
        }
    }

    pub fn writer(&self, did: &str) -> Option<&Writer> {
        self.writers.get(did)
    }

    pub fn confirmed<'a>(&'a self, me: &str, path: &RecordPath) -> Option<&'a StoredRecord> {
        self.writers.get(me)?.records.get(path)
    }

    /// The user's own record as this device sees it: the high-water copy.
    pub fn own_record<'a>(&'a self, me: &str, path: &RecordPath) -> Option<&'a Value> {
        match self.own.get(path) {
            Some(Own { state: OwnState::Record(v) | OwnState::Exact(v), .. }) => Some(v),
            Some(Own { state: OwnState::Delete, .. }) => None,
            None => self.confirmed(me, path).map(|r| &r.value),
        }
    }

    /// Whether the user's record at `path` differs from the server's copy.
    pub fn is_dirty(&self, me: &str, path: &RecordPath) -> bool {
        let confirmed = self.confirmed(me, path).map(|r| &r.value);
        match self.own.get(path).map(|o| &o.state) {
            Some(OwnState::Record(v) | OwnState::Exact(v)) => confirmed != Some(v),
            Some(OwnState::Delete) => confirmed.is_some(),
            None => false,
        }
    }

    pub fn dirty_paths(&self, me: &str) -> Vec<RecordPath> {
        self.own.keys().filter(|p| self.is_dirty(me, p)).cloned().collect()
    }

    /// Every author's record at `path`, the user's being their high-water copy.
    pub fn records_at<'a>(&'a self, me: &'a str, path: &RecordPath) -> Vec<(&'a str, &'a Value)> {
        let mut out = Vec::new();
        for (did, w) in &self.writers {
            if did == me {
                continue;
            }
            if let Some(r) = w.records.get(path) {
                out.push((did.as_str(), &r.value));
            }
        }
        if let Some(v) = self.own_record(me, path) {
            out.push((me, v));
        }
        out
    }

    /// The valid overlays of one object, by author.
    pub fn overlays(&self, me: &str, collection: Collection, rkey: &str) -> Vec<(String, Overlay)> {
        let path = RecordPath::new(collection.nsid(), rkey);
        self.records_at(me, &path)
            .into_iter()
            .filter_map(|(did, v)| parse_overlay(collection, v).map(|o| (did.to_owned(), o)))
            .collect()
    }

    /// The merged object (§5.3), before repair rules.
    pub fn object(&self, me: &str, collection: Collection, rkey: &str) -> Option<Merged> {
        let overlays = self.overlays(me, collection, rkey);
        merge(overlays.iter().map(|(_, o)| o))
    }

    /// Every record key of `collection` held by any author.
    pub fn rkeys(&self, me: &str, collection: Collection) -> Vec<String> {
        let mut keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (did, w) in &self.writers {
            if did != me {
                keys.extend(w.records.keys().filter(|p| p.collection == collection.nsid()).map(|p| p.rkey.clone()));
            }
        }
        for p in self.own.keys().filter(|p| p.collection == collection.nsid()) {
            keys.insert(p.rkey.clone());
        }
        if let Some(w) = self.writers.get(me) {
            keys.extend(w.records.keys().filter(|p| p.collection == collection.nsid()).map(|p| p.rkey.clone()));
        }
        keys.into_iter().collect()
    }

    /// Every merged object of `collection`.
    pub fn objects(&self, me: &str, collection: Collection) -> BTreeMap<String, Merged> {
        self.rkeys(me, collection)
            .into_iter()
            .filter_map(|k| self.object(me, collection, &k).map(|m| (k, m)))
            .collect()
    }

    /// The greatest clock any author has for a register of an object: the
    /// `seen` of `nextClock` (§5.2). Read syntactically, so a clock whose
    /// value failed validation still counts.
    pub fn seen_clock(&self, me: &str, collection: Collection, rkey: &str, name: &RegisterName) -> Option<Tid> {
        let path = RecordPath::new(collection.nsid(), rkey);
        let mut seen: Option<Tid> = None;
        let mut consider = |v: &Value| {
            if let Some(e) = own::entries(collection, v).get(name) {
                seen = Some(seen.map_or(e.clock, |s| s.max(e.clock)));
            }
        };
        for w in self.writers.values() {
            if let Some(r) = w.records.get(&path) {
                consider(&r.value);
            }
        }
        if let Some(v) = self.own_record(me, &path) {
            consider(v);
        }
        seen
    }

    /// Applies a verified pull of `did`'s repo. For the user's own repo, every
    /// pulled version is joined into the high-water copy; a record the server
    /// deleted is forgotten (only an authority clearing the space, or the
    /// user deleting a plan, deletes records, §5.4).
    pub fn apply_repo_update(&mut self, me: &str, did: &str, update: RepoUpdate) {
        let writer = self.writers.entry(did.to_owned()).or_default();
        let before: BTreeMap<RecordPath, StoredRecord> = if did == me { writer.records.clone() } else { BTreeMap::new() };
        match update {
            RepoUpdate::Changes { head, changes } => {
                for ch in changes {
                    match (ch.cid, ch.value) {
                        (Some(cid), Some(value)) => {
                            writer.records.insert(ch.path, StoredRecord { cid, value });
                        }
                        _ => {
                            writer.records.remove(&ch.path);
                        }
                    }
                }
                writer.head = Some(head);
            }
            RepoUpdate::Snapshot { head, records } => {
                writer.records = records;
                writer.head = Some(head);
            }
            RepoUpdate::Empty => {
                // `listed_rev` stays: if the space host still lists a
                // revision, the repo is asked for again on the next poll
                // (a host moving an account can say `RepoNotFound` for a while).
                writer.records.clear();
                writer.head = None;
            }
        }
        writer.inactive = None;
        if did == me {
            self.reconcile_own(me, &before);
        }
    }

    /// Joins the server's copies of the user's records into the high-water
    /// copies, and clears `user_edit` on records the server has caught up with.
    fn reconcile_own(&mut self, me: &str, before: &BTreeMap<RecordPath, StoredRecord>) {
        let confirmed: BTreeMap<RecordPath, StoredRecord> =
            self.writers.get(me).map(|w| w.records.clone()).unwrap_or_default();
        // Deleted on the server: forget the copy, unless it holds changes the
        // server never had, which are written again.
        for (path, was) in before {
            if confirmed.contains_key(path) {
                continue;
            }
            let unflushed = match self.own.get(path).map(|o| &o.state) {
                Some(OwnState::Record(v) | OwnState::Exact(v)) => v != &was.value,
                _ => false,
            };
            if !unflushed {
                self.own.remove(path);
            }
        }
        for (path, rec) in &confirmed {
            // Only overlays and plans have high-water copies.
            let Some(c) = Collection::from_nsid(&path.collection).filter(|c| c.is_object() || *c == Collection::Plan)
            else {
                continue;
            };
            let entry = self.own.entry(path.clone()).or_insert(Own { state: OwnState::Record(rec.value.clone()), user_edit: false });
            if let OwnState::Record(v) = &entry.state {
                entry.state = OwnState::Record(own::rebase(c, v, &rec.value));
            }
        }
        let paths: Vec<RecordPath> = self.own.keys().cloned().collect();
        for path in paths {
            let dirty = self.is_dirty(me, &path);
            let own = self.own.get_mut(&path).expect("present");
            if !dirty {
                own.user_edit = false;
                if matches!(own.state, OwnState::Delete | OwnState::Exact(_)) {
                    self.own.remove(&path);
                }
            }
        }
    }

    /// Sets the high-water copy of the user's record at `path` to its join with
    /// `value`. Returns whether it changed.
    pub fn join_own(&mut self, me: &str, collection: Collection, rkey: &str, value: &Value, user_edit: bool) -> bool {
        let path = RecordPath::new(collection.nsid(), rkey);
        let current = self.own_record(me, &path).cloned();
        let next = match &current {
            Some(cur) => own::join(collection, cur, value),
            None => own::normalize(collection, value),
        };
        if current.as_ref() == Some(&next) {
            return false;
        }
        let was_edit = self.own.get(&path).is_some_and(|o| o.user_edit);
        self.own.insert(path, Own { state: OwnState::Record(next), user_edit: user_edit || was_edit });
        true
    }

    /// Marks the user's record at `path` for deletion: a plan or a `join`.
    pub fn delete_own(&mut self, path: &RecordPath, user_edit: bool) {
        self.own.insert(path.clone(), Own { state: OwnState::Delete, user_edit });
    }

    /// Writes a record that isn't an overlay, exactly as given.
    pub fn put_exact(&mut self, path: &RecordPath, value: Value, user_edit: bool) {
        self.own.insert(path.clone(), Own { state: OwnState::Exact(value), user_edit });
    }

    /// The register entries of the user's own overlay of an object.
    pub fn own_entries(&self, me: &str, collection: Collection, rkey: &str) -> Option<BTreeMap<RegisterName, Entry>> {
        self.own_record(me, &RecordPath::new(collection.nsid(), rkey)).map(|v| own::entries(collection, v))
    }
}

/// All the spaces one user syncs, on one device.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Replica {
    pub me: String,
    pub spaces: BTreeMap<SpaceRef, Space>,
}

impl Replica {
    pub fn new(me: &str) -> Replica {
        Replica { me: me.to_owned(), spaces: BTreeMap::new() }
    }

    pub fn space(&self, s: &SpaceRef) -> Option<&Space> {
        self.spaces.get(s)
    }

    pub fn space_mut(&mut self, s: &SpaceRef) -> Option<&mut Space> {
        self.spaces.get_mut(s)
    }

    pub fn add_space(&mut self, s: SpaceRef, kind: SpaceKind) -> &mut Space {
        self.spaces.entry(s.clone()).or_insert_with(|| Space::new(s, kind))
    }
}
