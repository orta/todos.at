//! The attodo lexicons (`lexicons/at/todos/*.json`), as validators for each
//! register (SPEC §5.5).
//!
//! A register whose value fails validation is dropped on its own, as if it had
//! no clock entry. Because that changes the merge, every implementation has to
//! accept exactly the same values. The rules here are the lexicons', plus the
//! formats the spec pins down in prose:
//!
//! - local dates are `YYYY-MM-DD` and must exist in the proleptic Gregorian
//!   calendar ([`crate::syntax::parse_local_date`]);
//! - local times are `HH:MM`, 00:00–23:59;
//! - an object reference names both `collection` and `id`, or neither.
//!
//! Lexicon objects are open: unknown properties inside them are allowed.
//! `maxLength` counts UTF-8 bytes, `maxGraphemes` extended grapheme clusters.

use crate::datetime::Timestamp;
use crate::syntax::{
    grapheme_len, is_valid_did, is_valid_nsid, is_valid_record_key, parse_local_date,
    parse_local_time, SpaceRef,
};
use crate::value::Value;

pub const AREA: &str = "at.todos.area";
pub const PROJECT: &str = "at.todos.project";
pub const HEADING: &str = "at.todos.heading";
pub const ITEM: &str = "at.todos.item";
pub const CHECKLIST_ITEM: &str = "at.todos.checklistItem";
pub const TAG: &str = "at.todos.tag";
pub const PLAN: &str = "at.todos.plan";
pub const JOIN: &str = "at.todos.join";
pub const SPACE_INFO: &str = "at.todos.spaceInfo";
pub const PERSONAL_SPACE: &str = "at.todos.personalSpace";
pub const SHARED_SPACE: &str = "at.todos.sharedSpace";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Collection {
    Area,
    Project,
    Heading,
    Item,
    ChecklistItem,
    Tag,
    Plan,
    Join,
    SpaceInfo,
}

impl Collection {
    pub const ALL: [Collection; 9] = [
        Collection::Area,
        Collection::Project,
        Collection::Heading,
        Collection::Item,
        Collection::ChecklistItem,
        Collection::Tag,
        Collection::Plan,
        Collection::Join,
        Collection::SpaceInfo,
    ];

    /// The collections whose records are overlays of merged objects (§4.1).
    pub const OBJECTS: [Collection; 6] = [
        Collection::Area,
        Collection::Project,
        Collection::Heading,
        Collection::Item,
        Collection::ChecklistItem,
        Collection::Tag,
    ];

    pub fn nsid(self) -> &'static str {
        match self {
            Collection::Area => AREA,
            Collection::Project => PROJECT,
            Collection::Heading => HEADING,
            Collection::Item => ITEM,
            Collection::ChecklistItem => CHECKLIST_ITEM,
            Collection::Tag => TAG,
            Collection::Plan => PLAN,
            Collection::Join => JOIN,
            Collection::SpaceInfo => SPACE_INFO,
        }
    }

    pub fn from_nsid(s: &str) -> Option<Collection> {
        Collection::ALL.into_iter().find(|c| c.nsid() == s)
    }

    pub fn is_object(self) -> bool {
        Collection::OBJECTS.contains(&self)
    }

    /// Whether a space of this type may hold the collection (§3.1).
    pub fn allowed_in(self, space_type: &str) -> bool {
        match space_type {
            PERSONAL_SPACE => self.is_object() || self == Collection::Plan,
            SHARED_SPACE => self != Collection::Plan,
            _ => false,
        }
    }

    /// The registers the lexicon declares.
    pub fn registers(self) -> &'static [&'static str] {
        match self {
            Collection::Area => &["title", "tags", "placement"],
            Collection::Project => &[
                "title", "notes", "status", "schedule", "deadline", "placement", "tags", "trashed",
                "repeat", "instanceOf",
            ],
            Collection::Heading => &["title", "placement", "archived"],
            Collection::Item => &[
                "title", "notes", "status", "schedule", "deadline", "placement", "tags",
                "assignees", "trashed", "repeat", "instanceOf",
            ],
            Collection::ChecklistItem => &["title", "status", "placement"],
            Collection::Tag => &["title", "shortcut", "placement"],
            Collection::Plan => &[
                "schedule", "reminder", "todayPosition", "deadlineDismissed", "tags", "placement",
                "include",
            ],
            Collection::Join | Collection::SpaceInfo => &[],
        }
    }

    /// Top-level properties that are never registers, even with a clock entry.
    pub fn is_reserved(self, prop: &str) -> bool {
        matches!(prop, "$type" | "createdAt" | "deleted" | "clock" | "ext")
            || (self == Collection::Plan && prop == "subject")
    }
}

fn string(v: &Value, max_bytes: usize, max_graphemes: Option<usize>) -> bool {
    let Some(s) = v.as_str() else { return false };
    if s.len() > max_bytes {
        return false;
    }
    match max_graphemes {
        // Each grapheme is at least one byte, so short strings need no count.
        Some(g) if s.len() > g => grapheme_len(s) <= g,
        _ => true,
    }
}

fn opt(o: &crate::value::Object, key: &str, check: impl Fn(&Value) -> bool) -> bool {
    o.get(key).is_none_or(check)
}

fn req(o: &crate::value::Object, key: &str, check: impl Fn(&Value) -> bool) -> bool {
    o.get(key).is_some_and(check)
}

fn record_key(v: &Value) -> bool {
    v.as_str().is_some_and(is_valid_record_key)
}

pub fn datetime(v: &Value) -> bool {
    v.as_str().and_then(Timestamp::parse).is_some()
}

pub fn local_date(v: &Value) -> bool {
    v.as_str().and_then(parse_local_date).is_some()
}

fn local_time(v: &Value) -> bool {
    v.as_str().and_then(parse_local_time).is_some()
}

fn position(v: &Value) -> bool {
    string(v, 256, None)
}

fn boolean(v: &Value) -> bool {
    matches!(v, Value::Bool(_))
}

fn array_of(v: &Value, max: usize, item: impl Fn(&Value) -> bool) -> bool {
    v.as_array().is_some_and(|a| a.len() <= max && a.iter().all(item))
}

pub fn status(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        req(o, "state", |s| s.as_str().is_some())
            && opt(o, "at", datetime)
            && opt(o, "by", |d| d.as_str().is_some_and(is_valid_did))
    })
}

pub fn schedule(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        req(o, "start", |s| s.as_str().is_some()) && opt(o, "date", local_date) && opt(o, "evening", boolean)
    })
}

/// `at.todos.defs#objectRef`, with `collection` and `id` both present or both absent.
pub fn object_ref(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        req(o, "space", |s| s.as_str().and_then(SpaceRef::parse).is_some())
            && opt(o, "collection", |c| c.as_str().is_some_and(is_valid_nsid))
            && opt(o, "id", record_key)
            && (o.contains_key("collection") == o.contains_key("id"))
    })
}

/// `at.todos.defs#deletion`.
pub fn deletion(v: &Value) -> bool {
    v.as_object().is_some_and(|o| req(o, "at", datetime) && opt(o, "movedTo", object_ref))
}

fn repeat(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        req(o, "rule", |r| string(r, 512, None))
            && opt(o, "mode", |m| m.as_str().is_some())
            && req(o, "anchor", local_date)
            && opt(o, "deadlineOffsetDays", |d| matches!(d, Value::Integer(n) if (0..=3650).contains(n)))
            && opt(o, "paused", boolean)
    })
}

fn instance_of(v: &Value) -> bool {
    v.as_object().is_some_and(|o| req(o, "template", record_key) && req(o, "date", local_date))
}

fn placement(c: Collection, v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    let pos = opt(o, "position", position);
    match c {
        Collection::Area => pos,
        Collection::Project => pos && opt(o, "area", record_key),
        Collection::Heading => pos && req(o, "project", record_key),
        Collection::Item => {
            pos && opt(o, "area", record_key) && opt(o, "project", record_key) && opt(o, "heading", record_key)
        }
        Collection::ChecklistItem => pos && req(o, "item", record_key),
        Collection::Tag => pos && opt(o, "parent", record_key),
        Collection::Plan => pos && opt(o, "area", record_key),
        Collection::Join | Collection::SpaceInfo => false,
    }
}

/// Whether `value` is valid for register `name` of collection `c`. Registers
/// the lexicon doesn't declare (from a newer draft) are accepted as they are.
pub fn validate_register(c: Collection, name: &str, value: &Value) -> bool {
    use Collection::*;
    let tag_title = c == Tag;
    match name {
        "title" if c.registers().contains(&"title") => {
            if tag_title {
                string(value, 1000, Some(100))
            } else {
                string(value, 10_000, Some(1000))
            }
        }
        "notes" if matches!(c, Project | Item) => string(value, 100_000, Some(10_000)),
        "status" if matches!(c, Project | Item | ChecklistItem) => status(value),
        "schedule" if matches!(c, Project | Item | Plan) => schedule(value),
        "deadline" if matches!(c, Project | Item) => local_date(value),
        "placement" if c.registers().contains(&"placement") => placement(c, value),
        "tags" if matches!(c, Area | Project | Item | Plan) => array_of(value, 50, record_key),
        "assignees" if c == Item => array_of(value, 20, |d| d.as_str().is_some_and(is_valid_did)),
        "trashed" if matches!(c, Project | Item) => boolean(value),
        "archived" if c == Heading => boolean(value),
        "repeat" if matches!(c, Project | Item) => repeat(value),
        "instanceOf" if matches!(c, Project | Item) => instance_of(value),
        "shortcut" if c == Tag => string(value, 16, Some(1)),
        "reminder" if c == Plan => value.as_object().is_some_and(|o| req(o, "time", local_time)),
        "todayPosition" if c == Plan => position(value),
        "deadlineDismissed" if c == Plan => local_date(value),
        "include" if c == Plan => value.as_str().is_some(),
        _ => !c.registers().contains(&name),
    }
}

/// `at.todos.spaceInfo`: title (1000 bytes / 100 graphemes), description
/// (3000 / 300), colour (`#RRGGBB`, 7 bytes), createdAt.
pub fn validate_space_info(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        req(o, "title", |t| string(t, 1000, Some(100)))
            && opt(o, "description", |d| string(d, 3000, Some(300)))
            && opt(o, "color", |c| string(c, 7, None))
            && req(o, "createdAt", datetime)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obj;

    #[test]
    fn registers_validate() {
        let c = Collection::Item;
        assert!(validate_register(c, "title", &Value::str("hi")));
        assert!(!validate_register(c, "title", &Value::Integer(1)));
        assert!(validate_register(c, "status", &obj! {"state" => Value::str("weird")}));
        assert!(!validate_register(c, "status", &obj! {"at" => Value::str("2026-12-05T10:00:00Z")}));
        assert!(validate_register(c, "deadline", &Value::str("2026-02-28")));
        assert!(!validate_register(c, "deadline", &Value::str("2026-02-29")));
        assert!(validate_register(c, "futureThing", &Value::Integer(4)));
        // A register the item lexicon doesn't declare is carried as unknown.
        assert!(validate_register(c, "archived", &Value::str("anything")));
        assert!(validate_register(Collection::Tag, "shortcut", &Value::str("👍🏽")));
        assert!(!validate_register(Collection::Tag, "shortcut", &Value::str("ab")));
        assert!(validate_register(Collection::Heading, "placement", &obj! {"project" => Value::str("p1")}));
        assert!(!validate_register(Collection::Heading, "placement", &obj! {}));
    }

    #[test]
    fn object_refs() {
        let space = Value::str("at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22");
        assert!(object_ref(&obj! {"space" => space.clone()}));
        assert!(object_ref(&obj! {"space" => space.clone(), "collection" => Value::str(ITEM), "id" => Value::str("x")}));
        assert!(!object_ref(&obj! {"space" => space, "id" => Value::str("x")}));
    }
}
