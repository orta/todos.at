//! The sync engine on one device (SPEC §8): local edits, pulls, flushes,
//! adoption and tombstone compaction, over any [`Transport`]. The network
//! side is in [`crate::sync`]; the methods here of the same names run it to
//! completion for a transport that answers at once.
//!
//! A `Device` is plain data. Time is passed in, and all randomness comes from
//! a seeded generator in the state, so the same calls always do the same
//! thing: the model checker (`attodo-model`) explores every interleaving of
//! several devices.

use crate::adopt;
use crate::datetime::Timestamp;
use crate::merge::Merged;
use crate::overlay::{Entry, RegisterName};
use crate::own;
use crate::plan::Subject;
use crate::pull::PullError;
use crate::repeat::Repeat;
use crate::replica::{Access, Own, OwnState, RecordPath, Rejected, Replica, RepoUpdate, SpaceKind, WriterStatus};
use crate::schema::{self, Collection};
use crate::syntax::{is_valid_nsid, is_valid_record_key, SpaceRef};
use crate::tid::{next_clock, Tid};
use crate::transport::{RateLimit, Transport, TransportError, Write};
use crate::value::Value;
use crate::sync::{self, block_on};
use std::cell::RefCell;
use std::collections::VecDeque;

/// The largest DRISL encoding a record may have (§8.6).
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;

/// Room left in an `applyWrites` body for everything but the writes.
const REQUEST_OVERHEAD: usize = 1024;

/// The size of a write in an `applyWrites` JSON body, as the host counts it.
pub fn write_json_len(w: &Write) -> usize {
    let p = w.path();
    // `{"$type":"com.atproto.space.applyWrites#create","collection":…,"rkey":…,"value":…},`
    let fixed = 80 + p.collection.len() + p.rkey.len();
    match w {
        Write::Create { value, .. } | Write::Update { value, .. } => fixed + value.to_json().to_string().len(),
        Write::Delete { .. } => fixed,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Config {
    /// Writes per `applyWrites` call (§8.6).
    pub batch_size: usize,
    /// Background work waits while fewer rate-limit points than this remain.
    pub background_reserve: u32,
    /// After this long, the space host may have forgotten removals, so the
    /// writer set is listed in full (§8.4).
    pub writer_gc_micros: u64,
    /// Adoption waits a random delay of up to this long (§5.7).
    pub adoption_max_delay_ms: i64,
    /// How often a flush re-reads the user's repo and retries after
    /// `RecordAlreadyExists` or `RecordNotFound`.
    pub max_conflict_retries: usize,
    /// The largest `applyWrites` body a host takes: the reference PDS's
    /// `jsonLimit` (§8.6). Batches are cut to fit, and a record that can't
    /// fit on its own isn't written.
    pub max_request_bytes: usize,
    /// Pages one listing or one pull may take before the host is taken to be
    /// misbehaving.
    pub max_pages: usize,
    /// How long after losing access to a space to ask the space host again.
    pub lost_reprobe_ms: i64,
    /// Keep the high-water copy of a record once the server has caught up
    /// with it. `false` reproduces draft 0's outbox (SPEC §5.4), which
    /// forgets a change once confirmed; the model checker uses it to show the
    /// lost update.
    pub retain_confirmed: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            batch_size: 200,
            background_reserve: 1000,
            writer_gc_micros: 72 * 3600 * 1_000_000,
            adoption_max_delay_ms: 6 * 3600 * 1000,
            max_conflict_retries: 3,
            max_request_bytes: 1_000_000,
            max_pages: 1000,
            lost_reprobe_ms: 3600 * 1000,
            retain_confirmed: true,
        }
    }
}

/// The write budget of the user's PDS (§8.6).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Budget {
    pub last: Option<RateLimit>,
    /// No writes before this (epoch ms), after a 429.
    pub blocked_until_ms: i64,
}

impl Budget {
    pub fn blocked(&self, now_ms: i64) -> bool {
        now_ms < self.blocked_until_ms
    }

    /// The points believed left: the host's last report, less what has been
    /// spent since without a report, or the full limit once it has reset.
    /// `None` when the host has never said.
    pub fn remaining(&self, now_ms: i64) -> Option<u32> {
        self.last.map(|r| if now_ms >= r.reset_ms { r.limit } else { r.remaining })
    }

    /// Whether background work costing `cost` leaves `reserve` points for
    /// the user's edits. `None` while the host hasn't said what is left: the
    /// caller then sends one write to find out (audit finding 7).
    pub fn allow_background(&self, now_ms: i64, reserve: u32, cost: u32) -> Option<bool> {
        if self.blocked(now_ms) {
            return Some(false);
        }
        self.remaining(now_ms).map(|r| r >= reserve.saturating_add(cost))
    }

    /// Counts a request the host may have charged for without saying what
    /// is left (no headers, or an error after the points were taken).
    pub fn spend(&mut self, now_ms: i64, cost: u32) {
        if let Some(r) = &mut self.last {
            if now_ms >= r.reset_ms {
                r.remaining = r.limit;
            }
            r.remaining = r.remaining.saturating_sub(cost);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    UnknownSpace,
    NotAllowedInSpace,
    InvalidRecordKey,
    InvalidValue(String),
    NotFound,
    Deleted,
    ReadOnly,
    /// `plan.schedule` is not allowed for objects in the personal space (§4.9).
    PersonalSchedule,
    /// A repeat template isn't done or scheduled itself (§7).
    Template,
    /// The space has changes that were never sent.
    Unsent,
    /// A register's clock is at the top of the TID range (VERIFICATION.md).
    ClockExhausted,
    /// The record would be too large to write (§8.6).
    TooLarge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    UnknownSpace,
    Transport(TransportError),
    Pull(PullError),
    AccessLost(String),
    /// A host broke the protocol (endless or empty pages).
    Protocol(String),
    /// No writes until then (epoch ms), after a 429.
    Blocked { until_ms: i64 },
    /// The user's repo kept changing under the flush.
    Conflicts,
}

impl EditError {
    /// The variant's name: stable, for reports and other implementations.
    pub fn name(&self) -> &'static str {
        match self {
            EditError::UnknownSpace => "UnknownSpace",
            EditError::NotAllowedInSpace => "NotAllowedInSpace",
            EditError::InvalidRecordKey => "InvalidRecordKey",
            EditError::InvalidValue(_) => "InvalidValue",
            EditError::NotFound => "NotFound",
            EditError::Deleted => "Deleted",
            EditError::ReadOnly => "ReadOnly",
            EditError::PersonalSchedule => "PersonalSchedule",
            EditError::Template => "Template",
            EditError::Unsent => "Unsent",
            EditError::ClockExhausted => "ClockExhausted",
            EditError::TooLarge => "TooLarge",
        }
    }
}

impl SyncError {
    /// A stable name: the variant, then for a transport error its kind (or
    /// XRPC error name), for a pull error its kind, for lost access the
    /// host's reason.
    pub fn name(&self) -> String {
        match self {
            SyncError::UnknownSpace => "UnknownSpace".into(),
            SyncError::Transport(e) => format!("Transport:{}", e.kind_name()),
            SyncError::Pull(PullError::Gap(_)) => "Pull:Gap".into(),
            SyncError::Pull(PullError::Verification(_)) => "Pull:Verification".into(),
            SyncError::AccessLost(r) => format!("AccessLost:{r}"),
            SyncError::Protocol(_) => "Protocol".into(),
            SyncError::Blocked { .. } => "Blocked".into(),
            SyncError::Conflicts => "Conflicts".into(),
        }
    }
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::InvalidValue(detail) => write!(f, "{}: {detail}", self.name()),
            e => f.write_str(e.name()),
        }
    }
}

impl std::error::Error for EditError {}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::UnknownSpace => f.write_str("unknown space"),
            SyncError::Transport(e) => write!(f, "{e}"),
            SyncError::Pull(e) => write!(f, "{e}"),
            SyncError::AccessLost(reason) => write!(f, "access lost: {reason}"),
            SyncError::Protocol(m) => write!(f, "protocol error: {m}"),
            SyncError::Blocked { until_ms } => match Timestamp::from_ms(*until_ms) {
                Some(t) => write!(f, "rate limited until {}", t.raw),
                None => f.write_str("rate limited"),
            },
            SyncError::Conflicts => f.write_str("the repo kept changing during the flush"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<TransportError> for SyncError {
    fn from(e: TransportError) -> Self {
        SyncError::Transport(e)
    }
}

impl From<PullError> for SyncError {
    fn from(e: PullError) -> Self {
        SyncError::Pull(e)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PullReport {
    pub pulled: Vec<String>,
    /// Repos whose log couldn't be applied to the known state, and which
    /// were re-read from a verified snapshot instead, with the reason.
    pub resynced: Vec<(String, PullError)>,
    pub failed: Vec<(String, SyncError)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlushReport {
    pub written: usize,
    /// Writes the host refused as invalid or too large: kept in
    /// `Space::rejected` for the user, and dropped (§8.5).
    pub rejected: Vec<RecordPath>,
    /// Records too large to write; they stay dirty.
    pub oversized: Vec<RecordPath>,
    /// Background writes held back to keep the reserve for edits (§8.6).
    pub deferred: usize,
    /// Why the flush stopped early, if it did. Unwritten records stay dirty.
    pub stopped: Option<SyncError>,
    pub(crate) conflict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Device {
    pub replica: Replica,
    /// This device's TID clock id (§5.2), random per install.
    pub clock_id: u16,
    pub config: Config,
    pub budget: Budget,
    /// The user's offset from UTC, east positive. A to-do that repeats
    /// after it's completed counts from the local date it was (§7). It's the
    /// app's to set, and isn't saved.
    pub utc_offset_minutes: i32,
    pub(crate) rng: u64,
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A random delay before adopting from a removed writer, so that members
/// don't all adopt at once (§5.7). Drawn only when a writer is found removed,
/// so a pull that changes nothing leaves the device exactly as it was.
pub(crate) fn jitter(rng: &mut u64, max_delay_ms: i64) -> i64 {
    (splitmix64(rng) % max_delay_ms.max(1) as u64) as i64
}

impl Device {
    pub fn new(me: &str, clock_id: u16, seed: u64) -> Device {
        Device {
            replica: Replica::new(me),
            clock_id: clock_id % 1024,
            config: Config::default(),
            budget: Budget::default(),
            utc_offset_minutes: 0,
            rng: seed,
        }
    }

    pub fn me(&self) -> &str {
        &self.replica.me
    }

    pub fn add_space(&mut self, space: &SpaceRef, kind: SpaceKind) {
        self.replica.add_space(space.clone(), kind);
    }

    /// Stops syncing a space and forgets its records, once the user has left
    /// it, say. Refused while it has changes that were never sent, unless
    /// `discard`: to-dos on their way in from another space then stay there.
    pub fn remove_space(&mut self, space: &SpaceRef, discard: bool) -> Result<(), EditError> {
        let unsent = self.replica.space(space).ok_or(EditError::UnknownSpace)?.dirty_paths(self.me());
        if !unsent.is_empty() && !discard {
            return Err(EditError::Unsent);
        }
        for path in &unsent {
            self.undo_move(space, path);
        }
        self.replica.spaces.remove(space);
        Ok(())
    }

    pub fn personal_space(&self) -> Option<&SpaceRef> {
        self.replica.spaces.values().find(|s| s.kind == SpaceKind::Personal).map(|s| &s.space)
    }

    // ------------------------------------------------------------------ reads

    pub fn object(&self, space: &SpaceRef, c: Collection, rkey: &str) -> Option<Merged> {
        self.replica.space(space)?.object(self.me(), c, rkey)
    }

    pub fn plan(&self, subject: &Subject) -> Option<Value> {
        let personal = self.personal_space()?;
        let path = RecordPath::new(schema::PLAN, &subject.rkey());
        self.replica.space(personal)?.own_record(self.me(), &path).cloned()
    }

    // ------------------------------------------------------------------ edits

    pub(crate) fn check_writable(&self, space: &SpaceRef, c: Collection) -> Result<(), EditError> {
        let s = self.replica.space(space).ok_or(EditError::UnknownSpace)?;
        if s.access != Access::ReadWrite {
            return Err(EditError::ReadOnly);
        }
        if !c.allowed_in(&space.space_type) {
            return Err(EditError::NotAllowedInSpace);
        }
        Ok(())
    }

    pub(crate) fn validate(c: Collection, name: &RegisterName, value: &Option<Value>) -> Result<(), EditError> {
        match name {
            RegisterName::Core(n) => {
                if c.is_reserved(n) {
                    return Err(EditError::InvalidValue(format!("{n} is not a register")));
                }
                if let Some(v) = value {
                    if !schema::validate_register(c, n, v) {
                        return Err(EditError::InvalidValue(format!("invalid {n}")));
                    }
                    if n == "repeat" && c.registers().contains(&"repeat") && !Repeat::is_known(v) {
                        return Err(EditError::InvalidValue("unsupported repeat rule".into()));
                    }
                }
            }
            RegisterName::Ext(k) => {
                if !is_valid_nsid(k) {
                    return Err(EditError::InvalidValue(format!("extension key {k} is not an NSID")));
                }
            }
        }
        Ok(())
    }

    /// Refuses an edit that would make the user's record too large to write:
    /// over 1 MiB of DRISL, or too big for one `applyWrites` body (§8.6).
    pub(crate) fn check_size(&self, space: &SpaceRef, c: Collection, rkey: &str, record: &Value) -> Result<(), EditError> {
        let s = self.replica.space(space).ok_or(EditError::UnknownSpace)?;
        let path = RecordPath::new(c.nsid(), rkey);
        let next = match s.own_record(self.me(), &path) {
            Some(cur) => own::join(c, cur, record),
            None => own::normalize(c, record),
        };
        let write = Write::Update { path, value: next };
        let Write::Update { value, .. } = &write else { unreachable!() };
        if value.to_cbor().len() > MAX_RECORD_BYTES || write_json_len(&write) + REQUEST_OVERHEAD > self.config.max_request_bytes {
            return Err(EditError::TooLarge);
        }
        Ok(())
    }

    pub(crate) fn fresh_entry(
        &self,
        space: &SpaceRef,
        c: Collection,
        rkey: &str,
        name: &RegisterName,
        value: Option<Value>,
        now_micros: u64,
    ) -> Result<Entry, EditError> {
        let s = self.replica.space(space).ok_or(EditError::UnknownSpace)?;
        let seen = s.seen_clock(self.me(), c, rkey, name);
        let clock = next_clock(seen, now_micros, self.clock_id).map_err(|_| EditError::ClockExhausted)?;
        Ok(Entry { clock, value })
    }

    /// Joins records into the user's as background work: all of them, or if
    /// one is too large, none.
    pub(crate) fn write_background(&mut self, space: &SpaceRef, records: &[(Collection, String, Value)]) -> Result<(), EditError> {
        for (c, rkey, record) in records {
            if !is_valid_record_key(rkey) {
                return Err(EditError::InvalidRecordKey);
            }
            self.check_size(space, *c, rkey, record)?;
        }
        let me = self.me().to_owned();
        let s = self.replica.space_mut(space).ok_or(EditError::UnknownSpace)?;
        for (c, rkey, record) in records {
            s.join_own(&me, *c, rkey, record, false);
        }
        Ok(())
    }

    /// Creates an object (§5.4): an overlay with `createdAt` and the initial
    /// registers, each with a fresh clock.
    pub fn create(
        &mut self,
        space: &SpaceRef,
        c: Collection,
        rkey: &str,
        registers: &[(RegisterName, Value)],
        now_micros: u64,
    ) -> Result<(), EditError> {
        self.check_writable(space, c)?;
        if !c.is_object() {
            return Err(EditError::NotAllowedInSpace);
        }
        if !is_valid_record_key(rkey) {
            return Err(EditError::InvalidRecordKey);
        }
        if self.object(space, c, rkey).is_some_and(|m| m.is_deleted()) {
            return Err(EditError::Deleted);
        }
        let created_at = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
        let mut record = own::created(c, &created_at.raw);
        for (name, value) in registers {
            let v = Some(value.clone());
            Self::validate(c, name, &v)?;
            let entry = self.fresh_entry(space, c, rkey, name, v, now_micros)?;
            record = own::join(c, &record, &own::single(c, name, &entry));
        }
        self.check_size(space, c, rkey, &record)?;
        let me = self.me().to_owned();
        let s = self.replica.space_mut(space).ok_or(EditError::UnknownSpace)?;
        s.join_own(&me, c, rkey, &record, true);
        Ok(())
    }

    /// Sets (or, with `None`, clears) one register of an existing object.
    pub fn set(
        &mut self,
        space: &SpaceRef,
        c: Collection,
        rkey: &str,
        name: &RegisterName,
        value: Option<Value>,
        now_micros: u64,
    ) -> Result<(), EditError> {
        self.check_writable(space, c)?;
        let merged = self.object(space, c, rkey).ok_or(EditError::NotFound)?;
        if merged.is_deleted() {
            return Err(EditError::Deleted);
        }
        Self::validate(c, name, &value)?;
        let entry = self.fresh_entry(space, c, rkey, name, value, now_micros)?;
        let record = own::single(c, name, &entry);
        self.check_size(space, c, rkey, &record)?;
        let me = self.me().to_owned();
        let s = self.replica.space_mut(space).ok_or(EditError::UnknownSpace)?;
        s.join_own(&me, c, rkey, &record, true);
        Ok(())
    }

    /// Deletes an object for good (§5.6): the user's overlay becomes a
    /// minimal tombstone.
    pub fn delete(&mut self, space: &SpaceRef, c: Collection, rkey: &str, moved_to: Option<Value>, now_micros: u64) -> Result<(), EditError> {
        self.check_writable(space, c)?;
        self.object(space, c, rkey).ok_or(EditError::NotFound)?;
        let at = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
        let mut deletion = crate::obj! {"at" => Value::String(at.raw)};
        if let (Some(m), Some(o)) = (moved_to, deletion.as_object_mut()) {
            o.insert("movedTo".into(), m);
        }
        if !schema::deletion(&deletion) {
            return Err(EditError::InvalidValue("invalid movedTo".into()));
        }
        let me = self.me().to_owned();
        let s = self.replica.space_mut(space).ok_or(EditError::UnknownSpace)?;
        s.join_own(&me, c, rkey, &own::tombstone(c, &deletion), true);
        Ok(())
    }

    /// Sets (or clears) a register of the user's plan for `subject` (§4.9),
    /// creating the plan if needed.
    pub fn set_plan(&mut self, subject: &Subject, name: &str, value: Option<Value>, now_micros: u64) -> Result<(), EditError> {
        let personal = self.personal_space().cloned().ok_or(EditError::UnknownSpace)?;
        self.check_writable(&personal, Collection::Plan)?;
        if name == "schedule" && value.is_some() && subject.space == personal && subject.object.is_some() {
            return Err(EditError::PersonalSchedule);
        }
        let reg = if let Some(k) = name.strip_prefix("ext:") {
            RegisterName::Ext(k.to_owned())
        } else {
            RegisterName::core(name)
        };
        Self::validate(Collection::Plan, &reg, &value)?;
        let rkey = subject.rkey();
        self.restart_deleted_plan(&personal, subject, now_micros)?;
        let entry = self.fresh_entry(&personal, Collection::Plan, &rkey, &reg, value, now_micros)?;
        let mut record = own::single(Collection::Plan, &reg, &entry);
        if let Some(o) = record.as_object_mut() {
            o.insert("subject".into(), subject.to_value());
        }
        self.check_size(&personal, Collection::Plan, &rkey, &record)?;
        let me = self.me().to_owned();
        let s = self.replica.space_mut(&personal).ok_or(EditError::UnknownSpace)?;
        s.join_own(&me, Collection::Plan, &rkey, &record, true);
        Ok(())
    }

    /// A plan the user deleted (not yet flushed) and now sets again starts
    /// from the server's copy with every register cleared at a new clock,
    /// rather than from nothing: the next pull joins the server's copy back
    /// in, and its old values must not come back (audit finding 13). Plans
    /// are deleted outright (§4.9), so this is the only way a fresh start
    /// survives that join, and other devices' copies of the old plan.
    pub(crate) fn restart_deleted_plan(&mut self, personal: &SpaceRef, subject: &Subject, now_micros: u64) -> Result<(), EditError> {
        let me = self.me().to_owned();
        let path = RecordPath::new(schema::PLAN, &subject.rkey());
        let s = self.replica.space(personal).ok_or(EditError::UnknownSpace)?;
        if !matches!(s.own.get(&path).map(|o| &o.state), Some(OwnState::Delete)) {
            return Ok(());
        }
        let Some(server) = s.confirmed(&me, &path).map(|r| r.value.clone()) else {
            // Never written: nothing to come back.
            let s = self.replica.space_mut(personal).ok_or(EditError::UnknownSpace)?;
            s.own.remove(&path);
            return Ok(());
        };
        let mut record = server.clone();
        for name in own::entries(Collection::Plan, &server).keys() {
            let seen = s.seen_clock(&me, Collection::Plan, &path.rkey, name);
            let clock = next_clock(seen, now_micros, self.clock_id).map_err(|_| EditError::ClockExhausted)?;
            record = own::join(Collection::Plan, &record, &own::single(Collection::Plan, name, &Entry { clock, value: None }));
        }
        let s = self.replica.space_mut(personal).ok_or(EditError::UnknownSpace)?;
        s.own.insert(path, Own { state: OwnState::Record(record), user_edit: true });
        Ok(())
    }

    /// Removes the user's plan for `subject` (§4.9): clears every register,
    /// or once the subject is deleted, or its space is, deletes the record.
    pub fn clear_plan(&mut self, subject: &Subject, now_micros: u64) -> Result<(), EditError> {
        let Some(plan) = self.plan(subject) else { return Ok(()) };
        let space = self.replica.space(&subject.space);
        let gone = space.is_some_and(|s| matches!(&s.access, Access::Lost { reason, .. } if reason == "SpaceDeleted"))
            || subject.object.as_ref().is_some_and(|(c, id)| self.object(&subject.space, *c, id).is_some_and(|m| m.is_deleted()));
        if gone {
            return self.delete_plan(subject);
        }
        for (name, _) in own::entries(Collection::Plan, &plan).into_iter().filter(|(_, e)| e.value.is_some()) {
            let name = match name {
                RegisterName::Core(n) => n,
                RegisterName::Ext(k) => format!("ext:{k}"),
            };
            self.set_plan(subject, &name, None, now_micros)?;
        }
        Ok(())
    }

    /// Deletes the user's plan for `subject`, which must be gone: see
    /// [`clear_plan`](Self::clear_plan), which checks.
    pub fn delete_plan(&mut self, subject: &Subject) -> Result<(), EditError> {
        let personal = self.personal_space().cloned().ok_or(EditError::UnknownSpace)?;
        let s = self.replica.space_mut(&personal).ok_or(EditError::UnknownSpace)?;
        s.delete_own(&RecordPath::new(schema::PLAN, &subject.rkey()), true);
        Ok(())
    }

    /// Adds a shared list to the user's apps (§3.3): writes `join/self`.
    pub fn join_list(&mut self, space: &SpaceRef, now_micros: u64) -> Result<(), EditError> {
        self.check_writable(space, Collection::Join)?;
        let at = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
        let record = crate::obj! {"$type" => Value::str(schema::JOIN), "createdAt" => Value::String(at.raw)};
        let path = RecordPath::new(schema::JOIN, "self");
        let me = self.me().to_owned();
        let s = self.replica.space_mut(space).ok_or(EditError::UnknownSpace)?;
        match (s.confirmed(&me, &path).is_some(), s.own.get(&path).map(|o| &o.state)) {
            // Rejoining before leaving was flushed: just don't leave.
            (true, Some(OwnState::Delete)) => {
                s.own.remove(&path);
            }
            (true, _) => {}
            (false, _) => s.put_exact(&path, record, true),
        }
        Ok(())
    }

    /// Leaves a shared list: deletes `join/self`.
    pub fn leave_list(&mut self, space: &SpaceRef) -> Result<(), EditError> {
        let s = self.replica.space_mut(space).ok_or(EditError::UnknownSpace)?;
        s.delete_own(&RecordPath::new(schema::JOIN, "self"), true);
        Ok(())
    }

    // ------------------------------------------------------------------ pull

    pub(crate) fn apply_update(&mut self, space: &SpaceRef, did: &str, update: RepoUpdate) {
        let me = self.me().to_owned();
        let retain = self.config.retain_confirmed;
        // Removed while its answer was on the way.
        let Some(s) = self.replica.space_mut(space) else { return };
        s.apply_repo_update(&me, did, update);
        if did == me && !retain {
            // Draft 0's outbox (SPEC §5.4): forget what the server has confirmed.
            let clean: Vec<RecordPath> = s.own.keys().filter(|p| !s.is_dirty(&me, p)).cloned().collect();
            for p in clean {
                s.own.remove(&p);
            }
        }
    }

    /// A repo whose host says it is taken down, suspended or deactivated:
    /// what is held is kept, and the pull fails, so it's tried again.
    pub(crate) fn repo_inactive(&mut self, space: &SpaceRef, did: &str, e: TransportError) -> SyncError {
        if let Some(s) = self.replica.space_mut(space) {
            s.writers.entry(did.to_owned()).or_default().inactive = e.name().map(str::to_owned);
        }
        e.into()
    }

    pub(crate) fn lose_access(&mut self, space: &SpaceRef, e: &TransportError, now_ms: i64) -> SyncError {
        let reason = e.name().unwrap_or("access lost").to_owned();
        let retry_at_ms = now_ms.saturating_add(self.config.lost_reprobe_ms);
        if let Some(s) = self.replica.space_mut(space) {
            s.access = Access::Lost { reason: reason.clone(), retry_at_ms };
        }
        SyncError::AccessLost(reason)
    }

    /// The space host answered: access is back, if it was lost.
    pub(crate) fn regain_access(&mut self, space: &SpaceRef) {
        if let Some(s) = self.replica.space_mut(space) {
            if matches!(s.access, Access::Lost { .. }) {
                s.access = Access::ReadWrite;
            }
        }
    }

    // ------------------------------------------------------------------ background work

    /// Adopts from every removed writer whose delay has passed, then drops
    /// them (§5.7). Call after a pull. Returns the records it changed.
    pub fn process_departures(&mut self, space: &SpaceRef, now_micros: u64) -> Vec<RecordPath> {
        let me = self.me().to_owned();
        let now_ms = (now_micros / 1000) as i64;
        let Some(s) = self.replica.space_mut(space) else { return Vec::new() };
        let due: Vec<String> = s
            .writers
            .iter()
            .filter(|(d, w)| *d != &me && matches!(w.status, WriterStatus::Removed { adopt_after_ms } if adopt_after_ms <= now_ms))
            .map(|(d, _)| d.clone())
            .collect();
        let mut changed = Vec::new();
        for did in due {
            changed.extend(adopt::adopt(s, &me, &did));
        }
        changed
    }

    /// Adopts from a writer now, before the user removes them from the group
    /// (§5.7: "whoever removes the member" adopts first).
    pub fn adopt_now(&mut self, space: &SpaceRef, departed: &str) -> Vec<RecordPath> {
        let me = self.me().to_owned();
        match self.replica.space_mut(space) {
            Some(s) if departed != me => adopt::adopt(s, &me, departed),
            _ => Vec::new(),
        }
    }

    /// Replaces the user's overlays of deleted objects with minimal
    /// tombstones (§5.6), as background work.
    pub fn compact_tombstones(&mut self, space: &SpaceRef) -> usize {
        let me = self.me().to_owned();
        let Some(s) = self.replica.space_mut(space) else { return 0 };
        let mut todo = Vec::new();
        for path in s.own.keys() {
            let Some(c) = Collection::from_nsid(&path.collection).filter(|c| c.is_object()) else { continue };
            if let Some(d) = s.object(&me, c, &path.rkey).and_then(|m| m.deleted) {
                todo.push((c, path.rkey.clone(), d.value));
            }
        }
        todo.into_iter().filter(|(c, rkey, d)| s.join_own(&me, *c, rkey, &own::tombstone(*c, d), false)).count()
    }

    // ------------------------------------------------------------------ push

    /// The writes that would bring the server up to this device's copies of
    /// the user's records: user edits first, then background work (§8.6),
    /// which [`commit_flush`](Self::commit_flush) holds back as needed to
    /// keep the reserve. Records too large to write are returned apart.
    pub fn plan_writes(&self, space: &SpaceRef, now_micros: u64) -> (Vec<Write>, Vec<RecordPath>) {
        let me = self.me();
        let now_ms = (now_micros / 1000) as i64;
        let Some(s) = self.replica.space(space) else { return (Vec::new(), Vec::new()) };
        if s.access != Access::ReadWrite || self.budget.blocked(now_ms) {
            return (Vec::new(), Vec::new());
        }
        let mut paths = s.dirty_paths(me);
        self.hold_moves(s, &mut paths);
        paths.sort_by_key(|p| !s.own[p].user_edit);
        let mut writes = Vec::new();
        let mut oversized = Vec::new();
        for path in paths {
            let own = &s.own[&path];
            let exists = s.confirmed(me, &path).is_some();
            let write = match &own.state {
                OwnState::Record(v) | OwnState::Exact(v) => {
                    if exists {
                        Write::Update { path, value: v.clone() }
                    } else {
                        Write::Create { path, value: v.clone() }
                    }
                }
                OwnState::Delete => Write::Delete { path },
            };
            let too_large = match &write {
                Write::Create { value, .. } | Write::Update { value, .. } => {
                    value.to_cbor().len() > MAX_RECORD_BYTES
                        || write_json_len(&write) + REQUEST_OVERHEAD > self.config.max_request_bytes
                }
                Write::Delete { .. } => false,
            };
            if too_large {
                oversized.push(write.path().clone());
                continue;
            }
            writes.push(write);
        }
        (writes, oversized)
    }

    /// Splits writes into `applyWrites` calls: at most `batch_size` writes,
    /// and small enough for the host's request limit.
    pub(crate) fn batches(&self, writes: Vec<Write>) -> VecDeque<Vec<Write>> {
        let size = self.config.batch_size.max(1);
        let room = self.config.max_request_bytes.saturating_sub(REQUEST_OVERHEAD);
        let mut out: VecDeque<Vec<Write>> = VecDeque::new();
        let (mut cur, mut bytes) = (Vec::new(), 0);
        for w in writes {
            let len = write_json_len(&w);
            if !cur.is_empty() && (cur.len() == size || bytes + len > room) {
                out.push_back(std::mem::take(&mut cur));
                bytes = 0;
            }
            bytes += len;
            cur.push(w);
        }
        if !cur.is_empty() {
            out.push_back(cur);
        }
        out
    }

    /// The host refused `path` (§8.5): keep what the user wanted in
    /// `rejected`, and go back to the server's copy so the rest can sync.
    pub(crate) fn reject(&mut self, space: &SpaceRef, path: &RecordPath, error: String) {
        let Some(s) = self.replica.space_mut(space) else { return };
        if let Some(own) = s.own.get(path) {
            s.rejected.insert(path.clone(), Rejected { state: own.state.clone(), error });
        }
        self.revert_own(space, path);
        self.undo_move(space, path);
    }

    /// Goes back to the server's copy of one of the user's records.
    pub(crate) fn revert_own(&mut self, space: &SpaceRef, path: &RecordPath) {
        let me = self.me().to_owned();
        let Some(s) = self.replica.space_mut(space) else { return };
        match s.confirmed(&me, path).map(|r| r.value.clone()) {
            Some(v) if Collection::from_nsid(&path.collection).is_some_and(|c| c.is_object() || c == Collection::Plan) => {
                s.own.insert(path.clone(), Own { state: OwnState::Record(v), user_edit: false });
            }
            _ => {
                s.own.remove(path);
            }
        }
    }

    // ------------------------------------------------------------------ sync, at once

    /// Moves the device into a cell for [`crate::sync`]'s functions, which
    /// borrow it between requests, runs `f`, and puts it back.
    fn at_once<R>(&mut self, f: impl FnOnce(&RefCell<Device>) -> R) -> R {
        let cell = RefCell::new(std::mem::replace(self, Device::new("", 0, 0)));
        let out = f(&cell);
        *self = cell.into_inner();
        out
    }

    /// [`sync::pull_repo`], for a transport that answers at once.
    pub fn pull_repo<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, did: &str) -> Result<Option<PullError>, SyncError> {
        self.at_once(|d| block_on(sync::pull_repo(d, t, space, did)))
    }

    /// [`sync::list_writers`], for a transport that answers at once.
    pub fn list_writers<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<(), SyncError> {
        self.at_once(|d| block_on(sync::list_writers(d, t, space, now_micros)))
    }

    /// [`sync::pull_space`], for a transport that answers at once.
    pub fn pull_space<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<PullReport, SyncError> {
        self.at_once(|d| block_on(sync::pull_space(d, t, space, now_micros)))
    }

    /// [`sync::prepare_flush`], for a transport that answers at once.
    pub fn prepare_flush<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<(Vec<Write>, Vec<RecordPath>), SyncError> {
        self.at_once(|d| block_on(sync::prepare_flush(d, t, space, now_micros)))
    }

    /// [`sync::commit_flush`], for a transport that answers at once.
    pub fn commit_flush<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, writes: Vec<Write>, now_micros: u64) -> FlushReport {
        self.at_once(|d| block_on(sync::commit_flush(d, t, space, writes, now_micros)))
    }

    /// [`sync::flush`], for a transport that answers at once.
    pub fn flush<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<FlushReport, SyncError> {
        self.at_once(|d| block_on(sync::flush(d, t, space, now_micros)))
    }

    /// [`sync::sync_space`], for a transport that answers at once.
    pub fn sync_space<T: Transport>(&mut self, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<(PullReport, FlushReport), SyncError> {
        self.at_once(|d| block_on(sync::sync_space(d, t, space, now_micros)))
    }

    /// The register entries of the user's own overlay (for tests and tools).
    pub fn own_clock(&self, space: &SpaceRef, c: Collection, rkey: &str, name: &RegisterName) -> Option<Tid> {
        self.replica.space(space)?.own_entries(self.me(), c, rkey)?.get(name).map(|e| e.clock)
    }
}
