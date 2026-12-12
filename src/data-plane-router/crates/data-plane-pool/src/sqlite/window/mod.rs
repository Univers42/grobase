#[cfg(test)]
mod admission_tests;
mod cells;
mod cursor;
mod deadline;
mod guard;
mod limiter;
mod order_index;
mod query;
#[cfg(test)]
mod review;
mod schema;
mod seek;
mod seek_index;
#[cfg(test)]
mod seek_index_tests;

#[cfg(test)]
pub(super) use cells::nonfinite;
use cursor::{Param, Signer};
use data_plane_core::{DataOperation, DataPlaneError, DataPlaneResult as Result};
#[cfg(test)]
use deadline::shorten;
use deadline::{page_deadline, PAGE_DEADLINE};
pub(super) use guard::{guard_write, write_guard, WriteGuard};
pub(super) use order_index::purge;
pub(super) use query::plan;
use rusqlite::{params_from_iter, types::Value as SqlValue, Connection, OptionalExtension};
use schema::{quote, Column, Table};
use serde_json::{json, Value};
use std::time::Duration;

/// A pool replacement deliberately invalidates outstanding cursors.
/// Caveat: UUIDv7 includes timestamps and counters, so hashing four UUIDs
/// does not guarantee 256 random bits. The pool has no direct OS RNG crate.
pub(super) fn secret() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for _ in 0..4 {
        digest.update(uuid::Uuid::now_v7().as_bytes());
    }
    digest.finalize().into()
}

pub(super) fn invalid(reason: &str) -> DataPlaneError {
    DataPlaneError::InvalidRequest {
        message: format!("window: {reason}"),
    }
}
fn db(err: rusqlite::Error) -> DataPlaneError {
    DataPlaneError::Backend {
        message: format!("SQLite window failed: {err}; check the table schema and retry"),
    }
}

pub(super) struct Plan {
    scan: Option<seek_index::Scan>,
    heavy: bool,
    pub sql: String,
    pub params: Vec<Param>,
    fields: Vec<Column>,
    signer: Signer,
    keys: usize,
    limit: usize,
    back: bool,
    count_sql: String,
    count_params: Vec<SqlValue>,
    budget: u32,
    index: Option<order_index::Spec>,
    /// An offset past 1023 that only a ready order index may answer.
    deep: bool,
}

#[cfg(test)]
pub(super) fn run(
    conn: &Connection,
    op: &DataOperation,
    owner: Option<&str>,
    key: &[u8; 32],
) -> Result<Value> {
    run_with_deadline(conn, op, (owner, key), PAGE_DEADLINE)
}

fn run_with_deadline(
    conn: &Connection,
    op: &DataOperation,
    (owner, key): (Option<&str>, &[u8; 32]),
    deadline: Duration,
) -> Result<Value> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let plan = plan(&tx, op, owner, key)?;
    read_page(tx, plan, deadline)
}

/// OI26: how many slow-path reads were handed an offset past 1023; it must stay 0.
#[cfg(test)]
static DEEP_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn deep_reads() -> usize {
    DEEP_READS.load(std::sync::atomic::Ordering::SeqCst)
}

fn read_page(tx: rusqlite::Transaction<'_>, plan: Plan, deadline: Duration) -> Result<Value> {
    #[cfg(test)]
    if plan.scan.is_none()
        && matches!(plan.params.last(), Some(Param::Sql(SqlValue::Integer(n))) if *n > 1023)
    {
        DEEP_READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    if let Some(scan) = &plan.scan {
        let page = scan.read(&tx, &plan)?;
        tx.commit().map_err(db)?;
        return Ok(page);
    }
    let mut page = timed(&tx, deadline, || cells::read(&tx, &plan))?.ok_or_else(page_timeout)??;
    if let Some(n) = count(&tx, &plan)? {
        page["count"] = json!({"n":n,"exact":true});
    }
    tx.commit().map_err(db)?;
    Ok(page)
}

pub(super) fn page_timeout() -> DataPlaneError {
    invalid("window_page_timeout: the sort/filter column is not indexed or the table is too large for this query; use a narrower filter or an indexed order")
}

fn page_error(err: rusqlite::Error) -> DataPlaneError {
    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        page_timeout()
    } else {
        db(err)
    }
}

/// SQLite always counts exactly within budget, including for estimate requests.
/// Caveat: both modes omit the count when a filtered scan exceeds the budget.
fn count(conn: &Connection, plan: &Plan) -> Result<Option<i64>> {
    if plan.budget == 0 {
        return Ok(None);
    }
    let result = timed(conn, Duration::from_millis(plan.budget.into()), || {
        conn.query_row(
            &plan.count_sql,
            params_from_iter(&plan.count_params),
            |row| row.get(0),
        )
    })?;
    match result {
        None => Ok(None),
        Some(Err(err))
            if err.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) =>
        {
            Ok(None)
        }
        Some(other) => other.map(Some).map_err(db),
    }
}

/// Caveat: an interrupt may miss a statement before it starts or during blocking I/O.
/// Check elapsed time too, and join before the connection can be reused.
fn timed<T>(conn: &Connection, budget: Duration, read: impl FnOnce() -> T) -> Result<Option<T>> {
    let (result, elapsed) = interrupt_after(conn, budget, read)?;
    Ok((elapsed < budget).then_some(result))
}

fn interrupt_after<T>(
    conn: &Connection,
    budget: Duration,
    read: impl FnOnce() -> T,
) -> Result<(T, Duration)> {
    use std::time::Instant;
    let start = Instant::now();
    let handle = conn.get_interrupt_handle();
    let (stop, wait) = std::sync::mpsc::channel::<()>();
    let timer = std::thread::Builder::new()
        .spawn(move || {
            if matches!(
                wait.recv_timeout(budget.saturating_sub(start.elapsed())),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                handle.interrupt();
            }
        })
        .map_err(|err| DataPlaneError::Backend {
            message: format!("SQLite window timer failed: {err}; check thread limits and retry"),
        })?;
    let result = read();
    let elapsed = start.elapsed();
    drop(stop);
    timer.join().map_err(|_| DataPlaneError::Backend {
        message: "SQLite window timer stopped unexpectedly; retry the read".into(),
    })?;
    Ok((result, elapsed))
}

fn reader_error(err: String) -> DataPlaneError {
    DataPlaneError::Backend {
        message: format!("SQLite window reader failed: {err}; retry the read"),
    }
}

/// Keep permits in the blocking job because cancellation cannot stop running SQLite.
async fn queued_page(
    reader: super::readers::Reader,
    op: DataOperation,
    owner: Option<String>,
    key: [u8; 32],
) -> Result<Value> {
    let path = reader.path();
    let checkout = reader.release();
    let permits = limiter::ROUTER.acquire(&path).await?;
    checkout
        .await?
        .interact(move |conn| {
            let _permits = permits;
            let caller = (owner.as_deref(), &key);
            run_with_deadline(conn, &op, caller, page_deadline(&path))
        })
        .await
        .map_err(reader_error)?
}

/// Only a queued request needs a fresh plan, since its snapshot was released.
/// OI14: a vector hit answers before the heavy permit is even asked for.
pub(super) async fn execute(
    reader: super::readers::Reader,
    op: DataOperation,
    (owner, tenant): (Option<String>, String),
    key: [u8; 32],
) -> Result<data_plane_core::DataResult> {
    let path = reader.path();
    let lookup = order_index::lookup(&reader, tenant);
    let attempt = reader
        .interact(move |conn| {
            let tx = conn.unchecked_transaction().map_err(db)?;
            let caller = (owner.as_deref(), &key);
            let mut plan = query::plan_indexed(&tx, &op, caller, lookup.is_some())?;
            let (page, served) = if plan.heavy {
                order_index::serve(&mut plan, lookup.as_ref(), (owner.as_deref(), &key))?
            } else {
                (None, order_index::Served::default())
            };
            if let Some(page) = page {
                tx.rollback().map_err(db)?;
                return Ok(Ok(order_index::tag(page, &served)));
            }
            // OI26: past this line an offset reaches SQL OFFSET, which walks every row it skips.
            if plan.deep {
                tx.rollback().map_err(db)?;
                return Err(order_index::failed(query::offset_cap(), &served));
            }
            let _permits = if plan.heavy {
                let Some(permits) = limiter::ROUTER.try_acquire(&path) else {
                    tx.rollback().map_err(db)?;
                    return Ok(Err((op, owner, served)));
                };
                Some(permits)
            } else {
                None
            };
            let page = read_page(tx, plan, page_deadline(&path))
                .map_err(|err| order_index::failed(err, &served))?;
            Ok(Ok(order_index::tag(page, &served)))
        })
        .await
        .map_err(reader_error)??;
    let page = match attempt {
        Ok(page) => page,
        Err((op, owner, served)) => {
            let page = queued_page(reader, op, owner, key)
                .await
                .map_err(|err| order_index::failed(err, &served))?;
            order_index::tag(page, &served)
        }
    };
    let size = page["rows"].as_array().map_or(0, Vec::len);
    Ok(data_plane_core::DataResult::new(vec![page], size as u64))
}
