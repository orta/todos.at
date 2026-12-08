//! To-dos as an app works with them: adding, completing, scheduling,
//! trashing and deleting them, and what a list shows for each. These live
//! here rather than in each app so that every app on this engine (natively,
//! or through the WebAssembly build) means the same by "complete" or
//! "today", and shows the same.

use crate::datetime::Timestamp;
use crate::device::{Device, EditError};
use crate::merge::Merged;
use crate::obj;
use crate::overlay::{Entry, RegisterName};
use crate::own;
use crate::plan::Subject;
use crate::position::{arrange, Slot};
use crate::repeat::{instance_id, Repeat, Repeats};
use crate::replica::{Access, OwnState, RecordPath, SpaceKind};
use crate::schema::{self, Collection};
use crate::syntax::{LocalDate, SpaceRef};
use crate::tid::{next_clock, Tid};
use crate::value::Value;
use crate::views::{self, Listed, Lists, ObjectRef, Place, PositionKey, SpaceObjects, Viewer};
use std::collections::{BTreeMap, BTreeSet};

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

/// The state of a to-do, a project or a checklist item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Open,
    Completed,
    Canceled,
}

impl State {
    pub fn parse(s: &str) -> Option<State> {
        Some(match s {
            "open" => State::Open,
            "completed" => State::Completed,
            "canceled" => State::Canceled,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Completed => "completed",
            State::Canceled => "canceled",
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
    /// A shared list the user has added to their apps (§3.3).
    pub joined: bool,
    /// The space host dropped the user from its writers, so the others don't
    /// see their changes. Their next write puts them back, if they may write.
    pub unlisted: bool,
}

/// A write of the user's that the host refused (§8.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedWrite {
    pub path: RecordPath,
    pub error: String,
    /// The title the object had, or would have had.
    pub title: Option<String>,
}

/// An object, merged, with what the repair rules (§5.8) make of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectInfo {
    pub object: ObjectRef,
    pub merged: Merged,
    /// Where it is. `placement` in `merged` is only what was written.
    pub place: Place,
    /// Trashed, or in something that is.
    pub trashed: bool,
    /// For a to-do or a project: §6.3.
    pub active: bool,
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
    /// The title of its area, or its project's.
    pub area: Option<String>,
    /// The titles of its tags, then of the tags the user's plan adds.
    pub tags: Vec<String>,
    /// DIDs.
    pub assignees: Vec<String>,
    /// The user's reminder, `HH:MM` on the scheduled date.
    pub reminder: Option<String>,
    /// A repeat template (§7). In Upcoming, it stands for its next occurrence.
    pub repeats: bool,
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

pub(crate) fn title_of(m: &Merged) -> Option<&str> {
    m.get("title")?.as_str()
}

impl Device {
    pub(crate) fn kind_of(&self, space: &SpaceRef) -> Result<SpaceKind, EditError> {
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
            .map(|s| SpaceInfo {
                space: s.space.clone(),
                kind: s.kind,
                title: self.space_title(&s.space),
                read_only: s.access != Access::ReadWrite,
                joined: s.own_record(self.me(), &RecordPath::new(schema::JOIN, "self")).is_some(),
                unlisted: s.unlisted,
            })
            .collect()
    }

    /// The user's writes to a space that its host refused, the latest for
    /// each record, until [`dismiss_rejected`](Self::dismiss_rejected).
    pub fn rejected(&self, space: &SpaceRef) -> Vec<RejectedWrite> {
        let Some(s) = self.replica.space(space) else { return Vec::new() };
        s.rejected
            .iter()
            .map(|(path, r)| {
                let wanted = match &r.state {
                    OwnState::Record(v) | OwnState::Exact(v) => v.get("title").and_then(Value::as_str).map(str::to_owned),
                    OwnState::Delete => None,
                };
                let title = wanted.or_else(|| {
                    let c = Collection::from_nsid(&path.collection).filter(|c| c.is_object())?;
                    s.object(self.me(), c, &path.rkey).as_ref().and_then(title_of).map(str::to_owned)
                });
                RejectedWrite { path: path.clone(), error: r.error.clone(), title }
            })
            .collect()
    }

    /// Forgets a refused write, or with no `path` every one in the space.
    pub fn dismiss_rejected(&mut self, space: &SpaceRef, path: Option<&RecordPath>) {
        let Some(s) = self.replica.space_mut(space) else { return };
        match path {
            Some(p) => {
                s.rejected.remove(p);
            }
            None => s.rejected.clear(),
        }
    }

    /// How many of the user's records have changes not yet on the hosts.
    pub fn pending(&self) -> usize {
        self.replica.spaces.values().map(|s| s.dirty_paths(self.me()).len()).sum()
    }

    /// The lists (§6) for the user on `today`.
    pub fn lists(&self, today: LocalDate) -> Lists {
        views::lists(&self.replica, today, self.utc_offset_minutes)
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

    fn info_in(&self, s: &SpaceObjects, c: Collection, id: &str, parent: Option<String>) -> Option<ObjectInfo> {
        Some(ObjectInfo {
            object: ObjectRef { space: s.space.clone(), collection: c, id: id.to_owned() },
            merged: s.get(c, id).filter(|_| !s.is_hidden(c, id))?.clone(),
            place: Place { parent, ..s.place_in(c, id) },
            trashed: s.is_trashed(c, id),
            active: s.is_active(c, id),
        })
    }

    /// One object. `None` if it doesn't exist, or it or what it's in was
    /// deleted.
    pub fn info(&self, o: &ObjectRef) -> Option<ObjectInfo> {
        let s = SpaceObjects::around(&self.replica, &o.space, o.collection, &o.id)?;
        let parent = s.place(o.collection, &o.id).parent;
        self.info_in(&s, o.collection, &o.id, parent)
    }

    /// Every object of one collection in a space, in position order (§4.2):
    /// its areas, say, or its tags. Deleted ones are left out; completed,
    /// trashed and archived ones are not.
    pub fn objects(&self, space: &SpaceRef, c: Collection) -> Vec<ObjectInfo> {
        let Some(s) = SpaceObjects::read(&self.replica, space) else { return Vec::new() };
        let mut parents = if c == Collection::Tag { s.tag_parents() } else { BTreeMap::new() };
        let mut ids: Vec<&String> = s.objects.get(&c).into_iter().flat_map(BTreeMap::keys).collect();
        ids.sort_by_cached_key(|id| s.position_key(c, id));
        ids.into_iter().filter_map(|id| self.info_in(&s, c, id, parents.remove(id).flatten())).collect()
    }

    /// A to-do's checklist, in order.
    pub fn checklist(&self, item: &ObjectRef) -> Vec<ObjectInfo> {
        if item.collection != Collection::Item {
            return Vec::new();
        }
        let Some(s) = SpaceObjects::read(&self.replica, &item.space) else { return Vec::new() };
        s.checklist(&item.id).into_iter().filter_map(|id| self.info_in(&s, Collection::ChecklistItem, id, None)).collect()
    }

    /// What a list shows for each of `listed`, read in one pass.
    pub fn rows(&self, listed: &[Listed], today: LocalDate) -> Vec<Row> {
        let plans = views::plans(&self.replica);
        let viewer = Viewer { me: self.me(), today, utc_offset_minutes: self.utc_offset_minutes, plans: &plans };
        let personal = self.personal_space();
        let used: BTreeSet<&SpaceRef> = listed.iter().map(|l| &l.object.space).chain(personal).collect();
        let spaces: BTreeMap<&SpaceRef, SpaceObjects> =
            if listed.is_empty() { BTreeMap::new() } else { used.into_iter().filter_map(|s| Some((s, SpaceObjects::read(&self.replica, s)?))).collect() };
        let strings = |v: Option<&Value>| -> Vec<String> {
            v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
        };
        // The titles of tags that exist.
        let tag_titles = |s: Option<&SpaceObjects>, ids: Option<&Value>| -> Vec<String> {
            let title = |id: &String| s?.get(Collection::Tag, id).filter(|t| !t.is_deleted()).and_then(title_of).map(str::to_owned);
            strings(ids).iter().filter_map(title).collect()
        };
        listed
            .iter()
            .map(|l| {
                let o = &l.object;
                let (c, id) = (o.collection, o.id.as_str());
                let s = spaces.get(&o.space);
                let m = s.and_then(|s| s.get(c, id));
                let schedule = s.filter(|_| m.is_some()).map(|s| viewer.schedule(s, c, id));
                let title_in = |c: Collection, id: &str| s.and_then(|s| s.get(c, id)).and_then(title_of).unwrap_or(id).to_owned();
                let plan = |name: &str| s.and_then(|s| viewer.personal(s, c, id, name));
                let mut tags = tag_titles(s, m.and_then(|m| m.get("tags")));
                for t in tag_titles(personal.and_then(|p| spaces.get(p)), plan("tags")) {
                    if !tags.contains(&t) {
                        tags.push(t);
                    }
                }
                Row {
                    object: o.clone(),
                    title: m.and_then(title_of).unwrap_or("(untitled)").to_owned(),
                    notes: m.and_then(|m| m.get("notes")?.as_str()).filter(|n| !n.is_empty()).map(str::to_owned),
                    state: m.and_then(|m| m.get("status")?.get("state")?.as_str()).unwrap_or("open").to_owned(),
                    date: l.date.or_else(|| schedule.as_ref()?.date),
                    deadline: m.and_then(|m| m.get("deadline")?.as_str()).map(str::to_owned),
                    evening: schedule.as_ref().is_some_and(|s| s.evening),
                    trashed: m.and_then(|m| m.get("trashed")) == Some(&Value::Bool(true)),
                    project: s.and_then(|s| s.project_of(c, id)).map(|p| title_in(Collection::Project, p)),
                    area: s.and_then(|s| s.effective_area(c, id)).map(|a| title_in(Collection::Area, a)),
                    tags,
                    assignees: strings(m.and_then(|m| m.get("assignees"))),
                    reminder: plan("reminder").and_then(|r| r.get("time")?.as_str()).map(str::to_owned),
                    repeats: m.is_some_and(|m| m.get("repeat").is_some()),
                    space_title: s.filter(|s| s.kind == SpaceKind::Shared).map(|_| self.space_title(&o.space)),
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

    /// Sets a register the object's lexicon declares.
    fn set_core(&mut self, o: &ObjectRef, name: &str, value: Option<Value>, now_micros: u64) -> Result<(), EditError> {
        if !o.collection.registers().contains(&name) {
            return Err(EditError::InvalidValue(format!("{} has no {name}", o.collection.nsid())));
        }
        self.set(&o.space, o.collection, &o.id, &RegisterName::core(name), value, now_micros)
    }

    pub fn set_title(&mut self, o: &ObjectRef, title: &str, now_micros: u64) -> Result<(), EditError> {
        self.set_core(o, "title", Some(Value::str(title)), now_micros)
    }

    /// Sets the notes; empty notes clear them.
    pub fn set_notes(&mut self, o: &ObjectRef, notes: &str, now_micros: u64) -> Result<(), EditError> {
        self.set_core(o, "notes", (!notes.is_empty()).then(|| Value::str(notes)), now_micros)
    }

    /// The object's merge, unless it's a template, which is never done or
    /// scheduled itself: its instances are (§7).
    fn not_template(&self, o: &ObjectRef) -> Result<Merged, EditError> {
        let m = self.object(&o.space, o.collection, &o.id).ok_or(EditError::NotFound)?;
        if m.get("repeat").is_some() {
            return Err(EditError::Template);
        }
        Ok(m)
    }

    /// Completes an open to-do, or reopens a closed one, as
    /// [`set_state`](Self::set_state) does.
    pub fn toggle_done(&mut self, o: &ObjectRef, now_micros: u64) -> Result<(), EditError> {
        let m = self.not_template(o)?;
        let open = m.get("status").and_then(|s| s.get("state")?.as_str()).unwrap_or("open") == "open";
        self.set_state(o, if open { State::Completed } else { State::Open }, now_micros)
    }

    /// Opens, completes or cancels a to-do, a project or a checklist item.
    /// Completing or canceling a project does the same to its open to-dos
    /// (§4.4); reopening it leaves them as they are.
    pub fn set_state(&mut self, o: &ObjectRef, state: State, now_micros: u64) -> Result<(), EditError> {
        self.not_template(o)?;
        let mut status = obj! {"state" => Value::str(state.name())};
        if state != State::Open {
            let at = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
            status = obj! {"state" => Value::str(state.name()), "at" => Value::String(at.raw), "by" => Value::str(self.me())};
        }
        self.set_core(o, "status", Some(status.clone()), now_micros)?;
        if o.collection != Collection::Project || state == State::Open {
            return Ok(());
        }
        let Some(s) = SpaceObjects::read(&self.replica, &o.space) else { return Ok(()) };
        let c = Collection::Item;
        for id in s.objects.get(&c).into_iter().flat_map(BTreeMap::keys) {
            if s.project_of(c, id) == Some(&o.id) && s.state(c, id) == "open" && !s.is_template(c, id) && !s.is_deleted(c, id) && !s.is_trashed(c, id) {
                // One that can't be written still counts as done (§6.3).
                let _ = self.set(&o.space, c, id, &RegisterName::core("status"), Some(status.clone()), now_micros);
            }
        }
        Ok(())
    }

    /// When to do something (§6.1): an object's own schedule in the
    /// personal space; in a shared list, the user's plan for it (§4.9), so
    /// it changes nothing for the others.
    pub fn schedule(&mut self, o: &ObjectRef, when: When, today: LocalDate, now_micros: u64) -> Result<(), EditError> {
        let kind = self.kind_of(&o.space)?;
        self.not_template(o)?;
        let value = when.in_space(kind).schedule(today);
        match kind {
            SpaceKind::Shared => self.set_plan(&Subject::object(&o.space, o.collection, &o.id), "schedule", Some(value), now_micros),
            SpaceKind::Personal => self.set_core(o, "schedule", Some(value), now_micros),
        }
    }

    /// Moves to the Trash, or puts back.
    pub fn trash(&mut self, o: &ObjectRef, trashed: bool, now_micros: u64) -> Result<(), EditError> {
        self.set_core(o, "trashed", trashed.then_some(Value::Bool(true)), now_micros)
    }

    /// Deletes for good (§5.6): every app stops showing it.
    pub fn delete_forever(&mut self, o: &ObjectRef, now_micros: u64) -> Result<(), EditError> {
        self.delete(&o.space, o.collection, &o.id, None, now_micros)
    }

    /// Puts siblings in the order given, writing as few positions (§4.2) as
    /// that takes. Pass all of them: the to-dos of a project, say, or a
    /// space's areas. They're in one space; any deleted meanwhile are
    /// ignored.
    pub fn reorder(&mut self, order: &[ObjectRef], now_micros: u64) -> Result<(), EditError> {
        let Some(space) = order.first().map(|o| o.space.clone()) else { return Ok(()) };
        if order.iter().any(|o| o.space != space) {
            return Err(EditError::InvalidValue("objects of more than one space".into()));
        }
        once_each(order)?;
        let s = SpaceObjects::read(&self.replica, &space).ok_or(EditError::UnknownSpace)?;
        let order: Vec<&ObjectRef> = order.iter().filter(|o| s.get(o.collection, &o.id).is_some_and(|m| !m.is_deleted())).collect();
        let keys: Vec<PositionKey> = order.iter().map(|o| s.position_key(o.collection, &o.id)).collect();
        let mut sorted: Vec<&PositionKey> = keys.iter().collect();
        sorted.sort();
        let placement = |o: &ObjectRef| s.get(o.collection, &o.id).and_then(|m| m.get("placement"));
        let slots: Vec<Slot> = order
            .iter()
            .zip(&keys)
            .map(|(o, k)| match placement(o).and_then(|p| p.get("position")?.as_str()) {
                Some(p) => Slot::At(p),
                None => Slot::Unplaced(sorted.partition_point(|x| *x < k)),
            })
            .collect();
        for (i, position) in arrange(&slots) {
            let mut next = placement(order[i]).cloned().unwrap_or_else(|| obj! {});
            if let Some(p) = next.as_object_mut() {
                p.insert("position".into(), Value::String(position));
            }
            self.set_core(order[i], "placement", Some(next), now_micros)?;
        }
        Ok(())
    }

    /// Puts the user's Today in the order given, through their plans, so it
    /// changes nothing for anyone else. Pass the whole list: any no longer
    /// in it are ignored.
    pub fn reorder_today(&mut self, order: &[ObjectRef], today: LocalDate, now_micros: u64) -> Result<(), EditError> {
        once_each(order)?;
        let listed = self.lists(today).today;
        let plans = views::plans(&self.replica);
        let subject = |o: &ObjectRef| Subject::object(&o.space, o.collection, &o.id);
        let (subjects, slots): (Vec<Subject>, Vec<Slot>) = order
            .iter()
            .filter_map(|o| {
                let rank = listed.iter().position(|l| l.object == *o)?;
                let at = plans.get(&subject(o)).and_then(|p| p.get("todayPosition")?.as_str());
                Some((subject(o), at.map_or(Slot::Unplaced(rank), Slot::At)))
            })
            .unzip();
        for (i, position) in arrange(&slots) {
            self.set_plan(&subjects[i], "todayPosition", Some(Value::String(position)), now_micros)?;
        }
        Ok(())
    }

    /// Creates the instance of every repeating to-do and project that has
    /// come due by `today` (§7), and returns the new ones. Call it after a
    /// sync, when the app opens, and when the day changes. Instances are
    /// background work, and two devices that make the same one agree.
    pub fn materialize_repeats(&mut self, today: LocalDate, now_micros: u64) -> Vec<ObjectRef> {
        let writable: Vec<SpaceRef> = self.replica.spaces.values().filter(|s| s.access == Access::ReadWrite).map(|s| s.space.clone()).collect();
        let mut made = Vec::new();
        for space in writable {
            let Some(s) = SpaceObjects::read(&self.replica, &space) else { continue };
            let templates = s.templates();
            if templates.is_empty() {
                continue;
            }
            let repeats = Repeats::read(&s, self.utc_offset_minutes);
            for (c, id, repeat) in templates {
                let Some(day) = repeats.due(&repeat, c, id, today) else { continue };
                // One that can't be made mustn't stop the others.
                made.extend(self.make_instance(&s, c, id, &repeat, day, now_micros));
            }
        }
        made
    }

    fn make_instance(&mut self, s: &SpaceObjects, c: Collection, id: &str, repeat: &Repeat, day: LocalDate, now_micros: u64) -> Result<ObjectRef, EditError> {
        let template = s.get(c, id).ok_or(EditError::NotFound)?;
        let date = |d: LocalDate| Value::String(d.to_string());
        let copied = |m: &Merged, names: &[&'static str]| -> Vec<(&'static str, Value)> { names.iter().filter_map(|n| Some((*n, m.get(n)?.clone()))).collect() };
        let mut registers = copied(template, &["title", "notes", "tags", "placement", "assignees"]);
        registers.push(("schedule", obj! {"start" => Value::str("anytime"), "date" => date(day)}));
        registers.push(("instanceOf", obj! {"template" => Value::str(id), "date" => date(day)}));
        registers.extend(repeat.deadline_offset_days.and_then(|n| day.add_days(n)).map(|d| ("deadline", date(d))));
        let instance = instance_id(id, day);
        let mut objects = vec![(c, instance.clone(), registers)];
        for step in if c == Collection::Item { s.checklist(id) } else { Vec::new() } {
            let Some(m) = s.get(Collection::ChecklistItem, step) else { continue };
            let mut registers = copied(m, &["title", "placement"]);
            for (_, v) in registers.iter_mut().filter(|(n, _)| *n == "placement") {
                if let Some(p) = v.as_object_mut() {
                    p.insert("item".into(), Value::str(&instance));
                }
            }
            objects.push((Collection::ChecklistItem, instance_id(step, day), registers));
        }
        // Clocked before the day began anywhere, not now: a device that
        // makes the instance late mustn't undo an edit to it that it hasn't
        // seen (§7).
        let before = (day.days_from_epoch() - 1).max(0) as u64 * 86_400_000_000;
        let clock = Tid::new(before, self.clock_id).ok_or(EditError::ClockExhausted)?;
        let created_at = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
        let mut records = Vec::new();
        for (c, id, registers) in objects {
            let mut record = own::created(c, &created_at.raw);
            for (name, value) in registers {
                record = own::join(c, &record, &own::single(c, &RegisterName::core(name), &Entry { clock, value: Some(value) }));
            }
            records.push((c, id, record));
        }
        self.write_background(&s.space, &records)?;
        Ok(ObjectRef { space: s.space.clone(), collection: c, id: instance })
    }

    /// Up to `limit` dates after `after` on which a template will repeat
    /// (§7). Upcoming has the first. A template that repeats after it's
    /// completed has none until its last instance is.
    pub fn occurrences(&self, template: &ObjectRef, after: LocalDate, limit: usize) -> Vec<LocalDate> {
        let Some(s) = SpaceObjects::read(&self.replica, &template.space) else { return Vec::new() };
        let found = s.templates().into_iter().find(|(c, id, _)| (*c, *id) == (template.collection, &template.id));
        found.map_or_else(Vec::new, |(c, id, r)| Repeats::read(&s, self.utc_offset_minutes).after(&r, c, id, after, limit))
    }
}

/// Refuses an order that names an object twice.
fn once_each(order: &[ObjectRef]) -> Result<(), EditError> {
    if order.iter().collect::<BTreeSet<_>>().len() == order.len() {
        Ok(())
    } else {
        Err(EditError::InvalidValue("an object twice".into()))
    }
}
