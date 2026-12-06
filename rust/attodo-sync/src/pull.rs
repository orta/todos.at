//! Verifying what a pull brings back (SPEC §8.4). Pure: the caller fetches
//! pages and records; this module decides whether they can be trusted and what
//! they change.
//!
//! It follows `SpaceReader.syncRepo` in `@atproto/lex-space`:
//!
//! - operations must come after the known revision, in order;
//! - each operation's `prev` must be the CID the replica holds for the record
//!   (or the one an earlier operation in this pull left);
//! - each value present must hash to its operation's `cid`;
//! - the known LtHash state, with every operation applied, must digest to the
//!   commit `data` of the last page;
//! - a value is only listed with the last operation on its record, so values
//!   still missing at the end are fetched one by one, and must have the CID
//!   the operations ended on.
//!
//! Any failure means the incremental log can't be applied to the known state
//! (the host truncated or cleared it, or something is wrong), and the caller
//! falls back to a full snapshot, verified against its commit the same way.
//! Commit MACs are checked by the transport before anything reaches here.

use crate::cid::Cid;
use crate::lthash::LtHash;
use crate::replica::{Change, RecordPath, RepoHead, RepoUpdate, StoredRecord};
use crate::syntax::SpaceRef;
use crate::tid::Tid;
use crate::value::Value;
use std::collections::BTreeMap;

pub const COMMIT_VERSION: i64 = 1;

/// `com.atproto.space.defs#commit`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Commit {
    pub ver: i64,
    pub repo: String,
    pub space: SpaceRef,
    pub rev: Tid,
    pub data: [u8; 32],
}

/// `com.atproto.space.listRepoOps#opEntry`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OpEntry {
    pub rev: Tid,
    pub path: RecordPath,
    pub cid: Option<Cid>,
    pub prev: Option<Cid>,
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OpsPage {
    pub ops: Vec<OpEntry>,
    pub commit: Commit,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullError {
    /// The log can't be applied to the known state: resync from a snapshot.
    Gap(String),
    /// What the host sent doesn't verify.
    Verification(String),
}

impl std::fmt::Display for PullError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PullError::Gap(m) => write!(f, "repo gap: {m}"),
            PullError::Verification(m) => write!(f, "verification failed: {m}"),
        }
    }
}

pub fn check_commit(commit: &Commit, space: &SpaceRef, repo: &str) -> Result<(), PullError> {
    if commit.ver != COMMIT_VERSION {
        return Err(PullError::Verification(format!("unsupported commit version {}", commit.ver)));
    }
    if commit.repo != repo {
        return Err(PullError::Verification(format!("commit is for another repo: {}", commit.repo)));
    }
    if &commit.space != space {
        return Err(PullError::Verification(format!("commit is for another space: {}", commit.space)));
    }
    Ok(())
}

/// An incremental pull in progress.
#[derive(Clone, Debug)]
pub struct IncrementalSync {
    space: SpaceRef,
    repo: String,
    since: Tid,
    last_rev: Tid,
    hash: LtHash,
    changes: BTreeMap<RecordPath, Change>,
    commit: Option<Commit>,
}

impl IncrementalSync {
    pub fn new(space: &SpaceRef, repo: &str, head: &RepoHead) -> IncrementalSync {
        IncrementalSync {
            space: space.clone(),
            repo: repo.to_owned(),
            since: head.rev,
            last_rev: head.rev,
            hash: head.state.clone(),
            changes: BTreeMap::new(),
            commit: None,
        }
    }

    pub fn since(&self) -> Tid {
        self.since
    }

    /// Applies one page of `listRepoOps(since)`. `lookup` gives the CID the
    /// replica holds for a record before this pull.
    pub fn apply_page(
        &mut self,
        page: &OpsPage,
        lookup: &dyn Fn(&RecordPath) -> Option<Cid>,
    ) -> Result<(), PullError> {
        check_commit(&page.commit, &self.space, &self.repo)?;
        for op in &page.ops {
            // Operations sharing a rev were applied in one commit.
            if op.rev <= self.since || op.rev < self.last_rev {
                return Err(PullError::Gap("operations are out of order".into()));
            }
            if op.rev > page.commit.rev {
                return Err(PullError::Gap("operation is newer than the commit".into()));
            }
            self.last_rev = op.rev;
            let existing = self.changes.get(&op.path);
            let current = match existing {
                Some(ch) => ch.cid.clone(),
                None => lookup(&op.path),
            };
            if op.prev != current {
                return Err(PullError::Gap(format!("diverged at {}", op.path)));
            }
            if let Some(v) = &op.value {
                match &op.cid {
                    Some(cid) if &v.cid() == cid => {}
                    _ => return Err(PullError::Verification(format!("record {} failed verification", op.path))),
                }
            }
            if let Some(prev) = &op.prev {
                self.hash.remove_record(&op.path.collection, &op.path.rkey, prev);
            }
            if let Some(cid) = &op.cid {
                self.hash.add_record(&op.path.collection, &op.path.rkey, cid);
            }
            let first_prev = existing.map_or(op.prev.clone(), |ch| ch.prev.clone());
            self.changes.insert(
                op.path.clone(),
                Change { path: op.path.clone(), cid: op.cid.clone(), prev: first_prev, value: op.value.clone() },
            );
        }
        self.commit = Some(page.commit.clone());
        Ok(())
    }

    /// Checks the state against the last page's commit.
    pub fn finish(self) -> Result<PendingPull, PullError> {
        let commit = self.commit.ok_or_else(|| PullError::Gap("no page was applied".into()))?;
        if self.hash.digest() != commit.data {
            return Err(PullError::Gap("diverged from its commit".into()));
        }
        if commit.rev < self.since {
            return Err(PullError::Gap("commit is older than the known state".into()));
        }
        Ok(PendingPull { head: RepoHead { rev: commit.rev, state: self.hash }, changes: self.changes })
    }
}

/// An incremental pull whose operations verified, possibly still missing the
/// values of some records.
#[derive(Clone, Debug)]
pub struct PendingPull {
    head: RepoHead,
    changes: BTreeMap<RecordPath, Change>,
}

impl PendingPull {
    /// Records whose value has to be fetched (`getRecord`).
    pub fn missing(&self) -> Vec<RecordPath> {
        self.changes.values().filter(|c| c.cid.is_some() && c.value.is_none()).map(|c| c.path.clone()).collect()
    }

    /// Supplies a fetched value. `fetched` is `None` if the record is gone.
    pub fn fill(&mut self, path: &RecordPath, fetched: Option<(Cid, Value)>) -> Result<(), PullError> {
        let ch = self.changes.get_mut(path).ok_or_else(|| PullError::Verification(format!("unexpected record {path}")))?;
        let Some((cid, value)) = fetched else {
            return Err(PullError::Gap("repo changed while syncing".into()));
        };
        if ch.cid.as_ref() != Some(&cid) {
            return Err(PullError::Gap("repo changed while syncing".into()));
        }
        if value.cid() != cid {
            return Err(PullError::Verification(format!("record {path} failed verification")));
        }
        ch.value = Some(value);
        Ok(())
    }

    pub fn into_update(self) -> Result<RepoUpdate, PullError> {
        if !self.missing().is_empty() {
            return Err(PullError::Gap("record values are missing".into()));
        }
        // A record created and deleted since the known state did not change.
        let changes = self.changes.into_values().filter(|c| c.cid.is_some() || c.prev.is_some()).collect();
        Ok(RepoUpdate::Changes { head: self.head, changes })
    }
}

/// Verifies a full copy of a repo against its commit.
pub fn verify_snapshot(
    space: &SpaceRef,
    repo: &str,
    commit: &Commit,
    records: Vec<(RecordPath, Cid, Value)>,
    known: Option<&RepoHead>,
) -> Result<RepoUpdate, PullError> {
    check_commit(commit, space, repo)?;
    if let Some(h) = known {
        if commit.rev < h.rev {
            return Err(PullError::Gap("repo is older than its known state".into()));
        }
    }
    let mut hash = LtHash::new();
    let mut out = BTreeMap::new();
    for (path, cid, value) in records {
        if value.cid() != cid {
            return Err(PullError::Verification(format!("record {path} failed verification")));
        }
        hash.add_record(&path.collection, &path.rkey, &cid);
        if out.insert(path.clone(), StoredRecord { cid, value }).is_some() {
            return Err(PullError::Verification(format!("record {path} listed twice")));
        }
    }
    if hash.digest() != commit.data {
        return Err(PullError::Verification("records do not match the commit".into()));
    }
    Ok(RepoUpdate::Snapshot { head: RepoHead { rev: commit.rev, state: hash }, records: out })
}
