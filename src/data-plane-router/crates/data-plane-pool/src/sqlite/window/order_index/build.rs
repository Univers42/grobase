//! One detached build (OI1, OI10-OI13): read every rowid of the window's
//! order in one read transaction, on a connection the entry then keeps.
//! Caveat (F4): the vector is only as current as its snapshot; rowid reuse
//! and VACUUM after the build are caught by the hit's checks, not here.
//! Caveat (F5): the ORDER BY sorts in a temp file (temp_store=FILE, under
//! SQLITE_TMPDIR when set); a disk too small for it fails the build, which
//! then counts as cancelled and the slow path keeps serving.
//! Caveat (OI13): nothing here sets the temp directory, so SQLite's own choice
//! holds: SQLITE_TMPDIR, then TMPDIR, /var/tmp, /usr/tmp, /tmp on unix (TMP/TEMP
//! on Windows). Without SQLITE_TMPDIR the spill may land on a tmpfs /tmp and
//! cost RAM as large as the sort; set it to a disk-backed directory.
use super::super::super::journal;
use super::super::limiter::Permits;
use super::registry::{self, Build, Entry, Outcome};
use super::rowids::Rowids;
use super::Job;
use rusqlite::{params_from_iter, Connection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Caveat: WAL lets writers commit while a build reads, so it may run a minute;
/// without WAL the build blocks every writer, so it gives up after 10 s (OI12).
const WAL_LIMIT: Duration = Duration::from_secs(60);
const LOCKING_LIMIT: Duration = Duration::from_secs(10);
/// Caveat: a user who leaves a view and comes back within 30 s keeps the build.
const IDLE_LIMIT: Duration = Duration::from_secs(30);

/// Holds `permits` until the build ends, so a build counts as one heavy read.
/// They are released before the outcome is recorded: whoever sees the outcome
/// also sees the slots free.
pub(super) fn spawn(build: Arc<Build>, job: Job, permits: Permits) {
    let worker = Arc::clone(&build);
    let spawned = std::thread::Builder::new()
        .name("sqlite-order-index".into())
        .spawn(move || {
            let result = run(&worker, job);
            drop(permits);
            registry::finish(&worker, result);
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "sqlite order index build could not start");
        registry::finish(&build, Err(Outcome::Cancelled));
    }
}

/// Caveat: drawn from the UUIDv7 hash `window::secret` uses, so the bits are
/// not all random; two vectors share a tag only by a 64-bit collision.
fn build_tag() -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = super::super::secret();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

fn run(build: &Arc<Build>, job: Job) -> Result<Entry, Outcome> {
    // Identity first: a file swapped after this check fails the hit's check.
    let started = Instant::now();
    let identity = journal::check(&job.path, false).map_err(|_| Outcome::Cancelled)?;
    let mut conn = job.lease.open().map_err(|_| Outcome::Cancelled)?;
    let expired = Arc::new(AtomicBool::new(false));
    let snapshot = guarded(&mut conn, build, &job, &expired).and_then(|snapshot| {
        let after: i64 = conn.query_row("PRAGMA data_version", [], |row| row.get(0))?;
        Ok((snapshot, after))
    });
    match snapshot {
        Ok(((rowids, version), after)) if after == version => Ok(Entry {
            key: job.key,
            path: job.path,
            rowids,
            version,
            identity,
            conn: Mutex::new(conn),
            lease: job.lease,
            build: build_tag(),
        }),
        Ok(_) => Err(Outcome::Discarded),
        Err(Failure::Full) => Err(Outcome::Refused),
        Err(Failure::Sql(_)) if expired.load(Ordering::Relaxed) => {
            // OI12: an operator sees which table stays slow, never its rows.
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            tracing::warn!(table = %job.table, elapsed_ms, "sqlite order index build refused at its deadline");
            Err(Outcome::Refused)
        }
        Err(Failure::Sql(err)) => {
            tracing::debug!(%err, "sqlite order index build stopped");
            Err(Outcome::Cancelled)
        }
    }
}

enum Failure {
    Full,
    Sql(rusqlite::Error),
}

impl From<rusqlite::Error> for Failure {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sql(err)
    }
}

/// OI11/OI12: the progress handler stops the build on unmount, when nobody
/// wants it any more, or at the journal mode's deadline.
fn guarded(
    conn: &mut Connection,
    build: &Arc<Build>,
    job: &Job,
    expired: &Arc<AtomicBool>,
) -> Result<(Rowids, i64), Failure> {
    conn.pragma_update(None, "temp_store", "FILE")?;
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    let limit = if mode.eq_ignore_ascii_case("wal") {
        WAL_LIMIT
    } else {
        tracing::warn!(path = %job.path, "sqlite order index build blocks writers (no WAL)");
        LOCKING_LIMIT
    };
    let deadline = Instant::now() + limit;
    let (build, lease, expired) = (Arc::clone(build), job.lease.clone(), Arc::clone(expired));
    conn.progress_handler(
        1000,
        Some(move || {
            if Instant::now() >= deadline {
                expired.store(true, Ordering::Relaxed);
                return true;
            }
            lease.is_closed() || build.idle() >= IDLE_LIMIT
        }),
    )?;
    let snapshot = read(conn, job);
    conn.progress_handler(0, None::<fn() -> bool>)?;
    snapshot
}

/// OI1/OI2: span, data_version and the rows come from one read transaction.
fn read(conn: &Connection, job: &Job) -> Result<(Rowids, i64), Failure> {
    let tx = conn.unchecked_transaction()?;
    let span = tx.query_row(&job.span, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let version: i64 = tx.query_row("PRAGMA data_version", [], |row| row.get(0))?;
    let mut rowids = Rowids::new(span, job.cap);
    {
        let mut statement = tx.prepare(&job.rows)?;
        let mut rows = statement.query(params_from_iter(&job.params))?;
        while let Some(row) = rows.next()? {
            rowids.push(row.get(0)?).map_err(|_| Failure::Full)?;
        }
    }
    #[cfg(test)]
    registry::run_hook(&job.path);
    if job.lease.is_closed() {
        return Err(Failure::Sql(rusqlite::Error::InvalidQuery));
    }
    tx.commit()?;
    Ok((rowids, version))
}
