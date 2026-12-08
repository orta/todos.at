//! Syncing a device over the network (SPEC §8): pulls and flushes, as async
//! functions over a [`Transport`].
//!
//! They borrow the device only between requests, never while one is in
//! flight, so an app can read the device and edit it while a sync waits on
//! the network: edits only touch the user's own copies (`Space::own`), and a
//! sync only applies what hosts confirm, so either order of the two gives
//! the same state. That is the interleaving the model checker explores (an
//! edit between a flush's prepare and its commit). Run one sync of a device
//! at a time: two would each assume the device's view of the hosts is the
//! one they read.
//!
//! [`Device`]'s methods of the same names run these to completion, for a
//! transport that answers at once ([`crate::sim`]'s), with [`block_on`].

use crate::device::{jitter, Device, FlushReport, PullReport, SyncError};
use crate::pull::{verify_snapshot, IncrementalSync, PullError};
use crate::replica::{Access, RecordPath, RepoUpdate, SpaceKind, WriterStatus};
use crate::syntax::SpaceRef;
use crate::transport::{Transport, TransportError, Write};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

enum Inc {
    Pull(PullError),
    Transport(TransportError),
}

impl From<PullError> for Inc {
    fn from(e: PullError) -> Self {
        Inc::Pull(e)
    }
}

impl From<TransportError> for Inc {
    fn from(e: TransportError) -> Self {
        Inc::Transport(e)
    }
}

async fn incremental<T: Transport>(dev: &RefCell<Device>, t: &mut T, space: &SpaceRef, did: &str) -> Result<RepoUpdate, Inc> {
    let (head, max_pages) = {
        let d = dev.borrow();
        let s = d.replica.space(space).ok_or(Inc::Pull(PullError::Gap("no space".into())))?;
        let w = s.writers.get(did).ok_or(Inc::Pull(PullError::Gap("no writer".into())))?;
        let head = w.head.clone().ok_or(Inc::Pull(PullError::Gap("no head".into())))?;
        (head, d.config.max_pages)
    };
    // Only this sync changes the writers' records, so they are as they were
    // when it started.
    let lookup = |p: &RecordPath| {
        let d = dev.borrow();
        d.replica.space(space)?.writers.get(did)?.records.get(p).map(|r| r.cid.clone())
    };
    let mut sync = IncrementalSync::new(space, did, &head);
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        pages += 1;
        if pages > max_pages {
            // A host paging forever: read the repo in full instead.
            return Err(Inc::Pull(PullError::Gap("too many pages".into())));
        }
        let page = t.list_repo_ops(space, did, sync.since(), cursor.as_deref()).await?;
        sync.apply_page(&page, &lookup)?;
        match page.cursor {
            // A page that isn't the last must hold something.
            Some(_) if page.ops.is_empty() => return Err(Inc::Pull(PullError::Gap("empty page".into()))),
            // Guard against a host returning the same cursor.
            Some(c) if Some(&c) != cursor.as_ref() => cursor = Some(c),
            _ => break,
        }
    }
    let mut pending = sync.finish()?;
    for path in pending.missing() {
        let fetched = t.get_record(space, did, &path).await?;
        pending.fill(&path, fetched)?;
    }
    Ok(pending.into_update()?)
}

/// Brings one writer's repo up to date: incrementally from the known
/// state, or from a verified snapshot when there is none or the log can't
/// be applied to it. A repo its host doesn't have is read as empty, as
/// the reference `pullRepo` does; one whose account is inactive is kept.
/// Returns why the log couldn't be used, when it fell back to a snapshot.
pub async fn pull_repo<T: Transport>(dev: &RefCell<Device>, t: &mut T, space: &SpaceRef, did: &str) -> Result<Option<PullError>, SyncError> {
    let head = {
        let d = dev.borrow();
        let s = d.replica.space(space).ok_or(SyncError::UnknownSpace)?;
        s.writers.get(did).and_then(|w| w.head.clone())
    };
    let resync = if head.is_some() {
        match incremental(dev, t, space, did).await {
            Ok(update) => {
                dev.borrow_mut().apply_update(space, did, update);
                return Ok(None);
            }
            Err(Inc::Pull(reason)) => Some(reason),
            Err(Inc::Transport(e)) if e.is_repo_not_found() => {
                dev.borrow_mut().apply_update(space, did, RepoUpdate::Empty);
                return Ok(None);
            }
            Err(Inc::Transport(e)) if e.is_repo_inactive() => return Err(dev.borrow_mut().repo_inactive(space, did, e)),
            Err(Inc::Transport(e)) => return Err(e.into()),
        }
    } else {
        None
    };
    match t.get_snapshot(space, did).await {
        Ok(snap) => {
            let update = verify_snapshot(space, did, &snap.commit, snap.records, head.as_ref())?;
            dev.borrow_mut().apply_update(space, did, update);
            Ok(resync)
        }
        Err(e) if e.is_repo_not_found() => {
            dev.borrow_mut().apply_update(space, did, RepoUpdate::Empty);
            Ok(resync)
        }
        Err(e) if e.is_repo_inactive() => Err(dev.borrow_mut().repo_inactive(space, did, e)),
        Err(e) => Err(e.into()),
    }
}

/// Reads the writer set (§8.4): incrementally from the last space
/// revision, or in full when that is older than the host keeps removals
/// for, in which case writers missing from the listing were removed.
///
/// The cursor (`space_rev`) only moves once the whole listing is read:
/// a full listing cut short must be read in full again, or its removals
/// would never be found (audit finding 9). A `repoRemoved` for the
/// user's own repo only marks the space `unlisted`: a removed writer the
/// policy still allows is listed again after their next write, and one
/// it doesn't is refused reads (audit finding 6; `Space::unlisted`).
pub async fn list_writers<T: Transport>(dev: &RefCell<Device>, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<(), SyncError> {
    let now_ms = (now_micros / 1000) as i64;
    let (me, since, mut space_rev, max_delay, max_pages) = {
        let d = dev.borrow();
        let s = d.replica.space(space).ok_or(SyncError::UnknownSpace)?;
        let since = s.space_rev.filter(|r| r.timestamp_micros().saturating_add(d.config.writer_gc_micros) >= now_micros);
        (d.me().to_owned(), since, s.space_rev, d.config.adoption_max_delay_ms, d.config.max_pages)
    };
    let mut seen = BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        pages += 1;
        if pages > max_pages {
            return Err(SyncError::Protocol("listWriters: too many pages".into()));
        }
        let page = match t.list_writers(space, since, cursor.as_deref()).await {
            Ok(p) => p,
            Err(e) if e.is_access_lost() => return Err(dev.borrow_mut().lose_access(space, &e, now_ms)),
            Err(e) => return Err(e.into()),
        };
        let mut d = dev.borrow_mut();
        if pages == 1 {
            d.regain_access(space);
        }
        if page.cursor.is_some() && page.entries.is_empty() {
            return Err(SyncError::Protocol("listWriters: empty page".into()));
        }
        let d = &mut *d;
        for e in &page.entries {
            seen.insert(e.repo.clone());
            let s = d.replica.space_mut(space).ok_or(SyncError::UnknownSpace)?;
            match e.repo_rev {
                Some(rev) => {
                    let w = s.writers.entry(e.repo.clone()).or_default();
                    w.status = WriterStatus::Active;
                    w.listed_rev = Some(w.listed_rev.map_or(rev, |l| l.max(rev)));
                    if e.repo == me {
                        s.unlisted = false;
                    }
                }
                None if e.repo == me => s.unlisted = true,
                None => {
                    // Only a writer this replica holds has anything to
                    // adopt. One already adopted and dropped, or never
                    // seen, stays gone: a full listing reports removals
                    // again, and re-adding them would repeat departures.
                    if let Some(w) = s.writers.get_mut(&e.repo) {
                        if w.status == WriterStatus::Active {
                            w.status = WriterStatus::Removed { adopt_after_ms: now_ms.saturating_add(jitter(&mut d.rng, max_delay)) };
                        }
                    }
                }
            }
            space_rev = Some(space_rev.map_or(e.space_rev, |r| r.max(e.space_rev)));
        }
        match page.cursor {
            Some(c) if Some(&c) != cursor.as_ref() => cursor = Some(c),
            _ => break,
        }
    }
    let mut d = dev.borrow_mut();
    let d = &mut *d;
    let s = d.replica.space_mut(space).ok_or(SyncError::UnknownSpace)?;
    s.space_rev = space_rev;
    if since.is_none() {
        if !seen.contains(&me) && s.writers.get(&me).is_some_and(|w| w.listed_rev.is_some()) {
            s.unlisted = true;
        }
        for (did, w) in s.writers.iter_mut() {
            if !seen.contains(did) && did != &me && w.status == WriterStatus::Active {
                w.status = WriterStatus::Removed { adopt_after_ms: now_ms.saturating_add(jitter(&mut d.rng, max_delay)) };
            }
        }
    }
    Ok(())
}

/// Pulls a space: the user's repo for the personal space; the writer set,
/// then every repo that changed, for a shared one. One writer failing
/// doesn't stop the others (§5.5). A space whose access was lost is only
/// asked about again once `lost_reprobe_ms` has passed.
///
/// Only the space host can take a space away (audit finding 1): its
/// `listWriters`, or for the personal space the user's own PDS, which
/// hosts it. The same error names from a writer's PDS are that writer
/// failing.
pub async fn pull_space<T: Transport>(dev: &RefCell<Device>, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<PullReport, SyncError> {
    let now_ms = (now_micros / 1000) as i64;
    let (me, kind, access) = {
        let d = dev.borrow();
        let s = d.replica.space(space).ok_or(SyncError::UnknownSpace)?;
        (d.me().to_owned(), s.kind, s.access.clone())
    };
    let mut report = PullReport::default();
    if let Access::Lost { reason, retry_at_ms } = access {
        if now_ms < retry_at_ms {
            return Err(SyncError::AccessLost(reason));
        }
    }
    let targets: Vec<String> = match kind {
        SpaceKind::Personal => vec![me],
        SpaceKind::Shared => {
            list_writers(dev, t, space, now_micros).await?;
            let d = dev.borrow();
            let s = d.replica.space(space).ok_or(SyncError::UnknownSpace)?;
            s.writers.iter().filter(|(_, w)| w.is_behind() || w.inactive.is_some()).map(|(d, _)| d.clone()).collect()
        }
    };
    for did in targets {
        match pull_repo(dev, t, space, &did).await {
            Ok(resync) => {
                if kind == SpaceKind::Personal {
                    dev.borrow_mut().regain_access(space);
                }
                if let Some(reason) = resync {
                    report.resynced.push((did.clone(), reason));
                }
                report.pulled.push(did)
            }
            Err(SyncError::Transport(e)) if kind == SpaceKind::Personal && e.is_access_lost() => {
                return Err(dev.borrow_mut().lose_access(space, &e, now_ms));
            }
            Err(e) => report.failed.push((did, e)),
        }
    }
    Ok(report)
}

/// Catches up on the user's own repo and plans the writes (§5.4, §8.5).
pub async fn prepare_flush<T: Transport>(
    dev: &RefCell<Device>,
    t: &mut T,
    space: &SpaceRef,
    now_micros: u64,
) -> Result<(Vec<Write>, Vec<RecordPath>), SyncError> {
    let me = {
        let d = dev.borrow();
        if d.budget.blocked((now_micros / 1000) as i64) {
            return Ok((Vec::new(), Vec::new()));
        }
        d.me().to_owned()
    };
    pull_repo(dev, t, space, &me).await?;
    Ok(dev.borrow().plan_writes(space, now_micros))
}

fn cost(writes: &[Write]) -> u32 {
    writes.iter().map(Write::cost).sum()
}

/// Sends planned writes in batches. Stops at a 429 (keeping everything
/// dirty), at a conflict, which the caller resolves by preparing again,
/// and at any error that isn't about a record. A write the host refuses
/// as invalid or too large, found by the index the host names or by
/// halving the batch, is dropped and kept for the user; a batch of more
/// than one write is never dropped whole (audit finding 2).
///
/// Background writes only go while the host's budget keeps
/// `background_reserve` points for the user's edits, checked before each
/// batch, not once per flush (audit finding 7). While the host hasn't
/// reported its budget, they go one per request until it does.
pub async fn commit_flush<T: Transport>(dev: &RefCell<Device>, t: &mut T, space: &SpaceRef, writes: Vec<Write>, now_micros: u64) -> FlushReport {
    let now_ms = (now_micros / 1000) as i64;
    let mut report = FlushReport::default();
    let (background, mut queue, reserve) = {
        let d = dev.borrow();
        let background: BTreeSet<RecordPath> = match d.replica.space(space) {
            Some(s) => writes.iter().map(Write::path).filter(|p| s.own.get(p).is_some_and(|o| !o.user_edit)).cloned().collect(),
            None => return report,
        };
        (background, d.batches(writes), d.config.background_reserve)
    };
    while let Some(mut batch) = queue.pop_front() {
        if batch.iter().any(|w| background.contains(w.path())) {
            // Edits come first, so background writes are the batch's tail.
            let edits = batch.iter().take_while(|w| !background.contains(w.path())).count();
            let mut spend = cost(&batch[..edits]);
            let mut keep = edits;
            let mut probe = false;
            let d = dev.borrow();
            while keep < batch.len() {
                let c = batch[keep].cost();
                match d.budget.allow_background(now_ms, reserve, spend + c) {
                    Some(true) => {}
                    Some(false) => break,
                    // Unknown: one background write, whose response
                    // should say what is left; the rest wait for it.
                    None if keep == edits => probe = true,
                    None => break,
                }
                spend += c;
                keep += 1;
                if probe {
                    break;
                }
            }
            drop(d);
            if keep < batch.len() {
                if probe {
                    queue.push_front(batch.split_off(keep));
                } else {
                    report.deferred += batch.len() - keep + queue.iter().map(Vec::len).sum::<usize>();
                    queue.clear();
                    batch.truncate(keep);
                    if batch.is_empty() {
                        break;
                    }
                }
            }
        }
        let batch_cost = cost(&batch);
        let result = t.apply_writes(space, &batch).await;
        let mut d = dev.borrow_mut();
        match result {
            Ok(ok) => {
                report.written += batch.len();
                match ok.rate_limit {
                    Some(r) => d.budget.last = Some(r),
                    None => d.budget.spend(now_ms, batch_cost),
                }
            }
            Err(TransportError::RateLimited { retry_after_ms }) => {
                d.budget.blocked_until_ms = now_ms.saturating_add(retry_after_ms.max(0));
                report.stopped = Some(SyncError::Transport(TransportError::RateLimited { retry_after_ms }));
                break;
            }
            Err(e) if matches!(e.name(), Some("RecordAlreadyExists" | "RecordNotFound")) => {
                d.budget.spend(now_ms, batch_cost);
                report.conflict = true;
                break;
            }
            Err(e) if e.is_too_large() || e.rejected_write().is_some() => {
                // The host charges before it validates (§8.6).
                if !e.is_too_large() {
                    d.budget.spend(now_ms, batch_cost);
                }
                let named = e.rejected_write().flatten().filter(|&i| i < batch.len());
                if let Some(i) = named {
                    let w = batch.remove(i);
                    d.reject(space, w.path(), e.to_string());
                    report.rejected.push(w.path().clone());
                    if !batch.is_empty() {
                        queue.push_front(batch);
                    }
                } else if batch.len() > 1 {
                    let b = batch.split_off(batch.len() / 2);
                    queue.push_front(b);
                    queue.push_front(batch);
                } else {
                    let path = batch[0].path().clone();
                    d.reject(space, &path, e.to_string());
                    report.rejected.push(path);
                }
            }
            Err(e) => {
                // Not about any one record (a 401, a generic 400, the
                // network): everything stays dirty for the next flush.
                d.budget.spend(now_ms, batch_cost);
                report.stopped = Some(SyncError::Transport(e));
                break;
            }
        }
    }
    report
}

/// Flushes the user's changes to a space, then pulls the user's repo to
/// confirm them (§8.5). `stopped` says why anything dirty is left.
pub async fn flush<T: Transport>(dev: &RefCell<Device>, t: &mut T, space: &SpaceRef, now_micros: u64) -> Result<FlushReport, SyncError> {
    let now_ms = (now_micros / 1000) as i64;
    let (me, max_conflict_retries) = {
        let d = dev.borrow();
        (d.me().to_owned(), d.config.max_conflict_retries)
    };
    let mut total = FlushReport::default();
    let mut conflicts = 0;
    loop {
        {
            let d = dev.borrow();
            if d.budget.blocked(now_ms) {
                let dirty = d.replica.space(space).is_some_and(|s| !s.dirty_paths(&me).is_empty());
                if dirty {
                    total.stopped = Some(SyncError::Blocked { until_ms: d.budget.blocked_until_ms });
                }
                break;
            }
        }
        let (writes, oversized) = prepare_flush(dev, t, space, now_micros).await?;
        total.oversized = oversized;
        if writes.is_empty() {
            break;
        }
        let r = commit_flush(dev, t, space, writes, now_micros).await;
        total.written += r.written;
        total.rejected.extend(r.rejected);
        total.deferred = r.deferred;
        total.stopped = r.stopped;
        if !r.conflict {
            break;
        }
        conflicts += 1;
        if conflicts > max_conflict_retries {
            total.stopped = Some(SyncError::Conflicts);
            break;
        }
    }
    if total.written > 0 {
        pull_repo(dev, t, space, &me).await?;
    }
    Ok(total)
}

/// One poll of one space: pull, adopt, compact, flush.
pub async fn sync_space<T: Transport>(
    dev: &RefCell<Device>,
    t: &mut T,
    space: &SpaceRef,
    now_micros: u64,
) -> Result<(PullReport, FlushReport), SyncError> {
    let pulled = pull_space(dev, t, space, now_micros).await?;
    {
        let mut d = dev.borrow_mut();
        d.process_departures(space, now_micros);
        d.compact_tombstones(space);
        d.settle_moves(space);
    }
    let flushed = flush(dev, t, space, now_micros).await?;
    Ok((pulled, flushed))
}

/// Runs a future that never waits, as one over a transport that answers at
/// once ([`crate::sim`]'s) doesn't.
///
/// # Panics
///
/// If the future waits: run it on an executor instead.
pub fn block_on<F: Future>(f: F) -> F::Output {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| RawWaker::new(std::ptr::null(), &VTABLE), |_| {}, |_| {}, |_| {});
    // SAFETY: the vtable's functions ignore the data pointer.
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    match pin!(f).poll(&mut Context::from_waker(&waker)) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("block_on: the future waited; run it on an executor"),
    }
}
