//! Regression tests from the Fable audit of this crate (VERIFICATION.md,
//! "Audit"). Each asserts the correct behaviour; each failed before the fix
//! for its finding.

use attodo_sync::cid::Cid;
use attodo_sync::device::{Device, EditError, FlushReport, SyncError};
use attodo_sync::obj;
use attodo_sync::overlay::RegisterName;
use attodo_sync::own;
use attodo_sync::sync::block_on;
use attodo_sync::plan::Subject;
use attodo_sync::pull::OpsPage;
use attodo_sync::replica::{Access, RecordPath, SpaceKind};
use attodo_sync::schema::Collection;
use attodo_sync::sim::{SimClient, SimNetwork};
use attodo_sync::syntax::SpaceRef;
use attodo_sync::tid::Tid;
use attodo_sync::transport::{RateLimit, Snapshot, TResult, Transport, TransportError, Write, WriteOk, WritersPage};
use attodo_sync::value::Value;

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";
const CAROL: &str = "did:plc:carol";
const GROUP: &str = "did:plc:group";
const C: Collection = Collection::Item;

fn shared() -> SpaceRef {
    SpaceRef::new(GROUP, "at.todos.sharedSpace", "3mfa2xyzabc22").unwrap()
}
fn personal(did: &str) -> SpaceRef {
    SpaceRef::new(did, "at.todos.personalSpace", "self").unwrap()
}
fn r(n: &str) -> RegisterName {
    RegisterName::core(n)
}
fn title(d: &Device, s: &SpaceRef, id: &str) -> Option<String> {
    d.object(s, C, id)?.get("title")?.as_str().map(str::to_owned)
}

/// A transport that wraps the sim and misbehaves in configurable ways.
#[derive(Default)]
struct Cfg {
    /// listRepoOps / getSnapshot / getRecord for this repo fail with this error.
    repo_error: Option<(String, TransportError)>,
    /// applyWrites always fails with this.
    write_error: Option<TransportError>,
    /// listRepoOps returns endless empty pages with fresh cursors for this repo.
    endless_ops: Option<String>,
    /// fail the Nth (0-based) listWriters call with a network error.
    fail_list_writers_call: Option<usize>,
    /// Simulated write budget (remaining points); 429 when exhausted.
    budget: Option<u32>,
    calls: usize,
    lw_calls: usize,
    batches: Vec<usize>,
    /// Every applyWrites passed to the sim: how many writes, and whether it took them.
    sent: Vec<(usize, bool)>,
}

struct Wrap<'a, 'b> {
    inner: SimClient<'a>,
    cfg: &'b mut Cfg,
}

impl Transport for Wrap<'_, '_> {
    async fn list_writers(&mut self, space: &SpaceRef, since: Option<Tid>, cursor: Option<&str>) -> TResult<WritersPage> {
        let n = self.cfg.lw_calls;
        self.cfg.lw_calls += 1;
        if self.cfg.fail_list_writers_call == Some(n) {
            return Err(TransportError::Network("down".into()));
        }
        self.inner.list_writers(space, since, cursor).await
    }
    async fn list_repo_ops(&mut self, space: &SpaceRef, repo: &str, since: Tid, cursor: Option<&str>) -> TResult<OpsPage> {
        if let Some((d, e)) = &self.cfg.repo_error {
            if d == repo {
                return Err(e.clone());
            }
        }
        if self.cfg.endless_ops.as_deref() == Some(repo) {
            self.cfg.calls += 1;
            if self.cfg.calls > 50_000 {
                panic!("listRepoOps paged 50,000 times without the engine giving up");
            }
            let mut page = self.inner.list_repo_ops(space, repo, since, None).await?;
            page.ops.clear();
            page.cursor = Some(format!("c{}", self.cfg.calls));
            return Ok(page);
        }
        self.inner.list_repo_ops(space, repo, since, cursor).await
    }
    async fn get_record(&mut self, space: &SpaceRef, repo: &str, path: &RecordPath) -> TResult<Option<(Cid, Value)>> {
        if let Some((d, e)) = &self.cfg.repo_error {
            if d == repo {
                return Err(e.clone());
            }
        }
        self.inner.get_record(space, repo, path).await
    }
    async fn get_snapshot(&mut self, space: &SpaceRef, repo: &str) -> TResult<Snapshot> {
        if let Some((d, e)) = &self.cfg.repo_error {
            if d == repo {
                return Err(e.clone());
            }
        }
        self.inner.get_snapshot(space, repo).await
    }
    async fn apply_writes(&mut self, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk> {
        if let Some(e) = &self.cfg.write_error {
            return Err(e.clone());
        }
        if let Some(rem) = self.cfg.budget {
            let cost: u32 = writes.iter().map(Write::cost).sum();
            if cost > rem {
                return Err(TransportError::RateLimited { retry_after_ms: 3_600_000 });
            }
            self.inner.apply_writes(space, writes).await?;
            self.cfg.budget = Some(rem - cost);
            self.cfg.batches.push(writes.len());
            return Ok(WriteOk { rate_limit: Some(RateLimit { limit: 5000, remaining: rem - cost, reset_ms: i64::MAX }) });
        }
        let r = self.inner.apply_writes(space, writes).await;
        self.cfg.sent.push((writes.len(), r.is_ok()));
        r
    }
}

struct World {
    net: SimNetwork,
    now: u64,
}
impl World {
    fn new() -> World {
        let mut net = SimNetwork::new();
        net.create_space(&shared(), Some(&[ALICE, BOB, CAROL]), Some(&[ALICE, BOB, CAROL]));
        World { net, now: 1_765_000_000_000_000 }
    }
    fn tick(&mut self) -> u64 {
        self.now += 1_000;
        self.now
    }
    fn dev(&self, did: &str, id: u16) -> Device {
        let mut d = Device::new(did, id, id as u64);
        d.add_space(&shared(), SpaceKind::Shared);
        d
    }
    fn sync(&mut self, d: &mut Device) {
        let now = self.tick();
        let did = d.me().to_owned();
        d.sync_space(&mut self.net.client(&did), &shared(), now).unwrap();
    }
    fn sync_with(&mut self, d: &mut Device, cfg: &mut Cfg) -> Result<(), String> {
        let now = self.tick();
        let did = d.me().to_owned();
        let mut t = Wrap { inner: self.net.client(&did), cfg };
        d.sync_space(&mut t, &shared(), now).map(|_| ()).map_err(|e| format!("{e:?}"))
    }
}

// ------------------------------------------------------------------ primitives

/// F: i64::MIN in JSON. JS: "not supported by the AT Data Model". Here: abs() overflows.
#[test]
fn json_i64_min_is_rejected_without_panicking() {
    let r = std::panic::catch_unwind(|| Value::parse_json(r#"{"n":-9223372036854775808}"#));
    match r {
        Err(_) => panic!("parse_json panicked on remote data"),
        Ok(v) => assert!(v.is_err(), "accepted a non-safe integer: {v:?}"),
    }
}

/// F: $bytes / $link decoding differs from @atproto/lex-json (outputs taken from the JS libs).
#[test]
fn bytes_and_links_match_lex_json() {
    let hex = attodo_sync::lthash::hex;
    let cases = [
        (r#"{"b":{"$bytes":"AB"}}"#, "a161624100"),
        (r#"{"b":{"$bytes":"AA A"}}"#, "a16162420000"),
        (r#"{"b":{"$bytes":"QUJD\n"}}"#, "a1616243414243"),
        (r#"{"l":{"$link":"QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG"}}"#, "a1616cd82a58230012209d6c2be50f706953479ab9df2ce3edca90b68053c00b3004b7f0accbe1e8eedf"),
        (r#"{"l":{"$link":"zdpuAyvkgEDQm9TenwGkd5eNaosSxjgEYd8QatfPetgB1CdEZ"}}"#, "a1616cd82a58250001711220c8aa58b8d09d187f17d981736bf743bf3d5affe3275c9d8d9436475393d8c05a"),
    ];
    let mut bad = Vec::new();
    for (json, want) in cases {
        let got = Value::parse_json(json).map(|v| hex(&v.to_cbor())).unwrap_or_else(|e| format!("ERR {e:?}"));
        if got != want {
            bad.push(format!("{json}: js {want}, rust {got}"));
        }
    }
    // JS rejects these outright; JS accepts the lone surrogate as U+FFFD.
    if Value::parse_json(r#"{"a":{"__proto__":1}}"#).is_ok() {
        bad.push("__proto__ key accepted (JS: Invalid key)".into());
    }
    match Value::parse_json(r#"{"k":"\ud800"}"#) {
        Ok(v) if hex(&v.to_cbor()) == "a1616b63efbfbd" => {}
        other => bad.push(format!("lone surrogate: js a1616b63efbfbd, rust {other:?}")),
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

// ------------------------------------------------------------------ pull

/// F: one writer's PDS answering SpaceNotFound makes the whole space Lost, for good.
#[test]
fn one_writers_pds_cannot_take_the_space_away() {
    let mut w = World::new();
    let (mut alice, mut bob, mut carol) = (w.dev(ALICE, 1), w.dev(BOB, 2), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut bob);
    let now = w.tick();
    bob.set(&shared(), C, "o1", &r("notes"), Some(Value::str("b")), now).unwrap();
    w.sync(&mut bob);
    // Bob's PDS (which Bob chooses) answers SpaceNotFound to Carol.
    let mut cfg = Cfg { repo_error: Some((BOB.into(), TransportError::xrpc(400, "SpaceNotFound"))), ..Cfg::default() };
    let _ = w.sync_with(&mut carol, &mut cfg);
    let access = carol.replica.space(&shared()).unwrap().access.clone();
    // And it never recovers, even when Bob's PDS behaves again.
    let again = { let now = w.tick(); carol.sync_space(&mut w.net.client(CAROL), &shared(), now) };
    assert_eq!(access, Access::ReadWrite, "space marked {access:?}; later sync: {again:?}");
}

/// F: a host can page listRepoOps forever.
#[test]
fn pagination_is_bounded() {
    let mut w = World::new();
    let (mut alice, mut carol) = (w.dev(ALICE, 1), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut carol);
    let now = w.tick();
    alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("b")), now).unwrap();
    w.sync(&mut alice);
    let mut cfg = Cfg { endless_ops: Some(ALICE.into()), ..Cfg::default() };
    let _ = w.sync_with(&mut carol, &mut cfg); // panics in the wrapper after 50,000 pages
}

/// F: RepoDeactivated (a temporary state) wipes the member's records, and they
/// don't come back when the account is reactivated without a new write.
/// The reference syncer only treats RepoNotFound as empty.
#[test]
fn deactivation_does_not_erase_a_member() {
    let mut w = World::new();
    let (mut alice, mut carol) = (w.dev(ALICE, 1), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut carol);
    let now = w.tick();
    alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("b")), now).unwrap();
    w.sync(&mut alice);
    let mut cfg = Cfg { repo_error: Some((ALICE.into(), TransportError::xrpc(400, "RepoDeactivated"))), ..Cfg::default() };
    w.sync_with(&mut carol, &mut cfg).unwrap();
    let during = title(&carol, &shared(), "o1");
    // Reactivated: three more healthy polls.
    for _ in 0..3 {
        w.sync(&mut carol);
    }
    let after = title(&carol, &shared(), "o1");
    assert_eq!((during.as_deref(), after.as_deref()), (Some("a"), Some("b")), "during deactivation / after reactivation");
}

/// F: the same on the user's own repo forgets unflushed edits.
#[test]
fn own_repo_unavailable_keeps_unflushed_edits() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    let now = w.tick();
    alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("edited offline")), now).unwrap();
    let mut cfg = Cfg { repo_error: Some((ALICE.into(), TransportError::xrpc(400, "RepoDeactivated"))), ..Cfg::default() };
    let _ = w.sync_with(&mut alice, &mut cfg);
    for _ in 0..3 {
        w.sync(&mut alice);
    }
    assert_eq!(title(&alice, &shared(), "o1").as_deref(), Some("edited offline"));
}

/// F: a full writer listing interrupted after its first page never runs the
/// "missing means removed" sweep, because space_rev was already advanced.
#[test]
fn interrupted_full_listing_still_finds_forgotten_removals() {
    let mut w = World::new();
    w.net.page_limit = 1;
    let (mut alice, mut bob, mut carol) = (w.dev(ALICE, 1), w.dev(BOB, 2), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut bob);
    let now = w.tick();
    bob.set(&shared(), C, "o1", &r("notes"), Some(Value::str("b")), now).unwrap();
    w.sync(&mut bob);
    w.sync(&mut carol);
    let now = w.tick();
    alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("a2")), now).unwrap();
    w.sync(&mut alice);
    // Bob is removed; the host forgets the removal; Carol is away > 72h.
    w.net.remove_writer(&shared(), BOB);
    w.net.forget_removals_after_micros = Some(1);
    w.net.clock_micros += 10;
    w.now += 80 * 3600 * 1_000_000;
    // First poll after coming back: page 1 arrives, page 2 fails.
    let mut cfg = Cfg { fail_list_writers_call: Some(1), ..Cfg::default() };
    let _ = w.sync_with(&mut carol, &mut cfg);
    for _ in 0..3 {
        w.now += 7 * 3600 * 1_000_000;
        w.sync(&mut carol);
    }
    assert!(!carol.replica.space(&shared()).unwrap().writers.contains_key(BOB), "Bob's repo is still held and shown, as an active writer");
}

/// F: a member removed and re-added stays read-only for ever. (Fixed by not
/// treating `repoRemoved` as losing write access at all: `removeWriter` says
/// an account is added back by its next authorized write. So the device
/// stays writable, says it's unlisted, and the user's own next edit, not
/// some other app's, brings their records back.)
#[test]
fn readded_writer_can_write_again() {
    let mut w = World::new();
    let (mut alice, mut carol) = (w.dev(ALICE, 1), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut carol);
    w.net.remove_writer(&shared(), ALICE);
    w.sync(&mut alice);
    let s = alice.replica.space(&shared()).unwrap();
    assert_eq!((&s.access, s.unlisted), (&Access::ReadWrite, true));
    w.net.allow_writer(&shared(), ALICE);
    let now = w.tick();
    alice.create(&shared(), C, "o2", &[(r("title"), Value::str("back"))], now).unwrap();
    for _ in 0..3 {
        w.sync(&mut alice);
        w.sync(&mut carol);
    }
    assert!(!alice.replica.space(&shared()).unwrap().unlisted);
    assert!(carol.object(&shared(), C, "o2").is_some(), "Carol sees Alice's new object");
    assert!(carol.object(&shared(), C, "o1").is_some());
}

/// A member removed for good: their PDS still takes their writes, but the
/// space host never lists them again, so nobody else sees them, and the
/// device keeps saying so.
#[test]
fn removed_writer_stays_unlisted() {
    let mut w = World::new();
    let (mut alice, mut carol) = (w.dev(ALICE, 1), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.net.remove_writer(&shared(), ALICE);
    w.sync(&mut alice);
    let now = w.tick();
    alice.create(&shared(), C, "o2", &[(r("title"), Value::str("unseen"))], now).unwrap();
    for _ in 0..3 {
        w.sync(&mut alice);
        w.sync(&mut carol);
    }
    assert!(alice.replica.space(&shared()).unwrap().unlisted);
    assert!(carol.object(&shared(), C, "o2").is_none());
}

/// F: one 401 on applyWrites (an expired token) makes the space read-only for ever.
#[test]
fn a_401_does_not_make_the_space_read_only() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    let mut cfg = Cfg { write_error: Some(TransportError::xrpc(401, "ExpiredToken")), ..Cfg::default() };
    let _ = w.sync_with(&mut alice, &mut cfg);
    for _ in 0..3 {
        w.sync(&mut alice);
    }
    let now = w.tick();
    let edit = alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("b")), now);
    assert_eq!((alice.replica.space(&shared()).unwrap().access.clone(), edit), (Access::ReadWrite, Ok(())));
}

// ------------------------------------------------------------------ push

/// F: a generic 400 InvalidRequest (not about any one record) discards every pending edit.
#[test]
fn a_generic_400_does_not_discard_edits() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    for i in 0..5 {
        let now = w.tick();
        alice.create(&shared(), C, &format!("o{i}"), &[(r("title"), Value::str("a"))], now).unwrap();
    }
    let mut cfg = Cfg { write_error: Some(TransportError::xrpc(400, "InvalidRequest")), ..Cfg::default() };
    let _ = w.sync_with(&mut alice, &mut cfg);
    let left = alice.replica.space(&shared()).unwrap().objects(ALICE, C).len();
    assert_eq!(left, 5, "{} of 5 locally created to-dos survive", left);
}

/// F: background work is only held back before a flush starts; once it starts it
/// runs the budget to zero, and the user's next edit waits for Retry-After.
#[test]
fn background_work_leaves_the_reserve_for_edits() {
    let mut w = World::new();
    let (mut alice, mut bob) = (w.dev(ALICE, 1), w.dev(BOB, 2));
    for i in 0..700 {
        let now = w.tick();
        bob.create(&shared(), C, &format!("o{i}"), &[(r("title"), Value::str("b"))], now).unwrap();
    }
    w.sync(&mut bob);
    w.sync(&mut alice);
    w.net.remove_writer(&shared(), BOB);
    w.sync(&mut alice); // sees the removal, schedules adoption
    w.now += 7 * 3600 * 1_000_000;
    // 1,500 points left this hour; the reserve for user edits is 1,000.
    let mut cfg = Cfg { budget: Some(1500), ..Cfg::default() };
    let _ = w.sync_with(&mut alice, &mut cfg);
    let remaining = cfg.budget.unwrap();
    let now = w.tick();
    alice.create(&shared(), C, "mine", &[(r("title"), Value::str("urgent"))], now).unwrap();
    let _ = w.sync_with(&mut alice, &mut cfg);
    let written = w.net.repo(&shared(), ALICE).is_some_and(|r| r.records.contains_key(&RecordPath::new("at.todos.item", "mine")));
    assert!(remaining >= 1000 && written, "adoption batches {:?} left {remaining} points; user's edit written: {written}", cfg.batches);
}

// ------------------------------------------------------------------ adoption / own

/// F: adoption copies nothing for an object whose creator's repo this replica
/// hasn't pulled yet, then drops the departed writer: their edit is gone.
#[test]
fn adoption_keeps_registers_of_objects_not_yet_visible() {
    let mut w = World::new();
    let (mut alice, mut bob, mut carol) = (w.dev(ALICE, 1), w.dev(BOB, 2), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut bob);
    let now = w.tick();
    bob.set(&shared(), C, "o1", &r("status"), Some(obj! {"state" => Value::str("completed")}), now).unwrap();
    w.sync(&mut bob);
    // Carol can reach Bob's PDS but not Alice's.
    let mut cfg = Cfg { repo_error: Some((ALICE.into(), TransportError::Network("down".into()))), ..Cfg::default() };
    w.sync_with(&mut carol, &mut cfg).unwrap();
    w.net.remove_writer(&shared(), BOB);
    w.sync_with(&mut carol, &mut cfg).unwrap();
    w.now += 7 * 3600 * 1_000_000;
    w.sync_with(&mut carol, &mut cfg).unwrap(); // adoption runs
    // Alice's PDS is back.
    for _ in 0..3 {
        w.sync(&mut carol);
    }
    let o = carol.object(&shared(), C, "o1").expect("exists");
    assert_eq!(o.get("status").and_then(|s| s.get("state")).and_then(Value::as_str), Some("completed"));
}

/// F: a property without a clock becomes a grow-only max: another app can never lower it.
/// The device takes the server's copy in with `own::rebase`.
#[test]
fn join_lets_another_app_change_an_unknown_property() {
    let mine = obj! {"$type" => Value::str("at.todos.item"), "futureFlag" => Value::Integer(1), "clock" => obj!{}};
    let theirs = obj! {"$type" => Value::str("at.todos.item"), "futureFlag" => Value::Integer(0), "clock" => obj!{}};
    // `theirs` is the newer server copy; the high-water copy must not be dirty against it for ever.
    let j = own::rebase(C, &mine, &theirs);
    assert_eq!(j, theirs, "the device will rewrite futureFlag=1 over the other app's 0 on every flush");
}

/// The same, end to end: another app of Alice's lowers a property this app
/// doesn't know; Alice's device takes it in and doesn't write it back.
#[test]
fn another_apps_change_is_not_written_back() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    let path = RecordPath::new("at.todos.item", "o1");
    let mut rec = w.net.repo(&shared(), ALICE).unwrap().records[&path].value.clone();
    rec.as_object_mut().unwrap().insert("futureFlag".into(), Value::Integer(0));
    block_on(w.net.client(ALICE).apply_writes(&shared(), &[Write::Update { path: path.clone(), value: rec.clone() }])).unwrap();
    w.sync(&mut alice);
    rec.as_object_mut().unwrap().insert("futureFlag".into(), Value::Integer(1));
    block_on(w.net.client(ALICE).apply_writes(&shared(), &[Write::Update { path: path.clone(), value: rec }])).unwrap();
    w.sync(&mut alice);
    let mut lowered = w.net.repo(&shared(), ALICE).unwrap().records[&path].value.clone();
    lowered.as_object_mut().unwrap().insert("futureFlag".into(), Value::Integer(0));
    block_on(w.net.client(ALICE).apply_writes(&shared(), &[Write::Update { path: path.clone(), value: lowered }])).unwrap();
    w.sync(&mut alice);
    let s = alice.replica.space(&shared()).unwrap();
    assert!(s.dirty_paths(ALICE).is_empty(), "the device wants to write {:?}", s.own_record(ALICE, &path));
    assert_eq!(w.net.repo(&shared(), ALICE).unwrap().records[&path].value.get("futureFlag"), Some(&Value::Integer(0)));
}

/// F: normalize drops data it claims to keep.
#[test]
fn join_keeps_what_it_does_not_understand() {
    let rec = obj! {"$type" => Value::str("at.todos.item"), "ext" => Value::str("v2 format"), "clock" => obj!{"ext" => Value::str("v2 format")}};
    assert_eq!(own::normalize(C, &rec), rec);
}

/// F: a `deleted` property on a plan turns the plan into a subject-less tombstone.
#[test]
fn plan_with_a_deleted_property_keeps_its_registers() {
    let subject = Subject::object(&shared(), C, "o1");
    let plan = obj! {
        "$type" => Value::str("at.todos.plan"), "subject" => subject.to_value(),
        "deleted" => obj!{"at" => Value::str("2026-12-05T10:00:00Z")},
        "include" => Value::str("none"), "clock" => obj!{"include" => Value::String(Tid(1 << 60).to_string())},
    };
    let n = own::normalize(Collection::Plan, &plan);
    assert!(n.get("subject").is_some() && n.get("include").is_some(), "{n:?}");
}

/// F: deleting a plan and setting it again before the flush brings every old register back.
#[test]
fn deleted_plan_stays_deleted_when_recreated() {
    let mut net = SimNetwork::new();
    let p = personal(ALICE);
    net.create_space(&p, None, None);
    let mut d = Device::new(ALICE, 1, 1);
    d.add_space(&p, SpaceKind::Personal);
    let subject = Subject::object(&shared(), C, "o1");
    let mut now = 1_765_000_000_000_000;
    d.set_plan(&subject, "include", Some(Value::str("none")), now).unwrap();
    d.sync_space(&mut net.client(ALICE), &p, now).unwrap();
    now += 1000;
    d.delete_plan(&subject).unwrap();
    d.set_plan(&subject, "todayPosition", Some(Value::str("a0")), now).unwrap();
    d.sync_space(&mut net.client(ALICE), &p, now).unwrap();
    let plan = d.plan(&subject).unwrap();
    assert!(plan.get("include").is_none(), "{plan:?}");
}

// ------------------------------------------------------------------ with device and host clocks aligned
// (tests/sync.rs starts devices 20 years ahead of the sim's hosts, so every listing there is a full one.)

fn aligned() -> World {
    let mut w = World::new();
    w.now = w.net.clock_micros;
    w
}

#[test]
fn deactivation_heals_after_reactivation_incremental() {
    let mut w = aligned();
    let (mut alice, mut carol) = (w.dev(ALICE, 1), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut carol);
    let mut cfg = Cfg { repo_error: Some((ALICE.into(), TransportError::xrpc(400, "RepoDeactivated"))), ..Cfg::default() };
    // Alice writes again so that her repo is listed, and Carol pulls it while it is deactivated.
    let now = w.tick();
    alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("b")), now).unwrap();
    w.sync(&mut alice);
    w.sync_with(&mut carol, &mut cfg).unwrap();
    for _ in 0..5 {
        w.sync(&mut carol);
    }
    assert_eq!(title(&carol, &shared(), "o1").as_deref(), Some("b"), "Alice's to-do never comes back on Carol's device");
}

#[test]
fn interrupted_full_listing_incremental() {
    let mut w = aligned();
    w.net.page_limit = 1;
    let (mut alice, mut bob, mut carol) = (w.dev(ALICE, 1), w.dev(BOB, 2), w.dev(CAROL, 3));
    let now = w.tick();
    alice.create(&shared(), C, "o1", &[(r("title"), Value::str("a"))], now).unwrap();
    w.sync(&mut alice);
    w.sync(&mut bob);
    let now = w.tick();
    bob.create(&shared(), C, "bobs", &[(r("title"), Value::str("b"))], now).unwrap();
    w.sync(&mut bob);
    w.sync(&mut carol);
    assert!(carol.object(&shared(), C, "bobs").is_some());
    w.net.remove_writer(&shared(), BOB);
    w.net.forget_removals_after_micros = Some(72 * 3600 * 1_000_000);
    // Carol is away for 80 hours; Alice writes just before Carol returns.
    w.net.clock_micros += 80 * 3600 * 1_000_000;
    w.now = w.net.clock_micros;
    let now = w.tick();
    alice.set(&shared(), C, "o1", &r("title"), Some(Value::str("a2")), now).unwrap();
    w.sync(&mut alice);
    let mut cfg = Cfg { fail_list_writers_call: Some(1), ..Cfg::default() };
    let first = w.sync_with(&mut carol, &mut cfg);
    for _ in 0..3 {
        w.net.clock_micros += 7 * 3600 * 1_000_000;
        w.now = w.net.clock_micros;
        w.sync(&mut carol);
    }
    let s = carol.replica.space(&shared()).unwrap();
    assert!(
        !s.writers.contains_key(BOB),
        "first poll: {first:?}; Bob (removed 100h ago) is still an active writer on Carol's device"
    );
    // What only Bob held was adopted when he left (§5.7), so it stays.
    let own = s.own.get(&RecordPath::new(C.nsid(), "bobs")).expect("Bob's object adopted");
    assert!(!own.user_edit);
    assert_eq!(carol.object(&shared(), C, "bobs").and_then(|o| o.get("title").cloned()), Some(Value::str("b")));
}

// ------------------------------------------------------------------ the low findings, and request size

impl World {
    fn flush_with(&mut self, d: &mut Device, cfg: &mut Cfg) -> FlushReport {
        let now = self.tick();
        let did = d.me().to_owned();
        d.flush(&mut Wrap { inner: self.net.client(&did), cfg }, &shared(), now).unwrap()
    }
    fn create_n(&mut self, d: &mut Device, n: usize, notes: &str) {
        for i in 0..n {
            let now = self.tick();
            let regs = [(r("title"), Value::str("a")), (r("notes"), Value::str(notes))];
            d.create(&shared(), C, &format!("o{i}"), &regs, now).unwrap();
        }
    }
}

/// F5: batches are cut by count alone, so 200 writes of 6 KB make a body
/// over the host's 1,000,000-byte limit, which it refuses with a 413. Every
/// call must fit.
#[test]
fn batches_fit_the_request_limit() {
    let mut w = World::new();
    w.net.max_request_bytes = Some(1_000_000);
    let mut alice = w.dev(ALICE, 1);
    w.create_n(&mut alice, 200, &"n".repeat(6_000));
    let mut cfg = Cfg::default();
    let rep = w.flush_with(&mut alice, &mut cfg);
    assert_eq!((rep.written, &rep.stopped, rep.rejected.len()), (200, &None, 0), "{rep:?}");
    assert!(cfg.sent.iter().all(|&(_, ok)| ok), "calls refused: {:?}", cfg.sent);
    assert_eq!(w.net.repo(&shared(), ALICE).map(|r| r.records.len()), Some(200));
}

/// F5: a record too big for any request on its own is refused when it is
/// made, rather than sent and refused by the host.
#[test]
fn an_edit_too_big_for_any_request_is_refused() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    alice.config.max_request_bytes = 5_000;
    let now = w.tick();
    let regs = [(r("notes"), Value::str(&"n".repeat(6_000)))];
    assert_eq!(alice.create(&shared(), C, "o1", &regs, now), Err(EditError::TooLarge));
}

/// F14: a flush that gives up says so. When the retries after conflicts run
/// out, or the budget is blocked after a 429, `stopped` names the reason.
#[test]
fn a_flush_that_gives_up_says_why() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    w.create_n(&mut alice, 1, "");
    let mut cfg = Cfg { write_error: Some(TransportError::xrpc(400, "RecordAlreadyExists")), ..Cfg::default() };
    let rep = w.flush_with(&mut alice, &mut cfg);
    assert_eq!(rep.stopped, Some(SyncError::Conflicts), "{rep:?}");
    let mut cfg = Cfg { write_error: Some(TransportError::RateLimited { retry_after_ms: 60_000 }), ..Cfg::default() };
    w.flush_with(&mut alice, &mut cfg);
    let rep = w.flush_with(&mut alice, &mut Cfg::default());
    assert!(matches!(rep.stopped, Some(SyncError::Blocked { .. })), "{rep:?}");
}

/// F15: the host charges for a batch before it validates it, so halving a
/// batch around a refused record spends points the device must count. Four
/// creates (3 points each), every one refused: 4 + 2 + 2 + 1 + 1 + 1 + 1
/// writes sent, 36 points.
#[test]
fn refused_batches_are_charged() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    w.sync_with(&mut alice, &mut Cfg { budget: Some(4_000), ..Cfg::default() }).unwrap();
    w.create_n(&mut alice, 1, "");
    w.sync_with(&mut alice, &mut Cfg { budget: Some(4_000), ..Cfg::default() }).unwrap();
    let before = alice.budget.remaining((w.now / 1000) as i64).expect("the host reported its budget");
    for i in 1..=4 {
        let now = w.tick();
        alice.create(&shared(), C, &format!("p{i}"), &[(r("title"), Value::str("b"))], now).unwrap();
    }
    let mut cfg = Cfg { write_error: Some(TransportError::xrpc(400, "InvalidRecord")), ..Cfg::default() };
    let rep = w.flush_with(&mut alice, &mut cfg);
    assert_eq!(rep.rejected.len(), 4);
    let after = alice.budget.remaining((w.now / 1000) as i64).unwrap();
    assert_eq!(before - after, 36);
}

/// F16: a huge `Retry-After` doesn't overflow (tests run with overflow checks).
#[test]
fn a_huge_retry_after_does_not_overflow() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    w.create_n(&mut alice, 1, "");
    let mut cfg = Cfg { write_error: Some(TransportError::RateLimited { retry_after_ms: i64::MAX }), ..Cfg::default() };
    w.flush_with(&mut alice, &mut cfg);
    assert_eq!(alice.budget.blocked_until_ms, i64::MAX);
}

/// F17: creating an object that was deleted is refused, rather than
/// succeeding and changing nothing.
#[test]
fn creating_a_deleted_object_is_refused() {
    let mut w = World::new();
    let mut alice = w.dev(ALICE, 1);
    w.create_n(&mut alice, 1, "");
    let now = w.tick();
    alice.delete(&shared(), C, "o0", None, now).unwrap();
    let now = w.tick();
    assert_eq!(alice.create(&shared(), C, "o0", &[(r("title"), Value::str("again"))], now), Err(EditError::Deleted));
}
