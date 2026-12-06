//! The to-do operations every app shares ([`attodo_sync::todos`]): two
//! accounts, a personal space each and a shared list, over the simulated
//! network.

use attodo_sync::device::Device;
use attodo_sync::replica::SpaceKind;
use attodo_sync::sim::SimNetwork;
use attodo_sync::syntax::{LocalDate, SpaceRef};
use attodo_sync::tid::Tid;
use attodo_sync::todos::{new_id, When};
use attodo_sync::views::Lists;

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";

fn personal(did: &str) -> SpaceRef {
    SpaceRef::new(did, "at.todos.personalSpace", "self").unwrap()
}

fn kitchen() -> SpaceRef {
    SpaceRef::new("did:plc:group", "at.todos.sharedSpace", "kitchen").unwrap()
}

fn today() -> LocalDate {
    LocalDate::new(2026, 12, 6).unwrap()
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
        World { net, now: 1_765_000_000_000_000, ids: None }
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

    fn sync(&mut self, d: &mut Device) {
        for s in [personal(d.me()), kitchen()] {
            let now = self.tick();
            let did = d.me().to_owned();
            d.sync_space(&mut self.net.client(&did), &s, now).unwrap();
        }
    }

    fn add(&mut self, d: &mut Device, title: &str, when: When, space: &SpaceRef) -> attodo_sync::views::ObjectRef {
        let now = self.tick();
        let id = new_id(&mut self.ids, now, d.clock_id).unwrap();
        d.add_todo(space, &id, title, when, today(), now).unwrap()
    }
}

fn titles(d: &Device, list: impl Fn(&Lists) -> &Vec<attodo_sync::views::Listed>) -> Vec<String> {
    d.rows(list(&d.lists(today())), today()).into_iter().map(|r| r.title).collect()
}

#[test]
fn personal_to_dos_stay_private_and_shared_ones_are_shared() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let mut b = w.device(BOB, 2);
    w.add(&mut a, "milk", When::Today, &personal(ALICE));
    w.add(&mut a, "read", When::Inbox, &personal(ALICE));
    let eggs = w.add(&mut a, "eggs", When::Inbox, &kitchen());
    assert_eq!(titles(&a, |l| &l.today), ["milk"]);
    assert_eq!(titles(&a, |l| &l.inbox), ["read"]);
    assert_eq!(a.pending(), 3);
    w.sync(&mut a);
    assert_eq!(a.pending(), 0);
    w.sync(&mut b);
    assert!(titles(&b, |l| &l.today).is_empty());
    // A shared list has no inbox: "inbox" there is anytime.
    assert_eq!(titles(&b, |l| &l.anytime), ["eggs"]);
    let row = &b.rows(&b.lists(today()).anytime, today())[0];
    assert_eq!(row.space_title.as_deref(), Some("kitchen"));

    let now = w.tick();
    b.toggle_done(&eggs, now).unwrap();
    w.sync(&mut b);
    w.sync(&mut a);
    // Anytime also holds what is dated today or earlier (§6.4).
    assert_eq!(titles(&a, |l| &l.anytime), ["milk"]);
    assert_eq!(titles(&a, |l| &l.logbook), ["eggs"]);
    let done = &a.rows(&a.lists(today()).logbook, today())[0];
    assert_eq!(done.state, "completed");
    // And back.
    let now = w.tick();
    a.toggle_done(&eggs, now).unwrap();
    assert_eq!(titles(&a, |l| &l.anytime), ["milk", "eggs"]);
}

#[test]
fn scheduling_a_shared_to_do_plans_it_for_the_user_only() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let mut b = w.device(BOB, 2);
    let tap = w.add(&mut a, "fix tap", When::Anytime, &kitchen());
    w.sync(&mut a);
    w.sync(&mut b);
    let now = w.tick();
    b.schedule(&tap, When::Evening, today(), now).unwrap();
    w.sync(&mut b);
    w.sync(&mut a);
    assert_eq!(titles(&b, |l| &l.evening), ["fix tap"]);
    let row = &b.rows(&b.lists(today()).today, today())[0];
    assert!(row.evening && row.date == Some(today()));
    assert!(titles(&a, |l| &l.today).is_empty());
    assert_eq!(titles(&a, |l| &l.anytime), ["fix tap"]);
    // In the personal space it is the to-do's own schedule.
    let mine = w.add(&mut a, "post", When::Someday, &personal(ALICE));
    let now = w.tick();
    a.schedule(&mine, When::Tomorrow, today(), now).unwrap();
    let row = &a.rows(&a.lists(today()).upcoming, today())[0];
    assert_eq!((row.title.as_str(), row.date), ("post", today().add_days(1)));
}

#[test]
fn trash_restore_and_delete() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let old = w.add(&mut a, "old", When::Anytime, &personal(ALICE));
    let now = w.tick();
    a.set_notes(&old, "keep the receipt", now).unwrap();
    assert_eq!(a.rows(&a.lists(today()).anytime, today())[0].notes.as_deref(), Some("keep the receipt"));
    let now = w.tick();
    a.trash(&old, true, now).unwrap();
    assert_eq!(titles(&a, |l| &l.trash), ["old"]);
    assert!(titles(&a, |l| &l.anytime).is_empty());
    let now = w.tick();
    a.trash(&old, false, now).unwrap();
    assert_eq!(titles(&a, |l| &l.anytime), ["old"]);
    let now = w.tick();
    a.delete_forever(&old, now).unwrap();
    assert!(titles(&a, |l| &l.anytime).is_empty() && titles(&a, |l| &l.trash).is_empty());
    w.sync(&mut a);
    assert_eq!(a.pending(), 0);
}

#[test]
fn spaces_are_listed_with_titles_and_their_own_lists() {
    let mut w = World::new();
    let mut a = w.device(ALICE, 1);
    let infos = a.spaces();
    assert_eq!(infos.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Personal", "kitchen"]);
    assert!(infos.iter().all(|s| !s.read_only));
    let first = w.add(&mut a, "first", When::Anytime, &kitchen());
    w.add(&mut a, "second", When::Anytime, &kitchen());
    let listed = a.space_list(&kitchen());
    assert_eq!(a.rows(&listed, today()).iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    let now = w.tick();
    a.set_title(&first, "renamed", now).unwrap();
    assert_eq!(a.rows(&a.space_list(&kitchen()), today())[0].title, "renamed");
}

#[test]
fn ids_are_fresh_and_increasing() {
    let mut last = None;
    let a = new_id(&mut last, 1_765_000_000_000_000, 5).unwrap();
    // Even at the same instant.
    let b = new_id(&mut last, 1_765_000_000_000_000, 5).unwrap();
    let c = new_id(&mut last, 1_764_000_000_000_000, 5).unwrap();
    assert!(a < b && b < c, "{a} {b} {c}");
}
