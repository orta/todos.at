//! Areas, projects, order, repeats and plans, as apps use them
//! ([`attodo_sync::todos`]), and moves between spaces
//! ([`attodo_sync::moves`]): two accounts and a shared list over the
//! simulated network.

use attodo_sync::device::{Device, EditError};
use attodo_sync::obj;
use attodo_sync::overlay::RegisterName;
use attodo_sync::plan::Subject;
use attodo_sync::replica::{RecordPath, SpaceKind};
use attodo_sync::schema::Collection::{self, Area, ChecklistItem, Heading, Item, Project, Tag};
use attodo_sync::sim::{Fault, SimNetwork};
use attodo_sync::syntax::{parse_local_date, LocalDate, SpaceRef};
use attodo_sync::tid::Tid;
use attodo_sync::todos::{new_id, Row, State, When};
use attodo_sync::transport::TransportError;
use attodo_sync::value::Value;
use attodo_sync::views::{Listed, Lists, ObjectRef};

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";

fn personal(did: &str) -> SpaceRef {
    SpaceRef::new(did, "at.todos.personalSpace", "self").unwrap()
}

fn kitchen() -> SpaceRef {
    SpaceRef::new("did:plc:group", "at.todos.sharedSpace", "kitchen").unwrap()
}

fn day(s: &str) -> LocalDate {
    parse_local_date(s).unwrap()
}

fn today() -> LocalDate {
    day("2026-12-06")
}

fn text(s: &str) -> Value {
    Value::str(s)
}

struct World {
    net: SimNetwork,
    now: u64,
    ids: Option<Tid>,
}

impl World {
    fn new() -> World {
        let mut net = SimNetwork::new();
        net.create_space(&personal(ALICE), None, None);
        net.create_space(&personal(BOB), None, None);
        net.create_space(&kitchen(), Some(&[ALICE, BOB]), Some(&[ALICE, BOB]));
        // Noon on 2026-12-06, UTC.
        World { net, now: 1_796_558_400_000_000, ids: None }
    }

    fn tick(&mut self) -> u64 {
        self.now += 1_000;
        self.now
    }

    fn device(&self, did: &str, clock_id: u16) -> Device {
        let mut d = Device::new(did, clock_id, clock_id.into());
        d.add_space(&personal(did), SpaceKind::Personal);
        d.add_space(&kitchen(), SpaceKind::Shared);
        d
    }

    fn sync_one(&mut self, d: &mut Device, s: &SpaceRef) {
        let now = self.tick();
        let did = d.me().to_owned();
        d.sync_space(&mut self.net.client(&did), s, now).unwrap();
    }

    fn sync(&mut self, d: &mut Device) {
        for s in [personal(d.me()), kitchen()] {
            self.sync_one(d, &s);
        }
    }

    fn create(&mut self, d: &mut Device, space: &SpaceRef, c: Collection, fields: &[(&str, Value)]) -> ObjectRef {
        let now = self.tick();
        let id = new_id(&mut self.ids, now, d.clock_id).unwrap();
        let fields: Vec<(RegisterName, Value)> = fields.iter().map(|(n, v)| (RegisterName::core(n), v.clone())).collect();
        d.create(space, c, &id, &fields, now).unwrap();
        ObjectRef { space: space.clone(), collection: c, id }
    }

    fn set(&mut self, d: &mut Device, o: &ObjectRef, name: &str, value: Option<Value>) -> Result<(), EditError> {
        let now = self.tick();
        d.set(&o.space, o.collection, &o.id, &RegisterName::core(name), value, now)
    }

    fn set_plan(&mut self, d: &mut Device, o: &ObjectRef, name: &str, value: Value) {
        let now = self.tick();
        d.set_plan(&subject(o), name, Some(value), now).unwrap();
    }

    fn move_to(&mut self, d: &mut Device, o: &ObjectRef, dest: &SpaceRef) -> ObjectRef {
        let now = self.tick();
        d.move_to_space(o, dest, None, &mut self.ids, now).unwrap()
    }
}

fn subject(o: &ObjectRef) -> Subject {
    Subject::object(&o.space, o.collection, &o.id)
}

fn titles(d: &Device, list: impl Fn(&Lists) -> &Vec<Listed>) -> Vec<String> {
    rows(d, list).into_iter().map(|r| r.title).collect()
}

fn rows(d: &Device, list: impl Fn(&Lists) -> &Vec<Listed>) -> Vec<Row> {
    d.rows(list(&d.lists(today())), today())
}

fn row(d: &Device, o: &ObjectRef) -> Row {
    d.rows(&[Listed { object: o.clone(), date: None }], today()).remove(0)
}

fn named(d: &Device, space: &SpaceRef, c: Collection) -> Vec<String> {
    d.objects(space, c).iter().map(|i| i.merged.get("title").and_then(Value::as_str).unwrap_or("").to_owned()).collect()
}

#[test]
fn objects_are_repaired() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let home = w.create(&mut a, &p, Area, &[("title", text("home"))]);
    let paint = w.create(&mut a, &p, Project, &[("title", text("paint")), ("placement", obj! {"area" => text(&home.id)})]);
    let prep = w.create(&mut a, &p, Heading, &[("title", text("prep")), ("placement", obj! {"project" => text(&paint.id)})]);
    let sand = w.create(&mut a, &p, Item, &[("title", text("sand")), ("placement", obj! {"project" => text(&paint.id), "heading" => text(&prep.id)})]);
    let grit = w.create(&mut a, &p, ChecklistItem, &[("title", text("grit")), ("placement", obj! {"item" => text(&sand.id)})]);
    w.create(&mut a, &p, ChecklistItem, &[("title", text("orphan")), ("placement", obj! {"item" => text("nothing")})]);

    let info = a.info(&sand).unwrap();
    let place = &info.place;
    assert_eq!((place.area.as_ref(), place.project.as_ref(), place.heading.as_ref()), (Some(&home.id), Some(&paint.id), Some(&prep.id)));
    assert!(info.active && !info.trashed);
    assert_eq!(a.info(&grit).unwrap().place.item.as_ref(), Some(&sand.id));
    assert_eq!(a.checklist(&sand).len(), 1);
    assert_eq!(named(&a, &p, ChecklistItem), ["grit"], "an item of no to-do is hidden");
    // One read alone, or with the rest, gives the same.
    for c in Collection::OBJECTS {
        for i in a.objects(&p, c) {
            assert_eq!(a.info(&i.object), Some(i));
        }
    }
    let r = row(&a, &sand);
    assert_eq!((r.project.as_deref(), r.area.as_deref()), (Some("paint"), Some("home")));

    let now = w.tick();
    a.trash(&paint, true, now).unwrap();
    let info = a.info(&sand).unwrap();
    assert!(info.trashed && !info.active, "what's in a trashed project is trashed");
    let now = w.tick();
    a.delete_forever(&paint, now).unwrap();
    assert_eq!((a.info(&sand), a.info(&prep), a.info(&grit)), (None, None, None), "and what's in a deleted one is deleted");
    assert!(named(&a, &p, Item).is_empty() && a.checklist(&sand).is_empty());
    assert_eq!(named(&a, &p, Area), ["home"]);
}

#[test]
fn tag_cycles_are_cut_in_infos() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let one = w.create(&mut a, &p, Tag, &[("title", text("one"))]);
    let two = w.create(&mut a, &p, Tag, &[("title", text("two")), ("placement", obj! {"parent" => text(&one.id)})]);
    w.set(&mut a, &one, "placement", Some(obj! {"parent" => text(&two.id)})).unwrap();
    let parents: Vec<Option<String>> = a.objects(&p, Tag).into_iter().map(|i| i.place.parent).collect();
    assert_eq!(parents, [Some(two.id.clone()), None]);
    assert_eq!(a.info(&one).unwrap().place.parent, Some(two.id));
}

#[test]
fn completing_a_project_completes_its_open_to_dos() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let trip = w.create(&mut a, &p, Project, &[("title", text("trip"))]);
    let place = obj! {"project" => text(&trip.id)};
    let pack = w.create(&mut a, &p, Item, &[("title", text("pack")), ("placement", place.clone())]);
    let book = w.create(&mut a, &p, Item, &[("title", text("book")), ("placement", place)]);
    let other = w.create(&mut a, &p, Item, &[("title", text("other"))]);
    let now = w.tick();
    a.toggle_done(&book, now).unwrap();
    let now = w.tick();
    a.set_state(&trip, State::Canceled, now).unwrap();
    assert_eq!([&trip, &pack, &book, &other].map(|o| row(&a, o).state), ["canceled", "canceled", "completed", "open"]);
    let now = w.tick();
    a.toggle_done(&trip, now).unwrap();
    assert_eq!([&trip, &pack].map(|o| row(&a, o).state), ["open", "canceled"]);
    let area = w.create(&mut a, &p, Area, &[("title", text("area"))]);
    let now = w.tick();
    assert!(matches!(a.toggle_done(&area, now), Err(EditError::InvalidValue(_))));
}

#[test]
fn reorders_siblings_and_today() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let trip = w.create(&mut a, &p, Project, &[("title", text("trip"))]);
    let mut items = Vec::new();
    for t in ["a", "b", "c", "d"] {
        items.push(w.create(&mut a, &p, Item, &[("title", text(t)), ("placement", obj! {"project" => text(&trip.id)}), ("schedule", When::Today.schedule(today()))]));
    }
    w.sync(&mut a);
    let pick = |ix: [usize; 4]| ix.map(|i| items[i].clone());
    let now = w.tick();
    a.reorder(&pick([0, 1, 2, 3]), now).unwrap();
    assert_eq!(a.pending(), 0, "already in order");
    for (order, want) in [([3, 0, 1, 2], "dabc"), ([3, 1, 0, 2], "dbac"), ([0, 1, 2, 3], "abcd")] {
        let now = w.tick();
        a.reorder(&pick(order), now).unwrap();
        assert_eq!(named(&a, &p, Item).concat(), want);
    }
    assert_eq!(a.info(&items[3]).unwrap().place.project, Some(trip.id.clone()), "it stays in its project");
    w.sync(&mut a);

    // Today's order is the user's own, and writes plans.
    for (order, want) in [([2, 0, 1, 3], "cabd"), ([2, 3, 0, 1], "cdab")] {
        let now = w.tick();
        a.reorder_today(&pick(order), today(), now).unwrap();
        assert_eq!(titles(&a, |l| &l.today).concat(), want);
        assert_eq!(a.pending(), 1, "one to-do moved, one plan");
        w.sync(&mut a);
    }
    assert_eq!(named(&a, &p, Item).concat(), "abcd");

    let now = w.tick();
    assert!(matches!(a.reorder(&[items[0].clone(), items[0].clone()], now), Err(EditError::InvalidValue(_))));
    let shared = w.create(&mut a, &kitchen(), Item, &[]);
    let now = w.tick();
    assert!(matches!(a.reorder(&[items[0].clone(), shared], now), Err(EditError::InvalidValue(_))));
}

fn every(rule: &str, anchor: &str) -> Value {
    obj! {"rule" => text(rule), "anchor" => text(anchor)}
}

#[test]
fn repeats_make_one_instance_when_due() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let mut b = w.device(BOB, 2);
    let k = kitchen();
    let mut rule = every("FREQ=WEEKLY;BYDAY=SU", "2026-11-01");
    rule.as_object_mut().unwrap().insert("deadlineOffsetDays".into(), Value::Integer(2));
    let bins = w.create(&mut a, &k, Item, &[("title", text("bins")), ("assignees", Value::Array(vec![text(BOB)])), ("repeat", rule)]);
    let glass = w.create(&mut a, &k, ChecklistItem, &[("title", text("glass")), ("placement", obj! {"item" => text(&bins.id)}), ("status", obj! {"state" => text("completed")})]);
    w.sync(&mut a);
    w.sync(&mut b);

    // Both make it, neither having seen the other's. Bob edits his first.
    let now = w.tick();
    let made = b.materialize_repeats(today(), now);
    assert_eq!(made.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), [format!("{}-20261206", bins.id)], "only the latest one due");
    let now = w.tick();
    b.set_title(&made[0], "bins and boxes", now).unwrap();
    let now = w.tick();
    assert_eq!(a.materialize_repeats(today(), now), made);
    for _ in 0..2 {
        w.sync(&mut a);
        w.sync(&mut b);
    }
    for d in [&a, &b] {
        assert_eq!(row(d, &made[0]).title, "bins and boxes", "making it later doesn't undo the edit");
        assert_eq!(d.objects(&k, Item).len(), 2);
    }
    let r = row(&b, &made[0]);
    assert_eq!((r.date, r.deadline.as_deref(), r.repeats), (Some(today()), Some("2026-12-08"), false));
    assert_eq!(r.assignees, [BOB]);
    let steps = b.checklist(&made[0]);
    assert_eq!(steps.iter().map(|s| s.object.id.clone()).collect::<Vec<_>>(), [format!("{}-20261206", glass.id)]);
    assert_eq!(steps[0].merged.get("status"), None, "its checklist starts open");

    let now = w.tick();
    assert!(b.materialize_repeats(today(), now).is_empty());
    // Upcoming has the next one, for whoever the template concerns.
    let next = &rows(&b, |l| &l.upcoming);
    let next: Vec<_> = next.iter().filter(|r| r.repeats).map(|r| (r.title.as_str(), r.date)).collect();
    assert_eq!(next, [("bins", Some(day("2026-12-13")))]);
    assert!(rows(&a, |l| &l.upcoming).is_empty());
    assert_eq!(b.occurrences(&bins, today(), 3), ["2026-12-13", "2026-12-20", "2026-12-27"].map(day));

    // Deleting an instance doesn't bring it back.
    let now = w.tick();
    b.delete_forever(&made[0], now).unwrap();
    let now = w.tick();
    assert!(b.materialize_repeats(today(), now).is_empty());
    // The template itself is never done or scheduled.
    let now = w.tick();
    assert_eq!(b.toggle_done(&bins, now), Err(EditError::Template));
    assert_eq!(b.schedule(&bins, When::Today, today(), now), Err(EditError::Template));
    b.trash(&bins, true, now).unwrap();
    assert!(b.materialize_repeats(day("2026-12-20"), now).is_empty() && b.occurrences(&bins, today(), 1).is_empty());
    for rule in ["FREQ=HOURLY", "every week"] {
        assert!(matches!(w.set(&mut b, &bins, "repeat", Some(every(rule, "2026-12-01"))), Err(EditError::InvalidValue(_))));
    }
}

#[test]
fn repeats_after_completion_count_from_the_local_date() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    a.utc_offset_minutes = 780;
    let mut rule = every("FREQ=DAILY;INTERVAL=3", "2026-12-06");
    rule.as_object_mut().unwrap().insert("mode".into(), text("afterCompletion"));
    let plants = w.create(&mut a, &personal(ALICE), Item, &[("title", text("plants")), ("repeat", rule)]);
    let now = w.tick();
    let made = a.materialize_repeats(today(), now);
    assert_eq!(made.len(), 1);
    let now = w.tick();
    assert!(a.materialize_repeats(day("2026-12-20"), now).is_empty(), "nothing while the last is open");
    assert!(a.occurrences(&plants, today(), 5).is_empty());
    // Noon UTC on the 6th is already the 7th, 13 hours east.
    let now = w.tick();
    a.toggle_done(&made[0], now).unwrap();
    assert_eq!(a.occurrences(&plants, today(), 5), [day("2026-12-10")]);
    let now = w.tick();
    assert!(a.materialize_repeats(day("2026-12-09"), now).is_empty());
    assert_eq!(a.materialize_repeats(day("2026-12-12"), now)[0].id, format!("{}-20261210", plants.id));
}

#[test]
fn a_templates_plan_covers_its_instances() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let bins = w.create(&mut a, &kitchen(), Item, &[("title", text("bins")), ("repeat", every("FREQ=DAILY", "2026-12-01"))]);
    let quick = w.create(&mut a, &personal(ALICE), Tag, &[("title", text("quick"))]);
    w.set_plan(&mut a, &bins, "reminder", obj! {"time" => text("07:30")});
    w.set_plan(&mut a, &bins, "tags", Value::Array(vec![text(&quick.id), text("gone")]));
    let now = w.tick();
    let made = a.materialize_repeats(today(), now).remove(0);
    // An order in Today is a plan of its own, and takes neither away.
    w.set_plan(&mut a, &made, "todayPosition", text("a0"));
    let r = row(&a, &made);
    assert_eq!((r.reminder.as_deref(), r.tags), (Some("07:30"), vec!["quick".to_owned()]));
    let now = w.tick();
    a.set_plan(&subject(&made), "reminder", None, now).unwrap();
    assert_eq!(row(&a, &made).reminder, None, "cleared for this one");
}

#[test]
fn plans_are_cleared_until_their_subject_is_gone() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let tap = w.create(&mut a, &kitchen(), Item, &[("title", text("tap"))]);
    w.set_plan(&mut a, &tap, "reminder", obj! {"time" => text("07:30")});
    w.set_plan(&mut a, &tap, "ext:com.example.star", Value::Bool(true));
    w.sync(&mut a);
    let now = w.tick();
    a.clear_plan(&subject(&tap), now).unwrap();
    let plan = a.plan(&subject(&tap)).expect("kept, with every register cleared");
    assert!(plan.get("reminder").is_none() && plan.get("ext").unwrap().get("com.example.star").is_none());
    let now = w.tick();
    a.delete_forever(&tap, now).unwrap();
    a.clear_plan(&subject(&tap), now).unwrap();
    assert_eq!(a.plan(&subject(&tap)), None);
    w.sync(&mut a);
    assert_eq!(a.pending(), 0);
}

#[test]
fn moves_a_project_to_a_shared_list() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let mut b = w.device(BOB, 2);
    let p = personal(ALICE);
    let home = w.create(&mut a, &p, Area, &[("title", text("home"))]);
    let secret = w.create(&mut a, &p, Tag, &[("title", text("secret"))]);
    let party = w.create(&mut a, &p, Project, &[("title", text("party")), ("placement", obj! {"area" => text(&home.id), "position" => text("a1")})]);
    let food = w.create(&mut a, &p, Heading, &[("title", text("food")), ("placement", obj! {"project" => text(&party.id)})]);
    let cake = w.create(
        &mut a,
        &p,
        Item,
        &[
            ("title", text("cake")),
            ("placement", obj! {"project" => text(&party.id), "heading" => text(&food.id), "position" => text("a5")}),
            ("schedule", obj! {"start" => text("inbox")}),
            ("tags", Value::Array(vec![text(&secret.id)])),
        ],
    );
    let icing = w.create(&mut a, &p, ChecklistItem, &[("title", text("icing")), ("placement", obj! {"item" => text(&cake.id)})]);
    let now = w.tick();
    a.set(&p, Item, &cake.id, &RegisterName::Ext("com.example.estimate".into()), Some(Value::Integer(90)), now).unwrap();
    w.set_plan(&mut a, &cake, "reminder", obj! {"time" => text("09:00")});
    let mut a2 = w.device(ALICE, 3);
    w.sync(&mut a);
    w.sync(&mut a2);

    let moved = w.move_to(&mut a, &party, &kitchen());
    assert_eq!(moved, ObjectRef { space: kitchen(), ..party.clone() }, "ids are kept");
    assert_eq!(named(&a, &p, Project).len() + named(&a, &p, Item).len(), 0);
    let new_cake = ObjectRef { space: kitchen(), ..cake.clone() };
    let info = a.info(&new_cake).unwrap();
    assert_eq!((info.place.project.as_ref(), info.place.heading.as_ref(), info.place.area), (Some(&party.id), Some(&food.id), None));
    assert_eq!(info.merged.get("schedule"), Some(&obj! {"start" => text("anytime")}));
    assert_eq!(info.merged.ext("com.example.estimate"), Some(&Value::Integer(90)));
    assert_eq!(info.merged.get("tags"), None, "a private tag isn't shared");
    assert_eq!(a.checklist(&new_cake)[0].object.id, icing.id);
    let r = row(&a, &new_cake);
    assert_eq!((r.tags, r.reminder.as_deref()), (vec!["secret".to_owned()], Some("09:00")));
    assert_eq!(a.moved_to(&cake), Some(new_cake.clone()));
    assert_eq!(a.moved_to(&new_cake), None);

    // The personal space syncs first, and holds on to the originals.
    w.sync_one(&mut a, &p);
    w.sync_one(&mut a2, &p);
    assert_eq!(named(&a2, &p, Item), ["cake"], "nothing is gone before it has arrived");
    w.sync_one(&mut a, &kitchen());
    w.sync_one(&mut a, &p);
    assert_eq!(a.pending(), 0);
    w.sync(&mut a2);
    w.sync(&mut b);
    assert!(named(&a2, &p, Item).is_empty());
    for d in [&a2, &b] {
        assert_eq!((named(d, &kitchen(), Item), named(d, &kitchen(), Heading)), (vec!["cake".to_owned()], vec!["food".to_owned()]));
    }
    assert_eq!(row(&a2, &new_cake).reminder.as_deref(), Some("09:00"));
}

#[test]
fn moves_back_with_tags_and_plans() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let (k1, k2) = (w.create(&mut a, &kitchen(), Tag, &[("title", text("urgent"))]), w.create(&mut a, &kitchen(), Tag, &[("title", text("cheap"))]));
    let urgent = w.create(&mut a, &p, Tag, &[("title", text("urgent"))]);
    let mine = w.create(&mut a, &p, Tag, &[("title", text("mine"))]);
    let tap = w.create(&mut a, &kitchen(), Item, &[("title", text("tap")), ("tags", Value::Array(vec![text(&k1.id), text(&k2.id)]))]);
    let loose = w.create(&mut a, &kitchen(), Item, &[("title", text("loose"))]);
    w.set_plan(&mut a, &tap, "tags", Value::Array(vec![text(&mine.id), text(&urgent.id)]));
    w.set_plan(&mut a, &tap, "schedule", When::Tomorrow.schedule(today()));
    w.sync(&mut a);

    let home = w.move_to(&mut a, &tap, &p);
    let r = row(&a, &home);
    assert_eq!((r.tags, r.date), (["urgent", "cheap", "mine"].map(str::to_owned).to_vec(), Some(day("2026-12-07"))));
    assert_eq!(named(&a, &p, Tag), ["urgent", "mine", "cheap"]);
    let plan = a.plan(&subject(&home));
    assert!(plan.is_none_or(|p| p.get("schedule").is_none() && p.get("tags").is_none()));
    let loose = w.move_to(&mut a, &loose, &p);
    assert!(titles(&a, |l| &l.inbox).is_empty(), "not into the inbox");

    // There and back, and there again, before anything is sent: each time
    // an id it left behind is spent.
    let there = w.move_to(&mut a, &loose, &kitchen());
    assert_ne!(there.id, loose.id);
    let back = w.move_to(&mut a, &there, &p);
    let again = w.move_to(&mut a, &back, &kitchen());
    for _ in 0..3 {
        w.sync(&mut a);
    }
    assert_eq!(a.pending(), 0, "no tombstones wait on each other");
    let mut fresh = w.device(ALICE, 9);
    w.sync(&mut fresh);
    assert_eq!((named(&fresh, &kitchen(), Item), named(&fresh, &p, Item)), (vec!["loose".to_owned()], vec!["tap".to_owned()]));
    assert_eq!(fresh.moved_to(&ObjectRef { space: kitchen(), ..loose }), Some(again));
}

#[test]
fn a_moved_template_does_not_repeat_itself() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let done = w.create(&mut a, &p, Item, &[("title", text("done")), ("repeat", every("FREQ=WEEKLY", "2026-12-06"))]);
    let open = w.create(&mut a, &p, Item, &[("title", text("open")), ("repeat", every("FREQ=WEEKLY", "2026-12-06"))]);
    let now = w.tick();
    let made = a.materialize_repeats(today(), now);
    let now = w.tick();
    a.toggle_done(&made[0], now).unwrap();
    for t in [&done, &open] {
        w.move_to(&mut a, t, &kitchen());
    }
    assert_eq!(titles(&a, |l| &l.logbook), ["done"], "the finished one stays");
    assert_eq!(a.info(&made[0]).unwrap().object.space, p);
    assert_eq!(a.moved_to(&made[1]), Some(ObjectRef { space: kitchen(), ..made[1].clone() }), "the open one goes along");
    let now = w.tick();
    assert!(a.materialize_repeats(today(), now).is_empty());
    assert_eq!(a.materialize_repeats(day("2026-12-13"), now).len(), 2);
}

#[test]
fn a_refused_or_discarded_copy_brings_the_original_back() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let milk = w.create(&mut a, &p, Item, &[("title", text("milk"))]);
    w.sync(&mut a);
    w.move_to(&mut a, &milk, &kitchen());
    let error = TransportError::Xrpc { status: 400, error: "InvalidRecord".into(), message: "no".into() };
    // After the pull's calls, the write.
    let did = ALICE.to_owned();
    w.net.faults.push_back(Fault::Fail { did, skip: 2, error });
    w.sync_one(&mut a, &kitchen());
    let rejected = a.rejected(&kitchen());
    assert_eq!(rejected.iter().map(|r| r.title.as_deref()).collect::<Vec<_>>(), [Some("milk")]);
    assert_eq!((named(&a, &p, Item), named(&a, &kitchen(), Item).len()), (vec!["milk".to_owned()], 0));
    a.dismiss_rejected(&kitchen(), Some(&RecordPath::new("at.todos.item", "other")));
    assert_eq!(a.rejected(&kitchen()).len(), 1);
    a.dismiss_rejected(&kitchen(), None);
    assert!(a.rejected(&kitchen()).is_empty());

    w.move_to(&mut a, &milk, &kitchen());
    assert_eq!(a.remove_space(&kitchen(), false), Err(EditError::Unsent));
    a.remove_space(&kitchen(), true).unwrap();
    assert_eq!(a.remove_space(&kitchen(), true), Err(EditError::UnknownSpace));
    assert_eq!(named(&a, &p, Item), ["milk"]);
    assert_eq!(a.pending(), 0);
}

#[test]
fn a_copy_onto_a_deleted_id_brings_the_original_back() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let mut b = w.device(BOB, 2);
    let (p, k) = (personal(ALICE), kitchen());
    // Both lists have an import with the same id. Bob deletes the shared one.
    let name = RegisterName::core("title");
    let now = w.tick();
    b.create(&k, Item, "import-1", &[(name.clone(), text("milk"))], now).unwrap();
    b.delete(&k, Item, "import-1", None, now).unwrap();
    w.sync(&mut b);
    let now = w.tick();
    a.create(&p, Item, "import-1", &[(name, text("milk"))], now).unwrap();
    w.sync_one(&mut a, &p);
    w.move_to(&mut a, &ObjectRef { space: p.clone(), collection: Item, id: "import-1".into() }, &k);
    w.sync(&mut a);
    w.sync(&mut a);
    assert_eq!(named(&a, &p, Item), ["milk"], "not lost");
    assert_eq!(a.pending(), 0);
}

#[test]
fn move_refusals() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let p = personal(ALICE);
    let tag = w.create(&mut a, &p, Tag, &[("title", text("t"))]);
    let milk = w.create(&mut a, &p, Item, &[("title", text("milk"))]);
    let now = w.tick();
    let mut go = |o: &ObjectRef, to: &SpaceRef, place| a.move_to_space(o, to, place, &mut w.ids, now).map_err(|e| e.name());
    assert_eq!(go(&tag, &kitchen(), None), Err("InvalidValue"));
    assert_eq!(go(&milk, &p, None), Err("InvalidValue"));
    assert_eq!(go(&milk, &personal(BOB), None), Err("UnknownSpace"));
    assert_eq!(go(&milk, &kitchen(), Some(text("x"))), Err("InvalidValue"));
    assert_eq!(go(&ObjectRef { id: "nope".into(), ..milk.clone() }, &kitchen(), None), Err("NotFound"));
    assert!(go(&milk, &kitchen(), Some(obj! {"position" => text("a0")})).is_ok());
    assert_eq!(go(&milk, &kitchen(), None), Err("Deleted"));
}

#[test]
fn joined_lists_say_so() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let joined = |d: &Device| d.spaces().iter().map(|s| s.joined).collect::<Vec<_>>();
    assert_eq!(joined(&a), [false, false]);
    let now = w.tick();
    a.join_list(&kitchen(), now).unwrap();
    assert_eq!(joined(&a), [false, true]);
    w.sync(&mut a);
    assert_eq!(joined(&a), [false, true]);
    a.leave_list(&kitchen()).unwrap();
    assert_eq!(joined(&a), [false, false]);
    w.sync(&mut a);
    assert_eq!((joined(&a), a.pending()), (vec![false, false], 0));
    a.remove_space(&kitchen(), false).unwrap();
}
