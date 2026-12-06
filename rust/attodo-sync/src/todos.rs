//! To-dos as an app works with them: adding, completing, scheduling,
//! trashing and deleting them, and what a list shows for each. These live
//! here rather than in each app so that every app on this engine (natively,
//! or through the WebAssembly build) means the same by "complete" or
//! "today", and shows the same.

use crate::datetime::Timestamp;
use crate::device::{Device, EditError};
use crate::obj;
use crate::overlay::RegisterName;
use crate::plan::Subject;
use crate::replica::{Access, RecordPath, SpaceKind};
use crate::schema::{self, Collection};
use crate::syntax::{LocalDate, SpaceRef};
use crate::tid::{next_clock, Tid};
use crate::value::Value;
use crate::views::{self, Listed, Lists, ObjectRef, SpaceObjects, Viewer};
use std::collections::BTreeMap;

/// Where a new to-do goes, and when to do an existing one (§6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum When {
    Inbox,
    Today,
    Evening,
    Tomorrow,
    Anytime,
    Someday,
}

impl When {
    pub fn parse(s: &str) -> Option<When> {
        Some(match s {
            "inbox" => When::Inbox,
            "today" => When::Today,
            "evening" => When::Evening,
            "tomorrow" => When::Tomorrow,
            "anytime" => When::Anytime,
            "someday" => When::Someday,
            _ => return None,
        })
    }

    /// The `schedule` register's value for this, on `today`.
    pub fn schedule(self, today: LocalDate) -> Value {
        let date = |d: LocalDate| Value::String(d.to_string());
        match self {
            When::Inbox => obj! {"start" => Value::str("inbox")},
            When::Today => obj! {"start" => Value::str("anytime"), "date" => date(today)},
            When::Evening => obj! {"start" => Value::str("anytime"), "date" => date(today), "evening" => Value::Bool(true)},
            When::Tomorrow => obj! {"start" => Value::str("anytime"), "date" => date(today.add_days(1).unwrap_or(today))},
            When::Anytime => obj! {"start" => Value::str("anytime")},
            When::Someday => obj! {"start" => Value::str("someday")},
        }
    }

    /// A shared list has no inbox: there, it means anytime.
    fn in_space(self, kind: SpaceKind) -> When {
        match (self, kind) {
            (When::Inbox, SpaceKind::Shared) => When::Anytime,
            (w, _) => w,
        }
    }
}

/// A space, as an app lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceInfo {
    pub space: SpaceRef,
    pub kind: SpaceKind,
    pub title: String,
    /// The user lost access (§3.3): what was synced is kept, read-only.
    pub read_only: bool,
}

/// What a list shows for one to-do or project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub object: ObjectRef,
    pub title: String,
    pub notes: Option<String>,
    /// `open`, `completed` or `canceled`.
    pub state: String,
    /// The date that placed it in the list, or else its scheduled date.
    pub date: Option<LocalDate>,
    pub deadline: Option<String>,
    pub evening: bool,
    pub trashed: bool,
    /// The title of its project, if it's in one.
    pub project: Option<String>,
    /// The list's title, for a to-do in a shared list.
    pub space_title: Option<String>,
}

/// A fresh object id: a TID from this device's clock, after `last`, which
/// it advances.
pub fn new_id(last: &mut Option<Tid>, now_micros: u64, clock_id: u16) -> Result<String, EditError> {
    let id = next_clock(*last, now_micros, clock_id).map_err(|_| EditError::ClockExhausted)?;
    *last = Some(id);
    Ok(id.to_string())
}

fn title_of(m: &crate::merge::Merged) -> Option<&str> {
    m.get("title")?.as_str()
}

impl Device {
    fn kind_of(&self, space: &SpaceRef) -> Result<SpaceKind, EditError> {
        Ok(self.replica.space(space).ok_or(EditError::UnknownSpace)?.kind)
    }

    /// A space's title: "Personal", or a shared list's `spaceInfo` title
    /// (§3.4), or else its key.
    pub fn space_title(&self, space: &SpaceRef) -> String {
        let Some(s) = self.replica.space(space) else { return space.to_string() };
        if s.kind == SpaceKind::Personal {
            return "Personal".into();
        }
        s.writers
            .get(&space.authority)
            .and_then(|w| w.records.get(&RecordPath::new(schema::SPACE_INFO, "self")))
            .and_then(|r| r.value.get("title")?.as_str())
            .map_or_else(|| space.skey.clone(), str::to_owned)
    }

    /// Every space this device syncs.
    pub fn spaces(&self) -> Vec<SpaceInfo> {
        self.replica
            .spaces
            .values()
            .map(|s| SpaceInfo { space: s.space.clone(), kind: s.kind, title: self.space_title(&s.space), read_only: s.access != Access::ReadWrite })
            .collect()
    }

    /// How many of the user's records have changes not yet on the hosts.
    pub fn pending(&self) -> usize {
        self.replica.spaces.values().map(|s| s.dirty_paths(self.me()).len()).sum()
    }

    /// The lists (§6) for the user on `today`.
    pub fn lists(&self, today: LocalDate) -> Lists {
        views::lists(&self.replica, today)
    }

    /// Every active to-do and project of one space, projects first, each in
    /// its position order: a shared list's own list.
    pub fn space_list(&self, space: &SpaceRef) -> Vec<Listed> {
        let Some(s) = SpaceObjects::read(&self.replica, space) else { return Vec::new() };
        let mut out: Vec<(usize, views::PositionKey, Listed)> = Vec::new();
        for (rank, c) in [Collection::Project, Collection::Item].into_iter().enumerate() {
            for id in s.objects.get(&c).into_iter().flat_map(BTreeMap::keys) {
                if s.is_active(c, id) {
                    let object = ObjectRef { space: space.clone(), collection: c, id: id.clone() };
                    out.push((rank, s.position_key(c, id), Listed { object, date: None }));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        out.into_iter().map(|(_, _, l)| l).collect()
    }

    /// What a list shows for each of `listed`, read in one pass.
    pub fn rows(&self, listed: &[Listed], today: LocalDate) -> Vec<Row> {
        let plans = views::plans(&self.replica);
        let viewer = Viewer { me: self.me(), today, plans: &plans };
        let mut spaces: BTreeMap<SpaceRef, Option<SpaceObjects>> = BTreeMap::new();
        listed
            .iter()
            .map(|l| {
                let o = &l.object;
                let s = spaces.entry(o.space.clone()).or_insert_with(|| SpaceObjects::read(&self.replica, &o.space)).as_ref();
                let m = s.and_then(|s| s.get(o.collection, &o.id));
                let schedule = s.filter(|_| m.is_some()).map(|s| viewer.schedule(s, o.collection, &o.id));
                let project = s.and_then(|s| s.project_of(o.collection, &o.id)).map(|p| {
                    s.and_then(|s| s.get(Collection::Project, p)).and_then(title_of).unwrap_or(p).to_owned()
                });
                let shared = s.is_some_and(|s| s.kind == SpaceKind::Shared);
                Row {
                    object: o.clone(),
                    title: m.and_then(title_of).unwrap_or("(untitled)").to_owned(),
                    notes: m.and_then(|m| m.get("notes")?.as_str()).filter(|n| !n.is_empty()).map(str::to_owned),
                    state: m.and_then(|m| m.get("status")?.get("state")?.as_str()).unwrap_or("open").to_owned(),
                    date: l.date.or_else(|| schedule.as_ref()?.date),
                    deadline: m.and_then(|m| m.get("deadline")?.as_str()).map(str::to_owned),
                    evening: schedule.as_ref().is_some_and(|s| s.evening),
                    trashed: m.and_then(|m| m.get("trashed")) == Some(&Value::Bool(true)),
                    project,
                    space_title: shared.then(|| self.space_title(&o.space)),
                }
            })
            .collect()
    }

    /// Adds a to-do with the id `id` (see [`new_id`]). `inbox` only means
    /// something in the personal space, where a loose to-do is in the inbox
    /// without saying so; in a shared list a to-do starts `anytime`.
    pub fn add_todo(&mut self, space: &SpaceRef, id: &str, title: &str, when: When, today: LocalDate, now_micros: u64) -> Result<ObjectRef, EditError> {
        let kind = self.kind_of(space)?;
        let mut registers = vec![(RegisterName::core("title"), Value::str(title))];
        if !(when == When::Inbox && kind == SpaceKind::Personal) {
            registers.push((RegisterName::core("schedule"), when.in_space(kind).schedule(today)));
        }
        self.create(space, Collection::Item, id, &registers, now_micros)?;
        Ok(ObjectRef { space: space.clone(), collection: Collection::Item, id: id.to_owned() })
    }

    pub fn set_title(&mut self, o: &ObjectRef, title: &str, now_micros: u64) -> Result<(), EditError> {
        self.set(&o.space, o.collection, &o.id, &RegisterName::core("title"), Some(Value::str(title)), now_micros)
    }

    /// Sets the notes; empty notes clear them.
    pub fn set_notes(&mut self, o: &ObjectRef, notes: &str, now_micros: u64) -> Result<(), EditError> {
        let value = (!notes.is_empty()).then(|| Value::str(notes));
        self.set(&o.space, o.collection, &o.id, &RegisterName::core("notes"), value, now_micros)
    }

    /// Completes an open to-do, or reopens a closed one.
    pub fn toggle_done(&mut self, o: &ObjectRef, now_micros: u64) -> Result<(), EditError> {
        let merged = self.object(&o.space, o.collection, &o.id).ok_or(EditError::NotFound)?;
        let open = merged.get("status").and_then(|s| s.get("state")?.as_str()).unwrap_or("open") == "open";
        let status = if open {
            let at = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
            obj! {"state" => Value::str("completed"), "at" => Value::String(at.raw), "by" => Value::str(self.me())}
        } else {
            obj! {"state" => Value::str("open")}
        };
        self.set(&o.space, o.collection, &o.id, &RegisterName::core("status"), Some(status), now_micros)
    }

    /// When to do something (§6.1): an object's own schedule in the
    /// personal space; in a shared list, the user's plan for it (§4.9), so
    /// it changes nothing for the others.
    pub fn schedule(&mut self, o: &ObjectRef, when: When, today: LocalDate, now_micros: u64) -> Result<(), EditError> {
        let kind = self.kind_of(&o.space)?;
        let value = when.in_space(kind).schedule(today);
        match kind {
            SpaceKind::Shared => self.set_plan(&Subject::object(&o.space, o.collection, &o.id), "schedule", Some(value), now_micros),
            SpaceKind::Personal => self.set(&o.space, o.collection, &o.id, &RegisterName::core("schedule"), Some(value), now_micros),
        }
    }

    /// Moves to the Trash, or puts back.
    pub fn trash(&mut self, o: &ObjectRef, trashed: bool, now_micros: u64) -> Result<(), EditError> {
        let value = trashed.then_some(Value::Bool(true));
        self.set(&o.space, o.collection, &o.id, &RegisterName::core("trashed"), value, now_micros)
    }

    /// Deletes for good (§5.6): every app stops showing it.
    pub fn delete_forever(&mut self, o: &ObjectRef, now_micros: u64) -> Result<(), EditError> {
        self.delete(&o.space, o.collection, &o.id, None, now_micros)
    }
}
