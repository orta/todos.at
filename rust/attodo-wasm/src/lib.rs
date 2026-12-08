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

use attodo_sync::device::{Device, SyncError};
use attodo_sync::sim;
use attodo_sync::sync::{self, block_on};
use attodo_sync::tid::Tid;
use attodo_sync::transport::Transport;
use js_sys::{Promise, Reflect};
use js_transport::{from_js, to_js, JsTransport};
use json::CallError;
use serde_json::{json as j, Value as J};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
/** Where a new to-do goes, or when to do one (SPEC §6.1). In a shared list, `inbox` means `anytime`. */
export type When = 'inbox' | 'today' | 'evening' | 'tomorrow' | 'anytime' | 'someday'
export type TodoState = 'open' | 'completed' | 'canceled'
export type SpaceKind = 'personal' | 'shared'
/** A record value in the data model's JSON form (`$link`, `$bytes`), as `@atproto/lex-json` reads and writes it. */
export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue | undefined }

/** The collections of objects (SPEC §4). */
export type ObjectCollection =
  | 'at.todos.area' | 'at.todos.project' | 'at.todos.heading'
  | 'at.todos.item' | 'at.todos.checklistItem' | 'at.todos.tag'
/** A to-do, a project or another object. `space` is a space reference (`at:space/…`), `collection` an `ObjectCollection`. */
export type ObjectRef = { space: string; collection: string; id: string }
/**
 * An object's or a plan's registers, as its record holds them (SPEC §4).
 * `ext` holds app extensions by NSID (§4.10): check one against its lexicon
 * before using it, since any app can write it. Numbers are integers.
 */
export type Fields = { [register: string]: JsonValue | undefined; ext?: { [nsid: string]: JsonValue | undefined } }
/**
 * Where an object is, as ids in its space. References that don't hold (a
 * project that doesn't exist, a heading of another project) are left out,
 * which `fields.placement` doesn't do (SPEC §5.8).
 */
export type Place = {
  /** Its area; for a to-do in a project, the project's. */
  area?: string
  project?: string
  heading?: string
  /** A checklist item's to-do. */
  item?: string
  /** A tag's parent. */
  parent?: string
}
/** An object, merged from every member's copy. A register nobody has set isn't in `fields`. */
export type ObjectInfo = {
  object: ObjectRef
  createdAt: string
  fields: Fields
  place: Place
  /** Trashed, or in something that is. */
  trashed: boolean
  /** For a to-do or a project: open, and not in anything trashed, closed or archived (SPEC §6.3). */
  active: boolean
}
/** What a plan is about (SPEC §4.9): an object, or a whole space. */
export type PlanSubject = ObjectRef | { space: string }
/** An object in a list, with the date (`YYYY-MM-DD`) that placed it there, if any. */
export type Listed = { object: ObjectRef; date?: string }
/**
 * The lists of SPEC §6. `today` includes `evening`. `upcoming` has each
 * repeat template once, with the date of its next occurrence.
 */
export type Lists = {
  inbox: Listed[]; today: Listed[]; evening: Listed[]; upcoming: Listed[]
  anytime: Listed[]; someday: Listed[]; logbook: Listed[]; trash: Listed[]
}
/** What a list shows for one to-do or project. */
export type Row = {
  object: ObjectRef
  title: string
  notes?: string
  /** A `TodoState`, or one a later version of the spec adds. */
  state: string
  /** The date that placed it in the list, or else its scheduled date. */
  date?: string
  deadline?: string
  evening: boolean
  trashed: boolean
  /** Its project's title. */
  project?: string
  /** Its area's title, or its project's area's. */
  area?: string
  /** The titles of its tags, then of those the user's plan adds. */
  tags: string[]
  /** DIDs. */
  assignees: string[]
  /** The user's reminder: `HH:MM`, on `date`. */
  reminder?: string
  /** A repeat template (SPEC §7), which can't be completed or scheduled: its instances can. */
  repeats: boolean
  /** The list's title, for a to-do in a shared list. */
  spaceTitle?: string
}
/** A space this device syncs. */
export type SpaceInfo = {
  space: string
  kind: SpaceKind
  title: string
  /** The user lost access; what was synced is kept. */
  readOnly: boolean
  /** A shared list the user added to their apps (`joinList`). */
  joined: boolean
  /** The space host dropped the user from its writers, so the others don't see their changes. Their next write puts them back, if they may write. */
  unlisted: boolean
}
/** A write the host refused (SPEC §8.5), and the title of what it was. */
export type RejectedWrite = { path: RecordPath; error: string; title?: string }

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
    /** Writes the host refused: dropped, and kept for the user to see (`Device.rejected`). */
    rejected: RejectedWrite[]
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

/** Thrown by an edit the engine refuses. `code`: `ReadOnly`, `NotFound`, `Deleted`, `TooLarge`, `InvalidValue`, `UnknownSpace`, `Template`, `Unsent`… */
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

fn sync_failure(e: &SyncError) -> JsValue {
    failure("SyncFailure", &e.name(), &e.to_string())
}

fn type_error(m: impl AsRef<str>) -> JsValue {
    js_sys::TypeError::new(m.as_ref()).into()
}

fn busy() -> JsValue {
    js_sys::Error::new("the device is in use").into()
}

fn running() -> JsValue {
    js_sys::Error::new("a sync of this device is already running").into()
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

/// The user's offset from UTC, east positive: as given, or this system's.
fn utc_offset(minutes: Option<f64>) -> f64 {
    minutes.unwrap_or_else(|| -js_sys::Date::new_0().get_timezone_offset())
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

    /// Calls one of the methods every binding shares.
    fn call(&self, method: &str, args: J) -> Result<JsValue, JsValue> {
        let mut d = self.engine.try_borrow_mut().map_err(|_| busy())?;
        let mut last = self.last_id.get();
        let out = json::call(&mut d, &mut last, method, &args);
        self.last_id.set(last);
        match out {
            Ok(J::Null) => Ok(JsValue::UNDEFINED),
            Ok(v) => Ok(to_js(&v)),
            Err(CallError::Argument(m)) => Err(type_error(m)),
            Err(CallError::Edit(e)) => Err(failure("EditFailure", e.name(), &e.to_string())),
        }
    }

    /// Calls one that returns nothing.
    fn run(&self, method: &str, args: J) -> Result<(), JsValue> {
        self.call(method, args).map(drop)
    }
}

/// A JavaScript argument, as JSON.
fn js(v: &JsValue) -> Result<J, JsValue> {
    arg(from_js(v))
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
        self.read(|d| to_js(&d.to_json()))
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

    // ------------------------------------------------------------------ spaces

    /// Starts syncing a space; nothing if it's already synced.
    #[wasm_bindgen(js_name = addSpace)]
    pub fn add_space(&self, space: &str, #[wasm_bindgen(unchecked_param_type = "SpaceKind")] kind: &str) -> Result<(), JsValue> {
        self.run("addSpace", j!({ "space": space, "kind": kind }))
    }

    /// Stops syncing a space and forgets its records, once the user has left
    /// it, say. Refused (`Unsent`) while it has changes that were never sent,
    /// unless `discard`, and while a sync is running.
    #[wasm_bindgen(js_name = removeSpace)]
    pub fn remove_space(&self, space: &str, discard: Option<bool>) -> Result<(), JsValue> {
        if self.syncing.get() {
            return Err(running());
        }
        self.run("removeSpace", j!({ "space": space, "discard": discard }))
    }

    #[wasm_bindgen(js_name = personalSpace)]
    pub fn personal_space(&self) -> Result<Option<String>, JsValue> {
        self.read(|d| d.personal_space().map(|s| s.to_string()))
    }

    /// Every space this device syncs.
    #[wasm_bindgen(unchecked_return_type = "SpaceInfo[]")]
    pub fn spaces(&self) -> Result<JsValue, JsValue> {
        self.call("spaces", J::Null)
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

    /// Adds a shared list to the user's apps (SPEC §3.3), so that each of
    /// them finds it. Add it to the device first.
    #[wasm_bindgen(js_name = joinList)]
    pub fn join_list(&self, space: &str, #[wasm_bindgen(js_name = nowMicros)] now_micros: f64) -> Result<(), JsValue> {
        self.run("joinList", j!({ "space": space, "nowMicros": now_micros }))
    }

    /// Takes a shared list out of the user's apps. Sync it once more, then
    /// `removeSpace`. What the user wrote there stays.
    #[wasm_bindgen(js_name = leaveList)]
    pub fn leave_list(&self, space: &str) -> Result<(), JsValue> {
        self.run("leaveList", j!({ "space": space }))
    }

    /// Keeps what `did` wrote to a shared list, by copying it into the user's
    /// own records (SPEC §5.7). Call it, and sync, before removing them from
    /// the group. Returns how many records changed.
    #[wasm_bindgen(js_name = adoptNow)]
    pub fn adopt_now(&self, space: &str, did: &str) -> Result<u32, JsValue> {
        let n = self.call("adoptNow", j!({ "space": space, "did": did }))?;
        Ok(n.as_f64().unwrap_or(0.0) as u32)
    }

    /// The user's writes to a space that its host refused, the latest for
    /// each record, until `dismissRejected`.
    #[wasm_bindgen(unchecked_return_type = "RejectedWrite[]")]
    pub fn rejected(&self, space: &str) -> Result<JsValue, JsValue> {
        self.call("rejected", j!({ "space": space }))
    }

    /// Forgets a refused write, or without `path` all of the space's.
    #[wasm_bindgen(js_name = dismissRejected)]
    pub fn dismiss_rejected(&self, space: &str, #[wasm_bindgen(unchecked_optional_param_type = "RecordPath")] path: JsValue) -> Result<(), JsValue> {
        self.run("dismissRejected", j!({ "space": space, "path": js(&path)? }))
    }

    // ------------------------------------------------------------------ reading

    /// The lists (SPEC §6) on `today` (`YYYY-MM-DD`, the user's local date).
    /// `utcOffsetMinutes` is the user's, east positive, and by default this
    /// system's: pass it when showing lists to someone elsewhere.
    #[wasm_bindgen(unchecked_return_type = "Lists")]
    pub fn lists(&self, today: &str, #[wasm_bindgen(js_name = utcOffsetMinutes)] utc_offset_minutes: Option<f64>) -> Result<JsValue, JsValue> {
        self.call("lists", j!({ "today": today, "utcOffsetMinutes": utc_offset(utc_offset_minutes) }))
    }

    /// Every active to-do and project of one space, projects first, each in
    /// its order: a shared list's own list.
    #[wasm_bindgen(js_name = spaceList, unchecked_return_type = "Listed[]")]
    pub fn space_list(&self, space: &str) -> Result<JsValue, JsValue> {
        self.call("spaceList", j!({ "space": space }))
    }

    /// What a list shows for each of `listed`.
    #[wasm_bindgen(unchecked_return_type = "Row[]")]
    pub fn rows(&self, #[wasm_bindgen(unchecked_param_type = "Listed[]")] listed: JsValue, today: &str) -> Result<JsValue, JsValue> {
        self.call("rows", j!({ "listed": js(&listed)?, "today": today }))
    }

    /// An object's registers, and where it is. `undefined` if it doesn't
    /// exist, or it or what it's in was deleted. They're what the members
    /// share: for the date a list shows, which the user's plan can change,
    /// see `rows`.
    #[wasm_bindgen(unchecked_return_type = "ObjectInfo | undefined")]
    pub fn object(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue) -> Result<JsValue, JsValue> {
        self.call("object", j!({ "object": js(&object)? }))
    }

    /// Every object of one collection in a space, in order: its areas, say,
    /// or its tags. Completed, trashed and archived ones are included.
    #[wasm_bindgen(unchecked_return_type = "ObjectInfo[]")]
    pub fn objects(&self, space: &str, #[wasm_bindgen(unchecked_param_type = "ObjectCollection")] collection: &str) -> Result<JsValue, JsValue> {
        self.call("objects", j!({ "space": space, "collection": collection }))
    }

    /// A to-do's checklist, in order.
    #[wasm_bindgen(unchecked_return_type = "ObjectInfo[]")]
    pub fn checklist(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue) -> Result<JsValue, JsValue> {
        self.call("checklist", j!({ "object": js(&object)? }))
    }

    /// The user's own plan for an object or a space (SPEC §4.9), which
    /// nobody else sees. `{}` if there's none.
    #[wasm_bindgen(unchecked_return_type = "Fields")]
    pub fn plan(&self, #[wasm_bindgen(unchecked_param_type = "PlanSubject")] subject: JsValue) -> Result<JsValue, JsValue> {
        self.call("plan", j!({ "subject": js(&subject)? }))
    }

    /// Where an object that was moved to another space is now, for a link to
    /// it. `undefined` if it wasn't moved, or was deleted since.
    #[wasm_bindgen(js_name = movedTo, unchecked_return_type = "ObjectRef | undefined")]
    pub fn moved_to(&self, #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue) -> Result<JsValue, JsValue> {
        self.call("movedTo", j!({ "object": js(&object)? }))
    }

    /// Up to `limit` (1000 at most) dates after `after` on which a repeat
    /// template will repeat. `upcoming` has the first. One that repeats after
    /// it's completed has none until its last instance is.
    #[wasm_bindgen(unchecked_return_type = "string[]")]
    pub fn occurrences(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        after: &str,
        limit: u32,
        #[wasm_bindgen(js_name = utcOffsetMinutes)] utc_offset_minutes: Option<f64>,
    ) -> Result<JsValue, JsValue> {
        self.call("occurrences", j!({ "object": js(&object)?, "after": after, "limit": limit, "utcOffsetMinutes": utc_offset(utc_offset_minutes) }))
    }

    /// A `placement.position` between two others (SPEC §4.2), for an order
    /// `reorder` doesn't keep, such as shared lists in a sidebar. Without
    /// `before` it's for the start, without `after` for the end.
    #[wasm_bindgen(js_name = positionBetween)]
    pub fn position_between(&self, before: Option<String>, after: Option<String>) -> Result<String, JsValue> {
        let key = self.call("positionBetween", j!({ "before": before, "after": after }))?;
        Ok(key.as_string().unwrap_or_default())
    }

    // ------------------------------------------------------------------ editing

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
        self.call("addTodo", j!({ "space": space, "title": title, "when": when, "today": today, "nowMicros": now_micros }))
    }

    /// Creates an object of any collection: an area, a project, or a to-do
    /// with more than a title. `id` is for importers and others who need to
    /// choose it (SPEC §4.1); without one it's fresh, from this device's
    /// clock. Creating an object that exists sets these fields on it.
    #[wasm_bindgen(unchecked_return_type = "ObjectRef")]
    pub fn create(
        &self,
        space: &str,
        #[wasm_bindgen(unchecked_param_type = "ObjectCollection")] collection: &str,
        #[wasm_bindgen(unchecked_param_type = "Fields")] fields: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
        id: Option<String>,
    ) -> Result<JsValue, JsValue> {
        self.call("create", j!({ "space": space, "collection": collection, "fields": js(&fields)?, "nowMicros": now_micros, "id": id }))
    }

    /// Sets one register of an object, replacing its whole value;
    /// `undefined` or `null` clears it. `register` is one the object's
    /// lexicon declares (`deadline`, `placement`), or `ext:` and an
    /// extension's NSID. In a shared list every member sees the change: for
    /// the user's own layer, use `setPlan`.
    pub fn set(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        register: &str,
        #[wasm_bindgen(unchecked_param_type = "JsonValue | undefined")] value: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("set", j!({ "object": js(&object)?, "register": register, "value": js(&value)?, "nowMicros": now_micros }))
    }

    /// Sets one register of the user's plan for an object or a space (SPEC
    /// §4.9), as `set` does. Nobody else sees plans. `schedule` is only for
    /// shared to-dos: one in the personal space has its own.
    #[wasm_bindgen(js_name = setPlan)]
    pub fn set_plan(
        &self,
        #[wasm_bindgen(unchecked_param_type = "PlanSubject")] subject: JsValue,
        register: &str,
        #[wasm_bindgen(unchecked_param_type = "JsonValue | undefined")] value: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("setPlan", j!({ "subject": js(&subject)?, "register": register, "value": js(&value)?, "nowMicros": now_micros }))
    }

    /// Removes the user's plan for an object or a space.
    #[wasm_bindgen(js_name = clearPlan)]
    pub fn clear_plan(
        &self,
        #[wasm_bindgen(unchecked_param_type = "PlanSubject")] subject: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("clearPlan", j!({ "subject": js(&subject)?, "nowMicros": now_micros }))
    }

    /// Renames any object.
    #[wasm_bindgen(js_name = setTitle)]
    pub fn set_title(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        title: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("setTitle", j!({ "object": js(&object)?, "title": title, "nowMicros": now_micros }))
    }

    /// Sets the notes; empty notes clear them.
    #[wasm_bindgen(js_name = setNotes)]
    pub fn set_notes(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        notes: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("setNotes", j!({ "object": js(&object)?, "notes": notes, "nowMicros": now_micros }))
    }

    /// Completes an open to-do, or reopens a closed one, as `setState` does.
    #[wasm_bindgen(js_name = toggleDone)]
    pub fn toggle_done(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("toggleDone", j!({ "object": js(&object)?, "nowMicros": now_micros }))
    }

    /// Opens, completes or cancels a to-do, a project or a checklist item.
    /// Completing or canceling a project does the same to its open to-dos;
    /// reopening it leaves them as they are.
    #[wasm_bindgen(js_name = setState)]
    pub fn set_state(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        #[wasm_bindgen(unchecked_param_type = "TodoState")] state: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("setState", j!({ "object": js(&object)?, "state": state, "nowMicros": now_micros }))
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
        self.run("schedule", j!({ "object": js(&object)?, "when": when, "today": today, "nowMicros": now_micros }))
    }

    /// Moves to the Trash, or (`trashed: false`) puts back.
    pub fn trash(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        trashed: bool,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("trash", j!({ "object": js(&object)?, "trashed": trashed, "nowMicros": now_micros }))
    }

    /// Deletes for good: every app stops showing it.
    #[wasm_bindgen(js_name = deleteForever)]
    pub fn delete_forever(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("deleteForever", j!({ "object": js(&object)?, "nowMicros": now_micros }))
    }

    /// Puts siblings in the order given: the to-dos of a project, say, or a
    /// space's areas. Pass all of them; they're in one space.
    pub fn reorder(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef[]")] objects: JsValue,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("reorder", j!({ "objects": js(&objects)?, "nowMicros": now_micros }))
    }

    /// Puts the user's Today in the order given, which the others don't see.
    /// Pass the whole list.
    #[wasm_bindgen(js_name = reorderToday)]
    pub fn reorder_today(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef[]")] objects: JsValue,
        today: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
    ) -> Result<(), JsValue> {
        self.run("reorderToday", j!({ "objects": js(&objects)?, "today": today, "nowMicros": now_micros }))
    }

    /// Moves an area, a project or a to-do to another space, with everything
    /// in it, and returns the copy (SPEC §5.6). `placement` says where it
    /// goes there; without one it's loose. Tags of the personal space stay
    /// private: they go on the user's plan. This device shows the move at
    /// once; the others see the original until every copy has been sent.
    #[wasm_bindgen(js_name = moveToSpace, unchecked_return_type = "ObjectRef")]
    pub fn move_to_space(
        &self,
        #[wasm_bindgen(unchecked_param_type = "ObjectRef")] object: JsValue,
        space: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
        #[wasm_bindgen(unchecked_optional_param_type = "JsonValue")] placement: JsValue,
    ) -> Result<JsValue, JsValue> {
        self.call("moveToSpace", j!({ "object": js(&object)?, "space": space, "placement": js(&placement)?, "nowMicros": now_micros }))
    }

    /// Creates the instance of every repeating to-do and project that has
    /// come due by `today` (SPEC §7), and returns the new ones. Call it
    /// after a sync, when the app opens, and when the day changes.
    /// `utcOffsetMinutes` is as for `lists`.
    #[wasm_bindgen(js_name = materializeRepeats, unchecked_return_type = "ObjectRef[]")]
    pub fn materialize_repeats(
        &self,
        today: &str,
        #[wasm_bindgen(js_name = nowMicros)] now_micros: f64,
        #[wasm_bindgen(js_name = utcOffsetMinutes)] utc_offset_minutes: Option<f64>,
    ) -> Result<JsValue, JsValue> {
        self.call("materializeRepeats", j!({ "today": today, "nowMicros": now_micros, "utcOffsetMinutes": utc_offset(utc_offset_minutes) }))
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
                return Err(running());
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
