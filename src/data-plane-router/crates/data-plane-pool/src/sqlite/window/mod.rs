#[cfg(test)]
mod admission_tests;
mod cells;
mod cursor;
mod limiter;
mod order_index;
mod query;
#[cfg(test)]
mod review;
mod schema;
mod seek_index;
#[cfg(test)]
mod seek_index_tests;

#[cfg(test)]
pub(super) use cells::nonfinite;
use cursor::{Param, Signer};
use data_plane_core::{DataOperation, DataPlaneError, DataPlaneResult as Result};
pub(super) use query::plan;
use rusqlite::{params_from_iter, types::Value as SqlValue, Connection, OptionalExtension};
use schema::{quote, Column, Table};
use serde_json::{json, Value};
use std::time::Duration;

const PAGE_DEADLINE: Duration = Duration::from_secs(10);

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
}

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

fn read_page(tx: rusqlite::Transaction<'_>, plan: Plan, deadline: Duration) -> Result<Value> {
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

fn page_timeout() -> DataPlaneError {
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

pub(super) type WriteGuard = Option<(String, Vec<&'static str>)>;

fn references(value: &Value, alias: &str) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(name, item)| {
            name.eq_ignore_ascii_case(alias) || (name.starts_with('$') && references(item, alias))
        }),
        Value::Array(items) => items.iter().any(|item| references(item, alias)),
        _ => false,
    }
}

pub(super) fn write_guard(op: &DataOperation) -> WriteGuard {
    if !data_plane_core::capability::window_enabled() {
        return None;
    }
    let names: Vec<_> = ["rowid", "_rowid_", "oid"]
        .into_iter()
        .filter(|alias| {
            op.filter
                .iter()
                .chain(&op.data)
                .any(|value| references(value, alias))
        })
        .collect();
    (!names.is_empty()).then(|| (op.resource.clone(), names))
}

/// Caveat: VACUUM may renumber implicit rowids. Check shadowing in the
/// writer transaction so a queued schema change cannot invalidate the check.
pub(super) fn guard_write(conn: &Connection, guard: &WriteGuard) -> Result<()> {
    let Some((table, names)) = guard else {
        return Ok(());
    };
    for name in names {
        let declared: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_xinfo(?) WHERE name=? COLLATE NOCASE)",
                [table.as_str(), *name],
                |row| row.get(0),
            )
            .map_err(|err| DataPlaneError::Backend {
                message: format!(
                    "SQLite write column lookup failed: {err}; check the table schema and retry"
                ),
            })?;
        if !declared {
            return Err(DataPlaneError::InvalidRequest {
                message: format!(
                    "SQLite write refused: {name} is a display-only locator; use a declared key for writes"
                ),
            });
        }
    }
    Ok(())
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
            run(conn, &op, owner.as_deref(), &key)
        })
        .await
        .map_err(reader_error)?
}

/// Only a queued request needs a fresh plan, since its snapshot was released.
pub(super) async fn execute(
    reader: super::readers::Reader,
    op: DataOperation,
    owner: Option<String>,
    key: [u8; 32],
) -> Result<data_plane_core::DataResult> {
    let path = reader.path();
    let attempt = reader
        .interact(move |conn| {
            let tx = conn.unchecked_transaction().map_err(db)?;
            let plan = plan(&tx, &op, owner.as_deref(), &key)?;
            let _permits = if plan.heavy {
                let Some(permits) = limiter::ROUTER.try_acquire(&path) else {
                    tx.rollback().map_err(db)?;
                    return Ok(Err((op, owner)));
                };
                Some(permits)
            } else {
                None
            };
            read_page(tx, plan, PAGE_DEADLINE).map(Ok)
        })
        .await
        .map_err(reader_error)??;
    let page = match attempt {
        Ok(page) => page,
        Err((op, owner)) => queued_page(reader, op, owner, key).await?,
    };
    let size = page["rows"].as_array().map_or(0, Vec::len);
    Ok(data_plane_core::DataResult::new(vec![page], size as u64))
}
