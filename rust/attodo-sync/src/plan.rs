//! Plans (SPEC §4.9): the user's private layer over an object or a space.

use crate::lthash::hex;
use crate::schema::{self, Collection};
use crate::syntax::SpaceRef;
use crate::value::Value;
use sha2::{Digest, Sha256};

/// What a plan is about: a space, or one object in it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Subject {
    pub space: SpaceRef,
    pub object: Option<(Collection, String)>,
}

impl Subject {
    pub fn space(space: &SpaceRef) -> Subject {
        Subject { space: space.clone(), object: None }
    }

    pub fn object(space: &SpaceRef, collection: Collection, id: &str) -> Subject {
        Subject { space: space.clone(), object: Some((collection, id.to_owned())) }
    }

    /// `space` or `space + " " + collection + " " + id`.
    pub fn key(&self) -> String {
        match &self.object {
            None => self.space.to_string(),
            Some((c, id)) => format!("{} {} {}", self.space, c.nsid(), id),
        }
    }

    /// The first 32 hex characters of SHA-256 of the subject key.
    pub fn rkey(&self) -> String {
        hex(&Sha256::digest(self.key().as_bytes()))[..32].to_owned()
    }

    pub fn to_value(&self) -> Value {
        match &self.object {
            None => crate::obj! {"space" => Value::String(self.space.to_string())},
            Some((c, id)) => crate::obj! {
                "space" => Value::String(self.space.to_string()),
                "collection" => Value::str(c.nsid()),
                "id" => Value::str(id),
            },
        }
    }

    /// Reads a plan's `subject`. Subjects naming a collection attodo doesn't
    /// know are not plans this version can apply.
    pub fn from_value(v: &Value) -> Option<Subject> {
        if !schema::object_ref(v) {
            return None;
        }
        let space = SpaceRef::parse(v.get("space")?.as_str()?)?;
        match (v.get("collection"), v.get("id")) {
            (None, None) => Some(Subject::space(&space)),
            (Some(c), Some(id)) => Some(Subject::object(&space, Collection::from_nsid(c.as_str()?)?, id.as_str()?)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rkey_is_derived_from_subject() {
        let s = SpaceRef::parse("at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22").unwrap();
        let sub = Subject::object(&s, Collection::Item, "3mfa2xyzabc22");
        assert_eq!(sub.key(), "at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22 at.todos.item 3mfa2xyzabc22");
        assert_eq!(sub.rkey().len(), 32);
        assert_eq!(Subject::from_value(&sub.to_value()), Some(sub));
    }
}
