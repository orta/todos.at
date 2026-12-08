//! A device's methods, called by name with a JSON object of arguments: the
//! npm package's `Device`, which is also the C library's, and so Swift's and
//! .NET's. What isn't here is what each does its own way: making, loading
//! and syncing a device.

use crate::*;
use attodo_sync::device::EditError;
use attodo_sync::position;
use attodo_sync::todos::new_id;

/// Why a call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    /// An argument didn't read, or there's no such method.
    Argument(String),
    /// The engine refused the edit.
    Edit(EditError),
}

impl From<String> for CallError {
    fn from(m: String) -> Self {
        CallError::Argument(m)
    }
}

impl From<EditError> for CallError {
    fn from(e: EditError) -> Self {
        CallError::Edit(e)
    }
}

/// The most occurrences one call gives.
const MAX_OCCURRENCES: i64 = 1000;

/// The furthest a clock is set from UTC, with room to spare.
const MAX_OFFSET: i64 = 24 * 60;

/// Keeps the offset from UTC that a call came with, if it did.
fn utc_offset(d: &mut Device, a: &Args) -> R<()> {
    if a.opt("utcOffsetMinutes").is_some() {
        d.utc_offset_minutes = a.int("utcOffsetMinutes", -MAX_OFFSET, MAX_OFFSET)? as i32;
    }
    Ok(())
}

/// Calls a method. `last_id` is the last id the device made, so that ids made
/// in the same microsecond still increase. A method that returns nothing
/// answers `null`.
///
/// The caller refuses `removeSpace` while a sync is running.
pub fn call(d: &mut Device, last_id: &mut Option<Tid>, method: &str, args: &J) -> Result<J, CallError> {
    let a = Args::of(args)?;
    Ok(match method {
        // ---------------------------------------------------------- the device
        "me" => J::String(d.me().to_owned()),
        "clockId" => json!(d.clock_id),
        "toJson" => d.to_json(),
        "pending" => json!(d.pending()),

        // ---------------------------------------------------------- spaces
        "addSpace" => {
            d.add_space(&a.space("space")?, space_kind(a.str("kind")?)?);
            J::Null
        }
        "removeSpace" => {
            let discard = a.opt("discard").is_some() && a.bool("discard")?;
            d.remove_space(&a.space("space")?, discard)?;
            J::Null
        }
        "personalSpace" => d.personal_space().map_or(J::Null, |s| J::String(s.to_string())),
        "spaces" => J::Array(d.spaces().iter().map(space_info_json).collect()),
        "spaceTitle" => J::String(d.space_title(&a.space("space")?)),
        "joinList" => {
            d.join_list(&a.space("space")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "leaveList" => {
            d.leave_list(&a.space("space")?)?;
            J::Null
        }
        "adoptNow" => json!(d.adopt_now(&a.space("space")?, a.str("did")?).len()),
        "rejected" => J::Array(d.rejected(&a.space("space")?).iter().map(rejected_json).collect()),
        "dismissRejected" => {
            let p = a.opt("path").map(path).transpose()?;
            d.dismiss_rejected(&a.space("space")?, p.as_ref());
            J::Null
        }

        // ---------------------------------------------------------- reading
        "lists" => {
            let today = a.date("today")?;
            utc_offset(d, &a)?;
            lists_json(&d.lists(today))
        }
        "spaceList" => listed_all_json(&d.space_list(&a.space("space")?)),
        "rows" => J::Array(d.rows(&listed(a.field("listed")?)?, a.date("today")?).iter().map(row_json).collect()),
        "object" => d.info(&a.object("object")?).as_ref().map_or(J::Null, object_info_json),
        "objects" => J::Array(d.objects(&a.space("space")?, object_collection(a.str("collection")?)?).iter().map(object_info_json).collect()),
        "checklist" => J::Array(d.checklist(&a.object("object")?).iter().map(object_info_json).collect()),
        "plan" => plan_json(d, &a.subject("subject")?),
        "movedTo" => d.moved_to(&a.object("object")?).as_ref().map_or(J::Null, object_ref_json),
        "occurrences" => {
            let (o, after, limit) = (a.object("object")?, a.date("after")?, a.int("limit", 0, MAX_OCCURRENCES)?);
            utc_offset(d, &a)?;
            J::Array(d.occurrences(&o, after, limit as usize).iter().map(|d| J::String(d.to_string())).collect())
        }
        "positionBetween" => {
            let key = position::between(a.opt_str("before")?, a.opt_str("after")?);
            J::String(key.ok_or_else(|| EditError::InvalidValue("no position between those".into()))?)
        }

        // ---------------------------------------------------------- editing
        "addTodo" => {
            let (space, title, when, today, now) = (a.space("space")?, a.str("title")?, a.when("when")?, a.date("today")?, a.micros("nowMicros")?);
            let id = new_id(last_id, now, d.clock_id)?;
            object_ref_json(&d.add_todo(&space, &id, title, when, today, now)?)
        }
        "create" => {
            let (space, collection, now) = (a.space("space")?, object_collection(a.str("collection")?)?, a.micros("nowMicros")?);
            let fields = fields(collection, a.field("fields")?)?;
            let id = match a.opt_str("id")? {
                Some(id) => id.to_owned(),
                None => new_id(last_id, now, d.clock_id)?,
            };
            d.create(&space, collection, &id, &fields, now)?;
            object_ref_json(&ObjectRef { space, collection, id })
        }
        "set" => {
            let o = a.object("object")?;
            d.set(&o.space, o.collection, &o.id, &register(o.collection, a.str("register")?)?, a.value("value")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "setPlan" => {
            let name = a.str("register")?;
            register(Collection::Plan, name)?;
            d.set_plan(&a.subject("subject")?, name, a.value("value")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "clearPlan" => {
            d.clear_plan(&a.subject("subject")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "setTitle" => {
            d.set_title(&a.object("object")?, a.str("title")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "setNotes" => {
            d.set_notes(&a.object("object")?, a.str("notes")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "toggleDone" => {
            d.toggle_done(&a.object("object")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "setState" => {
            d.set_state(&a.object("object")?, state(a.str("state")?)?, a.micros("nowMicros")?)?;
            J::Null
        }
        "schedule" => {
            d.schedule(&a.object("object")?, a.when("when")?, a.date("today")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "trash" => {
            d.trash(&a.object("object")?, a.bool("trashed")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "deleteForever" => {
            d.delete_forever(&a.object("object")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "reorder" => {
            d.reorder(&a.objects("objects")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "reorderToday" => {
            d.reorder_today(&a.objects("objects")?, a.date("today")?, a.micros("nowMicros")?)?;
            J::Null
        }
        "moveToSpace" => {
            let (o, space, placement, now) = (a.object("object")?, a.space("space")?, a.value("placement")?, a.micros("nowMicros")?);
            object_ref_json(&d.move_to_space(&o, &space, placement, last_id, now)?)
        }
        "materializeRepeats" => {
            let (today, now) = (a.date("today")?, a.micros("nowMicros")?);
            utc_offset(d, &a)?;
            J::Array(d.materialize_repeats(today, now).iter().map(object_ref_json).collect())
        }
        _ => return Err(CallError::Argument(format!("no such method: {method}"))),
    })
}
