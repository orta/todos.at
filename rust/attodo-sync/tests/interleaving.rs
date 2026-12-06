//! Edits while a sync waits on the network ([`attodo_sync::sync`]). A sync
//! borrows the device only between requests, so an app can edit it at every
//! point where a sync waits; those edits must be kept, and reach the hosts
//! and the other members.

use attodo_sync::cid::Cid;
use attodo_sync::device::Device;
use attodo_sync::overlay::RegisterName;
use attodo_sync::pull::OpsPage;
use attodo_sync::replica::{RecordPath, SpaceKind};
use attodo_sync::schema::Collection;
use attodo_sync::sim::{SimClient, SimNetwork};
use attodo_sync::sync;
use attodo_sync::syntax::SpaceRef;
use attodo_sync::tid::Tid;
use attodo_sync::transport::{Snapshot, TResult, Transport, Write, WriteOk, WritersPage};
use attodo_sync::value::Value;
use std::cell::RefCell;
use std::future::Future;
use std::pin::{pin, Pin};
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";
const GROUP: &str = "did:plc:group";

fn shared() -> SpaceRef {
    SpaceRef::new(GROUP, "at.todos.sharedSpace", "3mfa2xyzabc22").unwrap()
}

fn title() -> RegisterName {
    RegisterName::core("title")
}

/// Pending once, then ready: a request in flight.
struct InFlight(bool);

impl Future for InFlight {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// The simulated network, waiting before every answer.
struct Slow<'a>(SimClient<'a>);

impl Transport for Slow<'_> {
    async fn list_writers(&mut self, space: &SpaceRef, since: Option<Tid>, cursor: Option<&str>) -> TResult<WritersPage> {
        InFlight(false).await;
        self.0.list_writers(space, since, cursor).await
    }
    async fn list_repo_ops(&mut self, space: &SpaceRef, repo: &str, since: Tid, cursor: Option<&str>) -> TResult<OpsPage> {
        InFlight(false).await;
        self.0.list_repo_ops(space, repo, since, cursor).await
    }
    async fn get_record(&mut self, space: &SpaceRef, repo: &str, path: &RecordPath) -> TResult<Option<(Cid, Value)>> {
        InFlight(false).await;
        self.0.get_record(space, repo, path).await
    }
    async fn get_snapshot(&mut self, space: &SpaceRef, repo: &str) -> TResult<Snapshot> {
        InFlight(false).await;
        self.0.get_snapshot(space, repo).await
    }
    async fn apply_writes(&mut self, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk> {
        InFlight(false).await;
        self.0.apply_writes(space, writes).await
    }
}

/// Runs `fut` to completion, calling `meanwhile` each time it waits.
fn run<F: Future>(fut: F, mut meanwhile: impl FnMut()) -> F::Output {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| RawWaker::new(std::ptr::null(), &VTABLE), |_| {}, |_| {}, |_| {});
    // SAFETY: the vtable's functions ignore the data pointer.
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => meanwhile(),
        }
    }
}

fn title_of(d: &Device, space: &SpaceRef, id: &str) -> Option<Value> {
    d.object(space, Collection::Item, id)?.get("title").cloned()
}

#[test]
fn edits_while_a_sync_waits_are_kept_and_synced() {
    let space = shared();
    let mut net = SimNetwork::new();
    net.create_space(&space, Some(&[ALICE, BOB]), Some(&[ALICE, BOB]));
    let mut now = 1_765_000_000_000_000u64;
    let mut tick = || {
        now += 1_000;
        now
    };
    let mut alice = Device::new(ALICE, 1, 1);
    let mut bob = Device::new(BOB, 2, 2);
    alice.add_space(&space, SpaceKind::Shared);
    bob.add_space(&space, SpaceKind::Shared);
    bob.create(&space, Collection::Item, "b1", &[(title(), Value::str("Bob's"))], tick()).unwrap();
    bob.sync_space(&mut net.client(BOB), &space, tick()).unwrap();
    alice.create(&space, Collection::Item, "t1", &[(title(), Value::str("first"))], tick()).unwrap();

    // Alice syncs (listing writers, pulling Bob's repo and her own, writing,
    // confirming) and edits at every point where the sync waits.
    let dev = RefCell::new(alice);
    let mut edits = 0;
    let started = tick();
    let mut clock = started;
    let result = run(sync::sync_space(&dev, &mut Slow(net.client(ALICE)), &space, started), || {
        edits += 1;
        clock += 1_000;
        let mut d = dev.borrow_mut();
        d.set(&space, Collection::Item, "t1", &title(), Some(Value::String(format!("edit {edits}"))), clock).unwrap();
        d.create(&space, Collection::Item, &format!("n{edits}"), &[(title(), Value::str("new"))], clock).unwrap();
        // Reads work too, and see the sync's progress so far.
        assert!(title_of(&d, &space, "t1").is_some());
    });
    let (pulled, flushed) = result.unwrap();
    assert!(edits >= 5, "the sync waited only {edits} times");
    assert!(pulled.pulled.contains(&BOB.to_owned()) && flushed.written > 0);

    let mut alice = dev.into_inner();
    // The sync didn't undo any of them.
    assert_eq!(title_of(&alice, &space, "t1"), Some(Value::String(format!("edit {edits}"))));
    assert_eq!(title_of(&alice, &space, "b1"), Some(Value::str("Bob's")));
    for k in 1..=edits {
        assert!(alice.object(&space, Collection::Item, &format!("n{k}")).is_some());
    }

    // Once both have synced again, Bob has every edit, and nothing is left.
    alice.sync_space(&mut net.client(ALICE), &space, clock + 1_000).unwrap();
    bob.sync_space(&mut net.client(BOB), &space, clock + 2_000).unwrap();
    assert!(alice.replica.space(&space).unwrap().dirty_paths(ALICE).is_empty());
    assert_eq!(title_of(&bob, &space, "t1"), Some(Value::String(format!("edit {edits}"))));
    for k in 1..=edits {
        assert!(bob.object(&space, Collection::Item, &format!("n{k}")).is_some());
    }
}
