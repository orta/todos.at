//! A device behind its lock. Its methods are [`attodo_json::call`]'s.

use crate::pump::{self, Running};
use crate::{answer, lock, text, Failure, Outcome};
use attodo_json::{self as json, CallError};
use attodo_sync::device::Device;
use attodo_sync::tid::Tid;
use serde_json::Value as J;
use std::cell::RefCell;
use std::ffi::c_char;
use std::rc::Rc;
use std::sync::Mutex;

/// One device's replica of the user's spaces. Opaque to C.
pub struct AttodoDevice {
    inner: Mutex<Inner>,
}

pub(crate) struct Inner {
    pub engine: Rc<RefCell<Device>>,
    /// The last id this device made, so that ids made in the same
    /// microsecond still increase.
    last_id: Option<Tid>,
    pub sync: Option<Running>,
}

// SAFETY: every `Rc` here, the engine's and those a running sync holds,
// is made, cloned, used and dropped only while the device's lock is held
// (or by `attodo_device_free`, which no other call may overlap). So no two
// threads touch one at once, and the lock orders the threads that do in
// turn. None leaves `Inner`, and the engine keeps nothing thread-local.
unsafe impl Send for Inner {}

/// Makes a device with `make`, and hands it to C through `out`.
///
/// # Safety
///
/// `out` is NULL or points to writable memory.
pub(crate) unsafe fn open(out: *mut *mut AttodoDevice, make: impl FnOnce() -> Result<Device, Failure>) -> *mut c_char {
    answer(|| {
        if out.is_null() {
            return Err(Failure::argument("out is NULL"));
        }
        // SAFETY: the caller's promise.
        unsafe { *out = std::ptr::null_mut() };
        let device = make()?;
        let inner = Inner { engine: Rc::new(RefCell::new(device)), last_id: None, sync: None };
        let boxed = Box::into_raw(Box::new(AttodoDevice { inner: Mutex::new(inner) }));
        // SAFETY: as above.
        unsafe { *out = boxed };
        Ok(J::Null)
    })
}

/// # Safety
///
/// `me` is NULL or a NUL-terminated string.
pub(crate) unsafe fn new(me: *const c_char, clock_id: u16, seed: u64) -> Result<Device, Failure> {
    // SAFETY: the caller's promise.
    let me = unsafe { text(me, "me") }?;
    if clock_id >= 1024 {
        return Err(Failure::argument(format!("clock_id must be below 1024: {clock_id}")));
    }
    Ok(Device::new(me, clock_id, seed))
}

/// # Safety
///
/// `saved` is NULL or a NUL-terminated string.
pub(crate) unsafe fn load(saved: *const c_char) -> Result<Device, Failure> {
    // SAFETY: the caller's promise.
    let saved = unsafe { text(saved, "saved") }?;
    let j = attodo_json::parse_text(saved).map_err(|e| Failure::argument(format!("saved: {e}")))?;
    Device::from_json(&j).map_err(|e| Failure::argument(e.to_string()))
}

/// # Safety
///
/// `p` is NULL or a live device.
pub(crate) unsafe fn live<'a>(p: *const AttodoDevice) -> Result<&'a AttodoDevice, Failure> {
    // SAFETY: the caller's promise.
    unsafe { p.as_ref() }.ok_or_else(|| Failure::argument("device is NULL"))
}

impl AttodoDevice {
    pub(crate) fn call(&self, method: &str, args: &J) -> Outcome {
        lock(&self.inner)?.call(method, args)
    }

    pub(crate) fn sync_start(&self, space: &str, now_micros: u64) -> Outcome {
        pump::start(&mut *lock(&self.inner)?, space, now_micros)
    }

    pub(crate) fn sync_resume(&self, reply: Result<J, String>) -> Outcome {
        pump::resume(&mut *lock(&self.inner)?, reply)
    }

    pub(crate) fn sync_cancel(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.sync = None;
        }
    }
}

fn busy() -> Failure {
    Failure::new("InvalidState", "Busy", "the device is in use")
}

impl Inner {
    fn call(&mut self, method: &str, args: &J) -> Outcome {
        match method {
            "syncing" => return Ok(J::Bool(self.sync.is_some())),
            "removeSpace" if self.sync.is_some() => return Err(pump::syncing()),
            _ => {}
        }
        let mut d = self.engine.try_borrow_mut().map_err(|_| busy())?;
        json::call(&mut d, &mut self.last_id, method, args).map_err(|e| match e {
            CallError::Argument(m) => Failure::argument(m),
            CallError::Edit(e) => Failure::new("EditFailure", e.name(), e.to_string()),
        })
    }
}
