//! A device behind its lock, and its methods: the npm package's `Device`,
//! called by name with a JSON object of arguments.

use crate::args::Args;
use crate::pump::{self, Running};
use crate::{answer, lock, text, Failure, Outcome};
use attodo_json as json;
use attodo_sync::device::{Device, EditError};
use attodo_sync::tid::Tid;
use attodo_sync::todos::new_id;
use serde_json::{json as j, Value as J};
use std::cell::{Ref, RefCell, RefMut};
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

fn edit_failure(e: EditError) -> Failure {
    Failure::new("EditFailure", e.name(), e.to_string())
}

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
    fn read(&self) -> Result<Ref<'_, Device>, Failure> {
        self.engine.try_borrow().map_err(|_| busy())
    }

    fn write(&self) -> Result<RefMut<'_, Device>, Failure> {
        self.engine.try_borrow_mut().map_err(|_| busy())
    }

    /// An edit: the engine's answer, or why it refused.
    fn edit<T>(&self, f: impl FnOnce(&mut Device) -> Result<T, EditError>) -> Result<T, Failure> {
        f(&mut *self.write()?).map_err(edit_failure)
    }

    fn call(&mut self, method: &str, args: &J) -> Outcome {
        let a = Args::of(args)?;
        Ok(match method {
            "me" => J::String(self.read()?.me().to_owned()),
            "clockId" => j!(self.read()?.clock_id),
            "syncing" => J::Bool(self.sync.is_some()),
            "toJson" => self.read()?.to_json(),
            "addSpace" => {
                let (space, kind) = (a.space("space")?, json::space_kind(a.str("kind")?).map_err(Failure::argument)?);
                self.write()?.add_space(&space, kind);
                J::Null
            }
            "personalSpace" => self.read()?.personal_space().map_or(J::Null, |s| J::String(s.to_string())),
            "spaces" => J::Array(self.read()?.spaces().iter().map(json::space_info_json).collect()),
            "spaceTitle" => {
                let space = a.space("space")?;
                J::String(self.read()?.space_title(&space))
            }
            "pending" => j!(self.read()?.pending()),
            "lists" => {
                let today = a.date("today")?;
                json::lists_json(&self.read()?.lists(today))
            }
            "spaceList" => {
                let space = a.space("space")?;
                json::listed_all_json(&self.read()?.space_list(&space))
            }
            "rows" => {
                let listed = json::listed(a.field("listed")?).map_err(Failure::argument)?;
                let today = a.date("today")?;
                J::Array(self.read()?.rows(&listed, today).iter().map(json::row_json).collect())
            }
            "addTodo" => {
                let (space, title, when, today, now) = (a.space("space")?, a.str("title")?, a.when("when")?, a.date("today")?, a.micros("nowMicros")?);
                let mut last = self.last_id;
                let made = self.edit(|d| {
                    let id = new_id(&mut last, now, d.clock_id)?;
                    d.add_todo(&space, &id, title, when, today, now)
                });
                self.last_id = last;
                json::object_ref_json(&made?)
            }
            "setTitle" => {
                let (o, title, now) = (a.object("object")?, a.str("title")?, a.micros("nowMicros")?);
                self.edit(|d| d.set_title(&o, title, now))?;
                J::Null
            }
            "setNotes" => {
                let (o, notes, now) = (a.object("object")?, a.str("notes")?, a.micros("nowMicros")?);
                self.edit(|d| d.set_notes(&o, notes, now))?;
                J::Null
            }
            "toggleDone" => {
                let (o, now) = (a.object("object")?, a.micros("nowMicros")?);
                self.edit(|d| d.toggle_done(&o, now))?;
                J::Null
            }
            "schedule" => {
                let (o, when, today, now) = (a.object("object")?, a.when("when")?, a.date("today")?, a.micros("nowMicros")?);
                self.edit(|d| d.schedule(&o, when, today, now))?;
                J::Null
            }
            "trash" => {
                let (o, trashed, now) = (a.object("object")?, a.bool("trashed")?, a.micros("nowMicros")?);
                self.edit(|d| d.trash(&o, trashed, now))?;
                J::Null
            }
            "deleteForever" => {
                let (o, now) = (a.object("object")?, a.micros("nowMicros")?);
                self.edit(|d| d.delete_forever(&o, now))?;
                J::Null
            }
            _ => return Err(Failure::argument(format!("no such method: {method}"))),
        })
    }
}
