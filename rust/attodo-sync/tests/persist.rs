//! Saving and loading devices ([`attodo_sync::persist`]).

use attodo_sync::device::Device;
use attodo_sync::overlay::RegisterName;
use attodo_sync::replica::{Access, OwnState, RecordPath, Rejected, SpaceKind, WriterStatus};
use attodo_sync::schema::Collection;
use attodo_sync::sim::SimNetwork;
use attodo_sync::syntax::SpaceRef;
use attodo_sync::transport::RateLimit;
use attodo_sync::value::Value;

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";

fn personal() -> SpaceRef {
    SpaceRef::new(ALICE, "at.todos.personalSpace", "self").unwrap()
}

fn shared() -> SpaceRef {
    SpaceRef::new("did:plc:group", "at.todos.sharedSpace", "3mfa2xyzabc22").unwrap()
}

/// A device the Node CLI saved, when it ran its own TypeScript engine: two
/// spaces, another member's records with a verified head, and edits not
/// yet synced. It loads, and saves back as the same JSON.
#[test]
fn loads_what_the_node_cli_saved() {
    let saved: serde_json::Value = serde_json::from_str(include_str!("fixtures/device-v1.json")).unwrap();
    let d = Device::from_json(&saved).unwrap();
    assert_eq!(d.to_json(), saved);
    let shared = SpaceRef::parse("at:space/did:plc:group/at.todos.sharedSpace/groceries").unwrap();
    let s = d.replica.space(&shared).unwrap();
    assert_eq!(s.writers.len(), 2);
    let friend = &s.writers["did:plc:friend"];
    assert!(friend.head.is_some() && friend.records.len() == 2);
    let personal = d.personal_space().unwrap().clone();
    // A new to-do (added, then completed) and a plan for one of the friend's.
    assert_eq!(d.replica.space(&personal).unwrap().dirty_paths(d.me()).len(), 2);
}

/// Every part of the state survives a save and a load, including the ones
/// a quiet sync never sets.
#[test]
fn every_field_round_trips() {
    let mut net = SimNetwork::new();
    let (p, s) = (personal(), shared());
    net.create_space(&p, None, Some(&[]));
    net.create_space(&s, Some(&[ALICE, BOB]), Some(&[ALICE, BOB]));
    let mut now = 1_765_000_000_000_000u64;
    let mut tick = || {
        now += 1_000;
        now
    };
    let mut bob = Device::new(BOB, 2, 2);
    bob.add_space(&s, SpaceKind::Shared);
    bob.create(&s, Collection::Item, "b1", &[(RegisterName::core("title"), Value::str("Bob's"))], tick()).unwrap();
    bob.sync_space(&mut net.client(BOB), &s, tick()).unwrap();

    let mut d = Device::new(ALICE, 7, 0xdead_beef_cafe_f00d);
    d.add_space(&p, SpaceKind::Personal);
    d.add_space(&s, SpaceKind::Shared);
    d.create(&p, Collection::Item, "t1", &[(RegisterName::core("title"), Value::str("Mine"))], tick()).unwrap();
    d.sync_space(&mut net.client(ALICE), &p, tick()).unwrap();
    d.sync_space(&mut net.client(ALICE), &s, tick()).unwrap();
    // Bob is removed: Alice will adopt from him later.
    net.remove_writer(&s, BOB);
    d.sync_space(&mut net.client(ALICE), &s, tick()).unwrap();
    assert!(matches!(d.replica.space(&s).unwrap().writers[BOB].status, WriterStatus::Removed { .. }));
    // An edit not yet sent, a deletion, a refused write, a lost space,
    // an inactive repo and a budget.
    d.set(&p, Collection::Item, "t1", &RegisterName::core("notes"), Some(Value::str("unsent")), tick()).unwrap();
    d.create(&p, Collection::Item, "t2", &[(RegisterName::core("title"), Value::str("Gone"))], tick()).unwrap();
    d.delete(&p, Collection::Item, "t2", None, tick()).unwrap();
    let sp = d.replica.space_mut(&p).unwrap();
    sp.rejected.insert(
        RecordPath::new("at.todos.item", "t9"),
        Rejected { state: OwnState::Record(Value::str("x")), error: "InvalidRecord (400): no".into() },
    );
    sp.own.insert(RecordPath::new("at.todos.join", "self"), attodo_sync::replica::Own { state: OwnState::Delete, user_edit: true });
    let ss = d.replica.space_mut(&s).unwrap();
    ss.access = Access::Lost { reason: "SpaceDeleted".into(), retry_at_ms: 1_765_000_100_000 };
    ss.unlisted = true;
    ss.writers.get_mut(ALICE).unwrap().inactive = Some("RepoSuspended".into());
    d.budget.last = Some(RateLimit { limit: 5000, remaining: 4321, reset_ms: 1_765_003_600_000 });
    d.budget.blocked_until_ms = 1_765_000_050_000;

    let json = d.to_json();
    let back = Device::from_json(&json).unwrap();
    assert_eq!(back, d);
    // And through text, as it is stored.
    let text = serde_json::to_string(&json).unwrap();
    assert_eq!(Device::from_json(&serde_json::from_str(&text).unwrap()).unwrap(), d);
}

#[test]
fn refuses_what_it_cannot_read_exactly() {
    let saved: serde_json::Value = serde_json::from_str(include_str!("fixtures/device-v1.json")).unwrap();
    let mut wrong_format = saved.clone();
    wrong_format["format"] = 2.into();
    assert!(Device::from_json(&wrong_format).is_err());
    let mut bad_head = saved.clone();
    let writers = bad_head["spaces"][1]["writers"].as_object_mut().unwrap();
    let w = writers.values_mut().next().unwrap();
    w["head"]["state"] = "AAAA".into();
    assert!(Device::from_json(&bad_head).is_err());
    let mut bad_value = saved;
    let own = bad_value["spaces"][0]["own"].as_object_mut().unwrap();
    own.values_mut().next().unwrap()["state"] = serde_json::json!({ "record": { "n": 1.5 } });
    assert!(Device::from_json(&bad_value).is_err());
}
