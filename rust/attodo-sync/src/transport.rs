//! What the engine needs from atproto hosts (SPEC §8.2), as a trait.
//!
//! An implementation routes each call to the right host (the user's PDS, the
//! space host, each writer's PDS), handles OAuth, space credentials (§8.7),
//! request signatures and response MACs, and reports errors by their XRPC
//! names. [`crate::sim`] implements it in memory, following the reference
//! PDS; the Node CLI implements it with `@atproto/lex-space`, through the
//! WebAssembly build (`attodo-wasm`).

use crate::cid::Cid;
use crate::pull::{Commit, OpsPage};
use crate::replica::RecordPath;
use crate::syntax::SpaceRef;
use crate::tid::Tid;
use crate::value::Value;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TransportError {
    /// No response: offline, timed out, connection reset. The request may or
    /// may not have been applied.
    Network(String),
    /// A 5xx response.
    Server { status: u16, message: String },
    /// A 429: wait at least this long before trying again (§8.6).
    RateLimited { retry_after_ms: i64 },
    /// Any other XRPC error, by name (`RecordNotFound`, `InvalidRecord`…).
    Xrpc { status: u16, error: String, message: String },
}

impl TransportError {
    pub fn xrpc(status: u16, error: &str) -> TransportError {
        TransportError::Xrpc { status, error: error.to_owned(), message: String::new() }
    }

    /// `Network`, `Server`, `RateLimited`, or the XRPC error name.
    pub fn kind_name(&self) -> &str {
        match self {
            TransportError::Network(_) => "Network",
            TransportError::Server { .. } => "Server",
            TransportError::RateLimited { .. } => "RateLimited",
            TransportError::Xrpc { error, .. } => error,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            TransportError::Xrpc { error, .. } => Some(error),
            _ => None,
        }
    }

    /// The host doesn't have the repo (never written to, or cleared and
    /// garbage-collected): the reference `pullRepo` reads it as empty.
    pub fn is_repo_not_found(&self) -> bool {
        self.name() == Some("RepoNotFound")
    }

    /// The repo's account is taken down, suspended or deactivated: its data
    /// exists but isn't served for now. Nothing is concluded from that; the
    /// copy already held is kept.
    pub fn is_repo_inactive(&self) -> bool {
        matches!(self.name(), Some("RepoTakendown" | "RepoSuspended" | "RepoDeactivated"))
    }

    /// From the *space host*, the user can no longer read the space (§3.3,
    /// §8.7). Only the space host's word counts: any writer's PDS can send
    /// these names, and one member's host mustn't take the space away.
    pub fn is_access_lost(&self) -> bool {
        matches!(
            self.name(),
            Some("AccountNotAuthorized" | "SpaceDeleted" | "SpaceNotFound" | "NotAuthorized")
        )
    }

    pub fn is_retryable(&self) -> bool {
        matches!(self, TransportError::Network(_) | TransportError::Server { .. })
    }

    /// The request was too large for the host.
    pub fn is_too_large(&self) -> bool {
        matches!(self, TransportError::Xrpc { status: 413, .. }) || self.name() == Some("PayloadTooLarge")
    }

    /// Whether an `applyWrites` error says the host refused a *record* (§8.5),
    /// rather than the request: `InvalidRecord`, or an `InvalidRequest` whose
    /// message names a write by its path (`writes/3/value`, as lexicon
    /// validation reports). The index, when the message gives one.
    pub fn rejected_write(&self) -> Option<Option<usize>> {
        let TransportError::Xrpc { status: 400, error, message } = self else { return None };
        let index = write_index(message);
        match error.as_str() {
            "InvalidRecord" => Some(index),
            "InvalidRequest" => index.map(Some),
            _ => None,
        }
    }
}

/// The `i` of the first `writes/i/` in a validation message.
fn write_index(message: &str) -> Option<usize> {
    let rest = &message[message.find("writes/")? + "writes/".len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || !rest[digits.len()..].starts_with('/') {
        return None;
    }
    digits.parse().ok()
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Network(m) => write!(f, "network error: {m}"),
            TransportError::Server { status, message } => write!(f, "server error {status}: {message}"),
            TransportError::RateLimited { retry_after_ms } => write!(f, "rate limited for {retry_after_ms} ms"),
            TransportError::Xrpc { status, error, message } => write!(f, "{error} ({status}): {message}"),
        }
    }
}

impl std::error::Error for TransportError {}

/// An entry of `listWriters`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WriterEntry {
    pub repo: String,
    pub space_rev: Tid,
    /// `None` for `repoRemoved`.
    pub repo_rev: Option<Tid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WritersPage {
    pub entries: Vec<WriterEntry>,
    pub cursor: Option<String>,
}

/// `listRecords` with values, plus `getLatestCommit`, or a verified `getRepo`:
/// every record of a repo and the commit they should match.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Snapshot {
    pub commit: Commit,
    pub records: Vec<(RecordPath, Cid, Value)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Write {
    Create { path: RecordPath, value: Value },
    Update { path: RecordPath, value: Value },
    Delete { path: RecordPath },
}

impl Write {
    pub fn path(&self) -> &RecordPath {
        match self {
            Write::Create { path, .. } | Write::Update { path, .. } | Write::Delete { path } => path,
        }
    }

    /// Rate-limit points on the reference PDS (§8.6).
    pub fn cost(&self) -> u32 {
        match self {
            Write::Create { .. } => 3,
            Write::Update { .. } => 2,
            Write::Delete { .. } => 1,
        }
    }
}

/// `RateLimit-*` headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RateLimit {
    pub limit: u32,
    pub remaining: u32,
    /// Epoch milliseconds at which `remaining` resets to `limit`.
    pub reset_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WriteOk {
    pub rate_limit: Option<RateLimit>,
}

pub type TResult<T> = Result<T, TransportError>;

/// The hosts, as the engine calls them. Implementations answer however they
/// like: [`crate::sim`]'s at once, the Node CLI's over the network. The
/// futures needn't be `Send`; [`crate::sync`] awaits them one at a time.
#[allow(async_fn_in_trait)]
pub trait Transport {
    /// `listWriters` at the space host. `since` is a space revision.
    async fn list_writers(&mut self, space: &SpaceRef, since: Option<Tid>, cursor: Option<&str>) -> TResult<WritersPage>;

    /// `listRepoOps` at the writer's PDS, its commit's MAC already checked.
    async fn list_repo_ops(&mut self, space: &SpaceRef, repo: &str, since: Tid, cursor: Option<&str>) -> TResult<OpsPage>;

    /// `getRecord`: `None` for `RecordNotFound`.
    async fn get_record(&mut self, space: &SpaceRef, repo: &str, path: &RecordPath) -> TResult<Option<(Cid, Value)>>;

    /// A full copy of a repo (`getRepo`, or `listRecords` with `getLatestCommit`).
    async fn get_snapshot(&mut self, space: &SpaceRef, repo: &str) -> TResult<Snapshot>;

    /// `applyWrites` to the user's own repo, as one atomic batch.
    async fn apply_writes(&mut self, space: &SpaceRef, writes: &[Write]) -> TResult<WriteOk>;
}
