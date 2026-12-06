//! The engine's in-memory network ([`attodo_sync::sim`]), for demos and an
//! app's tests: it answers a sync's requests as the hosts would, through the
//! same JSON a real transport answers with.

use crate::args::Args;
use crate::{lock, Failure, Outcome};
use attodo_json as json;
use attodo_sync::sim::{Fault, SimNetwork};
use attodo_sync::sync::block_on;
use attodo_sync::transport::{Transport, TransportError};
use serde_json::{json as j, Value as J};
use std::sync::Mutex;

/// A simulated network. Opaque to C.
pub struct AttodoSim {
    net: Mutex<SimNetwork>,
}

/// # Safety
///
/// `p` is NULL or a live network.
pub(crate) unsafe fn live<'a>(p: *const AttodoSim) -> Result<&'a AttodoSim, Failure> {
    // SAFETY: the caller's promise.
    unsafe { p.as_ref() }.ok_or_else(|| Failure::argument("sim is NULL"))
}

/// The answer to a request that doesn't read.
pub(crate) fn refused(message: &str) -> J {
    j!({ "ok": false, "error": json::transport_error_json(&TransportError::Xrpc { status: 400, error: "InvalidRequest".into(), message: message.into() }) })
}

impl AttodoSim {
    pub(crate) fn new() -> AttodoSim {
        AttodoSim { net: Mutex::new(SimNetwork::new()) }
    }

    pub(crate) fn call(&self, method: &str, args: &J) -> Outcome {
        let a = Args::of(args)?;
        let mut net = lock(&self.net)?;
        match method {
            // `writers` and `readers`: the DIDs allowed; absent, anyone, as
            // for a personal space, which only its owner writes.
            "createSpace" => {
                let (space, writers, readers) = (a.space("space")?, a.strings("writers")?, a.strings("readers")?);
                net.create_space(&space, writers.as_deref(), readers.as_deref());
            }
            "removeWriter" => net.remove_writer(&a.space("space")?, a.str("did")?),
            "allowWriter" => net.allow_writer(&a.space("space")?, a.str("did")?),
            // Fails a call `did` makes with `error`, unapplied: the next
            // one, or the one after `skip` more have gone through.
            "fail" => {
                let error = json::transport_error(a.field("error")?).map_err(Failure::argument)?;
                let skip = match a.opt("skip") {
                    Some(n) => n.as_u64().and_then(|n| u8::try_from(n).ok()).ok_or_else(|| Failure::argument("skip isn't 0–255"))?,
                    None => 0,
                };
                net.faults.push_back(Fault::Fail { did: a.str("did")?.to_owned(), skip, error });
            }
            // Applies the next `applyWrites` by `did`, but loses its response.
            "loseResponse" => net.faults.push_back(Fault::LoseResponse { did: a.str("did")?.to_owned() }),
            _ => return Err(Failure::argument(format!("no such method: {method}"))),
        }
        Ok(J::Null)
    }

    /// The answer to `request`, made as `did`.
    pub(crate) fn answer(&self, did: &str, request: &J) -> Result<J, Failure> {
        let a = Args::of(request)?;
        let space = a.space("space")?;
        let tid = |k: &str| a.opt_str(k)?.map(|s| json::tid(s, k).map_err(Failure::argument)).transpose();
        let mut net = lock(&self.net)?;
        let mut client = net.client(did);
        Ok(match a.str("method")? {
            "listWriters" => {
                let r = block_on(client.list_writers(&space, tid("since")?, a.opt_str("cursor")?));
                json::result_json(&r, json::writers_page_json)
            }
            "listRepoOps" => {
                let since = tid("since")?.ok_or_else(|| Failure::argument("since is missing"))?;
                let r = block_on(client.list_repo_ops(&space, a.str("repo")?, since, a.opt_str("cursor")?));
                json::result_json(&r, json::ops_page_json)
            }
            "getRecord" => {
                let path = json::path(a.field("path")?).map_err(Failure::argument)?;
                let r = block_on(client.get_record(&space, a.str("repo")?, &path));
                json::result_json(&r, json::record_json)
            }
            "getSnapshot" => {
                let r = block_on(client.get_snapshot(&space, a.str("repo")?));
                json::result_json(&r, json::snapshot_json)
            }
            "applyWrites" => {
                let writes = json::writes(a.field("writes")?).map_err(Failure::argument)?;
                let r = block_on(client.apply_writes(&space, &writes));
                json::result_json(&r, json::write_ok_json)
            }
            m => return Err(Failure::argument(format!("no such request: {m}"))),
        })
    }
}
