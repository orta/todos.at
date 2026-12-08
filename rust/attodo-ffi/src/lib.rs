//! The attodo sync engine as a C library, for Swift, C#, GTK apps and
//! anything else that can call C. The header is `include/attodo.h`.
//!
//! It is the same engine as the crate and the npm package, through the same
//! JSON ([`attodo_json`]) the WebAssembly build uses:
//!
//! - **Calls** take a method name and a JSON object of arguments, with the
//!   names and shapes of the npm package's `Device` methods (`addTodo`,
//!   `lists`, `rows`…), and return a JSON envelope: `{"ok":true,"value":…}`,
//!   or `{"ok":false,"error":{"name","code","message"}}`.
//! - **Syncing** is driven by the app, with no callbacks across the boundary:
//!   [`attodo_sync_start`] returns the first request the engine wants sent
//!   to a host, the app sends it however it likes (its own HTTP stack,
//!   OAuth, space credentials) and passes the answer to
//!   [`attodo_sync_resume`], which returns the next request, until a step
//!   carries the sync's report instead. Requests and answers are the npm
//!   package's `Transport` calls and `Result`s, as JSON.
//!
//! Edits apply at once, also while a sync waits for an answer: the engine
//! holds the device only between requests ([`attodo_sync::sync`]). Each
//! device has a lock, so it may be called from any thread; calls on one
//! device run one at a time. One sync per device runs at a time.
//!
//! Every function that returns `char *` returns a string the caller frees
//! with [`attodo_string_free`]. A panic (a bug in the engine) is caught and
//! reported as an error named `Panic`; the device then refuses every call
//! but [`attodo_device_free`].

mod device;
mod pump;
mod sim;

use serde_json::{json, Value as J};
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

pub use device::AttodoDevice;
pub use sim::AttodoSim;

/// Why a call failed: `name` is the kind of failure, `code` the reason, as
/// the npm package reports them (`EditFailure` with `ReadOnly`,
/// `SyncFailure` with `Transport:Network`…).
#[derive(Debug)]
pub(crate) struct Failure {
    pub name: &'static str,
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(name: &'static str, code: impl Into<String>, message: impl Into<String>) -> Failure {
        Failure { name, code: code.into(), message: message.into() }
    }

    /// An argument that doesn't read: the npm package's `TypeError`.
    pub fn argument(message: impl Into<String>) -> Failure {
        Failure::new("InvalidArgument", "InvalidArgument", message)
    }

    fn panic() -> Failure {
        Failure::new("Panic", "Panic", "the engine panicked; this device can no longer be used")
    }
}

/// An argument that didn't read.
impl From<String> for Failure {
    fn from(m: String) -> Failure {
        Failure::argument(m)
    }
}

pub(crate) type Outcome = Result<J, Failure>;

/// `{"ok":true,"value":…}` (no `value` for nothing), or `{"ok":false,"error":…}`.
fn envelope(o: Outcome) -> J {
    match o {
        Ok(J::Null) => json!({ "ok": true }),
        Ok(v) => json!({ "ok": true, "value": v }),
        Err(f) => json!({ "ok": false, "error": { "name": f.name, "code": f.code, "message": f.message } }),
    }
}

/// JSON text as a string for C. JSON text never holds a NUL: serde_json
/// escapes control characters.
fn c_string(j: &J) -> *mut c_char {
    CString::new(j.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// Runs `f`, catching a panic, and returns its envelope for C.
fn answer(f: impl FnOnce() -> Outcome) -> *mut c_char {
    let o = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(Failure::panic()));
    c_string(&envelope(o))
}

/// A string argument: UTF-8, not NULL.
///
/// # Safety
///
/// `p` is NULL or a NUL-terminated string that outlives the call.
pub(crate) unsafe fn text<'a>(p: *const c_char, what: &str) -> Result<&'a str, Failure> {
    if p.is_null() {
        return Err(Failure::argument(format!("{what} is NULL")));
    }
    // SAFETY: the caller's promise.
    unsafe { CStr::from_ptr(p) }.to_str().map_err(|_| Failure::argument(format!("{what} isn't UTF-8")))
}

/// A JSON argument; NULL is `{}`.
///
/// # Safety
///
/// As for [`text`].
pub(crate) unsafe fn json_arg(p: *const c_char, what: &str) -> Result<J, Failure> {
    if p.is_null() {
        return Ok(json!({}));
    }
    // SAFETY: the caller's promise.
    let s = unsafe { text(p, what) }?;
    attodo_json::parse_text(s).map_err(|e| Failure::argument(format!("{what}: {e}")))
}

/// Locks `m`, or reports the panic that poisoned it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, Failure> {
    m.lock().map_err(|_| Failure::panic())
}

/// The library's version, which is the engine's: a static string, not freed.
#[no_mangle]
pub extern "C" fn attodo_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// Frees a string this library returned. NULL is ignored.
///
/// # Safety
///
/// `s` is NULL or a string this library returned, not yet freed.
#[no_mangle]
pub unsafe extern "C" fn attodo_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: made by `CString::into_raw` in `c_string`, per the caller.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// A new device for the account `me`. `clock_id` (0–1023) is this install's
/// TID clock id and `seed` seeds its jitter: choose both at random, once
/// per install, and keep them (they're saved with the device). On success
/// `*out` is the device; on failure it is NULL.
///
/// # Safety
///
/// `me` is a NUL-terminated string; `out` points to writable memory.
#[no_mangle]
pub unsafe extern "C" fn attodo_device_new(me: *const c_char, clock_id: u16, seed: u64, out: *mut *mut AttodoDevice) -> *mut c_char {
    // SAFETY: the caller's promises, passed on.
    unsafe { device::open(out, || device::new(me, clock_id, seed)) }
}

/// A device that `toJson` saved, read back exactly or not at all.
///
/// # Safety
///
/// As for [`attodo_device_new`]; `saved` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn attodo_device_load(saved: *const c_char, out: *mut *mut AttodoDevice) -> *mut c_char {
    // SAFETY: the caller's promises, passed on.
    unsafe { device::open(out, || device::load(saved)) }
}

/// Frees a device, and any sync of it that is running. NULL is ignored.
///
/// # Safety
///
/// `device` is NULL or a device this library returned, not yet freed, and
/// no other call on it is running or will be made.
#[no_mangle]
pub unsafe extern "C" fn attodo_device_free(device: *mut AttodoDevice) {
    if !device.is_null() {
        // SAFETY: made by `Box::into_raw` in `device::open`, per the caller.
        let d = unsafe { Box::from_raw(device) };
        // Dropping the engine can't panic, but a C caller can't take one.
        let _ = catch_unwind(AssertUnwindSafe(|| drop(d)));
    }
}

/// Calls one of the device's methods: `method` is the npm package's name for
/// it (`addTodo`, `lists`…), and `args` a JSON object of its arguments by
/// name (NULL for none). See the header for the list.
///
/// # Safety
///
/// `device` is a live device; `method` and `args` are NUL-terminated
/// strings (`args` may be NULL).
#[no_mangle]
pub unsafe extern "C" fn attodo_device_call(device: *const AttodoDevice, method: *const c_char, args: *const c_char) -> *mut c_char {
    answer(|| {
        // SAFETY: the caller's promises.
        let (d, method, args) = unsafe { (device::live(device)?, text(method, "method")?, json_arg(args, "args")?) };
        d.call(method, &args)
    })
}

/// Starts syncing `space`: pulls every writer's changes, then sends the
/// user's. The step it returns is `{"request":…}`, for the app to send, or
/// `{"report":…}` once the sync is done. An error named `SyncFailure` means
/// the space couldn't be synced at all; `InvalidState` (code `Syncing`),
/// that a sync of this device is already running.
///
/// # Safety
///
/// `device` is a live device; `space` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn attodo_sync_start(device: *const AttodoDevice, space: *const c_char, now_micros: u64) -> *mut c_char {
    answer(|| {
        // SAFETY: the caller's promises.
        let (d, space) = unsafe { (device::live(device)?, text(space, "space")?) };
        d.sync_start(space, now_micros)
    })
}

/// Answers the request the last step asked for, and returns the next step.
/// `answer` is a `Result` as JSON: `{"ok":true,"value":…}` or
/// `{"ok":false,"error":{"kind":"network",…}}`. An answer that doesn't read
/// counts as an invalid response from the host, as in the npm package.
///
/// # Safety
///
/// `device` is a live device; `answer` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn attodo_sync_resume(device: *const AttodoDevice, answer_json: *const c_char) -> *mut c_char {
    answer(|| {
        // SAFETY: the caller's promises.
        let d = unsafe { device::live(device)? };
        let reply = if answer_json.is_null() {
            Err("no answer".to_owned())
        } else {
            // SAFETY: the caller's promise.
            match unsafe { text(answer_json, "answer") } {
                Ok(s) => attodo_json::parse_text(s),
                Err(f) => Err(f.message),
            }
        };
        d.sync_resume(reply)
    })
}

/// Abandons the running sync, if any. The request in flight is treated as
/// never answered: nothing is lost, and unsent changes go with the next
/// sync.
///
/// # Safety
///
/// `device` is a live device.
#[no_mangle]
pub unsafe extern "C" fn attodo_sync_cancel(device: *const AttodoDevice) {
    // SAFETY: the caller's promise.
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { device::live(device) }.map(AttodoDevice::sync_cancel)));
}

/// An in-memory atproto network, as the engine's own tests use: a PDS per
/// account and a space host, behaving as the reference implementations do.
/// For demos and an app's tests.
#[no_mangle]
pub extern "C" fn attodo_sim_new() -> *mut AttodoSim {
    Box::into_raw(Box::new(AttodoSim::new()))
}

/// Frees a simulated network. NULL is ignored.
///
/// # Safety
///
/// `sim` is NULL or a network this library returned, not yet freed, and
/// no other call on it is running or will be made.
#[no_mangle]
pub unsafe extern "C" fn attodo_sim_free(sim: *mut AttodoSim) {
    if !sim.is_null() {
        // SAFETY: made by `Box::into_raw` in `attodo_sim_new`, per the caller.
        let s = unsafe { Box::from_raw(sim) };
        let _ = catch_unwind(AssertUnwindSafe(|| drop(s)));
    }
}

/// Changes the simulated network: `createSpace`, `removeWriter`,
/// `allowWriter`, `fail` and `loseResponse`, with the npm `SimNetwork`'s
/// arguments, by name.
///
/// # Safety
///
/// `sim` is a live network; `method` and `args` are NUL-terminated
/// strings (`args` may be NULL).
#[no_mangle]
pub unsafe extern "C" fn attodo_sim_call(sim: *const AttodoSim, method: *const c_char, args: *const c_char) -> *mut c_char {
    answer(|| {
        // SAFETY: the caller's promises.
        let (s, method, args) = unsafe { (sim::live(sim)?, text(method, "method")?, json_arg(args, "args")?) };
        s.call(method, &args)
    })
}

/// Answers a sync's request as the account `did`, from the simulated
/// network. What it returns is the answer itself (a `Result`, not an
/// envelope), to pass to [`attodo_sync_resume`] as it is.
///
/// # Safety
///
/// `sim` is a live network; `did` and `request` are NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn attodo_sim_answer(sim: *const AttodoSim, did: *const c_char, request: *const c_char) -> *mut c_char {
    let reply = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller's promises.
        let (s, did, request) = unsafe { (sim::live(sim)?, text(did, "did")?, json_arg(request, "request")?) };
        s.answer(did, &request)
    }));
    let j = match reply {
        Ok(Ok(j)) => j,
        Ok(Err(f)) => sim::refused(&f.message),
        Err(_) => sim::refused("the simulated network panicked"),
    };
    c_string(&j)
}
