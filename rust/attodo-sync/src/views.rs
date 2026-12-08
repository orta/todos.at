//! Repair rules (SPEC §5.8) and views (§6): which list each to-do and
//! project appears in, for one viewer on one day. Pure: reads a [`Replica`]
//! and writes nothing.
//!
//! List membership is a MUST in the spec, so every implementation has to
//! compute the same lists. Orders are SHOULD; this module fixes one
//! precisely (documented on each list), and every app built on this crate
//! (natively, or through the WebAssembly build) uses it.
//!
//! A repeat template (§7) is listed only in Upcoming, once, with the date of
//! its next occurrence. [`crate::todos`] gives the ones after that.

use crate::datetime::Timestamp;
use crate::merge::Merged;
use crate::overlay::{parse_overlay, RegisterName};
use crate::plan::Subject;
use crate::repeat::{instance_of, Repeat, Repeats};
use crate::replica::{Replica, SpaceKind};
use crate::schema::{self, Collection};
use crate::syntax::{parse_local_date, LocalDate, SpaceRef};
use crate::value::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// One object, wherever it lives.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectRef {
    pub space: SpaceRef,
    pub collection: Collection,
    pub id: String,
}

/// A to-do or project in a list, with the date that placed it there, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub object: ObjectRef,
    pub date: Option<LocalDate>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lists {
    pub inbox: Vec<Listed>,
    /// Today, including This Evening.
    pub today: Vec<Listed>,
    /// The subset of `today` with `evening: true`, in the same order.
    pub evening: Vec<Listed>,
    pub upcoming: Vec<Listed>,
    pub anytime: Vec<Listed>,
    pub someday: Vec<Listed>,
    pub logbook: Vec<Listed>,
    pub trash: Vec<Listed>,
}

/// An effective schedule (§6.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub start: String,
    pub date: Option<LocalDate>,
    pub evening: bool,
}

impl Schedule {
    fn parse(v: &Value) -> Option<Schedule> {
        if !schema::schedule(v) {
            return None;
        }
        Some(Schedule {
            start: v.get("start")?.as_str()?.to_owned(),
            date: v.get("date").and_then(Value::as_str).and_then(parse_local_date),
            evening: v.get("evening").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    fn of(start: &str) -> Schedule {
        Schedule { start: start.to_owned(), date: None, evening: false }
    }
}

/// The sibling order of §4.2: by position as bytes, then id; those without a
/// position after, by `createdAt`, then id.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PositionKey {
    At(Vec<u8>, String),
    Unplaced(Timestamp, String),
}

impl PositionKey {
    /// The key of the object `id`, from its merge. One that doesn't exist
    /// sorts last.
    pub(crate) fn of(id: &str, m: Option<&Merged>) -> PositionKey {
        match string_at(m.and_then(|m| m.get("placement")), "position") {
            Some(p) => PositionKey::At(p.as_bytes().to_vec(), id.to_owned()),
            None => PositionKey::Unplaced(m.map(|m| m.created_at.clone()).unwrap_or_else(|| Timestamp { ms: i64::MAX, raw: String::new() }), id.to_owned()),
        }
    }
}

/// Today's order: the viewer's `todayPosition` first (those without one
/// after), then date, then position.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TodayKey {
    At(Vec<u8>),
    Unset,
}

/// Where an object is, by id, after the repairs of §5.8.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// A to-do's area may be its project's.
    pub area: Option<String>,
    pub project: Option<String>,
    pub heading: Option<String>,
    /// A checklist item's to-do.
    pub item: Option<String>,
    /// A tag's parent.
    pub parent: Option<String>,
}

/// One space's objects, merged, with the repairs of §5.8 available.
pub struct SpaceObjects {
    pub space: SpaceRef,
    pub kind: SpaceKind,
    pub objects: BTreeMap<Collection, BTreeMap<String, Merged>>,
}

fn string_at<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a str> {
    v?.get(key)?.as_str()
}

impl SpaceObjects {
    pub fn read(replica: &Replica, space: &SpaceRef) -> Option<SpaceObjects> {
        let s = replica.space(space)?;
        let objects = Collection::OBJECTS.iter().map(|c| (*c, s.objects(&replica.me, *c))).collect();
        Some(SpaceObjects { space: space.clone(), kind: s.kind, objects })
    }

    /// Just the objects that decide the place and state of one: itself and
    /// what it's under, or for a tag every tag.
    pub fn around(replica: &Replica, space: &SpaceRef, c: Collection, id: &str) -> Option<SpaceObjects> {
        let s = replica.space(space)?;
        let mut objects: BTreeMap<Collection, BTreeMap<String, Merged>> = BTreeMap::new();
        if c == Collection::Tag {
            objects.insert(c, s.objects(&replica.me, c));
        }
        let mut todo = vec![(c, id.to_owned())];
        while let Some((c, id)) = todo.pop() {
            if objects.get(&c).is_some_and(|o| o.contains_key(&id)) {
                continue;
            }
            let Some(m) = s.object(&replica.me, c, &id) else { continue };
            for (key, parent) in [("area", Collection::Area), ("project", Collection::Project), ("heading", Collection::Heading), ("item", Collection::Item)] {
                if let Some(p) = string_at(m.get("placement"), key) {
                    todo.push((parent, p.to_owned()));
                }
            }
            objects.entry(c).or_default().insert(id, m);
        }
        Some(SpaceObjects { space: space.clone(), kind: s.kind, objects })
    }

    pub fn get(&self, c: Collection, id: &str) -> Option<&Merged> {
        self.objects.get(&c)?.get(id)
    }

    /// Where an object is, after repairs.
    pub fn place(&self, c: Collection, id: &str) -> Place {
        let mut p = self.place_in(c, id);
        if c == Collection::Tag {
            p.parent = self.tag_parents().remove(id).flatten();
        }
        p
    }

    /// [`place`](Self::place), but for a tag's parent.
    pub(crate) fn place_in(&self, c: Collection, id: &str) -> Place {
        let own = |s: &str| s.to_owned();
        match c {
            Collection::Project => Place { area: self.area_of(c, id).map(own), ..Place::default() },
            Collection::Heading => Place { project: self.project_of(c, id).map(own), ..Place::default() },
            Collection::Item => Place {
                area: self.effective_area(c, id).map(own),
                project: self.project_of(c, id).map(own),
                heading: self.heading_of(id).map(own),
                ..Place::default()
            },
            Collection::ChecklistItem => Place { item: self.item_of(id).map(own), ..Place::default() },
            _ => Place::default(),
        }
    }

    /// A checklist item's to-do, if it exists.
    fn item_of(&self, id: &str) -> Option<&str> {
        string_at(self.placement(Collection::ChecklistItem, id), "item").filter(|i| self.exists(Collection::Item, i))
    }

    /// Whether readers hide an object (§5.8): it's deleted, under a deleted
    /// parent, or a checklist item whose to-do doesn't exist.
    pub fn is_hidden(&self, c: Collection, id: &str) -> bool {
        self.is_deleted(c, id) || (c == Collection::ChecklistItem && self.item_of(id).is_none())
    }

    fn exists(&self, c: Collection, id: &str) -> bool {
        self.get(c, id).is_some()
    }

    fn placement(&self, c: Collection, id: &str) -> Option<&Value> {
        self.get(c, id)?.get("placement")
    }

    /// The project a to-do or heading is in, if it exists.
    pub fn project_of(&self, c: Collection, id: &str) -> Option<&str> {
        let p = string_at(self.placement(c, id), "project")?;
        self.exists(Collection::Project, p).then_some(p)
    }

    /// The area an object is placed in directly. A to-do with a project
    /// ignores its area (§5.8: project wins).
    pub fn area_of(&self, c: Collection, id: &str) -> Option<&str> {
        if c == Collection::Item && self.project_of(c, id).is_some() {
            return None;
        }
        let a = string_at(self.placement(c, id), "area")?;
        self.exists(Collection::Area, a).then_some(a)
    }

    /// A to-do's heading, if it exists and is in the to-do's project.
    pub fn heading_of(&self, id: &str) -> Option<&str> {
        let h = string_at(self.placement(Collection::Item, id), "heading")?;
        let project = self.project_of(Collection::Item, id)?;
        (self.exists(Collection::Heading, h) && self.project_of(Collection::Heading, h) == Some(project)).then_some(h)
    }

    /// The area a to-do belongs to, directly or through its project.
    pub fn effective_area(&self, c: Collection, id: &str) -> Option<&str> {
        match self.project_of(c, id) {
            Some(p) if c == Collection::Item => self.area_of(Collection::Project, p),
            _ => self.area_of(c, id),
        }
    }

    /// The objects whose state an object inherits (§5.8).
    fn parents(&self, c: Collection, id: &str) -> Vec<(Collection, &str)> {
        let mut out = Vec::new();
        match c {
            Collection::Item => {
                if let Some(p) = self.project_of(c, id) {
                    out.push((Collection::Project, p));
                }
                if let Some(h) = self.heading_of(id) {
                    out.push((Collection::Heading, h));
                }
                if let Some(a) = self.area_of(c, id) {
                    out.push((Collection::Area, a));
                }
            }
            Collection::Project => {
                if let Some(a) = self.area_of(c, id) {
                    out.push((Collection::Area, a));
                }
            }
            Collection::Heading => {
                if let Some(p) = self.project_of(c, id) {
                    out.push((Collection::Project, p));
                }
            }
            Collection::ChecklistItem => {
                if let Some(i) = self.item_of(id) {
                    out.push((Collection::Item, i));
                }
            }
            _ => {}
        }
        out
    }

    /// Deleted, or under a deleted parent. Parent chains are at most three
    /// long (to-do, heading, project, area), so there is no cycle to guard.
    pub fn is_deleted(&self, c: Collection, id: &str) -> bool {
        self.get(c, id).is_none_or(Merged::is_deleted) || self.parents(c, id).iter().any(|(pc, pid)| self.is_deleted(*pc, pid))
    }

    /// Trashed, or under a trashed parent.
    pub fn is_trashed(&self, c: Collection, id: &str) -> bool {
        self.own_trashed(c, id) || self.parents(c, id).iter().any(|(pc, pid)| self.is_trashed(*pc, pid))
    }

    fn own_trashed(&self, c: Collection, id: &str) -> bool {
        self.get(c, id).and_then(|m| m.get("trashed")).and_then(Value::as_bool).unwrap_or(false)
    }

    /// `status.state`, `open` when unset.
    pub fn state(&self, c: Collection, id: &str) -> &str {
        string_at(self.get(c, id).and_then(|m| m.get("status")), "state").unwrap_or("open")
    }

    pub fn is_template(&self, c: Collection, id: &str) -> bool {
        self.get(c, id).is_some_and(|m| m.get("repeat").is_some())
    }

    fn is_closed(&self, c: Collection, id: &str) -> bool {
        match c {
            Collection::Project => matches!(self.state(c, id), "completed" | "canceled"),
            Collection::Heading => self.get(c, id).and_then(|m| m.get("archived")).and_then(Value::as_bool).unwrap_or(false),
            _ => false,
        }
    }

    /// §6.3.
    pub fn is_active(&self, c: Collection, id: &str) -> bool {
        !self.is_template(c, id) && self.is_open(c, id)
    }

    /// What §6.3 asks of anything but a template. A template that is open
    /// makes instances.
    fn is_open(&self, c: Collection, id: &str) -> bool {
        !self.is_deleted(c, id)
            && !self.is_trashed(c, id)
            && self.state(c, id) == "open"
            && !self.ancestors(c, id).iter().any(|(pc, pid)| self.is_closed(*pc, pid))
    }

    /// Every template that makes instances, with its rule.
    pub(crate) fn templates(&self) -> Vec<(Collection, &str, Repeat)> {
        [Collection::Item, Collection::Project]
            .into_iter()
            .flat_map(|c| self.objects.get(&c).into_iter().flatten().map(move |(id, m)| (c, id, m)))
            .filter_map(|(c, id, m)| Some((c, id.as_str(), Repeat::of(m)?)))
            .filter(|(c, id, _)| self.is_open(*c, id))
            .collect()
    }

    fn ancestors(&self, c: Collection, id: &str) -> Vec<(Collection, &str)> {
        let mut out = Vec::new();
        let mut stack = self.parents(c, id);
        while let Some(p) = stack.pop() {
            stack.extend(self.parents(p.0, p.1));
            out.push(p);
        }
        out
    }

    pub fn position_key(&self, c: Collection, id: &str) -> PositionKey {
        PositionKey::of(id, self.get(c, id))
    }

    /// The checklist of a to-do, in order. Items whose to-do doesn't exist
    /// are hidden (§5.8), as are deleted ones.
    pub fn checklist(&self, item: &str) -> Vec<&str> {
        if !self.exists(Collection::Item, item) {
            return Vec::new();
        }
        let mut out: Vec<&str> = self
            .objects
            .get(&Collection::ChecklistItem)
            .into_iter()
            .flatten()
            .filter(|(id, m)| !m.is_deleted() && string_at(m.get("placement"), "item") == Some(item) && !self.is_deleted(Collection::ChecklistItem, id))
            .map(|(id, _)| id.as_str())
            .collect();
        out.sort_by_cached_key(|id| self.position_key(Collection::ChecklistItem, id));
        out
    }

    /// Tag parents after repair (§5.8): references to tags that don't exist
    /// are dropped, and in each parent cycle the link of the tag with the
    /// greatest id is dropped.
    pub fn tag_parents(&self) -> BTreeMap<String, Option<String>> {
        let tags = self.objects.get(&Collection::Tag).cloned().unwrap_or_default();
        let mut parent: BTreeMap<String, Option<String>> = tags
            .iter()
            .filter(|(_, m)| !m.is_deleted())
            .map(|(id, m)| (id.clone(), string_at(m.get("placement"), "parent").map(str::to_owned)))
            .collect();
        let live: BTreeSet<String> = parent.keys().cloned().collect();
        for p in parent.values_mut() {
            if p.as_ref().is_some_and(|p| !live.contains(p)) {
                *p = None;
            }
        }
        // Each tag has at most one parent, so every cycle is found by
        // walking up from any of its members.
        let mut done: BTreeSet<String> = BTreeSet::new();
        for start in live.iter() {
            let mut path: Vec<String> = Vec::new();
            let mut cur = Some(start.clone());
            while let Some(t) = cur {
                if done.contains(&t) {
                    break;
                }
                if let Some(i) = path.iter().position(|x| *x == t) {
                    let max = path[i..].iter().max().expect("cycle").clone();
                    parent.insert(max, None);
                    break;
                }
                path.push(t.clone());
                cur = parent.get(&t).cloned().flatten();
            }
            done.extend(path);
        }
        parent
    }
}

/// The viewer's plans, by subject.
pub fn plans(replica: &Replica) -> BTreeMap<Subject, Merged> {
    let mut out = BTreeMap::new();
    let Some((space, s)) = replica.spaces.iter().find(|(_, s)| s.kind == SpaceKind::Personal) else { return out };
    let _ = space;
    for rkey in s.rkeys(&replica.me, Collection::Plan) {
        let path = crate::replica::RecordPath::new(schema::PLAN, &rkey);
        let Some(v) = s.own_record(&replica.me, &path) else { continue };
        let Some(subject) = v.get("subject").and_then(Subject::from_value) else { continue };
        // A plan must sit at its subject's key, or apps would disagree on
        // which record is the plan.
        if subject.rkey() != rkey {
            continue;
        }
        if let Some(o) = parse_overlay(Collection::Plan, v) {
            out.insert(
                subject,
                Merged { created_at: Timestamp { ms: 0, raw: String::new() }, deleted: None, registers: o.registers },
            );
        }
    }
    out
}

pub struct Viewer<'a> {
    pub me: &'a str,
    pub today: LocalDate,
    /// See [`crate::device::Device::utc_offset_minutes`].
    pub utc_offset_minutes: i32,
    pub plans: &'a BTreeMap<Subject, Merged>,
}

impl Viewer<'_> {
    fn plan_get(&self, subject: &Subject, name: &str) -> Option<&Value> {
        self.plans.get(subject)?.registers.get(&RegisterName::core(name))?.value.as_ref()
    }

    /// `reminder` or `tags`, from the viewer's plan for an object, or for
    /// an instance whose plan never set it, from the plan for its template
    /// (§7).
    pub(crate) fn personal(&self, s: &SpaceObjects, c: Collection, id: &str, name: &str) -> Option<&Value> {
        let name = RegisterName::core(name);
        let entry = |id: &str| self.plans.get(&Subject::object(&s.space, c, id))?.registers.get(&name);
        let own = entry(id).or_else(|| entry(&instance_of(id, s.get(c, id)?)?.0));
        own?.value.as_ref()
    }

    /// §6.1.
    pub fn schedule(&self, s: &SpaceObjects, c: Collection, id: &str) -> Schedule {
        if s.kind == SpaceKind::Shared {
            if let Some(sch) = self.plan_get(&Subject::object(&s.space, c, id), "schedule").and_then(Schedule::parse) {
                return sch;
            }
        }
        if let Some(sch) = s.get(c, id).and_then(|m| m.get("schedule")).and_then(Schedule::parse) {
            return sch;
        }
        let loose = c == Collection::Item && s.project_of(c, id).is_none() && s.area_of(c, id).is_none();
        if s.kind == SpaceKind::Personal && loose {
            Schedule::of("inbox")
        } else {
            Schedule::of("anytime")
        }
    }

    /// The `include` setting for a shared object: from the plan for its
    /// project, else its area, else the space; `all` by default.
    fn include(&self, s: &SpaceObjects, c: Collection, id: &str) -> String {
        let mut subjects = Vec::new();
        match c {
            Collection::Project => subjects.push(Subject::object(&s.space, c, id)),
            _ => {
                if let Some(p) = s.project_of(c, id) {
                    subjects.push(Subject::object(&s.space, Collection::Project, p));
                }
            }
        }
        if let Some(a) = s.effective_area(c, id) {
            subjects.push(Subject::object(&s.space, Collection::Area, a));
        }
        subjects.push(Subject::space(&s.space));
        subjects
            .iter()
            .find_map(|sub| self.plan_get(sub, "include").and_then(Value::as_str))
            .unwrap_or("all")
            .to_owned()
    }

    /// §6.2. Projects in shared spaces have no assignees: they are relevant
    /// unless the viewer's `include` for them is `none`.
    pub fn is_relevant(&self, s: &SpaceObjects, c: Collection, id: &str) -> bool {
        if s.kind == SpaceKind::Personal {
            return true;
        }
        if c == Collection::Item {
            let assignees: Vec<&str> = s
                .get(c, id)
                .and_then(|m| m.get("assignees"))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !assignees.is_empty() {
                return assignees.contains(&self.me);
            }
            return self.include(s, c, id) == "all";
        }
        self.include(s, c, id) != "none"
    }

    fn deadline(&self, s: &SpaceObjects, c: Collection, id: &str) -> Option<LocalDate> {
        s.get(c, id)?.get("deadline")?.as_str().and_then(parse_local_date)
    }

    fn deadline_applies(&self, s: &SpaceObjects, c: Collection, id: &str, deadline: LocalDate) -> bool {
        let dismissed = self
            .plan_get(&Subject::object(&s.space, c, id), "deadlineDismissed")
            .and_then(Value::as_str)
            .and_then(parse_local_date);
        dismissed != Some(deadline)
    }

    fn today_position(&self, s: &SpaceObjects, c: Collection, id: &str) -> TodayKey {
        match self.plan_get(&Subject::object(&s.space, c, id), "todayPosition").and_then(Value::as_str) {
            Some(p) => TodayKey::At(p.as_bytes().to_vec()),
            None => TodayKey::Unset,
        }
    }
}

/// Every list, for one viewer on one day, across all the spaces in the
/// replica.
pub fn lists(replica: &Replica, today: LocalDate, utc_offset_minutes: i32) -> Lists {
    let plans = plans(replica);
    let viewer = Viewer { me: &replica.me, today, utc_offset_minutes, plans: &plans };
    let spaces: Vec<SpaceObjects> = replica.spaces.keys().filter_map(|s| SpaceObjects::read(replica, s)).collect();
    lists_of(&viewer, &spaces)
}

type Sorted<K> = Vec<(K, Listed)>;

fn finish<K: Ord>(mut v: Sorted<K>) -> Vec<Listed> {
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.into_iter().map(|(_, l)| l).collect()
}

/// Anytime's order: by space, then area, then project, then position.
type AnytimeKey = (SpaceRef, Option<PositionKey>, Option<PositionKey>, PositionKey, ObjectRef);

pub fn lists_of(viewer: &Viewer, spaces: &[SpaceObjects]) -> Lists {
    let today = viewer.today;
    let mut inbox: Sorted<(PositionKey, ObjectRef)> = Vec::new();
    let mut today_l: Sorted<(TodayKey, Option<LocalDate>, PositionKey, ObjectRef)> = Vec::new();
    let mut evening = BTreeSet::new();
    let mut upcoming: Sorted<(LocalDate, PositionKey, ObjectRef)> = Vec::new();
    let mut anytime: Sorted<AnytimeKey> = Vec::new();
    let mut someday: Sorted<(PositionKey, ObjectRef)> = Vec::new();
    let mut logbook: Sorted<(std::cmp::Reverse<Option<Timestamp>>, ObjectRef)> = Vec::new();
    let mut trash: Sorted<(PositionKey, ObjectRef)> = Vec::new();

    for s in spaces {
        // Upcoming: each template's next occurrence.
        let templates = s.templates();
        if !templates.is_empty() {
            let repeats = Repeats::read(s, viewer.utc_offset_minutes);
            for (c, id, repeat) in templates.into_iter().filter(|(c, id, _)| viewer.is_relevant(s, *c, id)) {
                for d in repeats.after(&repeat, c, id, today, 1) {
                    let object = ObjectRef { space: s.space.clone(), collection: c, id: id.to_owned() };
                    upcoming.push(((d, s.position_key(c, id), object.clone()), Listed { object, date: Some(d) }));
                }
            }
        }
        for c in [Collection::Item, Collection::Project] {
            let Some(objs) = s.objects.get(&c) else { continue };
            for id in objs.keys() {
                let r = ObjectRef { space: s.space.clone(), collection: c, id: id.clone() };
                let pos = s.position_key(c, id);
                let listed = |date| Listed { object: r.clone(), date };
                let deleted = s.is_deleted(c, id);
                if deleted || !viewer.is_relevant(s, c, id) {
                    continue;
                }
                // Trash: trashed itself (not only through a parent).
                if s.own_trashed(c, id) {
                    trash.push(((pos.clone(), r.clone()), listed(None)));
                }
                // Logbook: closed, or in a closed project or archived
                // heading; not trashed.
                if !s.is_trashed(c, id) && !s.is_template(c, id) {
                    let closed = matches!(s.state(c, id), "completed" | "canceled");
                    let in_closed = c == Collection::Item && s.ancestors(c, id).iter().any(|(pc, pid)| s.is_closed(*pc, pid));
                    if closed || in_closed {
                        let at = s.get(c, id).and_then(|m| m.get("status")).and_then(|v| v.get("at")).and_then(Value::as_str).and_then(Timestamp::parse);
                        logbook.push(((std::cmp::Reverse(at), r.clone()), listed(None)));
                    }
                }
                if !s.is_active(c, id) {
                    continue;
                }
                let sch = viewer.schedule(s, c, id);
                let deadline = viewer.deadline(s, c, id);
                // Today.
                let by_date = sch.date.is_some_and(|d| d <= today);
                let by_deadline = deadline.is_some_and(|d| d <= today && viewer.deadline_applies(s, c, id, d));
                if by_date || by_deadline {
                    let date = sch.date.filter(|d| *d <= today).or(deadline);
                    today_l.push(((viewer.today_position(s, c, id), date, pos.clone(), r.clone()), listed(date)));
                    if sch.evening {
                        evening.insert(r.clone());
                    }
                }
                // Upcoming.
                if let Some(d) = sch.date.filter(|d| *d > today) {
                    upcoming.push(((d, pos.clone(), r.clone()), listed(Some(d))));
                }
                if let Some(d) = deadline.filter(|d| *d > today && sch.date != Some(*d)) {
                    upcoming.push(((d, pos.clone(), r.clone()), listed(Some(d))));
                }
                // Inbox.
                if c == Collection::Item && s.kind == SpaceKind::Personal && sch.start == "inbox" && sch.date.is_none() {
                    inbox.push(((pos.clone(), r.clone()), listed(None)));
                }
                // Anytime: dated today or earlier, or undated `anytime`, but
                // not to-dos in a project that is itself someday.
                let undated_anytime = sch.date.is_none() && sch.start == "anytime";
                let in_someday_project = c == Collection::Item
                    && s.project_of(c, id).is_some_and(|p| viewer.schedule(s, Collection::Project, p).start == "someday" && viewer.schedule(s, Collection::Project, p).date.is_none());
                if (by_date || undated_anytime) && !in_someday_project {
                    let area = s.effective_area(c, id).map(|a| s.position_key(Collection::Area, a));
                    let project = match c {
                        Collection::Item => s.project_of(c, id).map(|p| s.position_key(Collection::Project, p)),
                        _ => Some(pos.clone()),
                    };
                    anytime.push(((s.space.clone(), area, project, pos.clone(), r.clone()), listed(sch.date)));
                }
                // Someday: projects and loose to-dos.
                let loose = c == Collection::Project || (s.project_of(c, id).is_none() && s.area_of(c, id).is_none());
                if sch.date.is_none() && sch.start == "someday" && loose {
                    someday.push(((pos.clone(), r.clone()), listed(None)));
                }
            }
        }
    }
    let today_list = finish(today_l);
    let evening_list = today_list.iter().filter(|l| evening.contains(&l.object)).cloned().collect();
    Lists {
        inbox: finish(inbox),
        today: today_list,
        evening: evening_list,
        upcoming: finish(upcoming),
        anytime: finish(anytime),
        someday: finish(someday),
        logbook: finish(logbook),
        trash: finish(trash),
    }
}

impl PartialOrd for Listed {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.object.cmp(&other.object).then(self.date.cmp(&other.date)))
    }
}
