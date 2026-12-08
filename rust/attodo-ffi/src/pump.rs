//! A sync the app drives: the engine's [`sync::sync_space`] over a
//! transport that hands each request to the app and waits for its answer,
//! with no callbacks across the boundary.
//!
//! The sync is a future polled only from [`start`] and [`resume`]. Each
//! time the transport is asked for something, it leaves the request in a
//! slot and waits; the poll returns, and the request goes to the app. The
//! app's answer goes into the slot, the future is polled again, and it runs
//! to its next request or to its end. The engine holds the device only
//! between requests, so the app can read and edit it while a request is out.

use crate::device::Inner;
use crate::{Failure, Outcome};
use attodo_json as json;
use attodo_sync::cid::Cid;
use attodo_sync::device::SyncError;
use attodo_sync::pull::OpsPage;
use attodo_sync::replica::RecordPath;
use attodo_sync::sync;
use attodo_sync::syntax::SpaceRef;
use attodo_sync::tid::Tid;
use attodo_sync::transport::{Snapshot, TResult, Transport, TransportError, Write, WriteOk, WritersPage};
use attodo_sync::value::Value;
use serde_json::{json as j, Map, Value as J};
use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

type SyncFuture = Pin<Box<dyn Future<Output = Result<J, SyncError>>>>;

/// A sync in progress.
pub(crate) struct Running {
    future: SyncFuture,
    slot: Rc<RefCell<Slot>>,
}

/// Where a request waits for the app, and its answer for the engine. An
/// answer that isn't JSON is kept as why.
#[derive(Default)]
struct Slot {
    request: Option<J>,
    answer: Option<Result<J, String>>,
}

/// The answer to the request in the slot, once the app has given it.
struct Answer(Rc<RefCell<Slot>>);

impl Future for Answer {
    type Output = Result<J, String>;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        match self.0.borrow_mut().answer.take() {
            Some(a) => Poll::Ready(a),
            None => Poll::Pending,
        }
    }
}

/// An answer that doesn't read is the host's fault, as in the npm package:
/// a 502, so the engine tries again later and changes nothing meanwhile.
fn invalid(m: String) -> TransportError {
    TransportError::Server { status: 502, message: format!("invalid response: {m}") }
}

/// The transport the engine sees: each call is a request for the app.
struct Pump(Rc<RefCell<Slot>>);

fn request(method: &str, space: &SpaceRef) -> Map<String, J> {
    let mut m = Map::new();
    m.insert("method".into(), J::String(method.into()));
    m.insert("space".into(), J::String(space.to_string()));
    m
}

/// Sets `k` when there is a value: absent rather than `null`.
fn put(m: &mut Map<String, J>, k: &str, v: Option<String>) {
    if let Some(v) = v {
        m.insert(k.into(), J::String(v));
    }
}

impl Pump {
    async fn ask<T>(&self, request: Map<String, J>, read: impl FnOnce(Option<&J>) -> json::R<T>) -> TResult<T> {
        {
            let mut s = self.0.borrow_mut();
            s.answer = None;
            s.request = Some(J::Object(request));
        }
        let reply = Answer(self.0.clone()).await.map_err(invalid)?;
        json::result(&reply, read).map_err(invalid)?
    }
}

impl Transport for Pump {
    async fn list_writers(&mut self, space: &SpaceRef, since: Option<Tid>, cursor: Option<&str>) -> TResult<WritersPage> {
        let mut r = request("listWriters", space);
        put(&mut r, "since", since.map(|t| t.to_string()));
        put(&mut r, "cursor", cursor.map(str::to_owned));
        self.ask(r, |j| json::writers_page(json::required(j)?)).await
    }

    async fn list_repo_ops(&mut self, space: &SpaceRef, repo: &str, since: Tid, cursor: Option<&str>) -> TResult<OpsPage> {
        let mut r = request("listRepoOps", space);
        put(&mut r, "repo", Some(repo.to_owned()));
        put(&mut r, "since", Some(since.to_string()));
        put(&mut r, "cursor", cursor.map(str::to_owned));
        self.ask(r, |j| json::ops_page(json::required(j)?)).await
    }

    async fn get_record(&mut self, space: &SpaceRef, repo: &str, path: &RecordPath) -> TResult<Option<(Cid, Value)>> {
        let mut r = request("getRecord", space);
        put(&mut r, "repo", Some(repo.to_owned()));
        r.insert("path".into(), json::path_json(path));
        self.ask(r, json::record).await
    }

    async fn get_snapshot(&mut self, space: &SpaceRef, repo: &str) -> TResult<Snapshot> {
        let mut r = request("getSnapshot", space);
        put(&mut r, "repo", Some(repo.to_owned()));
        self.ask(r, |j| json::snapshot(json::required(j)?)).await
    }

    async fn apply_writes(&mut self, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk> {
        let mut r = request("applyWrites", space);
        r.insert("writes".into(), json::writes_json(writes));
        self.ask(r, json::write_ok).await
    }
}

/// A waker that does nothing: the app, not a waker, says when to poll again.
fn noop_waker() -> Waker {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| RawWaker::new(std::ptr::null(), &VTABLE), |_| {}, |_| {}, |_| {});
    // SAFETY: the vtable's functions ignore the data pointer.
    unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
}

pub(crate) fn syncing() -> Failure {
    Failure::new("InvalidState", "Syncing", "a sync of this device is already running")
}

pub(crate) fn start(inner: &mut Inner, space: &str, now_micros: u64) -> Outcome {
    if inner.sync.is_some() {
        return Err(syncing());
    }
    let space = json::space(space).map_err(Failure::argument)?;
    let engine = inner.engine.clone();
    let slot = Rc::new(RefCell::new(Slot::default()));
    let mut pump = Pump(slot.clone());
    let future: SyncFuture = Box::pin(async move {
        let (pull, flush) = sync::sync_space(&engine, &mut pump, &space, now_micros).await?;
        let d = engine.borrow();
        Ok(json::report_json(&d, &space, &pull, &flush))
    });
    inner.sync = Some(Running { future, slot });
    step(inner)
}

pub(crate) fn resume(inner: &mut Inner, reply: Result<J, String>) -> Outcome {
    let Some(running) = inner.sync.as_mut() else {
        return Err(Failure::new("InvalidState", "NotSyncing", "no sync of this device is running"));
    };
    running.slot.borrow_mut().answer = Some(reply);
    step(inner)
}

/// Runs the sync to its next request, or to its end.
fn step(inner: &mut Inner) -> Outcome {
    let Some(running) = inner.sync.as_mut() else {
        return Err(Failure::new("InvalidState", "NotSyncing", "no sync of this device is running"));
    };
    let waker = noop_waker();
    let polled = running.future.as_mut().poll(&mut Context::from_waker(&waker));
    let request = running.slot.borrow_mut().request.take();
    match polled {
        Poll::Pending => match request {
            Some(r) => Ok(j!({ "request": r })),
            None => {
                // Only the transport makes the sync wait, and it always
                // leaves a request: this is a bug.
                inner.sync = None;
                Err(Failure::new("SyncFailure", "Protocol", "the sync waited without asking for anything"))
            }
        },
        Poll::Ready(done) => {
            inner.sync = None;
            match done {
                Ok(report) => Ok(j!({ "report": report })),
                Err(e) => Err(Failure::new("SyncFailure", e.name(), e.to_string())),
            }
        }
    }
}
