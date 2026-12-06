//! An in-memory atproto network that behaves like the reference PDS and space
//! host (`packages/pds/src/actor-store/space` in bluesky-social/atproto):
//!
//! - `applyWrites` is atomic, and every write in it shares one new `rev`;
//!   `#create` fails if the record exists and `#update`/`#delete` if it
//!   doesn't, as the batch has built it so far; there is no compare-and-swap;
//! - the op log is ordered by `(rev, idx)`; `listRepoOps` pages by that, and
//!   lists a value only on an op whose CID is the record's current one;
//! - commits carry the SHA-256 of the repo's LtHash state;
//! - the space host lists the latest update of each writer by space revision,
//!   and may forget removals after 72 hours;
//! - a PDS takes any write to its account's repo: it can't know who belongs
//!   to a group. The space host lists the repo only if the policy allows the
//!   writer, so a removed member's writes land, unlisted, and a member
//!   allowed again is listed again on their next write;
//! - with a budget set, writes cost points (3 a create, 2 an update, 1 a
//!   delete), responses carry the `RateLimit-*` values, and a write that
//!   would overdraw gets a 429; with a request limit set, an `applyWrites`
//!   body over it gets a 413.
//!
//! Faults can be injected: failed or lost responses, rate limits, truncated
//! or cleared op logs, removed writers, inactive accounts. The tests, the
//! property tests and the model checker all run the engine against this.

use crate::cid::Cid;
use crate::lthash::LtHash;
use crate::pull::{Commit, OpEntry, OpsPage, COMMIT_VERSION};
use crate::replica::{RecordPath, StoredRecord};
use crate::syntax::SpaceRef;
use crate::tid::Tid;
use crate::transport::{RateLimit, Snapshot, TResult, Transport, TransportError, WriteOk, WriterEntry, WritersPage, Write};
use crate::value::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SimOp {
    pub rev: Tid,
    pub idx: usize,
    pub path: RecordPath,
    pub cid: Option<Cid>,
    pub prev: Option<Cid>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SimRepo {
    pub rev: Option<Tid>,
    pub hash: LtHash,
    pub records: BTreeMap<RecordPath, StoredRecord>,
    pub oplog: Vec<SimOp>,
}

impl SimRepo {
    pub fn commit(&self, space: &SpaceRef, repo: &str) -> Option<Commit> {
        Some(Commit { ver: COMMIT_VERSION, repo: repo.to_owned(), space: space.clone(), rev: self.rev?, data: self.hash.digest() })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SimWriter {
    pub repo_rev: Tid,
    pub space_rev: Tid,
    pub removed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SimSpace {
    pub space_rev: Option<Tid>,
    pub writers: BTreeMap<String, SimWriter>,
    /// Who may write. `None`: anyone (a personal space, checked by owner).
    pub writers_allowed: Option<BTreeSet<String>>,
    /// Who may read. `None`: anyone.
    pub readers_allowed: Option<BTreeSet<String>>,
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Fault {
    /// A call made by `did` fails with this error, unapplied: the next one
    /// after `skip` more have gone through (so a fault can land on the
    /// second page of a listing).
    Fail { did: String, skip: u8, error: TransportError },
    /// The next `applyWrites` by `did` is applied, but its response is lost.
    LoseResponse { did: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SimNetwork {
    pub clock_micros: u64,
    pub repos: BTreeMap<(SpaceRef, String), SimRepo>,
    pub spaces: BTreeMap<SpaceRef, SimSpace>,
    /// Page size for `listRepoOps` and `listWriters`.
    pub page_limit: usize,
    pub faults: VecDeque<Fault>,
    /// Removals older than this are forgotten by the space host (`None`: never).
    pub forget_removals_after_micros: Option<u64>,
    /// Writes whose JSON contains this string are rejected as `InvalidRecord`
    /// (stands in for lexicon validation the host does).
    pub reject_containing: Option<String>,
    /// Write budgets by account: points left, and the limit they reset to.
    pub budgets: BTreeMap<String, (u32, u32)>,
    /// The largest `applyWrites` body taken, in JSON bytes (`None`: any).
    pub max_request_bytes: Option<usize>,
    /// Accounts whose repos aren't served, with the error name
    /// (`RepoDeactivated`, `RepoTakendown`, `RepoSuspended`).
    pub inactive: BTreeMap<String, String>,
}

impl Default for SimNetwork {
    fn default() -> Self {
        SimNetwork::new()
    }
}

/// `TID.nextStr(prev)` on the host: the host clock, but always after `prev`.
fn next_rev(prev: Option<Tid>, clock_micros: u64) -> Tid {
    let floor = prev.map_or(0, |p| p.timestamp_micros() + 1);
    Tid::new(clock_micros.max(floor), 0).expect("sim clock in range")
}

impl SimNetwork {
    pub fn new() -> SimNetwork {
        SimNetwork {
            clock_micros: 1 << 50,
            repos: BTreeMap::new(),
            spaces: BTreeMap::new(),
            page_limit: 100,
            faults: VecDeque::new(),
            forget_removals_after_micros: None,
            reject_containing: None,
            budgets: BTreeMap::new(),
            max_request_bytes: None,
            inactive: BTreeMap::new(),
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock_micros += 1;
        self.clock_micros
    }

    /// Creates a space. `writers`/`readers` restrict access (`None`: open).
    pub fn create_space(&mut self, space: &SpaceRef, writers: Option<&[&str]>, readers: Option<&[&str]>) {
        let set = |l: Option<&[&str]>| l.map(|l| l.iter().map(|s| (*s).to_owned()).collect());
        self.spaces.insert(
            space.clone(),
            SimSpace { writers_allowed: set(writers), readers_allowed: set(readers), ..SimSpace::default() },
        );
    }

    /// The authority removes `did` from the writer set and revokes its write
    /// access (as a group removing a member would).
    pub fn remove_writer(&mut self, space: &SpaceRef, did: &str) {
        let now = self.tick();
        let Some(s) = self.spaces.get_mut(space) else { return };
        if let Some(allowed) = &mut s.writers_allowed {
            allowed.remove(did);
        }
        let space_rev = next_rev(s.space_rev, now);
        s.space_rev = Some(space_rev);
        if let Some(w) = s.writers.get_mut(did) {
            w.removed = true;
            w.space_rev = space_rev;
        }
    }

    pub fn allow_writer(&mut self, space: &SpaceRef, did: &str) {
        if let Some(s) = self.spaces.get_mut(space) {
            if let Some(allowed) = &mut s.writers_allowed {
                allowed.insert(did.to_owned());
            }
        }
    }

    /// `clearRecords`: everything deleted, the op log cleared, a new rev.
    pub fn clear_records(&mut self, space: &SpaceRef, did: &str) {
        let now = self.tick();
        if let Some(repo) = self.repos.get_mut(&(space.clone(), did.to_owned())) {
            repo.records.clear();
            repo.oplog.clear();
            repo.hash = LtHash::new();
            repo.rev = Some(next_rev(repo.rev, now));
            let (rev, data) = (repo.rev, repo.hash.digest());
            self.notify(space, did, rev.expect("rev"), data);
        }
    }

    /// The host truncates its op log, keeping only the last `keep` ops.
    pub fn truncate_oplog(&mut self, space: &SpaceRef, did: &str, keep: usize) {
        if let Some(repo) = self.repos.get_mut(&(space.clone(), did.to_owned())) {
            let n = repo.oplog.len().saturating_sub(keep);
            repo.oplog.drain(..n);
        }
    }

    /// The space host hears of a write. It lists the repo only if the
    /// policy allows the writer; otherwise the write stays unlisted.
    fn notify(&mut self, space: &SpaceRef, did: &str, repo_rev: Tid, _data: [u8; 32]) {
        let now = self.tick();
        if let Some(s) = self.spaces.get_mut(space) {
            let allowed = match &s.writers_allowed {
                Some(a) => a.contains(did),
                None => space.authority == did,
            };
            if !allowed {
                return;
            }
            let space_rev = next_rev(s.space_rev, now);
            s.space_rev = Some(space_rev);
            s.writers.insert(did.to_owned(), SimWriter { repo_rev, space_rev, removed: false });
        }
    }

    fn check_active(&self, repo: &str) -> TResult<()> {
        match self.inactive.get(repo) {
            Some(name) => Err(TransportError::xrpc(400, name)),
            None => Ok(()),
        }
    }

    pub fn repo(&self, space: &SpaceRef, did: &str) -> Option<&SimRepo> {
        self.repos.get(&(space.clone(), did.to_owned()))
    }

    pub fn client<'a>(&'a mut self, did: &str) -> SimClient<'a> {
        SimClient { net: self, did: did.to_owned() }
    }

    fn take_fault(&mut self, did: &str, writes: bool) -> Option<Fault> {
        let i = self.faults.iter().position(|f| match f {
            Fault::Fail { did: d, .. } => d == did,
            Fault::LoseResponse { did: d } => writes && d == did,
        })?;
        if let Some(Fault::Fail { skip, .. }) = self.faults.get_mut(i) {
            if *skip > 0 {
                *skip -= 1;
                return None;
            }
        }
        self.faults.remove(i)
    }

    fn check_read(&self, space: &SpaceRef, did: &str) -> TResult<()> {
        let s = self.spaces.get(space).ok_or_else(|| TransportError::xrpc(400, "SpaceNotFound"))?;
        if s.deleted {
            return Err(TransportError::xrpc(400, "SpaceDeleted"));
        }
        match &s.readers_allowed {
            Some(r) if !r.contains(did) && space.authority != did => Err(TransportError::xrpc(403, "AccountNotAuthorized")),
            _ => Ok(()),
        }
    }

    fn apply_writes_as(&mut self, did: &str, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk> {
        let s = self.spaces.get(space).ok_or_else(|| TransportError::xrpc(400, "SpaceNotFound"))?;
        if s.deleted {
            return Err(TransportError::xrpc(400, "SpaceDeleted"));
        }
        // A personal space is written only by its owner, whose PDS hosts it.
        if s.writers_allowed.is_none() && space.authority != did {
            return Err(TransportError::xrpc(403, "Forbidden"));
        }
        self.check_active(did)?;
        if writes.len() > 200 {
            return Err(TransportError::xrpc(400, "InvalidRequest"));
        }
        if let Some(limit) = self.max_request_bytes {
            let body: usize = writes.iter().map(crate::device::write_json_len).sum::<usize>() + 200;
            if body > limit {
                return Err(TransportError::xrpc(413, "PayloadTooLarge"));
            }
        }
        if writes.is_empty() {
            return Ok(WriteOk::default());
        }
        let cost: u32 = writes.iter().map(Write::cost).sum();
        let rate_limit = match self.budgets.get_mut(did) {
            Some((remaining, limit)) => {
                if cost > *remaining {
                    return Err(TransportError::RateLimited { retry_after_ms: 3600 * 1000 });
                }
                *remaining -= cost;
                Some(RateLimit { limit: *limit, remaining: *remaining, reset_ms: (self.clock_micros / 1000) as i64 + 3600 * 1000 })
            }
            None => None,
        };
        let now = self.tick();
        let key = (space.clone(), did.to_owned());
        let mut repo = self.repos.get(&key).cloned().unwrap_or_default();
        let rev = next_rev(repo.rev, now);
        for (idx, w) in writes.iter().enumerate() {
            let path = w.path().clone();
            let prev = repo.records.get(&path).map(|r| r.cid.clone());
            let cid = match w {
                Write::Delete { .. } => {
                    if prev.is_none() {
                        return Err(TransportError::xrpc(400, "RecordNotFound"));
                    }
                    repo.records.remove(&path);
                    None
                }
                Write::Create { value, .. } | Write::Update { value, .. } => {
                    if matches!(w, Write::Create { .. }) && prev.is_some() {
                        return Err(TransportError::xrpc(400, "RecordAlreadyExists"));
                    }
                    if matches!(w, Write::Update { .. }) && prev.is_none() {
                        return Err(TransportError::xrpc(400, "RecordNotFound"));
                    }
                    if value.get("$type").and_then(Value::as_str) != Some(path.collection.as_str()) {
                        return Err(TransportError::xrpc(400, "InvalidRecord"));
                    }
                    if let Some(bad) = &self.reject_containing {
                        if value.to_json().to_string().contains(bad.as_str()) {
                            return Err(TransportError::xrpc(400, "InvalidRecord"));
                        }
                    }
                    let cid = value.cid();
                    repo.records.insert(path.clone(), StoredRecord { cid: cid.clone(), value: value.clone() });
                    Some(cid)
                }
            };
            if let Some(p) = &prev {
                repo.hash.remove_record(&path.collection, &path.rkey, p);
            }
            if let Some(c) = &cid {
                repo.hash.add_record(&path.collection, &path.rkey, c);
            }
            repo.oplog.push(SimOp { rev, idx, path, cid, prev });
        }
        repo.rev = Some(rev);
        let data = repo.hash.digest();
        self.repos.insert(key, repo);
        self.notify(space, did, rev, data);
        Ok(WriteOk { rate_limit })
    }
}

/// The network as seen by one account's devices.
pub struct SimClient<'a> {
    pub net: &'a mut SimNetwork,
    pub did: String,
}

fn parse_cursor(c: &str) -> Option<(Tid, usize)> {
    let (rev, idx) = c.split_once('/')?;
    Some((Tid::parse(rev)?, idx.parse().ok()?))
}

impl Transport for SimClient<'_> {
    async fn list_writers(&mut self, space: &SpaceRef, since: Option<Tid>, cursor: Option<&str>) -> TResult<WritersPage> {
        if let Some(Fault::Fail { error, .. }) = self.net.take_fault(&self.did, false) {
            return Err(error);
        }
        self.net.check_read(space, &self.did)?;
        let now = self.net.clock_micros;
        let forget = self.net.forget_removals_after_micros;
        let s = &self.net.spaces[space];
        let after = match (since, cursor.and_then(Tid::parse)) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let mut entries: Vec<WriterEntry> = s
            .writers
            .iter()
            .filter(|(_, w)| after.is_none_or(|a| w.space_rev > a))
            .filter(|(_, w)| !(w.removed && forget.is_some_and(|f| w.space_rev.timestamp_micros() + f < now)))
            .map(|(d, w)| WriterEntry { repo: d.clone(), space_rev: w.space_rev, repo_rev: (!w.removed).then_some(w.repo_rev) })
            .collect();
        entries.sort_by_key(|e| e.space_rev);
        entries.truncate(self.net.page_limit);
        let cursor = (entries.len() == self.net.page_limit).then(|| entries.last().map(|e| e.space_rev.to_string())).flatten();
        Ok(WritersPage { entries, cursor })
    }

    async fn list_repo_ops(&mut self, space: &SpaceRef, repo: &str, since: Tid, cursor: Option<&str>) -> TResult<OpsPage> {
        if let Some(Fault::Fail { error, .. }) = self.net.take_fault(&self.did, false) {
            return Err(error);
        }
        self.net.check_read(space, &self.did)?;
        self.net.check_active(repo)?;
        let r = self.net.repo(space, repo).ok_or_else(|| TransportError::xrpc(400, "RepoNotFound"))?;
        let commit = r.commit(space, repo).ok_or_else(|| TransportError::xrpc(400, "RepoNotFound"))?;
        let cursor = match cursor {
            Some(c) => Some(parse_cursor(c).ok_or_else(|| TransportError::xrpc(400, "InvalidCursor"))?),
            None => None,
        };
        let limit = self.net.page_limit;
        let selected: Vec<&SimOp> = r
            .oplog
            .iter()
            .filter(|op| match cursor {
                Some((crev, cidx)) if crev > since => (op.rev, op.idx) > (crev, cidx),
                _ => op.rev > since,
            })
            .take(limit)
            .collect();
        // A full page may not be the last.
        let next = (selected.len() == limit).then(|| selected.last().map(|o| format!("{}/{}", o.rev, o.idx))).flatten();
        let ops = selected
            .into_iter()
            .map(|op| OpEntry {
                rev: op.rev,
                path: op.path.clone(),
                cid: op.cid.clone(),
                prev: op.prev.clone(),
                value: match (&op.cid, r.records.get(&op.path)) {
                    (Some(c), Some(cur)) if &cur.cid == c => Some(cur.value.clone()),
                    _ => None,
                },
            })
            .collect();
        Ok(OpsPage { ops, commit, cursor: next })
    }

    async fn get_record(&mut self, space: &SpaceRef, repo: &str, path: &RecordPath) -> TResult<Option<(Cid, Value)>> {
        if let Some(Fault::Fail { error, .. }) = self.net.take_fault(&self.did, false) {
            return Err(error);
        }
        self.net.check_read(space, &self.did)?;
        self.net.check_active(repo)?;
        let r = self.net.repo(space, repo).ok_or_else(|| TransportError::xrpc(400, "RepoNotFound"))?;
        Ok(r.records.get(path).map(|s| (s.cid.clone(), s.value.clone())))
    }

    async fn get_snapshot(&mut self, space: &SpaceRef, repo: &str) -> TResult<Snapshot> {
        if let Some(Fault::Fail { error, .. }) = self.net.take_fault(&self.did, false) {
            return Err(error);
        }
        self.net.check_read(space, &self.did)?;
        self.net.check_active(repo)?;
        let r = self.net.repo(space, repo).ok_or_else(|| TransportError::xrpc(400, "RepoNotFound"))?;
        let commit = r.commit(space, repo).ok_or_else(|| TransportError::xrpc(400, "RepoNotFound"))?;
        let records = r.records.iter().map(|(p, s)| (p.clone(), s.cid.clone(), s.value.clone())).collect();
        Ok(Snapshot { commit, records })
    }

    async fn apply_writes(&mut self, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk> {
        let did = self.did.clone();
        match self.net.take_fault(&did, true) {
            Some(Fault::Fail { error, .. }) => Err(error),
            Some(Fault::LoseResponse { .. }) => {
                let _ = self.net.apply_writes_as(&did, space, writes);
                Err(TransportError::Network("response lost".into()))
            }
            None => self.net.apply_writes_as(&did, space, writes),
        }
    }
}
