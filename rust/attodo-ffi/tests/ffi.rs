//! The C library, called as C calls it: through its exported functions,
//! with JSON text both ways, syncing over the simulated network.

use attodo::*;
use serde_json::{json, Value as J};
use std::ffi::{c_char, CStr, CString};
use std::ptr;

const ALICE: &str = "did:plc:alice";
const BOB: &str = "did:plc:bob";
const SHARED: &str = "at:space/did:plc:group/at.todos.sharedSpace/kitchen";
const TODAY: &str = "2026-12-06";
const NOW: u64 = 1_765_000_000_000_000;

fn personal(did: &str) -> String {
    format!("at:space/{did}/at.todos.personalSpace/self")
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// A string the library returned, as JSON, freed.
fn take(p: *mut c_char) -> J {
    assert!(!p.is_null());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    unsafe { attodo_string_free(p) };
    serde_json::from_str(&s).unwrap()
}

/// The value of a successful envelope.
fn value(envelope: J) -> J {
    assert_eq!(envelope["ok"], true, "{envelope}");
    envelope.get("value").cloned().unwrap_or(J::Null)
}

/// The `(name, code)` of a failed envelope.
fn failure(envelope: J) -> (String, String) {
    assert_eq!(envelope["ok"], false, "{envelope}");
    (envelope["error"]["name"].as_str().unwrap().to_owned(), envelope["error"]["code"].as_str().unwrap().to_owned())
}

struct Dev(*mut AttodoDevice);

impl Dev {
    fn new(me: &str) -> Dev {
        let mut d = ptr::null_mut();
        value(take(unsafe { attodo_device_new(c(me).as_ptr(), 7, 0x5eed, &mut d) }));
        Dev(d)
    }

    fn load(saved: &J) -> Dev {
        let mut d = ptr::null_mut();
        value(take(unsafe { attodo_device_load(c(&saved.to_string()).as_ptr(), &mut d) }));
        Dev(d)
    }

    fn call(&self, method: &str, args: J) -> J {
        take(unsafe { attodo_device_call(self.0, c(method).as_ptr(), c(&args.to_string()).as_ptr()) })
    }

    fn ok(&self, method: &str, args: J) -> J {
        value(self.call(method, args))
    }

    fn add(&self, space: &str, title: &str, when: &str) -> J {
        self.ok("addTodo", json!({ "space": space, "title": title, "when": when, "today": TODAY, "nowMicros": NOW }))
    }

    fn titles(&self, list: &str) -> Vec<String> {
        let lists = self.ok("lists", json!({ "today": TODAY }));
        self.row_titles(&lists[list])
    }

    fn row_titles(&self, listed: &J) -> Vec<String> {
        let rows = self.ok("rows", json!({ "listed": listed, "today": TODAY }));
        rows.as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap().to_owned()).collect()
    }

    fn start(&self, space: &str) -> J {
        take(unsafe { attodo_sync_start(self.0, c(space).as_ptr(), NOW + 1) })
    }

    fn resume(&self, answer: &str) -> J {
        take(unsafe { attodo_sync_resume(self.0, c(answer).as_ptr()) })
    }
}

impl Drop for Dev {
    fn drop(&mut self) {
        unsafe { attodo_device_free(self.0) };
    }
}

struct Sim(*mut AttodoSim);

impl Sim {
    fn new() -> Sim {
        let s = Sim(attodo_sim_new());
        for did in [ALICE, BOB] {
            s.ok("createSpace", json!({ "space": personal(did) }));
        }
        s.ok("createSpace", json!({ "space": SHARED, "writers": [ALICE, BOB], "readers": [ALICE, BOB] }));
        s
    }

    fn ok(&self, method: &str, args: J) -> J {
        value(take(unsafe { attodo_sim_call(self.0, c(method).as_ptr(), c(&args.to_string()).as_ptr()) }))
    }

    /// The answer, as text, as the app passes it on.
    fn answer(&self, did: &str, request: &J) -> String {
        let p = unsafe { attodo_sim_answer(self.0, c(did).as_ptr(), c(&request.to_string()).as_ptr()) };
        let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
        unsafe { attodo_string_free(p) };
        s
    }

    /// Syncs `space` to the end, answering every request; the report.
    fn sync(&self, dev: &Dev, did: &str, space: &str) -> J {
        let mut step = value(dev.start(space));
        let mut requests = 0;
        while let Some(request) = step.get("request") {
            requests += 1;
            assert!(requests < 1000, "the sync never ended");
            step = value(dev.resume(&self.answer(did, request)));
        }
        step["report"].clone()
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        unsafe { attodo_sim_free(self.0) };
    }
}

fn joined(did: &str) -> Dev {
    let d = Dev::new(did);
    d.ok("addSpace", json!({ "space": personal(did), "kind": "personal" }));
    d.ok("addSpace", json!({ "space": SHARED, "kind": "shared" }));
    d
}

#[test]
fn shares_through_the_simulated_network() {
    let net = Sim::new();
    let (alice, bob) = (joined(ALICE), joined(BOB));
    let milk = alice.add(SHARED, "Oat milk", "anytime");
    alice.add(&personal(ALICE), "Call mum", "today");
    assert_eq!(alice.ok("pending", J::Null), 2);

    for space in [personal(ALICE), SHARED.to_owned()] {
        let report = net.sync(&alice, ALICE, &space);
        assert_eq!(report["flush"]["written"], 1, "{report}");
        assert!(report["flush"].get("stopped").is_none(), "{report}");
    }
    assert_eq!(alice.ok("pending", J::Null), 0);

    net.sync(&bob, BOB, SHARED);
    let shared = bob.ok("spaceList", json!({ "space": SHARED }));
    assert_eq!(bob.row_titles(&shared), ["Oat milk"]);
    assert!(bob.titles("today").is_empty(), "alice's personal to-do stays hers");

    bob.ok("toggleDone", json!({ "object": milk, "nowMicros": NOW + 10 }));
    net.sync(&bob, BOB, SHARED);
    net.sync(&alice, ALICE, SHARED);
    assert_eq!(alice.titles("logbook"), ["Oat milk"]);
    assert_eq!(alice.titles("today"), ["Call mum"]);
}

#[test]
fn edits_made_while_a_request_is_out_are_kept() {
    let net = Sim::new();
    let (alice, bob) = (joined(ALICE), joined(BOB));
    let mut step = value(alice.start(SHARED));
    let mut edited = false;
    while let Some(request) = step.get("request").cloned() {
        // The request is out: the app can still read and edit the device.
        assert_eq!(alice.ok("syncing", J::Null), true);
        if !edited {
            alice.add(SHARED, "Bread", "anytime");
            edited = true;
        }
        step = value(alice.resume(&net.answer(ALICE, &request)));
    }
    assert!(edited);
    assert_eq!(alice.ok("syncing", J::Null), false);
    net.sync(&alice, ALICE, SHARED);
    assert_eq!(alice.ok("pending", J::Null), 0);
    net.sync(&bob, BOB, SHARED);
    assert_eq!(bob.row_titles(&bob.ok("spaceList", json!({ "space": SHARED }))), ["Bread"]);
}

#[test]
fn saves_and_loads() {
    let net = Sim::new();
    let alice = joined(ALICE);
    alice.add(&personal(ALICE), "Unsent", "today");
    let saved = alice.ok("toJson", J::Null);
    let again = Dev::load(&saved);
    assert_eq!(again.ok("toJson", J::Null), saved);
    assert_eq!(again.ok("me", J::Null), ALICE);
    assert_eq!(again.ok("clockId", J::Null), 7);
    assert_eq!(again.titles("today"), ["Unsent"]);
    assert_eq!(again.ok("pending", J::Null), 1);
    net.sync(&again, ALICE, &personal(ALICE));
    assert_eq!(again.ok("pending", J::Null), 0);

    let mut d = ptr::null_mut();
    let bad = take(unsafe { attodo_device_load(c("{\"format\":99}").as_ptr(), &mut d) });
    assert_eq!(failure(bad).0, "InvalidArgument");
    assert!(d.is_null());
}

#[test]
fn failures_are_named() {
    let net = Sim::new();
    let alice = joined(ALICE);
    let code = |envelope| failure(envelope);

    assert_eq!(code(alice.call("lists", json!({ "today": "2026-02-30" }))).0, "InvalidArgument");
    assert_eq!(code(alice.call("frobnicate", J::Null)).0, "InvalidArgument");
    assert_eq!(code(alice.call("addTodo", json!({ "space": personal(BOB), "title": "x", "when": "today", "today": TODAY, "nowMicros": NOW }))), ("EditFailure".into(), "UnknownSpace".into()));
    let gone = json!({ "space": SHARED, "collection": "at.todos.item", "id": "3mfa2xyzabc22" });
    assert_eq!(code(alice.call("toggleDone", json!({ "object": gone, "nowMicros": NOW }))), ("EditFailure".into(), "NotFound".into()));
    // NULL arguments are no arguments.
    assert_eq!(value(take(unsafe { attodo_device_call(alice.0, c("pending").as_ptr(), ptr::null()) })), 0);

    assert_eq!(code(alice.resume("{}")), ("InvalidState".into(), "NotSyncing".into()));
    let first = value(alice.start(SHARED));
    assert!(first.get("request").is_some());
    assert_eq!(code(alice.start(SHARED)), ("InvalidState".into(), "Syncing".into()));
    unsafe { attodo_sync_cancel(alice.0) };
    assert_eq!(alice.ok("syncing", J::Null), false);

    // The space host can't be reached: the space can't be synced at all.
    net.ok("fail", json!({ "did": ALICE, "error": { "kind": "network", "message": "offline" } }));
    let step = value(alice.start(SHARED));
    let failed = alice.resume(&net.answer(ALICE, &step["request"]));
    assert_eq!(code(failed), ("SyncFailure".into(), "Transport:Network".into()));
    // An answer that doesn't read is an invalid response from the host.
    value(alice.start(SHARED));
    assert_eq!(code(alice.resume("not json")), ("SyncFailure".into(), "Transport:Server".into()));
    // And the next sync goes through.
    assert!(net.sync(&alice, ALICE, SHARED)["pull"]["failed"].as_array().unwrap().is_empty());

    let mut d = ptr::null_mut();
    assert_eq!(failure(take(unsafe { attodo_device_new(c(ALICE).as_ptr(), 1024, 1, &mut d) })).0, "InvalidArgument");
    assert!(d.is_null());
}

#[test]
fn reports_its_version() {
    let v = unsafe { CStr::from_ptr(attodo_version()) }.to_str().unwrap();
    assert_eq!(v, env!("CARGO_PKG_VERSION"));
}
