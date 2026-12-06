//! Exhaustive model checking of the attodo sync engine with Stateright.
//!
//! The model's state is the engine itself: real [`Device`]s and the simulated
//! hosts ([`SimNetwork`]), not an abstraction of them. Its actions are the
//! steps a device or host can take: an edit, preparing a flush (pulling the
//! user's own repo and planning writes), committing it later (so flushes from
//! two devices can interleave), abandoning one, pulling, background work,
//! losing a write's response, truncating an op log, removing a member,
//! letting time pass. Stateright explores every interleaving of them, depth
//! first, deduplicating states by hash.
//!
//! The main property, checked at every reachable state, is **recovery**: if
//! every device now syncs without faults until nothing is left to write,
//! every device agrees with what the hosts hold, and no edit is lost. An
//! edit is lost if the merged register it wrote ends up with an older clock.
//! For a removed member, only the edits some remaining member had already
//! seen are kept: those are the ones adoption (§5.7) can save.

use attodo_sync::device::Device;
use attodo_sync::merge::Merged;
use attodo_sync::overlay::RegisterName;
use attodo_sync::replica::{Access, Space, SpaceKind, WriterStatus};
use attodo_sync::schema::Collection;
use attodo_sync::sim::{Fault, SimNetwork};
use attodo_sync::syntax::SpaceRef;
use attodo_sync::tid::Tid;
use attodo_sync::transport::Write;
use attodo_sync::value::Value;
use stateright::{Model, Property};
use std::collections::BTreeMap;

pub const C: Collection = Collection::Item;
const GROUP: &str = "did:plc:group";
/// Adoption delay in the model: short, so that waiting is one step.
const ADOPTION_DELAY_MS: i64 = 10;

pub fn space() -> SpaceRef {
    SpaceRef::new(GROUP, "at.todos.sharedSpace", "s").unwrap()
}

/// One scripted edit. `reg: None` deletes the object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Edit {
    pub obj: u8,
    pub reg: Option<&'static str>,
    pub val: &'static str,
}

impl Edit {
    pub const fn set(obj: u8, reg: &'static str, val: &'static str) -> Edit {
        Edit { obj, reg: Some(reg), val }
    }
    pub const fn delete(obj: u8) -> Edit {
        Edit { obj, reg: None, val: "" }
    }
}

/// What the model explores.
#[derive(Clone, Debug)]
pub struct SyncModel {
    /// The DID of each device. Two devices with one DID are one user's.
    pub devices: Vec<&'static str>,
    pub clock_ids: Vec<u16>,
    /// Each device's edits, made in order.
    pub scripts: Vec<Vec<Edit>>,
    /// Objects created (by device 0, synced everywhere) before exploring.
    pub objects: u8,
    /// `false` is draft 0's outbox (SPEC §5.4), which forgets a confirmed change.
    pub retain_confirmed: bool,
    /// How many write responses may be lost.
    pub lost_responses: u8,
    /// How many times a host may truncate an op log.
    pub truncations: u8,
    /// How many times the clock may move forward between edits. Edits made
    /// without a tick in between share a timestamp.
    pub ticks: u8,
    /// A member the authority may remove from the space.
    pub removable: Option<&'static str>,
    /// Whether devices do background work (adoption, compacting tombstones)
    /// as separate steps, not only when settling.
    pub background: bool,
    /// Start the devices' clocks far ahead of the hosts', so that every
    /// writer listing is a full one (the space revision looks too old to
    /// list from). Otherwise listings are incremental.
    pub far_ahead: bool,
    /// Page size of `listWriters` and `listRepoOps`.
    pub page_limit: usize,
    /// How many times a device's host may fail one call (letting zero or
    /// one of its calls through first, so a listing can fail on its second
    /// page).
    pub outages: u8,
    /// How many times an account's repo may stop being served
    /// (`RepoDeactivated`) until it is reactivated.
    pub deactivations: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Made {
    pub did: &'static str,
    pub obj: u8,
    pub reg: RegisterName,
    pub clock: Tid,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub net: SimNetwork,
    pub devices: Vec<Device>,
    pub prepared: Vec<Option<Vec<Write>>>,
    pub next_edit: Vec<usize>,
    pub now: u64,
    pub made: Vec<Made>,
    pub lost_responses: u8,
    pub truncations: u8,
    pub ticks: u8,
    pub waits: u8,
    pub removed: bool,
    pub outages: u8,
    pub deactivations: u8,
    /// Edits of the removed member that a remaining member had seen.
    pub witnessed: Vec<Made>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Edit(usize),
    Prepare(usize),
    Commit(usize),
    Abandon(usize),
    Pull(usize),
    Background(usize),
    LoseResponse(usize),
    Truncate(usize),
    Tick,
    Wait,
    Remove,
    /// The device's next call (after `skip` more) fails with a network error.
    Outage(usize, u8),
    Deactivate(usize),
    Reactivate(usize),
}

fn reg_value(reg: &str, val: &str) -> Value {
    if reg == "status" {
        attodo_sync::obj! {"state" => Value::str(val)}
    } else {
        Value::str(val)
    }
}

fn rkey(obj: u8) -> String {
    format!("o{obj}")
}

impl SyncModel {
    fn is_remaining(&self, state: &State, dev: usize) -> bool {
        !(state.removed && Some(self.devices[dev]) == self.removable)
    }

    fn init(&self) -> State {
        let s = space();
        let mut net = SimNetwork::new();
        net.page_limit = self.page_limit;
        let mut dids: Vec<&str> = self.devices.clone();
        dids.dedup();
        net.create_space(&s, Some(&dids), Some(&dids));
        let mut devices: Vec<Device> = self
            .devices
            .iter()
            .zip(&self.clock_ids)
            .enumerate()
            .map(|(i, (did, id))| {
                let mut d = Device::new(did, *id, i as u64 + 1);
                d.config.retain_confirmed = self.retain_confirmed;
                d.config.adoption_max_delay_ms = ADOPTION_DELAY_MS;
                d.add_space(&s, SpaceKind::Shared);
                d
            })
            .collect();
        let mut now = net.clock_micros + if self.far_ahead { 1 << 52 } else { 0 };
        for k in 0..self.objects {
            now += 1;
            devices[0].create(&s, C, &rkey(k), &[(RegisterName::core("title"), Value::str("start"))], now).unwrap();
        }
        let n = devices.len();
        let mut state = State {
            net,
            devices,
            prepared: vec![None; n],
            next_edit: vec![0; n],
            now,
            made: Vec::new(),
            lost_responses: self.lost_responses,
            truncations: self.truncations,
            ticks: self.ticks,
            waits: if self.removable.is_some() { 2 } else { 0 },
            removed: false,
            outages: self.outages,
            deactivations: self.deactivations,
            witnessed: Vec::new(),
        };
        settle(self, &mut state).expect("initial sync");
        state
    }

    /// Records which of a removable member's edits remaining devices see.
    fn witness(&self, state: &mut State) {
        let Some(departing) = self.removable else { return };
        let s = space();
        for m in state.made.iter().filter(|m| m.did == departing) {
            if state.witnessed.contains(m) {
                continue;
            }
            let seen = (0..state.devices.len()).any(|i| {
                self.devices[i] != departing && {
                    let d = &state.devices[i];
                    d.object(&s, C, &rkey(m.obj))
                        .is_some_and(|o| o.is_deleted() || o.registers.get(&m.reg).is_some_and(|e| e.clock >= m.clock))
                }
            });
            if seen {
                state.witnessed.push(m.clone());
            }
        }
    }
}

/// Syncs every device without faults until a whole round writes nothing and
/// no departure is waiting to be processed. Time moves past adoption delays
/// between rounds.
pub fn settle(model: &SyncModel, state: &mut State) -> Result<(), String> {
    let s = space();
    state.net.faults.clear();
    // Deactivated accounts come back.
    state.net.inactive.clear();
    for _ in 0..12 {
        let mut written = 0;
        for dev in 0..state.devices.len() {
            let did = model.devices[dev];
            if let Some(w) = state.prepared[dev].take() {
                written += state.devices[dev].commit_flush(&mut state.net.client(did), &s, w, state.now).written;
            }
            let d = &mut state.devices[dev];
            match d.sync_space(&mut state.net.client(did), &s, state.now) {
                Ok((pulled, flushed)) => {
                    if !pulled.failed.is_empty() {
                        return Err(format!("{did}: pull failed: {:?}", pulled.failed));
                    }
                    let read_only = d.replica.space(&s).is_some_and(|sp| sp.access != Access::ReadWrite);
                    if !read_only && (flushed.stopped.is_some() || !flushed.rejected.is_empty()) {
                        return Err(format!("{did}: flush failed: {flushed:?}"));
                    }
                    written += flushed.written;
                }
                Err(e) => return Err(format!("{did}: sync failed: {e:?}")),
            }
        }
        state.now += (ADOPTION_DELAY_MS as u64 + 1) * 1000;
        // Nothing to write, and no removed writer still waiting for its
        // adoption delay to pass.
        let pending = state.devices.iter().any(|d| {
            let sp = d.replica.space(&s).unwrap();
            sp.access == Access::ReadWrite
                && (!sp.dirty_paths(d.me()).is_empty()
                    || sp.writers.values().any(|w| matches!(w.status, WriterStatus::Removed { .. })))
        });
        if written == 0 && !pending {
            return Ok(());
        }
    }
    Err("did not settle".into())
}

/// The merged objects of everything the hosts hold, as a member with no
/// local state would see them.
pub fn truth(state: &State) -> BTreeMap<String, Merged> {
    let s = space();
    let mut sp = Space::new(s.clone(), SpaceKind::Shared);
    // Only the repos the space host lists as writers count: a removed
    // member's PDS may still take their writes (§3.3), listed or not.
    let listed = &state.net.spaces[&s].writers;
    for ((r, did), repo) in &state.net.repos {
        if *r == s && listed.get(did).is_some_and(|w| !w.removed) {
            sp.writers.entry(did.clone()).or_default().records = repo.records.clone();
        }
    }
    sp.objects("did:plc:observer", C)
}

/// The recovery property: see the crate docs.
pub fn recovers(model: &SyncModel, state: &State) -> Result<(), String> {
    let mut st = state.clone();
    settle(model, &mut st)?;
    let s = space();
    let truth = truth(&st);
    for (i, d) in st.devices.iter().enumerate() {
        if model.is_remaining(&st, i) {
            let view = d.replica.space(&s).unwrap().objects(d.me(), C);
            if view != truth {
                return Err(format!("device {i} ({}) disagrees with the hosts:\n  {view:?}\n  {truth:?}", d.me()));
            }
        }
    }
    let must_keep = st.made.iter().filter(|m| Some(m.did) != model.removable || !st.removed).chain(&st.witnessed);
    for m in must_keep {
        let Some(o) = truth.get(&rkey(m.obj)) else { return Err(format!("o{} vanished", m.obj)) };
        if o.is_deleted() {
            continue;
        }
        let w = o.registers.get(&m.reg).map(|e| e.clock);
        if w < Some(m.clock) {
            return Err(format!("{}'s edit of {:?} on o{} at {} was lost (now {:?})", m.did, m.reg, m.obj, m.clock, w));
        }
    }
    Ok(())
}

impl Model for SyncModel {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![self.init()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for dev in 0..self.devices.len() {
            if !self.is_remaining(state, dev) {
                // A removed member's devices can still read, but nothing they
                // do matters to the others any more.
                continue;
            }
            if state.next_edit[dev] < self.scripts[dev].len() {
                actions.push(Action::Edit(dev));
            }
            match state.prepared[dev] {
                Some(_) => {
                    actions.push(Action::Commit(dev));
                    actions.push(Action::Abandon(dev));
                }
                None => actions.push(Action::Prepare(dev)),
            }
            actions.push(Action::Pull(dev));
            if self.background {
                actions.push(Action::Background(dev));
            }
            if state.lost_responses > 0 {
                actions.push(Action::LoseResponse(dev));
            }
            if state.truncations > 0 {
                actions.push(Action::Truncate(dev));
            }
            if state.outages > 0 {
                actions.push(Action::Outage(dev, 0));
                actions.push(Action::Outage(dev, 1));
            }
            // Of an account, so only for its first device.
            if self.devices[..dev].contains(&self.devices[dev]) {
                continue;
            }
            if state.net.inactive.contains_key(self.devices[dev]) {
                actions.push(Action::Reactivate(dev));
            } else if state.deactivations > 0 {
                actions.push(Action::Deactivate(dev));
            }
        }
        if state.ticks > 0 {
            actions.push(Action::Tick);
        }
        if self.removable.is_some() && !state.removed {
            actions.push(Action::Remove);
        }
        if state.waits > 0 {
            // Long enough for any adoption delay to pass.
            actions.push(Action::Wait);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let s = space();
        let mut st = last.clone();
        let now = st.now;
        match action {
            Action::Edit(dev) => {
                let e = self.scripts[dev][st.next_edit[dev]];
                st.next_edit[dev] += 1;
                let d = &mut st.devices[dev];
                match e.reg {
                    Some(reg) => {
                        let name = RegisterName::core(reg);
                        if d.set(&s, C, &rkey(e.obj), &name, Some(reg_value(reg, e.val)), now).is_ok() {
                            let clock = d.own_clock(&s, C, &rkey(e.obj), &name).expect("just written");
                            st.made.push(Made { did: self.devices[dev], obj: e.obj, reg: name, clock });
                        }
                    }
                    None => {
                        let _ = d.delete(&s, C, &rkey(e.obj), None, now);
                    }
                }
            }
            Action::Prepare(dev) => {
                let did = self.devices[dev];
                match st.devices[dev].prepare_flush(&mut st.net.client(did), &s, now) {
                    Ok((w, _)) if !w.is_empty() => st.prepared[dev] = Some(w),
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            Action::Commit(dev) => {
                let did = self.devices[dev];
                let w = st.prepared[dev].take().expect("prepared");
                st.devices[dev].commit_flush(&mut st.net.client(did), &s, w, now);
            }
            Action::Abandon(dev) => st.prepared[dev] = None,
            Action::Pull(dev) => {
                let did = self.devices[dev];
                let _ = st.devices[dev].pull_space(&mut st.net.client(did), &s, now);
            }
            Action::Background(dev) => {
                st.devices[dev].process_departures(&s, now);
                st.devices[dev].compact_tombstones(&s);
            }
            Action::LoseResponse(dev) => {
                st.lost_responses -= 1;
                st.net.faults.push_back(Fault::LoseResponse { did: self.devices[dev].into() });
            }
            Action::Truncate(dev) => {
                st.truncations -= 1;
                st.net.truncate_oplog(&s, self.devices[dev], 1);
            }
            Action::Tick => {
                st.ticks -= 1;
                st.now += 1;
            }
            Action::Wait => {
                st.waits -= 1;
                st.now += (ADOPTION_DELAY_MS as u64 + 1) * 1000;
            }
            Action::Outage(dev, skip) => {
                st.outages -= 1;
                let error = attodo_sync::transport::TransportError::Network("down".into());
                st.net.faults.push_back(Fault::Fail { did: self.devices[dev].into(), skip, error });
            }
            Action::Deactivate(dev) => {
                st.deactivations -= 1;
                st.net.inactive.insert(self.devices[dev].into(), "RepoDeactivated".into());
            }
            Action::Reactivate(dev) => {
                st.net.inactive.remove(self.devices[dev]);
            }
            Action::Remove => {
                st.removed = true;
                st.net.remove_writer(&s, self.removable.expect("removable"));
            }
        }
        if !st.removed {
            self.witness(&mut st);
        }
        Some(st)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut p = vec![Property::always("recovers", |m: &SyncModel, s: &State| recovers(m, s).is_ok())];
        if (1..self.devices.len()).any(|i| self.devices[..i].contains(&self.devices[i])) {
            // Sanity: the interleaving that loses updates is reachable.
            p.push(Property::sometimes("two of one user's flushes in flight", |m: &SyncModel, s: &State| {
                (0..m.devices.len()).any(|a| {
                    (a + 1..m.devices.len())
                        .any(|b| m.devices[a] == m.devices[b] && s.prepared[a].is_some() && s.prepared[b].is_some())
                })
            }));
        }
        if self.removable.is_some() {
            p.push(Property::sometimes("removed after their edit was seen", |_, s: &State| s.removed && !s.witnessed.is_empty()));
        }
        p
    }
}

/// Two devices of one user race each other's flushes, on one object.
pub fn racing_devices(retain_confirmed: bool) -> SyncModel {
    SyncModel {
        devices: vec!["did:plc:alice", "did:plc:alice"],
        clock_ids: vec![1, 2],
        scripts: vec![vec![Edit::set(0, "notes", "phone")], vec![Edit::set(0, "title", "laptop"), Edit::set(0, "notes", "laptop")]],
        objects: 1,
        retain_confirmed,
        lost_responses: 0,
        truncations: 0,
        ticks: 0,
        removable: None,
        background: false,
        far_ahead: false,
        page_limit: 100,
        outages: 0,
        deactivations: 0,
    }
}

/// Two devices of one user, with the same clock id (so edits made at the
/// same moment get equal clocks), a lost write response, a truncated op
/// log, and a register both devices write.
pub fn faults() -> SyncModel {
    SyncModel {
        devices: vec!["did:plc:alice", "did:plc:alice"],
        clock_ids: vec![7, 7],
        scripts: vec![
            vec![Edit::set(0, "title", "phone"), Edit::set(0, "notes", "phone")],
            vec![Edit::set(0, "title", "laptop")],
        ],
        objects: 1,
        retain_confirmed: true,
        lost_responses: 1,
        truncations: 1,
        ticks: 1,
        removable: None,
        background: false,
        far_ahead: false,
        page_limit: 100,
        outages: 0,
        deactivations: 0,
    }
}

/// A member edits and is removed while the others sync; the others adopt.
/// With `far_ahead`, every writer listing is a full one.
pub fn departure(far_ahead: bool) -> SyncModel {
    SyncModel {
        devices: vec!["did:plc:alice", "did:plc:bob", "did:plc:carol"],
        clock_ids: vec![1, 2, 3],
        scripts: vec![
            vec![Edit::set(0, "title", "alice")],
            vec![Edit::set(0, "status", "completed"), Edit::set(0, "title", "bob")],
            vec![],
        ],
        objects: 1,
        retain_confirmed: true,
        lost_responses: 0,
        truncations: 0,
        ticks: 0,
        removable: Some("did:plc:bob"),
        background: true,
        far_ahead,
        page_limit: 100,
        outages: 0,
        deactivations: 0,
    }
}

/// A departure seen through an unreliable network: one-entry pages, so a
/// listing takes several calls and an outage can cut it short, and an
/// account that stops being served for a while.
pub fn flaky_departure() -> SyncModel {
    SyncModel {
        devices: vec!["did:plc:alice", "did:plc:bob", "did:plc:carol"],
        clock_ids: vec![1, 2, 3],
        scripts: vec![vec![Edit::set(0, "title", "alice")], vec![Edit::set(0, "status", "completed")], vec![]],
        objects: 1,
        retain_confirmed: true,
        lost_responses: 0,
        truncations: 0,
        ticks: 0,
        removable: Some("did:plc:bob"),
        background: true,
        far_ahead: false,
        page_limit: 1,
        outages: 1,
        deactivations: 1,
    }
}

/// One member deletes an object while two others edit it; tombstones get
/// compacted in the background.
pub fn deletion() -> SyncModel {
    SyncModel {
        devices: vec!["did:plc:alice", "did:plc:alice", "did:plc:bob"],
        clock_ids: vec![1, 2, 3],
        scripts: vec![vec![Edit::delete(0)], vec![Edit::set(0, "title", "laptop")], vec![Edit::set(0, "notes", "bob")]],
        objects: 1,
        retain_confirmed: true,
        lost_responses: 0,
        truncations: 0,
        ticks: 0,
        removable: None,
        background: true,
        far_ahead: false,
        page_limit: 100,
        outages: 0,
        deactivations: 0,
    }
}

/// Everything at once: two devices of one user and two other members, two
/// objects, a removal, a deletion, lost responses, truncated logs and shared
/// timestamps. Too big to search exhaustively; it is for random simulation
/// (deep random paths through the same actions and checks).
pub fn everything() -> SyncModel {
    SyncModel {
        devices: vec!["did:plc:alice", "did:plc:alice", "did:plc:bob", "did:plc:carol"],
        clock_ids: vec![1, 1, 2, 3],
        scripts: vec![
            vec![Edit::set(0, "title", "phone"), Edit::set(1, "notes", "phone"), Edit::delete(1)],
            vec![Edit::set(0, "notes", "laptop"), Edit::set(0, "title", "laptop"), Edit::set(1, "title", "laptop")],
            vec![Edit::set(0, "status", "completed"), Edit::set(1, "title", "bob")],
            vec![Edit::set(0, "notes", "carol"), Edit::set(1, "status", "canceled")],
        ],
        objects: 2,
        retain_confirmed: true,
        lost_responses: 2,
        truncations: 2,
        ticks: 3,
        removable: Some("did:plc:bob"),
        background: true,
        far_ahead: false,
        page_limit: 100,
        outages: 0,
        deactivations: 0,
    }
}
