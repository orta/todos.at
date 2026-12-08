//! Reading a call's arguments: a JSON object, by name.

use crate::R;
use attodo_sync::plan::Subject;
use attodo_sync::syntax::{LocalDate, SpaceRef};
use attodo_sync::todos::When;
use attodo_sync::value::Value;
use attodo_sync::views::ObjectRef;
use serde_json::{Map, Value as J};

/// A call's arguments; `null` is none.
pub struct Args<'a>(Option<&'a Map<String, J>>);

/// Epoch microseconds, as a JSON number: exact up to 2^53, as JavaScript's.
const MAX_MICROS: f64 = 9_007_199_254_740_991.0;

impl<'a> Args<'a> {
    pub fn of(j: &'a J) -> R<Args<'a>> {
        match j {
            J::Null => Ok(Args(None)),
            J::Object(m) => Ok(Args(Some(m))),
            _ => Err("args isn't a JSON object".into()),
        }
    }

    /// A field; `null` counts as absent.
    pub fn opt(&self, k: &str) -> Option<&'a J> {
        self.0?.get(k).filter(|v| !v.is_null())
    }

    pub fn field(&self, k: &str) -> R<&'a J> {
        self.opt(k).ok_or_else(|| format!("{k} is missing"))
    }

    pub fn str(&self, k: &str) -> R<&'a str> {
        self.field(k)?.as_str().ok_or_else(|| format!("{k} isn't a string"))
    }

    pub fn opt_str(&self, k: &str) -> R<Option<&'a str>> {
        self.opt(k).map(|v| v.as_str().ok_or_else(|| format!("{k} isn't a string"))).transpose()
    }

    pub fn bool(&self, k: &str) -> R<bool> {
        self.field(k)?.as_bool().ok_or_else(|| format!("{k} isn't a boolean"))
    }

    pub fn space(&self, k: &str) -> R<SpaceRef> {
        crate::space(self.str(k)?)
    }

    pub fn date(&self, k: &str) -> R<LocalDate> {
        crate::date(self.str(k)?)
    }

    pub fn when(&self, k: &str) -> R<When> {
        crate::when(self.str(k)?)
    }

    pub fn object(&self, k: &str) -> R<ObjectRef> {
        crate::object_ref(self.field(k)?)
    }

    /// Epoch microseconds: a whole number, or a fraction, which is dropped.
    pub fn micros(&self, k: &str) -> R<u64> {
        let n = self.field(k)?;
        if let Some(u) = n.as_u64() {
            if u as f64 <= MAX_MICROS {
                return Ok(u);
            }
        }
        match n.as_f64() {
            Some(f) if f.is_finite() && (0.0..=MAX_MICROS).contains(&f) => Ok(f.floor() as u64),
            _ => Err(format!("{k} isn't a time in epoch microseconds: {n}")),
        }
    }

    /// A register's new value; none clears it.
    pub fn value(&self, k: &str) -> R<Option<Value>> {
        self.opt(k).map(crate::value).transpose()
    }

    pub fn subject(&self, k: &str) -> R<Subject> {
        crate::subject(self.field(k)?)
    }

    pub fn objects(&self, k: &str) -> R<Vec<ObjectRef>> {
        self.field(k)?.as_array().ok_or_else(|| format!("{k} isn't an array"))?.iter().map(crate::object_ref).collect()
    }

    /// A whole number between `min` and `max`.
    pub fn int(&self, k: &str, min: i64, max: i64) -> R<i64> {
        let n = self.field(k)?;
        let whole = n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 1e15).map(|f| f as i64));
        whole.filter(|n| (min..=max).contains(n)).ok_or_else(|| format!("{k} isn't a whole number from {min} to {max}: {n}"))
    }

    /// A list of strings, if present.
    pub fn strings(&self, k: &str) -> R<Option<Vec<&'a str>>> {
        self.opt(k)
            .map(|v| {
                v.as_array()
                    .ok_or_else(|| format!("{k} isn't an array"))?
                    .iter()
                    .map(|s| s.as_str().ok_or_else(|| format!("{k} holds something other than strings")))
                    .collect()
            })
            .transpose()
    }
}
