//! Reading a call's arguments: a JSON object, by name, in the shapes of
//! [`attodo_json`].

use crate::Failure;
use attodo_json as json;
use attodo_sync::syntax::{LocalDate, SpaceRef};
use attodo_sync::todos::When;
use attodo_sync::views::ObjectRef;
use serde_json::{Map, Value as J};

/// A call's arguments; `null` is none.
pub(crate) struct Args<'a>(Option<&'a Map<String, J>>);

/// Epoch microseconds, as a JSON number: exact up to 2^53, as JavaScript's.
const MAX_MICROS: f64 = 9_007_199_254_740_991.0;

impl<'a> Args<'a> {
    pub fn of(j: &'a J) -> Result<Args<'a>, Failure> {
        match j {
            J::Null => Ok(Args(None)),
            J::Object(m) => Ok(Args(Some(m))),
            _ => Err(Failure::argument("args isn't a JSON object")),
        }
    }

    /// A field; `null` counts as absent.
    pub fn opt(&self, k: &str) -> Option<&'a J> {
        self.0?.get(k).filter(|v| !v.is_null())
    }

    pub fn field(&self, k: &str) -> Result<&'a J, Failure> {
        self.opt(k).ok_or_else(|| Failure::argument(format!("{k} is missing")))
    }

    pub fn str(&self, k: &str) -> Result<&'a str, Failure> {
        self.field(k)?.as_str().ok_or_else(|| Failure::argument(format!("{k} isn't a string")))
    }

    pub fn opt_str(&self, k: &str) -> Result<Option<&'a str>, Failure> {
        self.opt(k).map(|v| v.as_str().ok_or_else(|| Failure::argument(format!("{k} isn't a string")))).transpose()
    }

    pub fn bool(&self, k: &str) -> Result<bool, Failure> {
        self.field(k)?.as_bool().ok_or_else(|| Failure::argument(format!("{k} isn't a boolean")))
    }

    pub fn space(&self, k: &str) -> Result<SpaceRef, Failure> {
        json::space(self.str(k)?).map_err(Failure::argument)
    }

    pub fn date(&self, k: &str) -> Result<LocalDate, Failure> {
        json::date(self.str(k)?).map_err(Failure::argument)
    }

    pub fn when(&self, k: &str) -> Result<When, Failure> {
        json::when(self.str(k)?).map_err(Failure::argument)
    }

    pub fn object(&self, k: &str) -> Result<ObjectRef, Failure> {
        json::object_ref(self.field(k)?).map_err(Failure::argument)
    }

    /// Epoch microseconds: a whole number, or a fraction, which is dropped.
    pub fn micros(&self, k: &str) -> Result<u64, Failure> {
        let n = self.field(k)?;
        if let Some(u) = n.as_u64() {
            if u as f64 <= MAX_MICROS {
                return Ok(u);
            }
        }
        match n.as_f64() {
            Some(f) if f.is_finite() && (0.0..=MAX_MICROS).contains(&f) => Ok(f.floor() as u64),
            _ => Err(Failure::argument(format!("{k} isn't a time in epoch microseconds: {n}"))),
        }
    }

    /// A list of strings, if present.
    pub fn strings(&self, k: &str) -> Result<Option<Vec<&'a str>>, Failure> {
        self.opt(k)
            .map(|v| {
                v.as_array()
                    .ok_or_else(|| Failure::argument(format!("{k} isn't an array")))?
                    .iter()
                    .map(|s| s.as_str().ok_or_else(|| Failure::argument(format!("{k} holds something other than strings"))))
                    .collect()
            })
            .transpose()
    }
}
