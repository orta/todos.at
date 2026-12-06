//! Property tests over random inputs. Value and clock domains are kept small
//! on purpose, so ties (equal clocks, equal instants, equal values) are
//! common rather than rare.

use attodo_sync::adopt;
use attodo_sync::device::Device;
use attodo_sync::merge::merge;
use attodo_sync::obj;
use attodo_sync::overlay::{lww_cmp, parse_overlay, RegisterName};
use attodo_sync::own;
use attodo_sync::replica::{RecordPath, Space, SpaceKind, StoredRecord};
use attodo_sync::schema::Collection;
use attodo_sync::sim::{Fault, SimNetwork};
use attodo_sync::syntax::SpaceRef;
use attodo_sync::tid::Tid;
use attodo_sync::transport::Write;
use attodo_sync::value::Value;
use proptest::prelude::*;
use std::collections::BTreeMap;

const C: Collection = Collection::Item;

/// `PROPTEST_CASES` overrides the default, for long runs.
fn cases(default: u32) -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn tid(n: u64) -> Value {
    Value::String(Tid::new((1 << 50) + n, (n % 3) as u16).unwrap().to_string())
}

fn small_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::str("a")),
        Just(Value::str("b")),
        Just(Value::Integer(1)),
        Just(obj! {"state" => Value::str("open")}),
        Just(obj! {"state" => Value::str("completed")}),
    ]
}

fn datetime() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::str("2026-12-05T10:00:00Z")),
        Just(Value::str("2026-12-05T11:00:00+01:00")),
        Just(Value::str("2026-12-05T10:00:00.000Z")),
        Just(Value::str("2026-12-04T10:00:00Z")),
        Just(Value::str("not a date")),
    ]
}

/// Shapes readers must tolerate that a well-behaved writer never produces.
#[derive(Clone, Debug)]
enum Quirk {
    /// `ext` that isn't an object.
    ExtNotObject,
    /// `clock.ext` that isn't an object.
    ClockExtNotObject,
    /// `clock` that isn't an object (the record then isn't an overlay).
    ClockNotObject,
    /// A clock entry, with a valid TID, for a reserved property.
    ReservedClock(&'static str, u64),
    /// A second property without a clock.
    Other(Value),
}

fn quirk() -> impl Strategy<Value = Quirk> {
    prop_oneof![
        Just(Quirk::ExtNotObject),
        Just(Quirk::ClockExtNotObject),
        Just(Quirk::ClockNotObject),
        (prop::sample::select(vec!["createdAt", "deleted", "$type", "subject"]), 0u64..4).prop_map(|(n, t)| Quirk::ReservedClock(n, t)),
        small_value().prop_map(Quirk::Other),
    ]
}

fn deletion() -> impl Strategy<Value = Value> {
    let space = prop::sample::select(vec![
        "at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22",
        "at:space/did:plc:xyz/at.todos.sharedSpace/3mfa2xyzabc22",
    ]);
    (datetime(), prop::option::of(space)).prop_map(|(at, moved)| match moved {
        Some(sp) => obj! {"at" => at, "movedTo" => obj! {"space" => Value::str(sp)}},
        None => obj! {"at" => at},
    })
}

fn subject() -> impl Strategy<Value = Value> {
    prop::sample::select(vec!["a", "b"]).prop_map(|id| {
        obj! {
            "space" => Value::str("at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22"),
            "collection" => Value::str(C.nsid()),
            "id" => Value::str(id),
        }
    })
}

/// A random overlay record of `c`, including things readers must tolerate:
/// unknown registers, clock entries that aren't TIDs, properties without
/// clocks, extensions, tombstones (a plain property on a plan), and the
/// [`Quirk`]s.
fn record_of(c: Collection) -> impl Strategy<Value = Value> {
    let reg = (prop::sample::select(vec!["title", "notes", "status", "futureReg"]), 0u64..4, prop::option::of(small_value()));
    let ext = (prop::sample::select(vec!["com.example.x", "com.example.y", "bad key"]), 0u64..4, prop::option::of(small_value()));
    (
        prop::collection::vec(reg, 0..4),
        prop::collection::vec(ext, 0..2),
        prop::option::of(datetime()),
        prop::option::weighted(0.15, deletion()),
        prop::option::weighted(0.2, small_value()),
        any::<bool>(),
        prop::collection::vec(quirk(), 0..2).prop_map(|q| if q.len() == 1 { q } else { Vec::new() }),
        subject(),
    )
        .prop_map(move |(regs, exts, created, deleted, stray, garbage_clock, quirks, subject)| {
            let mut o = BTreeMap::new();
            let mut clock = BTreeMap::new();
            o.insert("$type".to_string(), Value::str(c.nsid()));
            if c == Collection::Plan {
                o.insert("subject".into(), subject);
            }
            for (name, t, v) in regs {
                clock.insert(name.to_string(), tid(t));
                if let Some(v) = v {
                    o.insert(name.to_string(), v);
                }
            }
            let mut ext_clock = BTreeMap::new();
            let mut ext_vals = BTreeMap::new();
            for (key, t, v) in exts {
                ext_clock.insert(key.to_string(), tid(t));
                if let Some(v) = v {
                    ext_vals.insert(key.to_string(), v);
                }
            }
            if !ext_clock.is_empty() {
                clock.insert("ext".into(), Value::Object(ext_clock));
            }
            if !ext_vals.is_empty() {
                o.insert("ext".into(), Value::Object(ext_vals));
            }
            if garbage_clock {
                clock.insert("weird".into(), Value::str("not a tid"));
            }
            if let Some(c) = created {
                o.insert("createdAt".into(), c);
            }
            if let Some(d) = deleted {
                o.insert("deleted".into(), d);
            }
            if let Some(s) = stray {
                o.insert("stray".into(), s);
            }
            let mut clock = Value::Object(clock);
            for q in quirks {
                match q {
                    Quirk::ExtNotObject => {
                        o.insert("ext".into(), Value::str("x"));
                    }
                    Quirk::ClockExtNotObject => {
                        if let Some(m) = clock.as_object_mut() {
                            m.insert("ext".into(), Value::Integer(1));
                        }
                    }
                    Quirk::ClockNotObject => clock = Value::str("c"),
                    Quirk::ReservedClock(name, t) => {
                        if let Some(m) = clock.as_object_mut() {
                            m.insert(name.into(), tid(t));
                        }
                    }
                    Quirk::Other(v) => {
                        o.insert("other".into(), v);
                    }
                }
            }
            o.insert("clock".into(), clock);
            Value::Object(o)
        })
}

fn record() -> impl Strategy<Value = Value> {
    record_of(C)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(512)))]

    /// §5.3: the merge depends only on the set of overlays.
    #[test]
    fn merge_is_order_and_duplicate_independent(records in prop::collection::vec(record(), 1..6), seed in any::<u64>()) {
        let overlays: Vec<_> = records.iter().filter_map(|r| parse_overlay(C, r)).collect();
        let base = merge(overlays.iter());
        let mut shuffled = overlays.clone();
        // Deterministic shuffle.
        let mut s = seed;
        for i in (1..shuffled.len()).rev() {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            shuffled.swap(i, (s >> 33) as usize % (i + 1));
        }
        prop_assert_eq!(&merge(shuffled.iter()), &base);
        let doubled: Vec<_> = overlays.iter().chain(overlays.iter()).collect();
        prop_assert_eq!(&merge(doubled.iter().copied()), &base);
    }

    /// The join of own copies is a semilattice.
    #[test]
    fn own_join_is_a_semilattice(a in record(), b in record(), c in record()) {
        let j = |x: &Value, y: &Value| own::join(C, x, y);
        prop_assert_eq!(j(&a, &b), j(&b, &a));
        prop_assert_eq!(j(&j(&a, &b), &c), j(&a, &j(&b, &c)));
        let n = own::normalize(C, &a);
        prop_assert_eq!(j(&n, &n), n.clone());
        prop_assert_eq!(j(&j(&a, &b), &a), j(&a, &b));
    }

    /// The same for plans, where `deleted` is just a property (§4.9).
    #[test]
    fn own_join_is_a_semilattice_for_plans(a in record_of(Collection::Plan), b in record_of(Collection::Plan), c in record_of(Collection::Plan)) {
        let p = Collection::Plan;
        let j = |x: &Value, y: &Value| own::join(p, x, y);
        prop_assert_eq!(j(&a, &b), j(&b, &a));
        prop_assert_eq!(j(&j(&a, &b), &c), j(&a, &j(&b, &c)));
        let n = own::normalize(p, &a);
        prop_assert_eq!(j(&n, &n), n.clone());
        prop_assert!(own::join(p, &a, &a).get("deleted") == a.get("deleted"), "a plan's `deleted` is kept as it is");
    }

    /// Taking in the server's copy joins what this app understands
    /// (registers, `createdAt`, a valid `deleted`, being an overlay) and
    /// takes everything else from the server: another app's change to a
    /// property this app doesn't know survives (audit finding 12). So the
    /// local copy matters only through what it understands: `rebase(l, s0)`
    /// and `join(l, s0)` understand the same things but differ in the rest,
    /// and rebasing either on `s` gives the same result.
    #[test]
    fn rebase_takes_unknowns_from_the_server(l in record(), s0 in record(), s in record()) {
        prop_assert_eq!(own::rebase(C, &own::rebase(C, &l, &s0), &s), own::rebase(C, &own::join(C, &l, &s0), &s));
        prop_assert_eq!(own::rebase(C, &l, &s), own::rebase(C, &own::join(C, &l, &s), &s));
    }

    /// Taking in the same server copy twice changes nothing, and a copy
    /// rebased on itself is its normal form.
    #[test]
    fn rebase_is_idempotent(l in record(), s in record()) {
        let r = own::rebase(C, &l, &s);
        prop_assert_eq!(own::rebase(C, &r, &s), r.clone());
        prop_assert_eq!(own::rebase(C, &s, &s), own::normalize(C, &s));
    }

    /// Rebasing never loses a register entry either.
    #[test]
    fn rebase_dominates(l in record(), s in record()) {
        let r = own::rebase(C, &l, &s);
        let er = own::entries(C, &r);
        if r.get("deleted").is_none() {
            for side in [&l, &s] {
                for (name, e) in own::entries(C, side) {
                    prop_assert!(er[&name].clock >= e.clock, "register {:?} went back", name);
                }
            }
        }
    }

    /// Joining copies never loses a register entry: the merged view of the
    /// join is at least as new as each copy's, register by register.
    #[test]
    fn own_join_dominates(a in record(), b in record()) {
        let joined = own::join(C, &a, &b);
        let ej = own::entries(C, &joined);
        if joined.get("deleted").is_none() {
            for side in [&a, &b] {
                for (name, e) in own::entries(C, side) {
                    let w = &ej[&name];
                    prop_assert!(w.clock >= e.clock, "register {:?} went back", name);
                }
            }
        }
    }

    /// §5.7: adopting and then dropping a departed writer leaves every merged
    /// object as it was, with one exception the spec's rule shares: an entry
    /// in the adopter's own copy that beats the winner but fails
    /// validation here (written by a newer client, say) is kept, as §5.4
    /// requires, and shadows the adopted entry. A client that can read that
    /// entry sees no change. And one the spec doesn't have: if the adopter's
    /// own record wasn't an overlay (its `clock` isn't an object, which the
    /// lexicon forbids), adopting into it makes it one, so its `createdAt`
    /// and `deleted` start to count, and the object may appear.
    #[test]
    fn adoption_preserves_merged_objects(
        by_writer in prop::collection::vec(prop::collection::vec((0u8..3, record()), 0..4), 4),
    ) {
        let space_ref = SpaceRef::new("did:plc:group", "at.todos.sharedSpace", "s").unwrap();
        let mut space = Space::new(space_ref, SpaceKind::Shared);
        let dids = ["did:plc:me", "did:plc:departed", "did:plc:x", "did:plc:y"];
        for (did, recs) in dids.iter().zip(&by_writer) {
            let w = space.writers.entry(did.to_string()).or_default();
            for (k, r) in recs {
                let path = RecordPath::new(C.nsid(), &format!("o{k}"));
                w.records.insert(path, StoredRecord { cid: r.cid(), value: r.clone() });
            }
        }
        let before = space.objects("did:plc:me", C);
        let mine_before: BTreeMap<_, _> = space.writers["did:plc:me"].records.clone();
        adopt::adopt(&mut space, "did:plc:me", "did:plc:departed");
        let after = space.objects("did:plc:me", C);
        let revealed = |id: &str| {
            mine_before.get(&RecordPath::new(C.nsid(), id)).is_some_and(|r| parse_overlay(C, &r.value).is_none())
        };
        for id in before.keys() {
            prop_assert!(after.contains_key(id), "{} vanished", id);
        }
        for id in after.keys() {
            prop_assert!(before.contains_key(id) || revealed(id), "{} appeared", id);
        }
        for (id, b) in &before {
            let a = &after[id];
            if revealed(id) {
                // My copy wasn't an overlay; adopting into it makes it one,
                // and then what the user's own record holds counts: an
                // earlier (or differently spelled) `createdAt`, a deletion.
                prop_assert!(a.created_at <= b.created_at);
                if a.deleted.is_some() {
                    continue;
                }
            } else {
                prop_assert_eq!(&a.created_at, &b.created_at);
            }
            prop_assert_eq!(&a.deleted, &b.deleted);
            let names: std::collections::BTreeSet<_> = a.registers.keys().chain(b.registers.keys()).collect();
            for name in names {
                if a.registers.get(name) == b.registers.get(name) {
                    continue;
                }
                // Only allowed when shadowed by a newer entry of mine that
                // doesn't validate.
                let mine = mine_before.get(&RecordPath::new(C.nsid(), id)).map(|r| &r.value);
                let raw = mine.and_then(|v| own::entries(C, v).get(name).cloned());
                let valid = mine.and_then(|v| parse_overlay(C, v)).and_then(|o| o.registers.get(name).cloned());
                let shadowed = match (raw, b.registers.get(name)) {
                    (Some(r), Some(w)) => lww_cmp(&r, w).is_gt() && valid.is_none(),
                    _ => false,
                };
                prop_assert!(shadowed, "{} {:?}: {:?} became {:?}", id, name, b.registers.get(name), a.registers.get(name));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Whole-engine runs against the simulated network.

#[derive(Clone, Debug)]
enum Action {
    Edit { dev: usize, obj: u8, reg: u8, val: u8 },
    Delete { dev: usize, obj: u8 },
    Prepare { dev: usize },
    Commit { dev: usize },
    Pull { dev: usize },
    LoseNextResponse { dev: usize },
    Truncate { dev: usize },
    Tick { micros: u64 },
}

fn action(devices: usize) -> impl Strategy<Value = Action> {
    let d = 0..devices;
    prop_oneof![
        6 => (d.clone(), 0u8..2, 0u8..3, 0u8..4).prop_map(|(dev, obj, reg, val)| Action::Edit { dev, obj, reg, val }),
        1 => (d.clone(), 0u8..2).prop_map(|(dev, obj)| Action::Delete { dev, obj }),
        4 => d.clone().prop_map(|dev| Action::Prepare { dev }),
        4 => d.clone().prop_map(|dev| Action::Commit { dev }),
        4 => d.clone().prop_map(|dev| Action::Pull { dev }),
        1 => d.clone().prop_map(|dev| Action::LoseNextResponse { dev }),
        1 => d.clone().prop_map(|dev| Action::Truncate { dev }),
        2 => (0u64..3).prop_map(|micros| Action::Tick { micros }),
    ]
}

const USERS: [&str; 3] = ["did:plc:alice", "did:plc:alice", "did:plc:bob"];
const REGS: [&str; 3] = ["title", "notes", "status"];

fn reg_value(reg: u8, val: u8) -> Value {
    if REGS[reg as usize] == "status" {
        obj! {"state" => Value::str(["open", "completed", "canceled", "open"][val as usize])}
    } else {
        Value::String(format!("v{val}"))
    }
}

struct Run {
    net: SimNetwork,
    devices: Vec<Device>,
    prepared: Vec<Option<Vec<Write>>>,
    now: u64,
    edits: Vec<(String, u8, RegisterName, Tid)>,
}

fn space() -> SpaceRef {
    SpaceRef::new("did:plc:group", "at.todos.sharedSpace", "s").unwrap()
}

impl Run {
    /// `far_ahead` starts the devices' clocks far ahead of the hosts', so
    /// that every writer listing is a full one.
    fn new(clock_ids: [u16; 3], page_limit: usize, retain_confirmed: bool, far_ahead: bool) -> Run {
        let s = space();
        let mut net = SimNetwork::new();
        net.page_limit = page_limit;
        net.create_space(&s, Some(&["did:plc:alice", "did:plc:bob"]), Some(&["did:plc:alice", "did:plc:bob"]));
        let mut devices: Vec<Device> =
            USERS.iter().zip(clock_ids).enumerate().map(|(i, (u, c))| Device::new(u, c, i as u64)).collect();
        for d in &mut devices {
            d.config.retain_confirmed = retain_confirmed;
            d.add_space(&s, SpaceKind::Shared);
        }
        let now = net.clock_micros + if far_ahead { 1 << 52 } else { 0 };
        let mut run = Run { net, devices, prepared: vec![None, None, None], now, edits: Vec::new() };
        // Alice creates two items, and everyone sees them.
        for k in 0..2u8 {
            let t = run.tick();
            run.devices[0].create(&s, C, &format!("o{k}"), &[(RegisterName::core("title"), Value::str("start"))], t).unwrap();
        }
        run.settle();
        run
    }

    fn tick(&mut self) -> u64 {
        self.now += 1;
        self.now
    }

    fn step(&mut self, a: &Action) {
        let s = space();
        match *a {
            Action::Edit { dev, obj, reg, val } => {
                let t = self.now;
                let name = RegisterName::core(REGS[reg as usize]);
                let id = format!("o{obj}");
                if self.devices[dev].set(&s, C, &id, &name, Some(reg_value(reg, val)), t).is_ok() {
                    let clock = self.devices[dev].own_clock(&s, C, &id, &name).unwrap();
                    self.edits.push((USERS[dev].to_owned(), obj, name, clock));
                }
            }
            Action::Delete { dev, obj } => {
                let t = self.now;
                let _ = self.devices[dev].delete(&s, C, &format!("o{obj}"), None, t);
            }
            Action::Prepare { dev } => {
                let t = self.tick();
                if let Ok((w, _)) = self.devices[dev].prepare_flush(&mut self.net.client(USERS[dev]), &s, t) {
                    self.prepared[dev] = Some(w);
                }
            }
            Action::Commit { dev } => {
                if let Some(w) = self.prepared[dev].take() {
                    let t = self.tick();
                    self.devices[dev].commit_flush(&mut self.net.client(USERS[dev]), &s, w, t);
                }
            }
            Action::Pull { dev } => {
                let t = self.tick();
                let _ = self.devices[dev].pull_space(&mut self.net.client(USERS[dev]), &s, t);
            }
            Action::LoseNextResponse { dev } => self.net.faults.push_back(Fault::LoseResponse { did: USERS[dev].into() }),
            Action::Truncate { dev } => self.net.truncate_oplog(&s, USERS[dev], 1),
            Action::Tick { micros } => self.now += micros,
        }
    }

    /// Syncs every device until a whole round writes nothing, so that every
    /// device has pulled after the last write anyone made.
    #[allow(clippy::needless_range_loop)] // `dev` indexes three arrays, one through `&mut self`
    fn settle(&mut self) {
        let s = space();
        self.net.faults.clear();
        for _ in 0..12 {
            let mut written = 0;
            for dev in 0..self.devices.len() {
                if let Some(w) = self.prepared[dev].take() {
                    let t = self.tick();
                    written += self.devices[dev].commit_flush(&mut self.net.client(USERS[dev]), &s, w, t).written;
                }
                let t = self.tick();
                let (_, f) = self.devices[dev].sync_space(&mut self.net.client(USERS[dev]), &s, t).unwrap();
                assert!(f.stopped.is_none() && f.rejected.is_empty(), "flush failed: {f:?}");
                written += f.written;
            }
            let clean = self.devices.iter().all(|d| d.replica.space(&s).unwrap().dirty_paths(d.me()).is_empty());
            if written == 0 && clean {
                return;
            }
        }
        panic!("did not settle");
    }

    /// What the hosts hold, merged by someone with no local state.
    fn truth(&self) -> BTreeMap<String, attodo_sync::merge::Merged> {
        let s = space();
        let mut sp = Space::new(s.clone(), SpaceKind::Shared);
        for ((r, did), repo) in &self.net.repos {
            if *r == s {
                sp.writers.entry(did.clone()).or_default().records = repo.records.clone();
            }
        }
        sp.objects("did:plc:observer", C)
    }
}

/// Runs a script, settles, and checks that every device agrees with what the
/// hosts hold and that no edit was lost.
fn check_run(actions: &[Action], same_clock_ids: bool, page_limit: usize, retain_confirmed: bool, far_ahead: bool) -> Result<(), TestCaseError> {
    let ids = if same_clock_ids { [7, 7, 7] } else { [1, 2, 3] };
    let mut run = Run::new(ids, page_limit, retain_confirmed, far_ahead);
    for a in actions {
        run.step(a);
    }
    run.settle();
    let s = space();
    let truth = run.truth();
    for d in &run.devices {
        prop_assert_eq!(&d.replica.space(&s).unwrap().objects(d.me(), C), &truth, "{} disagrees with the hosts", d.me());
    }
    for k in 0..2u8 {
        let id = format!("o{k}");
        let merged = &truth[&id];
        if merged.is_deleted() {
            continue;
        }
        for (who, obj, name, clock) in &run.edits {
            if *obj == k {
                let w = merged.registers.get(name).map(|e| e.clock);
                prop_assert!(w >= Some(*clock), "{}'s edit of {:?} on {} at {} was lost", who, name, id, clock);
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(256)))]

    /// Any interleaving of edits, racing flushes, pulls, lost responses and
    /// truncated logs ends with every device agreeing with the hosts, and
    /// with no edit lost: each register's winning clock is at least the
    /// clock of every edit made to it (unless the object was deleted).
    #[test]
    fn devices_converge_without_losing_edits(
        actions in prop::collection::vec(action(3), 0..40),
        same_clock_ids in any::<bool>(),
        page_limit in 1usize..4,
        far_ahead in any::<bool>(),
    ) {
        check_run(&actions, same_clock_ids, page_limit, true, far_ahead)?;
    }
}

/// The same check with draft 0's outbox (SPEC §5.4), which forgets a change once the
/// server confirms it, finds a lost update: two devices of one user race,
/// the later write replaces the earlier, and neither device still has the
/// change to write again.
#[test]
fn spec_outbox_loses_updates() {
    use proptest::test_runner::{Config, TestError, TestRunner};
    let mut runner = TestRunner::new(Config { cases: 2048, failure_persistence: None, ..Config::default() });
    let strategy = (prop::collection::vec(action(3), 0..40), any::<bool>(), 1usize..4);
    match runner.run(&strategy, |(actions, same, page)| check_run(&actions, same, page, false, false)) {
        Err(TestError::Fail(why, (actions, _, _))) => {
            assert!(why.message().contains("was lost"), "{}", why.message());
            eprintln!("lost update with the spec's outbox: {actions:?}");
        }
        other => panic!("expected a lost update, got {other:?}"),
    }
}
