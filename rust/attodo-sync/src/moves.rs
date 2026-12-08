//! Moving objects to another space (SPEC §5.6): copies go into the
//! destination, then tombstones that point at them replace the originals.
//!
//! The two are different repos, so they can't be written at once. The
//! tombstones are held until every copy is on its host, so that at worst the
//! other members see both for a while, and never neither. If a copy can't
//! land, its original comes back.

use crate::datetime::Timestamp;
use crate::device::{Device, EditError};
use crate::merge::Merged;
use crate::obj;
use crate::overlay::{Deletion, RegisterName};
use crate::own;
use crate::plan::Subject;
use crate::repeat::{instance_id, instance_of};
use crate::replica::{OwnState, RecordPath, Space, SpaceKind};
use crate::schema::Collection;
use crate::syntax::{LocalDate, SpaceRef};
use crate::tid::Tid;
use crate::todos::{new_id, title_of};
use crate::value::Value;
use crate::views::{self, ObjectRef, SpaceObjects};
use std::collections::{BTreeMap, BTreeSet};

/// The most moves [`Device::moved_to`] follows.
const MAX_HOPS: usize = 16;

/// The most tags an object can have (its lexicon's `maxLength`).
const MAX_TAGS: usize = 50;

type Key = (Collection, String);
type Records = Vec<(Collection, String, Value)>;

/// How an unsent tombstone's copy is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Copy {
    /// Not on its host yet.
    Unsent,
    Landed,
    /// The id was deleted there before the move, on a device this one hadn't
    /// heard from, so the copy is deleted too.
    Lost,
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Every instance of a template, by date, the deleted ones included.
fn instances<'a>(s: &'a SpaceObjects, c: Collection, template: &str) -> BTreeMap<LocalDate, (&'a String, &'a Merged)> {
    let all = s.objects.get(&c).into_iter().flatten();
    all.filter_map(|(id, m)| instance_of(id, m).filter(|(t, _)| t == template).map(|(_, day)| (day, (id, m)))).collect()
}

/// Adds everything under what's in `set`.
fn add_contents(s: &SpaceObjects, set: &mut BTreeSet<Key>) {
    // Each collection after those that can hold it.
    for c in [Collection::Project, Collection::Heading, Collection::Item, Collection::ChecklistItem] {
        for id in s.objects.get(&c).into_iter().flat_map(BTreeMap::keys) {
            if !s.is_deleted(c, id) && is_under(s, c, id, set) {
                set.insert((c, id.clone()));
            }
        }
    }
}

fn is_under(s: &SpaceObjects, c: Collection, id: &str, set: &BTreeSet<Key>) -> bool {
    let p = s.place_in(c, id);
    [(Collection::Area, p.area), (Collection::Project, p.project), (Collection::Item, p.item)].into_iter().any(|(c, id)| id.is_some_and(|id| set.contains(&(c, id))))
}

/// What a move takes: the object, what's in it, and for each template the
/// open instances that are still where it is.
fn moving(s: &SpaceObjects, root: Key) -> BTreeSet<Key> {
    let mut set = BTreeSet::from([root]);
    add_contents(s, &mut set);
    let templates: Vec<Key> = set.iter().filter(|(c, id)| s.is_template(*c, id)).cloned().collect();
    for (c, template) in templates {
        for (id, m) in instances(s, c, &template).into_values() {
            if !m.is_deleted() && s.state(c, id) == "open" && s.place_in(c, id) == s.place_in(c, &template) {
                set.insert((c, id.clone()));
            }
        }
    }
    add_contents(s, &mut set);
    set
}

/// The destination's tag for each source tag: the one with the same title,
/// or else a copy, which goes in `made`.
struct Tags<'a> {
    from: &'a SpaceObjects,
    to: &'a SpaceObjects,
    known: BTreeMap<String, String>,
    made: Vec<(String, String)>,
}

impl Tags<'_> {
    fn of(&mut self, tag: &str, fresh: &mut impl FnMut() -> Result<String, EditError>) -> Result<Option<String>, EditError> {
        if let Some(t) = self.known.get(tag) {
            return Ok(Some(t.clone()));
        }
        let Some(title) = self.from.get(Collection::Tag, tag).filter(|t| !t.is_deleted()).and_then(title_of) else { return Ok(None) };
        let same = |m: &Merged| !m.is_deleted() && title_of(m) == Some(title);
        let there = self.to.objects.get(&Collection::Tag).into_iter().flatten().find(|(_, m)| same(m));
        let id = match there.map(|(id, _)| id).or_else(|| self.made.iter().find(|(_, t)| t == title).map(|(id, _)| id)) {
            Some(id) => id.clone(),
            None => {
                let id = if self.to.get(Collection::Tag, tag).is_none() { tag.to_owned() } else { fresh()? };
                self.made.push((id.clone(), title.to_owned()));
                id
            }
        };
        self.known.insert(tag.to_owned(), id.clone());
        Ok(Some(id))
    }
}

impl Device {
    /// Moves an area, a project or a to-do to another space, with everything
    /// in it, and returns the copy. A repeat template takes its open
    /// instances along. `placement` says where it goes there; without one
    /// it's loose. Fresh ids, where they're needed, come from `last_id`, as
    /// [`new_id`]'s do.
    ///
    /// Tags of the personal space stay private: on the way to a shared list
    /// they go on the user's plan. Between other spaces a tag becomes the
    /// destination's tag of that title, which is made if there's none. The
    /// user's plans follow, and on the way to the personal space their
    /// `schedule` becomes the to-do's own.
    ///
    /// This device shows the move at once. It's background work (§8.6), and
    /// the others keep seeing the originals until every copy has been sent.
    pub fn move_to_space(&mut self, o: &ObjectRef, dest: &SpaceRef, placement: Option<Value>, last_id: &mut Option<Tid>, now_micros: u64) -> Result<ObjectRef, EditError> {
        if !matches!(o.collection, Collection::Area | Collection::Project | Collection::Item) {
            return Err(EditError::InvalidValue("only areas, projects and to-dos move".into()));
        }
        if o.space == *dest {
            return Err(EditError::InvalidValue("it's in that space already".into()));
        }
        self.check_writable(&o.space, o.collection)?;
        self.check_writable(dest, o.collection)?;
        Self::validate(o.collection, &RegisterName::core("placement"), &placement)?;
        let from = SpaceObjects::read(&self.replica, &o.space).ok_or(EditError::UnknownSpace)?;
        let to = SpaceObjects::read(&self.replica, dest).ok_or(EditError::UnknownSpace)?;
        from.get(o.collection, &o.id).ok_or(EditError::NotFound)?;
        if from.is_deleted(o.collection, &o.id) {
            return Err(EditError::Deleted);
        }
        let now = Timestamp::from_ms((now_micros / 1000) as i64).ok_or(EditError::ClockExhausted)?;
        let clock_id = self.clock_id;
        let mut fresh = || new_id(last_id, now_micros, clock_id);
        let moving = moving(&from, (o.collection, o.id.clone()));

        // Ids stay the same, but for those already deleted there: something
        // that was there before and moved away.
        let mut ids: BTreeMap<Key, String> = BTreeMap::new();
        for key in &moving {
            let gone = to.get(key.0, &key.1).is_some_and(Merged::is_deleted);
            ids.insert(key.clone(), if gone { fresh()? } else { key.1.clone() });
        }
        let template_of = |c: Collection, id: &str| from.get(c, id).and_then(|m| instance_of(id, m)).filter(|(t, _)| moving.contains(&(c, t.clone())));
        for (c, id) in &moving {
            if let Some((template, day)) = template_of(*c, id) {
                let new = &ids[&(*c, template.clone())];
                if *new != template {
                    let new = instance_id(new, day);
                    ids.insert((*c, id.clone()), new);
                }
            }
        }

        let plans = views::plans(&self.replica);
        let personal = self.personal_space().cloned();
        let mut tags = Tags { from: &from, to: &to, known: BTreeMap::new(), made: Vec::new() };
        let (mut records, mut plan_records): (Records, Records) = (Vec::new(), Vec::new());
        for (c, id) in &moving {
            let (c, new) = (*c, &ids[&(*c, id.clone())]);
            let m = from.get(c, id).ok_or(EditError::NotFound)?;
            let mut registers: BTreeMap<RegisterName, Value> = m.registers.iter().filter_map(|(n, e)| Some((n.clone(), e.value.clone()?))).collect();
            let values = |m: &Merged| -> BTreeMap<RegisterName, Value> { m.registers.iter().filter_map(|(n, e)| Some((n.clone(), e.value.clone()?))).collect() };
            let mut plan = plans.get(&Subject::object(&o.space, c, id)).map(values).unwrap_or_default();
            let core = RegisterName::core;

            let place = if is_under(&from, c, id, &moving) {
                m.get("placement").cloned().map(|mut v| {
                    if let Some(p) = v.as_object_mut() {
                        for (key, parent) in [("area", Collection::Area), ("project", Collection::Project), ("heading", Collection::Heading), ("item", Collection::Item)] {
                            let Some(old) = p.remove(key) else { continue };
                            if let Some(new) = old.as_str().and_then(|old| ids.get(&(parent, old.to_owned()))) {
                                p.insert(key.into(), Value::str(new));
                            }
                        }
                    }
                    v
                })
            } else {
                placement.clone()
            };
            let loose = !["area", "project"].iter().any(|k| place.as_ref().is_some_and(|p| p.get(k).is_some()));
            registers.remove(&core("placement"));
            registers.extend(place.map(|p| (core("placement"), p)));

            if let Some((template, _)) = template_of(c, id) {
                if let Some(i) = registers.get_mut(&core("instanceOf")).and_then(Value::as_object_mut) {
                    i.insert("template".into(), Value::str(&ids[&(c, template)]));
                }
            }

            let own_tags = strings(registers.remove(&core("tags")).as_ref());
            let plan_tags = strings(plan.remove(&core("tags")).as_ref());
            let (mut new_tags, mut new_plan_tags) = (Vec::new(), Vec::new());
            if from.kind == SpaceKind::Personal {
                let live = |t: &String| from.get(Collection::Tag, t).is_some_and(|t| !t.is_deleted());
                new_plan_tags.extend(own_tags.into_iter().filter(live));
            } else {
                for t in own_tags {
                    new_tags.extend(tags.of(&t, &mut fresh)?);
                }
            }
            if to.kind == SpaceKind::Personal { &mut new_tags } else { &mut new_plan_tags }.extend(plan_tags);
            for (into, list) in [(&mut registers, new_tags), (&mut plan, new_plan_tags)] {
                let mut seen = BTreeSet::new();
                let list: Vec<Value> = list.into_iter().filter(|t| seen.insert(t.clone())).take(MAX_TAGS).map(Value::String).collect();
                if !list.is_empty() {
                    into.insert(core("tags"), Value::Array(list));
                }
            }

            if to.kind == SpaceKind::Personal {
                // The plan's schedule is when the user means to do it. A
                // loose to-do with none would fall into the inbox.
                registers.extend(plan.remove(&core("schedule")).map(|v| (core("schedule"), v)));
                if c == Collection::Item && loose {
                    registers.entry(core("schedule")).or_insert_with(|| obj! {"start" => Value::str("anytime")});
                }
                plan.remove(&core("placement"));
                plan.remove(&core("include"));
            } else if let Some(s) = registers.get_mut(&core("schedule")).and_then(Value::as_object_mut) {
                if s.get("start").and_then(Value::as_str) == Some("inbox") {
                    s.insert("start".into(), Value::str("anytime"));
                }
            }

            let mut record = own::created(c, &m.created_at.raw);
            for (name, value) in registers {
                let entry = self.fresh_entry(dest, c, new, &name, Some(value), now_micros)?;
                record = own::join(c, &record, &own::single(c, &name, &entry));
            }
            records.push((c, new.clone(), record));

            if let (Some(personal), false) = (&personal, plan.is_empty()) {
                self.check_writable(personal, Collection::Plan)?;
                let subject = Subject::object(dest, c, new);
                self.restart_deleted_plan(personal, &subject, now_micros)?;
                let mut record = obj! {"subject" => subject.to_value()};
                for (name, value) in plan {
                    let entry = self.fresh_entry(personal, Collection::Plan, &subject.rkey(), &name, Some(value), now_micros)?;
                    record = own::join(Collection::Plan, &record, &own::single(Collection::Plan, &name, &entry));
                }
                plan_records.push((Collection::Plan, subject.rkey(), record));
            }
        }
        for (id, title) in tags.made {
            let name = RegisterName::core("title");
            let entry = self.fresh_entry(dest, Collection::Tag, &id, &name, Some(Value::String(title)), now_micros)?;
            records.push((Collection::Tag, id, own::join(Collection::Tag, &own::created(Collection::Tag, &now.raw), &own::single(Collection::Tag, &name, &entry))));
        }
        // A template whose last instance stays behind would make that one
        // again: a tombstone says it has been and gone.
        for (c, id) in moving.iter().filter(|(c, id)| from.is_template(*c, id)) {
            let Some((day, (last, m))) = instances(&from, *c, id).pop_last() else { continue };
            let marker = instance_id(&ids[&(*c, id.clone())], day);
            if moving.contains(&(*c, last.clone())) || to.get(*c, &marker).is_some() {
                continue;
            }
            let closed = m.get("status").and_then(|s| s.get("at")?.as_str()).filter(|_| from.state(*c, last) != "open");
            let at = m.deleted.as_ref().map(|d| d.at.raw.as_str()).or(closed).unwrap_or(&now.raw);
            records.push((*c, marker, own::join(*c, &own::created(*c, &m.created_at.raw), &own::tombstone(*c, &obj! {"at" => Value::str(at)}))));
        }
        let tombstones: Records = ids
            .iter()
            .map(|((c, id), new)| {
                let deletion = obj! {"at" => Value::str(&now.raw), "movedTo" => Subject::object(dest, *c, new).to_value()};
                (*c, id.clone(), own::tombstone(*c, &deletion))
            })
            .collect();

        for (c, rkey, record) in &plan_records {
            self.check_size(personal.as_ref().unwrap_or(dest), *c, rkey, record)?;
        }
        self.write_background(dest, &records)?;
        self.write_background(&o.space, &tombstones)?;
        if let Some(personal) = &personal {
            self.write_background(personal, &plan_records)?;
        }
        let id = ids.remove(&(o.collection, o.id.clone())).ok_or(EditError::NotFound)?;
        Ok(ObjectRef { space: dest.clone(), collection: o.collection, id })
    }

    /// Where an object that was moved to another space is now, for a link
    /// to it (§5.6). `None` if it wasn't moved, or was deleted since. The
    /// space may be one this device doesn't sync.
    pub fn moved_to(&self, o: &ObjectRef) -> Option<ObjectRef> {
        let mut at = o.clone();
        for hop in 0..=MAX_HOPS {
            let Some(d) = self.object(&at.space, at.collection, &at.id).and_then(|m| m.deleted) else {
                return (hop > 0).then_some(at);
            };
            let next = Subject::from_value(d.moved_to()?)?;
            let (collection, id) = next.object?;
            at = ObjectRef { space: next.space, collection, id };
        }
        None
    }

    /// For an unsent tombstone of the user's, the copy it points at, if this
    /// device syncs the space it's in. If that has moved on, it's the copy at
    /// the end: waiting for one in between, itself held, could wait forever.
    fn copy_of(&self, state: &OwnState) -> Option<(SpaceRef, RecordPath, Copy)> {
        let OwnState::Record(v) = state else { return None };
        let mut deletion = Deletion::parse(v.get("deleted")?)?;
        for _ in 0..MAX_HOPS {
            let to = Subject::from_value(deletion.moved_to()?)?;
            let (c, id) = to.object?;
            let s = self.replica.space(&to.space)?;
            let path = RecordPath::new(c.nsid(), &id);
            match s.object(self.me(), c, &id).and_then(|m| m.deleted) {
                Some(d) if d.at < deletion.at => return Some((to.space, path, Copy::Lost)),
                Some(d) => deletion = d,
                None if s.is_dirty(self.me(), &path) => return Some((to.space, path, Copy::Unsent)),
                None => return Some((to.space, path, Copy::Landed)),
            }
        }
        None
    }

    /// Takes out of `paths` the tombstones of moves that haven't landed. A
    /// destination's are held until its last copy is sent, so that nobody
    /// sees a project gone with its to-dos still on the way.
    pub(crate) fn hold_moves(&self, s: &Space, paths: &mut Vec<RecordPath>) {
        let copies: BTreeMap<RecordPath, (SpaceRef, Copy)> =
            paths.iter().filter_map(|p| self.copy_of(&s.own[p].state).map(|(to, _, copy)| (p.clone(), (to, copy)))).collect();
        let waiting: BTreeSet<&SpaceRef> = copies.values().filter(|(_, c)| *c == Copy::Unsent).map(|(to, _)| to).collect();
        paths.retain(|p| copies.get(p).is_none_or(|(to, copy)| *copy != Copy::Lost && !waiting.contains(to)));
    }

    /// The unsent tombstones in `space` that point at a copy.
    fn unsent_moves(&self, space: &SpaceRef) -> Vec<(RecordPath, SpaceRef, RecordPath, Copy)> {
        let Some(s) = self.replica.space(space) else { return Vec::new() };
        let found = |p: RecordPath| self.copy_of(&s.own[&p].state).map(|(to, at, copy)| (p, to, at, copy));
        s.dirty_paths(self.me()).into_iter().filter_map(found).collect()
    }

    /// Brings back what was moved from `space` onto an id that had already
    /// been deleted.
    pub(crate) fn settle_moves(&mut self, space: &SpaceRef) {
        for (path, _, _, copy) in self.unsent_moves(space) {
            if copy == Copy::Lost {
                self.revert_own(space, &path);
            }
        }
    }

    /// The copy at `path` in `dest` won't be written: brings its original
    /// back, unless its tombstone has been sent.
    pub(crate) fn undo_move(&mut self, dest: &SpaceRef, path: &RecordPath) {
        let spaces: Vec<SpaceRef> = self.replica.spaces.keys().filter(|s| *s != dest).cloned().collect();
        for space in spaces {
            for (original, to, at, _) in self.unsent_moves(&space) {
                if to == *dest && at == *path {
                    self.revert_own(&space, &original);
                }
            }
        }
    }
}
