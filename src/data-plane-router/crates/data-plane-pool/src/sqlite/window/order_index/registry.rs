//! Router-wide bookkeeping: ready vectors in LRU order, the one build in
//! flight (OI10), and keys recently refused so a hopeless build is not retried
//! on every page.
//! Caveat (F4): a ready entry is trusted only after the hit re-checks
//! data_version and the file identity; this registry never validates it.
//! Caveat: refusals are remembered for 10 minutes. A table that shrinks
//! below the cap in that window is still served by the slow path until then.
use super::super::super::journal::Identity;
use super::super::super::readers::Lease;
use super::rowids::Rowids;
use rusqlite::Connection;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const READY_MAX: usize = 16;
const REFUSED_MAX: usize = 64;
const REFUSED_TTL: Duration = Duration::from_secs(600);

pub(super) type Key = [u8; 32];

pub(super) struct Entry {
    pub(super) key: Key,
    pub(super) path: Arc<str>,
    pub(super) rowids: Rowids,
    pub(super) version: i64,
    pub(super) identity: Identity,
    pub(super) conn: Mutex<Connection>,
    pub(super) lease: Lease,
    /// OI30: names this vector to a client; random, so it says nothing about
    /// the file and never repeats data_version across a rebuild.
    pub(super) build: u64,
}

pub(super) struct Build {
    key: Key,
    path: Arc<str>,
    wanted: Mutex<Instant>,
    doomed: AtomicBool,
}

impl Build {
    /// OI11: a build nobody has asked for lately is a build for a view the user left.
    pub(super) fn idle(&self) -> Duration {
        lock(&self.wanted).elapsed()
    }

    /// The slow path already timed out for this key while it built: another
    /// scan would only time out again, so requests skip it until `finish`.
    /// Caveat: assumes the table did not shrink since that timeout — a scan
    /// that would now fit the deadline is still refused until the build ends;
    /// the lifetime is the build's, and OI11 cancels a build nobody asks for.
    pub(super) fn doom(&self) {
        note(&self.path, "timeout");
        self.doomed.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_doomed(&self) -> bool {
        self.doomed.load(Ordering::Relaxed)
    }
}

pub(super) enum Found {
    Ready(Arc<Entry>),
    Building(Arc<Build>),
    Refused,
    Absent,
}

pub(super) enum Outcome {
    Discarded,
    Refused,
    Cancelled,
}

struct State {
    ready: Vec<Arc<Entry>>,
    building: Option<Arc<Build>>,
    refused: Vec<(Key, Instant)>,
}

static STATE: Mutex<State> = Mutex::new(State {
    ready: Vec::new(),
    building: None,
    refused: Vec::new(),
});

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Entries leave the list under the lock but are freed by the caller after
/// it: freeing one closes a connection and returns up to 256 MiB, and every
/// window of every mount waits on this lock.
fn take(ready: &mut Vec<Arc<Entry>>, gone: impl Fn(&Entry) -> bool) -> Vec<Arc<Entry>> {
    let (out, kept) = std::mem::take(ready)
        .into_iter()
        .partition(|entry| gone(entry));
    *ready = kept;
    out
}

pub(super) fn find(key: &Key) -> Found {
    let mut state = lock(&STATE);
    let closed = take(&mut state.ready, |entry| entry.lease.is_closed());
    let found = locate(&mut state, key);
    drop(state);
    purged(closed);
    found
}

/// Called after the STATE guard is gone: dropping an entry closes its connection.
/// Each entry is dropped before it is noted, so a test that sees "purged"
/// also sees the vector freed.
fn purged(gone: Vec<Arc<Entry>>) {
    for entry in gone {
        let path = Arc::clone(&entry.path);
        drop(entry);
        note(&path, "purged");
    }
}

fn locate(state: &mut State, key: &Key) -> Found {
    state.refused.retain(|(_, at)| at.elapsed() < REFUSED_TTL);
    if let Some(build) = state.building.as_ref().filter(|build| build.key == *key) {
        *lock(&build.wanted) = Instant::now();
        return Found::Building(Arc::clone(build));
    }
    if state.refused.iter().any(|(refused, _)| refused == key) {
        return Found::Refused;
    }
    match state.ready.iter().position(|entry| entry.key == *key) {
        Some(index) => {
            let entry = state.ready.remove(index);
            state.ready.push(Arc::clone(&entry));
            Found::Ready(entry)
        }
        None => Found::Absent,
    }
}

pub(super) fn claim(key: Key, path: &Arc<str>) -> Option<Arc<Build>> {
    let mut state = lock(&STATE);
    if state.building.is_some() || state.ready.iter().any(|entry| entry.key == key) {
        return None;
    }
    let build = Arc::new(Build {
        key,
        path: Arc::clone(path),
        wanted: Mutex::new(Instant::now()),
        doomed: AtomicBool::new(false),
    });
    state.building = Some(Arc::clone(&build));
    Some(build)
}

/// A build outside the registry, so a unit test does not hold the one
/// building slot every other test's build needs.
#[cfg(test)]
pub(super) fn unclaimed(key: Key, path: &Arc<str>) -> Arc<Build> {
    Arc::new(Build {
        key,
        path: Arc::clone(path),
        wanted: Mutex::new(Instant::now()),
        doomed: AtomicBool::new(false),
    })
}

pub(super) fn finish(build: &Arc<Build>, result: Result<Entry, Outcome>) {
    let mut state = lock(&STATE);
    if state
        .building
        .as_ref()
        .is_some_and(|b| Arc::ptr_eq(b, build))
    {
        state.building = None;
    }
    let (what, freed) = record(&mut state, build.key, result);
    drop(state);
    drop(freed);
    note(&build.path, what);
}

/// A build that finishes after its mount closed is freed, not kept: `purge`
/// already ran, so nothing else would free it before the next `find`.
fn record(
    state: &mut State,
    key: Key,
    result: Result<Entry, Outcome>,
) -> (&'static str, Option<Arc<Entry>>) {
    match result {
        Ok(entry) if entry.lease.is_closed() => ("cancelled", Some(Arc::new(entry))),
        Ok(entry) => {
            let full = state.ready.len() >= READY_MAX;
            let evicted = full.then(|| state.ready.remove(0));
            state.ready.push(Arc::new(entry));
            ("ready", evicted)
        }
        Err(Outcome::Refused) => {
            if state.refused.len() >= REFUSED_MAX {
                state.refused.remove(0);
            }
            state.refused.push((key, Instant::now()));
            ("refused", None)
        }
        Err(Outcome::Discarded) => ("discarded", None),
        Err(Outcome::Cancelled) => ("cancelled", None),
    }
}

/// OI2/OI3/OI5: a vector that failed a check is gone; the next miss rebuilds it.
pub(super) fn drop_entry(entry: &Arc<Entry>) {
    let mut state = lock(&STATE);
    let gone = take(&mut state.ready, |ready| std::ptr::eq(ready, &**entry));
    drop(state);
    drop(gone);
    note(&entry.path, "dropped");
}

/// Unmount: the mount's vectors and their connections go now, not on the
/// next `find`. Only closed leases match, so a remount of the same file keeps its own.
pub(in crate::sqlite) fn purge(path: &str) {
    let mut state = lock(&STATE);
    let gone = take(&mut state.ready, |entry| {
        &*entry.path == path && entry.lease.is_closed()
    });
    drop(state);
    purged(gone);
}

/// OI9: free the least recently used vector. False when none is left.
pub(super) fn evict_lru() -> bool {
    let mut state = lock(&STATE);
    if state.ready.is_empty() {
        return false;
    }
    let evicted = state.ready.remove(0);
    drop(state);
    note(&evicted.path, "evicted");
    true
}

pub(super) fn note(path: &str, what: &'static str) {
    tracing::debug!(path, what, "sqlite order index");
    #[cfg(test)]
    lock(&test_log::LOG).push((path.to_owned(), what));
}

#[cfg(test)]
pub(super) use test_log::{count, held, hits, on_next, outcomes, run_hook, want};

#[cfg(test)]
mod test_log;
