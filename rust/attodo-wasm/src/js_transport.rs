//! A [`Transport`] written in JavaScript: any object with the five methods
//! of the TypeScript `Transport` type, each returning a `Result` or a
//! promise of one. Arguments and answers cross as JSON ([`crate::json`]).
//!
//! An answer that doesn't read is reported as the host's: a 502, like any
//! other invalid response, so the engine tries again later and changes
//! nothing meanwhile. A method that throws, or whose promise rejects, is a
//! network error: the request may or may not have been applied, which is
//! what the engine must assume of an exception anyway.

use crate::json::{self, R};
use attodo_sync::cid::Cid;
use attodo_sync::pull::OpsPage;
use attodo_sync::replica::RecordPath;
use attodo_sync::syntax::SpaceRef;
use attodo_sync::tid::Tid;
use attodo_sync::transport::{Snapshot, TResult, Transport, TransportError, Write, WriteOk, WritersPage};
use attodo_sync::value::Value;
use js_sys::{Array, Function, Promise, Reflect, JSON};
use serde_json::Value as J;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// JSON for JavaScript: a fresh plain object, array or primitive.
pub fn to_js(j: &J) -> JsValue {
    JSON::parse(&j.to_string()).expect("serde_json writes valid JSON")
}

/// A JavaScript value as JSON, as `JSON.stringify` sees it: `undefined`
/// properties are dropped, and `undefined` itself is `null`.
pub fn from_js(v: &JsValue) -> R<J> {
    let text = JSON::stringify(v).map_err(|e| describe(&e))?;
    match text.as_string() {
        Some(s) => json::parse_text(&s),
        None => Ok(J::Null),
    }
}

/// What a thrown value says.
pub fn describe(e: &JsValue) -> String {
    if let Some(e) = e.dyn_ref::<js_sys::Error>() {
        return String::from(e.message());
    }
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

fn invalid(m: String) -> TransportError {
    TransportError::Server { status: 502, message: format!("invalid response: {m}") }
}

fn opt_str(s: Option<&str>) -> JsValue {
    s.map_or(JsValue::UNDEFINED, JsValue::from_str)
}

pub struct JsTransport(pub JsValue);

impl JsTransport {
    async fn call<T>(&self, method: &str, args: &[JsValue], read: impl FnOnce(Option<&J>) -> R<T>) -> TResult<T> {
        let f = Reflect::get(&self.0, &JsValue::from_str(method))
            .ok()
            .and_then(|f| f.dyn_into::<Function>().ok())
            .ok_or_else(|| TransportError::Network(format!("the transport has no {method} method")))?;
        let args: Array = args.iter().collect();
        let out = f.apply(&self.0, &args).map_err(|e| TransportError::Network(describe(&e)))?;
        let out = JsFuture::from(Promise::resolve(&out)).await.map_err(|e| TransportError::Network(describe(&e)))?;
        let j = from_js(&out).map_err(invalid)?;
        json::result(&j, read).map_err(invalid)?
    }
}

impl Transport for JsTransport {
    async fn list_writers(&mut self, space: &SpaceRef, since: Option<Tid>, cursor: Option<&str>) -> TResult<WritersPage> {
        let since = since.map(|t| t.to_string());
        let args = [JsValue::from_str(&space.to_string()), opt_str(since.as_deref()), opt_str(cursor)];
        self.call("listWriters", &args, |j| json::writers_page(json::required(j)?)).await
    }

    async fn list_repo_ops(&mut self, space: &SpaceRef, repo: &str, since: Tid, cursor: Option<&str>) -> TResult<OpsPage> {
        let args = [JsValue::from_str(&space.to_string()), JsValue::from_str(repo), JsValue::from_str(&since.to_string()), opt_str(cursor)];
        self.call("listRepoOps", &args, |j| json::ops_page(json::required(j)?)).await
    }

    async fn get_record(&mut self, space: &SpaceRef, repo: &str, path: &RecordPath) -> TResult<Option<(Cid, Value)>> {
        let args = [JsValue::from_str(&space.to_string()), JsValue::from_str(repo), to_js(&json::path_json(path))];
        self.call("getRecord", &args, json::record).await
    }

    async fn get_snapshot(&mut self, space: &SpaceRef, repo: &str) -> TResult<Snapshot> {
        let args = [JsValue::from_str(&space.to_string()), JsValue::from_str(repo)];
        self.call("getSnapshot", &args, |j| json::snapshot(json::required(j)?)).await
    }

    async fn apply_writes(&mut self, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk> {
        let args = [JsValue::from_str(&space.to_string()), to_js(&json::writes_json(writes))];
        self.call("applyWrites", &args, json::write_ok).await
    }
}
