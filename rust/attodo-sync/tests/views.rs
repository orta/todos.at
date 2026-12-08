//! Views (SPEC §6) and repair rules (§5.8).

use attodo_sync::obj;
use attodo_sync::plan::Subject;
use attodo_sync::replica::{RecordPath, Replica, SpaceKind, StoredRecord};
use attodo_sync::schema::Collection;
use attodo_sync::syntax::{parse_local_date, SpaceRef};
use attodo_sync::value::Value;
use attodo_sync::views::{lists, Lists, SpaceObjects};

const ME: &str = "did:plc:me";
const BOB: &str = "did:plc:bob";
const T: &str = "2222222222222";

fn personal() -> SpaceRef {
    SpaceRef::new(ME, "at.todos.personalSpace", "self").unwrap()
}

fn shared() -> SpaceRef {
    SpaceRef::new("did:plc:group", "at.todos.sharedSpace", "s").unwrap()
}

/// A record with every register given at clock `T`.
fn rec(c: Collection, regs: &[(&str, Value)]) -> Value {
    let mut o = std::collections::BTreeMap::new();
    let mut clock = std::collections::BTreeMap::new();
    o.insert("$type".to_string(), Value::str(c.nsid()));
    if c != Collection::Plan {
        o.insert("createdAt".to_string(), Value::str("2026-12-01T10:00:00Z"));
    }
    for (k, v) in regs {
        if *k == "deleted" || *k == "subject" {
            o.insert(k.to_string(), v.clone());
            continue;
        }
        clock.insert(k.to_string(), Value::str(T));
        o.insert(k.to_string(), v.clone());
    }
    o.insert("clock".to_string(), Value::Object(clock));
    Value::Object(o)
}

struct World {
    replica: Replica,
}

impl World {
    fn new() -> World {
        let mut replica = Replica::new(ME);
        replica.add_space(personal(), SpaceKind::Personal);
        replica.add_space(shared(), SpaceKind::Shared);
        World { replica }
    }

    fn put(&mut self, space: &SpaceRef, author: &str, c: Collection, id: &str, regs: &[(&str, Value)]) {
        let v = rec(c, regs);
        let s = self.replica.space_mut(space).unwrap();
        s.writers.entry(author.to_string()).or_default().records.insert(
            RecordPath::new(c.nsid(), id),
            StoredRecord { cid: v.cid(), value: v },
        );
    }

    fn plan(&mut self, subject: Subject, regs: &[(&str, Value)]) {
        let mut all = vec![("subject", subject.to_value())];
        all.extend(regs.iter().cloned());
        let v = rec(Collection::Plan, &all);
        let s = self.replica.space_mut(&personal()).unwrap();
        s.writers.entry(ME.to_string()).or_default().records.insert(
            RecordPath::new(Collection::Plan.nsid(), &subject.rkey()),
            StoredRecord { cid: v.cid(), value: v },
        );
    }

    fn lists(&self) -> Lists {
        lists(&self.replica, parse_local_date("2026-12-05").unwrap(), 0)
    }
}

fn ids(l: &[attodo_sync::views::Listed]) -> Vec<&str> {
    l.iter().map(|x| x.object.id.as_str()).collect()
}

fn sched(start: &str, date: Option<&str>) -> Value {
    let mut o = obj! {"start" => Value::str(start)};
    if let Some(d) = date {
        o.as_object_mut().unwrap().insert("date".into(), Value::str(d));
    }
    o
}

#[test]
fn effective_schedule_and_lists() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Item, "inbox1", &[("title", Value::str("loose"))]);
    w.put(&p, ME, Collection::Item, "today1", &[("schedule", sched("anytime", Some("2026-12-05")))]);
    w.put(&p, ME, Collection::Item, "overdue", &[("schedule", sched("anytime", Some("2026-11-01")))]);
    w.put(&p, ME, Collection::Item, "later", &[("schedule", sched("anytime", Some("2026-12-24")))]);
    w.put(&p, ME, Collection::Item, "anytime1", &[("schedule", sched("anytime", None))]);
    w.put(&p, ME, Collection::Item, "someday1", &[("schedule", sched("someday", None))]);
    w.put(&p, ME, Collection::Item, "due", &[("deadline", Value::str("2026-12-05")), ("schedule", sched("anytime", None))]);
    w.put(&p, ME, Collection::Item, "done", &[("status", obj! {"state" => Value::str("completed"), "at" => Value::str("2026-12-04T10:00:00Z")})]);
    w.put(&p, ME, Collection::Item, "binned", &[("trashed", Value::Bool(true))]);
    let l = w.lists();
    assert_eq!(ids(&l.inbox), ["inbox1"]);
    // By date, then position (none here, so createdAt, then id).
    assert_eq!(ids(&l.today), ["overdue", "due", "today1"]);
    assert_eq!(ids(&l.upcoming), ["later"]);
    assert!(ids(&l.anytime).contains(&"anytime1") && ids(&l.anytime).contains(&"today1"));
    assert!(!ids(&l.anytime).contains(&"inbox1"));
    assert_eq!(ids(&l.someday), ["someday1"]);
    assert_eq!(ids(&l.logbook), ["done"]);
    assert_eq!(ids(&l.trash), ["binned"]);
}

#[test]
fn today_orders_by_today_position_then_date_then_position() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Item, "a", &[("schedule", sched("anytime", Some("2026-12-05")))]);
    w.put(&p, ME, Collection::Item, "b", &[("schedule", sched("anytime", Some("2026-12-01")))]);
    w.put(&p, ME, Collection::Item, "c", &[("schedule", sched("anytime", Some("2026-12-05")))]);
    w.plan(Subject::object(&p, Collection::Item, "c"), &[("todayPosition", Value::str("a0"))]);
    let l = w.lists();
    assert_eq!(ids(&l.today), ["c", "b", "a"]);
}

#[test]
fn repair_rules() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Area, "area", &[("title", Value::str("Home"))]);
    w.put(&p, ME, Collection::Project, "proj", &[("title", Value::str("P"))]);
    w.put(&p, ME, Collection::Project, "other", &[("title", Value::str("Q"))]);
    w.put(&p, ME, Collection::Heading, "head", &[("placement", obj! {"project" => Value::str("other")})]);
    // Both area and project: project wins. Heading of another project: ignored.
    w.put(&p, ME, Collection::Item, "t", &[("placement", obj! {"area" => Value::str("area"), "project" => Value::str("proj"), "heading" => Value::str("head")})]);
    // A project that doesn't exist: the reference is absent, so it's loose.
    w.put(&p, ME, Collection::Item, "orphan", &[("placement", obj! {"project" => Value::str("ghost")})]);
    let s = SpaceObjects::read(&w.replica, &p).unwrap();
    assert_eq!(s.project_of(Collection::Item, "t"), Some("proj"));
    assert_eq!(s.area_of(Collection::Item, "t"), None);
    assert_eq!(s.heading_of("t"), None);
    assert_eq!(s.project_of(Collection::Item, "orphan"), None);
    assert!(ids(&w.lists().inbox).contains(&"orphan"));
}

#[test]
fn deleted_and_trashed_parents_and_closed_projects() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Project, "gone", &[("deleted", obj! {"at" => Value::str("2026-12-02T10:00:00Z")})]);
    w.put(&p, ME, Collection::Project, "binned", &[("trashed", Value::Bool(true))]);
    w.put(&p, ME, Collection::Project, "done", &[("status", obj! {"state" => Value::str("completed"), "at" => Value::str("2026-12-03T10:00:00Z")})]);
    for (id, proj) in [("in-gone", "gone"), ("in-binned", "binned"), ("in-done", "done")] {
        w.put(&p, ME, Collection::Item, id, &[("placement", obj! {"project" => Value::str(proj)}), ("schedule", sched("anytime", None))]);
    }
    let l = w.lists();
    let all: Vec<&str> = [&l.inbox, &l.today, &l.upcoming, &l.anytime, &l.someday].iter().flat_map(|x| ids(x)).collect();
    assert!(all.is_empty(), "{all:?}");
    // The completed project's open to-do is in the Logbook; trashed and
    // deleted ones are not.
    assert_eq!(ids(&l.logbook), ["done", "in-done"]);
    assert_eq!(ids(&l.trash), ["binned"]);
    let s = SpaceObjects::read(&w.replica, &p).unwrap();
    assert!(s.is_deleted(Collection::Item, "in-gone"));
    assert!(s.is_trashed(Collection::Item, "in-binned"));
}

#[test]
fn shared_relevance_and_plans() {
    let mut w = World::new();
    let s = shared();
    w.put(&s, BOB, Collection::Item, "mine", &[("assignees", Value::Array(vec![Value::str(ME)])), ("schedule", sched("anytime", None))]);
    w.put(&s, BOB, Collection::Item, "bobs", &[("assignees", Value::Array(vec![Value::str(BOB)])), ("schedule", sched("anytime", None))]);
    w.put(&s, BOB, Collection::Item, "anyone", &[("schedule", sched("anytime", None))]);
    w.put(&s, BOB, Collection::Item, "planned", &[("schedule", sched("anytime", None))]);
    // My plan reschedules one for me only.
    w.plan(Subject::object(&s, Collection::Item, "planned"), &[("schedule", sched("anytime", Some("2026-12-05")))]);
    let l = w.lists();
    assert!(ids(&l.anytime).contains(&"mine") && ids(&l.anytime).contains(&"anyone"));
    assert!(!ids(&l.anytime).contains(&"bobs"));
    assert_eq!(ids(&l.today), ["planned"]);
    // A shared loose to-do is never in the Inbox.
    assert!(l.inbox.is_empty());
    // include = assigned: unassigned to-dos stop reaching my lists.
    w.plan(Subject::space(&s), &[("include", Value::str("assigned"))]);
    let l = w.lists();
    assert!(ids(&l.anytime).contains(&"mine"));
    assert!(!ids(&l.anytime).contains(&"anyone"));
}

#[test]
fn deadline_dismissal() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Item, "d", &[("deadline", Value::str("2026-12-04")), ("schedule", sched("anytime", None))]);
    assert_eq!(ids(&w.lists().today), ["d"]);
    w.plan(Subject::object(&p, Collection::Item, "d"), &[("deadlineDismissed", Value::str("2026-12-04"))]);
    assert!(w.lists().today.is_empty());
    // A different deadline applies again.
    w.put(&p, ME, Collection::Item, "d", &[("deadline", Value::str("2026-12-05")), ("schedule", sched("anytime", None))]);
    assert_eq!(ids(&w.lists().today), ["d"]);
}

#[test]
fn tag_cycles_drop_the_greatest_link() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Tag, "a", &[("placement", obj! {"parent" => Value::str("b")})]);
    w.put(&p, ME, Collection::Tag, "b", &[("placement", obj! {"parent" => Value::str("c")})]);
    w.put(&p, ME, Collection::Tag, "c", &[("placement", obj! {"parent" => Value::str("a")})]);
    w.put(&p, ME, Collection::Tag, "d", &[("placement", obj! {"parent" => Value::str("a")})]);
    w.put(&p, ME, Collection::Tag, "e", &[("placement", obj! {"parent" => Value::str("missing")})]);
    let s = SpaceObjects::read(&w.replica, &p).unwrap();
    let parents = s.tag_parents();
    assert_eq!(parents["a"].as_deref(), Some("b"));
    assert_eq!(parents["b"].as_deref(), Some("c"));
    assert_eq!(parents["c"], None);
    assert_eq!(parents["d"].as_deref(), Some("a"));
    assert_eq!(parents["e"], None);
}

#[test]
fn checklists_follow_their_item() {
    let mut w = World::new();
    let p = personal();
    w.put(&p, ME, Collection::Item, "t", &[]);
    w.put(&p, ME, Collection::ChecklistItem, "c2", &[("placement", obj! {"item" => Value::str("t"), "position" => Value::str("b")})]);
    w.put(&p, ME, Collection::ChecklistItem, "c1", &[("placement", obj! {"item" => Value::str("t"), "position" => Value::str("a")})]);
    w.put(&p, ME, Collection::ChecklistItem, "c3", &[("placement", obj! {"item" => Value::str("t")})]);
    w.put(&p, ME, Collection::ChecklistItem, "lost", &[("placement", obj! {"item" => Value::str("nope")})]);
    let s = SpaceObjects::read(&w.replica, &p).unwrap();
    assert_eq!(s.checklist("t"), ["c1", "c2", "c3"]);
    assert!(s.checklist("nope").is_empty());
}
