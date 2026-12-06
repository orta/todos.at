//! The attodo sync engine for JavaScript: [`attodo_sync`] compiled to
//! WebAssembly and published to npm as `attodo-sync`. There is one engine;
//! this is how JavaScript apps use it.
//!
//! - `Device`: a device's replica of the user's spaces, the to-do
//!   operations every app shares ([`attodo_sync::todos`]), saving and
//!   loading ([`attodo_sync::persist`]), and `syncSpace`, which syncs one
//!   space through a transport the app writes (its hosts, OAuth and space
//!   credentials are the app's business).
//! - `SimNetwork`: the in-memory network the engine's own tests run on
//!   ([`attodo_sync::sim`]), for demos and an app's tests. Its clients go
//!   through the same JavaScript boundary as a real transport.
//!
//! Everything crosses as plain JSON ([`attodo_json`], which the C library
//! `attodo-ffi` shares). Edits apply at once, also
//! while a sync waits on the network: the engine holds the device only
//! between its awaits ([`attodo_sync::sync`]). One sync per device runs at
//! a time; a second is refused.

mod js_transport;

/// The JSON shapes, shared with the C library.
pub use attodo_json as json;

use attodo_sync::device::{Device, EditError, SyncError};
use attodo_sync::sim;
use attodo_sync::sync::{self, block_on};
use attodo_sync::tid::Tid;
use attodo_sync::todos::new_id;
use attodo_sync::transport::Transport;
use attodo_sync::views::ObjectRef;
use js_sys::{Promise, Reflect};
use js_transport::{from_js, to_js, JsTransport};
use serde_json::Value as J;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
/** Where a new to-do goes, or when to do one (SPEC §6.1). In a shared list, `inbox` means `anytime`. */
export type When = 'inbox' | 'today' | 'evening' | 'tomorrow' | 'anytime' | 'someday'
export type SpaceKind = 'personal' | 'shared'
/** A record value in the data model's JSON form (`$link`, `$bytes`), as `@atproto/lex-json` reads and writes it. */
export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue | undefined }

/** A to-do or project. `space` is a space reference (`at:space/…`), `collection` an NSID. */
export type ObjectRef = { space: string; collection: string; id: string }
/** An object in a list, with the date (`YYYY-MM-DD`) that placed it there, if any. */
export type Listed = { object: ObjectRef; date?: string }
/** The lists of SPEC §6. `today` includes `evening`. */
export type Lists = {
  inbox: Listed[]; today: Listed[]; evening: Listed[]; upcoming: Listed[]
  anytime: Listed[]; someday: Listed[]; logbook: Listed[]; trash: Listed[]
}
/** What a list shows for one to-do or project. */
export type Row = {
  object: ObjectRef
  title: string
  notes?: string
  /** `open`, `completed` or `canceled`. */
  state: string
  /** The date that placed it in the list, or else its scheduled date. */
  date?: string
  deadline?: string
  evening: boolean
  trashed: boolean
  /** Its project's title. */
  project?: string
  /** The list's title, for a to-do in a shared list. */
  spaceTitle?: string
}
/** A space this device syncs. `readOnly`: the user lost access; what was synced is kept. */
export type SpaceInfo = { space: string; kind: SpaceKind; title: string; readOnly: boolean }

/** A problem: a stable name (`Transport:Network`, `AccessLost:SpaceDeleted`, `Pull:Gap`…) and a description. */
export type Problem = { name: string; message: string }
/** What one `syncSpace` did. Nothing in it needs handling: it's for showing. */
export type SyncReport = {
  pull: {
    pulled: string[]
    /** Repos re-read from a verified snapshot, and why. */
    resynced: { repo: string; reason: Problem }[]
    /** Repos that couldn't be read this time. */
    failed: { repo: string; error: Problem }[]
  }
  flush: {
    written: number
    /** Writes the host refused (§8.5): dropped, and kept on the device for the user to see. */
    rejected: { path: RecordPath; error: string; title?: string }[]
    /** Records too large to write: they stay unsent. */
    oversized: RecordPath[]
    /** Background writes held back to keep the rate-limit reserve for edits. */
    deferred: number
    /** Why the flush stopped early, if it did. Unsent changes go next time. */
    stopped?: Problem
  }
}

export type RecordPath = { collection: string; rkey: string }
export type TransportError =
  /** No response: the request may or may not have been applied. */
  | { kind: 'network'; message: string }
  /** A 5xx response, or one that doesn't parse or verify. */
  | { kind: 'server'; status: number; message: string }
  /** A 429: wait at least this long. */
  | { kind: 'rateLimited'; retryAfterMs: number }
  /** Any other XRPC error, by name (`RecordNotFound`, `InvalidRecord`, `SpaceDeleted`…). */
  | { kind: 'xrpc'; status: number; error: string; message: string }
export type Result<T> = { ok: true; value: T } | { ok: false; error: TransportError }
/** An entry of `listWriters`; `repoRev` is absent for `repoRemoved`. TIDs are strings. */
export type WriterEntry = { repo: string; spaceRev: string; repoRev?: string }
export type WritersPage = { entries: WriterEntry[]; cursor?: string }
/** `com.atproto.space.defs#commit`, in its JSON form. */
export type Commit = { ver: number; repo: string; space: string; rev: string; data: { $bytes: string } }
/** `com.atproto.space.listRepoOps#opEntry`. CIDs are strings. */
export type OpEntry = { rev: string; path: RecordPath; cid?: string; prev?: string; value?: JsonValue }
export type OpsPage = { ops: OpEntry[]; commit: Commit; cursor?: string }
/** Every record of a repo, and the commit they should match. */
export type Snapshot = { commit: Commit; records: { path: RecordPath; cid: string; value: JsonValue }[] }
export type Write =
  | { action: 'create' | 'update'; path: RecordPath; value: JsonValue }
  | { action: 'delete'; path: RecordPath }
/** `RateLimit-*` headers; `resetMs` is epoch milliseconds. */
export type RateLimit = { limit: number; remaining: number; resetMs: number }
export type WriteOk = { rateLimit?: RateLimit }

/**
 * The hosts, as the engine calls them (SPEC §8.2). An app implements this
 * over its atproto client: it routes each call to the right host and
 * handles OAuth, space credentials, request signatures and response MACs.
 * Answer with a `Result`; a method that throws counts as a network error.
 */
export interface Transport {
  /** `listWriters` at the space host. `since` is a space revision. */
  listWriters(space: string, since: string | undefined, cursor: string | undefined): Result<WritersPage> | Promise<Result<WritersPage>>
  /** `listRepoOps` at the writer's PDS, its commit's MAC already checked. */
  listRepoOps(space: string, repo: string, since: string, cursor: string | undefined): Result<OpsPage> | Promise<Result<OpsPage>>
  /** `getRecord`: `value` absent for `RecordNotFound`. */
  getRecord(space: string, repo: string, path: RecordPath): Result<{ cid: string; value: JsonValue } | undefined> | Promise<Result<{ cid: string; value: JsonValue } | undefined>>
  /** A full copy of a repo (`getRepo`, or `listRecords` with `getLatestCommit`). */
  getSnapshot(space: string, repo: string): Result<Snapshot> | Promise<Result<Snapshot>>
  /** `applyWrites` to the user's own repo, as one atomic batch. */
  applyWrites(space: string, writes: Write[]): Result<WriteOk> | Promise<Result<WriteOk>>
}

export type SavedOwnState = { record: JsonValue } | { exact: JsonValue } | 'delete'
export type SavedWriter = {
  status: 'active' | { removed: { adoptAfterMs: number } }
  listedRev?: string
  /** The last verified commit: its rev, and the LtHash state (base64). */
  head?: { rev: string; state: string }
  /** By `collection/rkey`. */
  records: { [path: string]: { cid: string; value: JsonValue } }
  inactive?: string
}
/** A saved device (`Device.toJson`): plain JSON, to store as it is. */
export type DeviceJson = {
  format: 1
  me: string
  clockId: number
  /** A u64, in decimal. */
  seed: string
  budget: { blockedUntilMs: number; last?: RateLimit }
  spaces: {
    space: string
    kind: SpaceKind
    spaceRev?: string
    access: 'readWrite' | { lost: { reason: string; retryAtMs: number } }
    unlisted: boolean
    writers: { [did: string]: SavedWriter }
    own: { [path: string]: { state: SavedOwnState; userEdit: boolean } }
    rejected: { [path: string]: { state: SavedOwnState; error: string } }
  }[]
}

/** Thrown by an edit the engine refuses. `code`: `ReadOnly`, `NotFound`, `Deleted`, `TooLarge`, `InvalidValue`, `UnknownSpace`… */
export interface EditFailure extends Error { name: 'EditFailure'; code: string }
/** How `syncSpace` rejects when it can't sync the space at all. `code` is a `Problem` name. */
export interface SyncFailure extends Error { name: 'SyncFailure'; code: string }
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(s: &str);
}

/// A panic is a bug in the engine: say where, before the module traps.
fn report_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::panic::set_hook(Box::new(|info| console_error(&format!("attodo-sync panicked: {info}")))));
}

fn failure(name: &str, code: &str, message: &str) -> JsValue {
    let e = js_sys::Error::new(message);
    e.set_name(name);
    let _ = Reflect::set(&e, &JsValue::from_str("code"), &JsValue::from_str(code));
    e.into()
}

fn edit_failure(e: EditError) -> JsValue {
    failure("EditFailure", e.name(), &e.to_string())
}

fn sync_failure(e: &SyncError) -> JsValue {
    failure("SyncFailure", &e.name(), &e.to_string())
}

fn type_error(m: impl AsRef<str>) -> JsValue {
    js_sys::TypeError::new(m.as_ref()).into()
}

fn busy() -> JsValue {
    js_sys::Error::new("the device is in use").into()
}

/// Epoch microseconds, as JavaScript holds them: a double, exact below 2^53.
fn micros(now: f64) -> Result<u64, JsValue> {
    if now.is_finite() && (0.0..=9_007_199_254_740_991.0).contains(&now) {
        Ok(now.floor() as u64)
    } else {
        Err(type_error(format!("invalid time: {now}")))
    }
}

fn arg<T>(r: json::R<T>) -> Result<T, JsValue> {
    r.map_err(type_error)
}

fn object_ref(v: &JsValue) -> Result<ObjectRef, JsValue> {
    arg(from_js(v).and_then(|j| json::object_ref(&j)))
}

/// Clears the flag when the sync ends, however it ends.
struct Running(Rc<Cell<bool>>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// One device's replica of the user's spaces.
#[wasm_bindgen(js_name = Device)]
pub struct JsDevice {
    engine: Rc<RefCell<Device>>,
    last_id: Cell<Option<Tid>>,
    syncing: Rc<Cell<bool>>,
}

impl JsDevice {
    fn wrap(d: Device) -> JsDevice {
        report_panics();
        JsDevice { engine: Rc::new(RefCell::new(d)), last_id: Cell::new(None), syncing: Rc::new(Cell::new(false)) }
    }

    fn read<T>(&self, f: impl FnOnce(&Device) -> T) -> Result<T, JsValue> {
        let d = self.engine.try_borrow().map_err(|_| busy())?;
        Ok(f(&d))
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Device) -> Result<T, EditError>) -> Result<T, JsValue> {
        let mut d = self.engine.try_borrow_mut().map_err(|_| busy())?;
        f(&mut d).map_err(edit_failure)
    }

    fn read_json(&self, f: impl FnOnce(&Device) -> J) -> Result<JsValue, JsValue> {
        self.read(|d| to_js(&f(d)))
    }
}

#[wasm_bindgen(js_class = Device)]
impl JsDevice {
    /// A new device for the account `me`. `clockId` (0–1023) is this
    /// install's TID clock id, chosen at random once; `seed` seeds the
    /// jitter of its retries.
    #[wasm_bindgen(constructor)]
    pub fn new(me: &str, #[wasm_bindgen(js_name = clockId)] clock_id: u16, seed: u64) -> Result<JsDevice, JsValue> {
        if clock_id >= 1024 {
            return Err(type_error(format!("clockId must be below 1024: {clock_id}")));
        }
        Ok(JsDevice::wrap(Device::new(me, clock_id, seed)))
    }

    /// A device `toJson` saved. Throws on anything that doesn't read back
    /// exactly, rather than half-loading it.
    #[wasm_bindgen(js_name = fromJson)]
    pub fn from_json(#[wasm_bindgen(unchecked_param_type = "DeviceJson")] saved: JsValue) -> Result<JsDevice, JsValue> {
        let j = arg(from_js(&saved))?;
        Device::from_json(&j).map(JsDevice::wrap).map_err(|e| js_sys::Error::new(&e.to_string()).into())
    }

    /// The device's state, to keep between runs.
    #[wasm_bindgen(js_name = toJson, unchecked_return_type = "DeviceJson")]
    pub fn to_json(&self) -> Result<JsValue, JsValue> {
        self.read_json(Device::to_json)
    }

    /// The account's DID.
    #[wasm_bindgen(getter)]
    pub fn me(&self) -> Result<String, JsValue> {
        self.read(|d| d.me().to_owned())
    }

    #[wasm_bindgen(getter, js_name = clockId)]
    pub fn clock_id(&self) -> Result<u16, JsValue> {
        self.read(|d| d.clock_id)
    }

    /// Whether a `syncSpace` is running.
    #[wasm_bindgen(getter)]
    pub fn syncing(&self) -> bool {
        self.syncing.get()
    }

    /// Starts syncing a space; nothing if it's already synced.
    #[wasm_bindgen(js_name = addSpace)]
    pub fn add_space(&self, space: &str, #[wasm_bindgen(unchecked_param_type = "SpaceKind")] kind: &str) -> Result<(), JsValue> {
        let (space, kind) = (arg(json::space(space))?, arg(json::space_kind(kind))?);
        self.edit(|d| {
            d.add_space(&space, kind);
            Ok(())
        })
    }

    #[wasm_bindgen(js_name = personalSpace)]
    pub fn personal_space(&self) -> Result<Option<String>, JsValue> {
        self.read(|d| d.personal_space().map(|s| s.to_string()))
    }

    /// Every space this device syncs.
    #[wasm_bindgen(unchecked_return_type = "SpaceInfo[]")]
    pub fn spaces(&self) -> Result<JsValue, JsValue> {
        self.read_json(|d| J::Array(d.spaces().iter().map(json::space_info_json).collect()))
    }

    /// "Personal", a shared list's title, or else its key.
    #[wasm_bindgen(js_name = spaceTitle)]
    pub fn space_title(&self, space: &str) -> Result<String, JsValue> {
        let space = arg(json::space(space))?;
        self.read(|d| d.space_title(&space))
    }

    /// How many of the user's records have changes not yet on the hosts.
    pub fn pending(&self) -> Result<u32, JsValue> {
        self.read(|d| u32::try_from(d.pending()).unwrap_or(u32::MAX))
    }

    /// The lists (SPEC §6) on `today` (`YYYY-MM-DD`, the user's local date).
    #[wasm_bindgen(unchecked_return_type = "Lists")]
    pub fn lists(&self, today: &str) -> Result<JsValue, JsValue> {
        let today = arg(json::date(today))?;
        self.read_json(|d| json::lists_json(&d.lists(today)))
    }

    /// Every active to-do and project of one space, projects first, each in
    /// its order: a shared list's own list.
    #[wasm_bindgen(js_name = spaceList, unchecked_return_type = "Listed[]")]
    pub fn space_list(&self, space: &str) -> Result<JsValue, JsValue> {
        let space = arg(json::space(space))?;
        self.read_json(|d| json::listed_all_json(&d.space_list(&space)))
    }

    /// What a list shows for each of `listed`.
    #[wasm_bindgen(unchecked_return_type = "Row[]")]
    pub fn rows(&self, #[wasm_bindgen(unchecked_param_type = "Listed[]")] listed: JsValue, today: &str) -> Result<JsValue, JsValue> {
        let listed = arg(from_js(&listed).and_then(|j| json::listed(&j)))?;
        let today = arg(json::date(today))?;
        self.read_json(|d| J::Array(d.rows(&listed, today).iter().map(json::row_json).collect()))
    }

    /// Adds a to-do, with a fresh id from this device's clock.
    #[wasm_bindgen(js_name = addTodo, unchecked_return_type = "ObjectRef")]
    pub fn add_todo(
        &self,
        space: &str,
        title: &str,
        #[wasm_bindgen(unchecked_param_type = "When")] when: &str,
        today: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<JsValue, JsValue> {
        let (space, when, today, now) = (arg(json::space(space))?, arg(json::when(when))?, arg(json::date(today))?, micros(now_micros)?);
        let mut last = self.last_id.get();
        let made = self.edit(|d| {
            let id = new_id(&mut last, now, d.clock_id)?;
            d.add_todo(&space, &id, title, when, today, now)
        });
        self.last_id.set(last);
        Ok(to_js(&json::object_ref_json(&made?)))
    }

    #[wasm_bindgen(js_name = setTitle)]
    pub fn set_title(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue, title: &str, #[wasm_bindgen(js_name = nowMicros)] now_micros: f64) -> Result<(), JsValue> {
        let (o, now) = (object_ref(&object)?, micros(now_micros)?);
        self.edit(|d| d.set_title(&o, title, now))
    }

    /// Sets the notes; empty notes clear them.
    #[wasm_bindgen(js_name = setNotes)]
    pub fn set_notes(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue, notes: &str, #[wasm_bindgen(js_name = nowMicros)] now_micros: f64) -> Result<(), JsValue> {
        let (o, now) = (object_ref(&object)?, micros(now_micros)?);
        self.edit(|d| d.set_notes(&o, notes, now))
    }

    /// Completes an open to-do, or reopens a closed one.
    #[wasm_bindgen(js_name = toggleDone)]
    pub fn toggle_done(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue, #[wasm_bindgen(js_name = nowMicros)] now_micros: f64) -> Result<(), JsValue> {
        let (o, now) = (object_ref(&object)?, micros(now_micros)?);
        self.edit(|d| d.toggle_done(&o, now))
    }

    /// When to do something: its own schedule in the personal space; in a
    /// shared list, the user's plan for it, which the others don't see.
    pub fn schedule(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        #[wasm_bindgen(unchecked_param_type = "When")] when: &str,
        today: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        let (o, when, today, now) = (object_ref(&object)?, arg(json::when(when))?, arg(json::date(today))?, micros(now_micros)?);
        self.edit(|d| d.schedule(&o, when, today, now))
    }

    /// Moves to the Trash, or (`trashed: false`) puts back.
    pub fn trash(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue, trashed: bool, #[wasm_bindgen(js_name = nowMicros)] now_micros: f64) -> Result<(), JsValue> {
        let (o, now) = (object_ref(&object)?, micros(now_micros)?);
        self.edit(|d| d.trash(&o, trashed, now))
    }

    /// Deletes for good: every app stops showing it.
    #[wasm_bindgen(js_name = deleteForever)]
    pub fn delete_forever(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue, #[wasm_bindgen(js_name = nowMicros)] now_micros: f64) -> Result<(), JsValue> {
        let (o, now) = (object_ref(&object)?, micros(now_micros)?);
        self.edit(|d| d.delete_forever(&o, now))
    }

    /// Syncs one space: pulls every writer, then sends the user's changes.
    /// Rejects with a `SyncFailure` only if the space couldn't be synced at
    /// all; problems with single repos or writes are in the report. Edits
    /// made meanwhile apply at once and are kept.
    #[wasm_bindgen(js_name = syncSpace, unchecked_return_type = "Promise<SyncReport>")]
    pub fn sync_space(
        &self,
        #[wasm_bindgen(unchecked_param_type = "Transport")] transport: JsValue,
        space: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Promise {
        let started = (|| {
            let space = arg(json::space(space))?;
            let now = micros(now_micros)?;
            if self.syncing.replace(true) {
                return Err(JsValue::from(js_sys::Error::new("a sync of this device is already running")));
            }
            Ok((space, now, Running(self.syncing.clone())))
        })();
        let engine = self.engine.clone();
        future_to_promise(async move {
            let (space, now, _running) = started?;
            let mut t = JsTransport(transport);
            match sync::sync_space(&engine, &mut t, &space, now).await {
                Ok((pull, flush)) => {
                    let d = engine.try_borrow().map_err(|_| busy())?;
                    Ok(to_js(&json::report_json(&d, &space, &pull, &flush)))
                }
                Err(e) => Err(sync_failure(&e)),
            }
        })
    }
}

/// An in-memory atproto network: a PDS per account and a space host,
/// behaving as the reference implementations do. For demos and tests.
#[wasm_bindgen(js_name = SimNetwork)]
pub struct JsSimNetwork {
    net: Rc<RefCell<sim::SimNetwork>>,
}

#[wasm_bindgen(js_class = SimNetwork)]
impl JsSimNetwork {
    #[allow(clippy::new_without_default)]
    #[wasm_bindgen(constructor)]
    pub fn new() -> JsSimNetwork {
        report_panics();
        JsSimNetwork { net: Rc::new(RefCell::new(sim::SimNetwork::new())) }
    }

    /// A space; `writers` and `readers` are the DIDs allowed (omitted:
    /// anyone, as for a personal space, which only its owner writes).
    #[wasm_bindgen(js_name = createSpace)]
    pub fn create_space(&self, space: &str, writers: Option<Vec<String>>, readers: Option<Vec<String>>) -> Result<(), JsValue> {
        let space = arg(json::space(space))?;
        let writers: Option<Vec<&str>> = writers.as_ref().map(|v| v.iter().map(String::as_str).collect());
        let readers: Option<Vec<&str>> = readers.as_ref().map(|v| v.iter().map(String::as_str).collect());
        self.net.borrow_mut().create_space(&space, writers.as_deref(), readers.as_deref());
        Ok(())
    }

    /// Takes `did` out of the space's writers.
    #[wasm_bindgen(js_name = removeWriter)]
    pub fn remove_writer(&self, space: &str, did: &str) -> Result<(), JsValue> {
        let space = arg(json::space(space))?;
        self.net.borrow_mut().remove_writer(&space, did);
        Ok(())
    }

    /// Lets `did` write to the space again.
    #[wasm_bindgen(js_name = allowWriter)]
    pub fn allow_writer(&self, space: &str, did: &str) -> Result<(), JsValue> {
        let space = arg(json::space(space))?;
        self.net.borrow_mut().allow_writer(&space, did);
        Ok(())
    }

    /// Fails a call `did` makes with `error`, unapplied: the next one, or
    /// the one after `skip` more have gone through.
    pub fn fail(&self, did: &str, #[wasm_bindgen(unchecked_param_type = "TransportError")] error: JsValue, skip: Option<u8>) -> Result<(), JsValue> {
        let error = arg(from_js(&error).and_then(|j| json::transport_error(&j)))?;
        self.net.borrow_mut().faults.push_back(sim::Fault::Fail { did: did.to_owned(), skip: skip.unwrap_or(0), error });
        Ok(())
    }

    /// Applies the next `applyWrites` by `did`, but loses its response.
    #[wasm_bindgen(js_name = loseResponse)]
    pub fn lose_response(&self, did: &str) {
        self.net.borrow_mut().faults.push_back(sim::Fault::LoseResponse { did: did.to_owned() });
    }

    /// A transport for the account `did`.
    pub fn client(&self, did: &str) -> SimTransport {
        SimTransport { net: self.net.clone(), did: did.to_owned() }
    }
}

/// One account's view of a `SimNetwork`: a `Transport`. It answers through
/// the same JSON boundary a real transport does.
#[wasm_bindgen]
pub struct SimTransport {
    net: Rc<RefCell<sim::SimNetwork>>,
    did: String,
}

fn answered(j: J) -> Promise {
    Promise::resolve(&to_js(&j))
}

#[wasm_bindgen]
impl SimTransport {
    #[wasm_bindgen(js_name = listWriters, unchecked_return_type = "Promise<Result<WritersPage>>")]
    pub fn list_writers(&self, space: &str, since: Option<String>, cursor: Option<String>) -> Result<Promise, JsValue> {
        let space = arg(json::space(space))?;
        let since = arg(since.map(|s| json::tid(&s, "since")).transpose())?;
        let mut net = self.net.borrow_mut();
        let r = block_on(Transport::list_writers(&mut net.client(&self.did), &space, since, cursor.as_deref()));
        Ok(answered(json::result_json(&r, json::writers_page_json)))
    }

    #[wasm_bindgen(js_name = listRepoOps, unchecked_return_type = "Promise<Result<OpsPage>>")]
    pub fn list_repo_ops(&self, space: &str, repo: &str, since: &str, cursor: Option<String>) -> Result<Promise, JsValue> {
        let (space, since) = (arg(json::space(space))?, arg(json::tid(since, "since"))?);
        let mut net = self.net.borrow_mut();
        let r = block_on(Transport::list_repo_ops(&mut net.client(&self.did), &space, repo, since, cursor.as_deref()));
        Ok(answered(json::result_json(&r, json::ops_page_json)))
    }

    #[wasm_bindgen(js_name = getRecord, unchecked_return_type = "Promise<Result<{ cid: string; value: JsonValue } | undefined>>")]
    pub fn get_record(&self, space: &str, repo: &str, #[wasm_bindgen(unchecked_param_type = "RecordPath")] path: JsValue) -> Result<Promise, JsValue> {
        let space = arg(json::space(space))?;
        let path = arg(from_js(&path).and_then(|j| json::path(&j)))?;
        let mut net = self.net.borrow_mut();
        let r = block_on(Transport::get_record(&mut net.client(&self.did), &space, repo, &path));
        Ok(answered(json::result_json(&r, json::record_json)))
    }

    #[wasm_bindgen(js_name = getSnapshot, unchecked_return_type = "Promise<Result<Snapshot>>")]
    pub fn get_snapshot(&self, space: &str, repo: &str) -> Result<Promise, JsValue> {
        let space = arg(json::space(space))?;
        let mut net = self.net.borrow_mut();
        let r = block_on(Transport::get_snapshot(&mut net.client(&self.did), &space, repo));
        Ok(answered(json::result_json(&r, json::snapshot_json)))
    }

    #[wasm_bindgen(js_name = applyWrites, unchecked_return_type = "Promise<Result<WriteOk>>")]
    pub fn apply_writes(&self, space: &str, #[wasm_bindgen(unchecked_param_type = "Write[]")] writes: JsValue) -> Result<Promise, JsValue> {
        let space = arg(json::space(space))?;
        let writes = arg(from_js(&writes).and_then(|j| json::writes(&j)))?;
        let mut net = self.net.borrow_mut();
        let r = block_on(Transport::apply_writes(&mut net.client(&self.did), &space, &writes));
        Ok(answered(json::result_json(&r, json::write_ok_json)))
    }
}
