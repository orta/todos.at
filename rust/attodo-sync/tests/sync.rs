//! End-to-end scenarios: devices syncing through the simulated network.

use attodo_sync::device::Device;
use attodo_sync::obj;
use attodo_sync::overlay::RegisterName;
use attodo_sync::replica::{Access, RecordPath, SpaceKind};
use attodo_sync::schema::Collection;
use attodo_sync::sim::{Fault, SimNetwork};
use attodo_sync::syntax::SpaceRef;
use attodo_sync::transport::TransportError;
use attodo_sync::value::Value;

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";
const CAROL: &str = "did:plc:carol";
const GROUP: &str = "did:plc:group";

fn personal(did: &str) -> SpaceRef {
    SpaceRef::new(did, "at.todos.personalSpace", "self").unwrap()
}

fn shared() -> SpaceRef {
    SpaceRef::new(GROUP, "at.todos.sharedSpace", "3mfa2xyzabc22").unwrap()
}

fn r(name: &str) -> RegisterName {
    RegisterName::core(name)
}

struct World {
    net: SimNetwork,
    now: u64,
}

impl World {
    fn new() -> World {
        World { net: SimNetwork::new(), now: 1_765_000_000_000_000 }
    }

    fn tick(&mut self) -> u64 {
        self.now += 1_000;
        self.now
    }

    fn device(&self, did: &str, clock_id: u16, spaces: &[(SpaceRef, SpaceKind)]) -> Device {
        let mut d = Device::new(did, clock_id, clock_id as u64);
        for (s, k) in spaces {
            d.add_space(s, *k);
        }
        d
    }

    fn sync(&mut self, d: &mut Device, s: &SpaceRef) {
        let now = self.tick();
        let did = d.me().to_owned();
        d.sync_space(&mut self.net.client(&did), s, now).unwrap();
    }
}

fn title(d: &Device, s: &SpaceRef, id: &str) -> Option<String> {
    d.object(s, Collection::Item, id)?.get("title")?.as_str().map(str::to_owned)
}

#[test]
fn two_devices_converge_in_personal_space() {
    let mut w = World::new();
    let p = personal(ALICE);
    w.net.create_space(&p, None, Some(&[]));
    let mut laptop = w.device(ALICE, 1, &[(p.clone(), SpaceKind::Personal)]);
    let mut phone = w.device(ALICE, 2, &[(p.clone(), SpaceKind::Personal)]);

    let now = w.tick();
    laptop.create(&p, Collection::Item, "t1", &[(r("title"), Value::str("Buy milk"))], now).unwrap();
    w.sync(&mut laptop, &p);
    w.sync(&mut phone, &p);
    assert_eq!(title(&phone, &p, "t1").as_deref(), Some("Buy milk"));

    // Concurrent edits to different registers both survive.
    let now = w.tick();
    laptop.set(&p, Collection::Item, "t1", &r("title"), Some(Value::str("Buy oat milk")), now).unwrap();
    phone.set(&p, Collection::Item, "t1", &r("status"), Some(obj! {"state" => Value::str("completed")}), now).unwrap();
    w.sync(&mut phone, &p);
    w.sync(&mut laptop, &p);
    w.sync(&mut phone, &p);
    for d in [&laptop, &phone] {
        let o = d.object(&p, Collection::Item, "t1").unwrap();
        assert_eq!(o.get("title"), Some(&Value::str("Buy oat milk")));
        assert_eq!(o.get("status").unwrap().get("state"), Some(&Value::str("completed")));
    }
    assert!(laptop.replica.space(&p).unwrap().dirty_paths(ALICE).is_empty());
}

/// The race SPEC §5.4 loses: device B prepares a write of the whole overlay,
/// device A writes and is confirmed, then B's write lands and erases A's.
fn race(retain_confirmed: bool) -> Option<Value> {
    let mut w = World::new();
    let p = personal(ALICE);
    w.net.create_space(&p, None, Some(&[]));
    let mut a = w.device(ALICE, 1, &[(p.clone(), SpaceKind::Personal)]);
    let mut b = w.device(ALICE, 2, &[(p.clone(), SpaceKind::Personal)]);
    a.config.retain_confirmed = retain_confirmed;
    b.config.retain_confirmed = retain_confirmed;
    let now = w.tick();
    a.create(&p, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    w.sync(&mut a, &p);
    w.sync(&mut b, &p);

    let now = w.tick();
    a.set(&p, Collection::Item, "t1", &r("notes"), Some(Value::str("from A")), now).unwrap();
    b.set(&p, Collection::Item, "t1", &r("title"), Some(Value::str("from B")), now).unwrap();
    // B catches up and plans its write, but it hasn't landed yet.
    let now = w.tick();
    let (writes, _) = b.prepare_flush(&mut w.net.client(ALICE), &p, now).unwrap();
    // A writes, and pulls: its notes are confirmed.
    w.sync(&mut a, &p);
    assert_eq!(w.net.repo(&p, ALICE).unwrap().records[&RecordPath::new("at.todos.item", "t1")].value.get("notes"), Some(&Value::str("from A")));
    // B's stale write lands.
    let now = w.tick();
    b.commit_flush(&mut w.net.client(ALICE), &p, writes, now);
    // Everyone syncs until quiet.
    for _ in 0..3 {
        w.sync(&mut a, &p);
        w.sync(&mut b, &p);
    }
    let o = b.object(&p, Collection::Item, "t1").unwrap();
    assert_eq!(o.get("title"), Some(&Value::str("from B")));
    o.get("notes").cloned()
}

#[test]
fn racing_devices_do_not_lose_edits() {
    assert_eq!(race(true), Some(Value::str("from A")));
}

#[test]
fn spec_outbox_loses_the_racing_edit() {
    assert_eq!(race(false), None, "SPEC §5.4 as written drops A's notes");
}

fn shared_world() -> (World, SpaceRef, Device, Device, Device) {
    let mut w = World::new();
    let s = shared();
    w.net.create_space(&s, Some(&[ALICE, BOB, CAROL]), Some(&[ALICE, BOB, CAROL]));
    let a = w.device(ALICE, 1, &[(s.clone(), SpaceKind::Shared)]);
    let b = w.device(BOB, 2, &[(s.clone(), SpaceKind::Shared)]);
    let c = w.device(CAROL, 3, &[(s.clone(), SpaceKind::Shared)]);
    (w, s, a, b, c)
}

#[test]
fn shared_space_merges_per_register() {
    let (mut w, s, mut a, mut b, _) = shared_world();
    let now = w.tick();
    a.create(&s, Collection::Item, "t1", &[(r("title"), Value::str("Ship v2")), (r("status"), obj! {"state" => Value::str("open")})], now)
        .unwrap();
    w.sync(&mut a, &s);
    w.sync(&mut b, &s);
    let now = w.tick();
    b.set(&s, Collection::Item, "t1", &r("status"), Some(obj! {"state" => Value::str("completed"), "by" => Value::str(BOB)}), now).unwrap();
    // Alice renames before seeing Bob's tick.
    a.set(&s, Collection::Item, "t1", &r("title"), Some(Value::str("Ship v2.0")), now + 5).unwrap();
    w.sync(&mut b, &s);
    w.sync(&mut a, &s);
    w.sync(&mut b, &s);
    for d in [&a, &b] {
        let o = d.object(&s, Collection::Item, "t1").unwrap();
        assert_eq!(o.get("title"), Some(&Value::str("Ship v2.0")));
        assert_eq!(o.get("status").unwrap().get("state"), Some(&Value::str("completed")));
    }
    // Bob's overlay holds only what he wrote.
    let bobs = &w.net.repo(&s, BOB).unwrap().records[&RecordPath::new("at.todos.item", "t1")].value;
    assert!(bobs.get("title").is_none() && bobs.get("createdAt").is_none());
}

#[test]
fn adoption_keeps_a_departed_writers_values() {
    let (mut w, s, mut a, mut b, mut c) = shared_world();
    a.config.adoption_max_delay_ms = 10;
    b.config.adoption_max_delay_ms = 10;
    let now = w.tick();
    // Carol creates an item and Alice ticks it... then Carol leaves.
    c.create(&s, Collection::Item, "t1", &[(r("title"), Value::str("Carol's"))], now).unwrap();
    w.sync(&mut c, &s);
    w.sync(&mut a, &s);
    let now = w.tick();
    c.set(&s, Collection::Item, "t1", &r("notes"), Some(Value::str("carol notes")), now).unwrap();
    w.sync(&mut c, &s);
    w.sync(&mut a, &s);
    w.sync(&mut b, &s);
    let before = a.object(&s, Collection::Item, "t1").unwrap();
    w.net.remove_writer(&s, CAROL);
    // Removal is seen; adoption waits for its delay.
    w.sync(&mut a, &s);
    w.now += 1_000_000;
    w.sync(&mut a, &s);
    assert!(a.replica.space(&s).unwrap().writer(CAROL).is_none(), "dropped after adopting");
    assert_eq!(a.object(&s, Collection::Item, "t1").unwrap(), before);
    // Bob adopts later and finds nothing left to copy.
    w.sync(&mut b, &s);
    w.now += 1_000_000;
    w.sync(&mut b, &s);
    assert_eq!(b.object(&s, Collection::Item, "t1").unwrap(), before);
    let bobs = w.net.repo(&s, BOB);
    assert!(bobs.is_none_or(|r| r.records.is_empty()), "Bob had nothing to adopt");
}

#[test]
fn truncated_log_falls_back_to_snapshot() {
    let (mut w, s, mut a, mut b, _) = shared_world();
    w.net.page_limit = 2;
    for i in 0..5 {
        let now = w.tick();
        a.create(&s, Collection::Item, &format!("t{i}"), &[(r("title"), Value::str("x"))], now).unwrap();
        w.sync(&mut a, &s);
    }
    w.sync(&mut b, &s);
    for i in 0..5 {
        let now = w.tick();
        a.set(&s, Collection::Item, &format!("t{i}"), &r("title"), Some(Value::String(format!("v{i}"))), now).unwrap();
        w.sync(&mut a, &s);
    }
    w.net.truncate_oplog(&s, ALICE, 2);
    w.sync(&mut b, &s);
    for i in 0..5 {
        assert_eq!(title(&b, &s, &format!("t{i}")), Some(format!("v{i}")));
    }
}

#[test]
fn cleared_repo_is_not_resurrected() {
    let mut w = World::new();
    let p = personal(ALICE);
    w.net.create_space(&p, None, Some(&[]));
    let mut a = w.device(ALICE, 1, &[(p.clone(), SpaceKind::Personal)]);
    let now = w.tick();
    a.create(&p, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    w.sync(&mut a, &p);
    w.net.clear_records(&p, ALICE);
    w.sync(&mut a, &p);
    assert!(a.object(&p, Collection::Item, "t1").is_none());
    assert!(w.net.repo(&p, ALICE).unwrap().records.is_empty());
}

#[test]
fn lost_response_is_retried_without_duplicates() {
    let mut w = World::new();
    let p = personal(ALICE);
    w.net.create_space(&p, None, Some(&[]));
    let mut a = w.device(ALICE, 1, &[(p.clone(), SpaceKind::Personal)]);
    let now = w.tick();
    a.create(&p, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    w.net.faults.push_back(Fault::LoseResponse { did: ALICE.into() });
    let now = w.tick();
    let rep = a.flush(&mut w.net.client(ALICE), &p, now).unwrap();
    assert!(matches!(rep.stopped, Some(attodo_sync::device::SyncError::Transport(TransportError::Network(_)))));
    // The record landed; the next flush sees it and has nothing to write.
    let now = w.tick();
    let rep = a.flush(&mut w.net.client(ALICE), &p, now).unwrap();
    assert_eq!(rep.written, 0);
    assert!(a.replica.space(&p).unwrap().dirty_paths(ALICE).is_empty());
}

#[test]
fn rate_limit_blocks_until_retry_after() {
    let mut w = World::new();
    let p = personal(ALICE);
    w.net.create_space(&p, None, Some(&[]));
    let mut a = w.device(ALICE, 1, &[(p.clone(), SpaceKind::Personal)]);
    let now = w.tick();
    a.create(&p, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    let now = w.tick();
    let (writes, _) = a.prepare_flush(&mut w.net.client(ALICE), &p, now).unwrap();
    w.net.faults.push_back(Fault::Fail { did: ALICE.into(), skip: 0, error: TransportError::RateLimited { retry_after_ms: 60_000 } });
    let rep = a.commit_flush(&mut w.net.client(ALICE), &p, writes, now);
    assert!(rep.stopped.is_some());
    // Within Retry-After: nothing is attempted.
    let rep = a.flush(&mut w.net.client(ALICE), &p, now + 30_000_000).unwrap();
    assert_eq!(rep.written, 0);
    assert!(w.net.repo(&p, ALICE).is_none());
    let rep = a.flush(&mut w.net.client(ALICE), &p, now + 61_000_000).unwrap();
    assert_eq!(rep.written, 1);
}

#[test]
fn invalid_write_is_isolated_and_dropped() {
    let mut w = World::new();
    let p = personal(ALICE);
    w.net.create_space(&p, None, Some(&[]));
    w.net.reject_containing = Some("BAD".into());
    let mut a = w.device(ALICE, 1, &[(p.clone(), SpaceKind::Personal)]);
    for i in 0..5 {
        let now = w.tick();
        let t = if i == 3 { "BAD" } else { "ok" };
        a.create(&p, Collection::Item, &format!("t{i}"), &[(r("title"), Value::str(t))], now).unwrap();
    }
    let now = w.tick();
    let rep = a.flush(&mut w.net.client(ALICE), &p, now).unwrap();
    assert_eq!(rep.written, 4);
    assert_eq!(rep.rejected, vec![RecordPath::new("at.todos.item", "t3")]);
    assert!(a.object(&p, Collection::Item, "t3").is_none());
}

#[test]
fn forgotten_removals_are_found_by_a_full_listing() {
    let (mut w, s, mut a, _, mut c) = shared_world();
    a.config.adoption_max_delay_ms = 1;
    w.net.forget_removals_after_micros = Some(1_000);
    let now = w.tick();
    c.create(&s, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    w.sync(&mut c, &s);
    w.sync(&mut a, &s);
    w.net.remove_writer(&s, CAROL);
    // Alice is offline for four days; the host forgets the removal.
    w.now += 4 * 24 * 3600 * 1_000_000;
    w.net.clock_micros = w.now;
    w.sync(&mut a, &s);
    w.now += 10_000;
    w.sync(&mut a, &s);
    assert!(a.replica.space(&s).unwrap().writer(CAROL).is_none());
    assert_eq!(title(&a, &s, "t1").as_deref(), Some("x"), "adopted, not lost");
}

#[test]
fn tombstones_are_compacted() {
    let (mut w, s, mut a, mut b, _) = shared_world();
    let now = w.tick();
    a.create(&s, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    w.sync(&mut a, &s);
    w.sync(&mut b, &s);
    let now = w.tick();
    b.set(&s, Collection::Item, "t1", &r("notes"), Some(Value::str("n")), now).unwrap();
    w.sync(&mut b, &s);
    let now = w.tick();
    a.delete(&s, Collection::Item, "t1", None, now).unwrap();
    w.sync(&mut a, &s);
    w.sync(&mut b, &s);
    assert!(b.object(&s, Collection::Item, "t1").is_none_or(|o| o.is_deleted()));
    let bobs = &w.net.repo(&s, BOB).unwrap().records[&RecordPath::new("at.todos.item", "t1")].value;
    assert!(bobs.get("deleted").is_some() && bobs.get("notes").is_none(), "Bob's overlay is a minimal tombstone: {bobs:?}");
}

#[test]
fn losing_access_keeps_the_copy_read_only() {
    let (mut w, s, mut a, _, _) = shared_world();
    let now = w.tick();
    a.create(&s, Collection::Item, "t1", &[(r("title"), Value::str("x"))], now).unwrap();
    w.sync(&mut a, &s);
    w.net.spaces.get_mut(&s).unwrap().readers_allowed.as_mut().unwrap().remove(ALICE);
    let now = w.tick();
    assert!(a.sync_space(&mut w.net.client(ALICE), &s, now).is_err());
    assert!(matches!(a.replica.space(&s).unwrap().access, Access::Lost { .. }));
    assert_eq!(title(&a, &s, "t1").as_deref(), Some("x"));
    assert!(a.set(&s, Collection::Item, "t1", &r("title"), Some(Value::str("y")), now).is_err());
}

#[test]
fn plans_are_private_and_deterministic() {
    let mut w = World::new();
    let p = personal(ALICE);
    let s = shared();
    w.net.create_space(&p, None, Some(&[]));
    w.net.create_space(&s, Some(&[ALICE]), Some(&[ALICE]));
    let spaces = [(p.clone(), SpaceKind::Personal), (s.clone(), SpaceKind::Shared)];
    let mut laptop = w.device(ALICE, 1, &spaces);
    let mut phone = w.device(ALICE, 2, &spaces);
    let subject = attodo_sync::plan::Subject::object(&s, Collection::Item, "t1");
    let now = w.tick();
    laptop.set_plan(&subject, "reminder", Some(obj! {"time" => Value::str("09:30")}), now).unwrap();
    phone.set_plan(&subject, "todayPosition", Some(Value::str("a0")), now).unwrap();
    w.sync(&mut laptop, &p);
    w.sync(&mut phone, &p);
    w.sync(&mut laptop, &p);
    for d in [&laptop, &phone] {
        let plan = d.plan(&subject).unwrap();
        assert_eq!(plan.get("reminder").unwrap().get("time"), Some(&Value::str("09:30")));
        assert_eq!(plan.get("todayPosition"), Some(&Value::str("a0")));
    }
    let personal_subject = attodo_sync::plan::Subject::object(&p, Collection::Item, "x");
    assert!(laptop.set_plan(&personal_subject, "schedule", Some(obj! {"start" => Value::str("anytime")}), now).is_err());
}
