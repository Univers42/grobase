//! A hit (OI3-OI7): the page is the rows whose rowids sit at the request's
//! positions in the vector, read through the request's own SQL with a
//! `rowid IN (...)` term spliced in, so cells, tags and cursors come out of
//! the same code as the slow path.
//! Caveat (F4): the vector is trusted only while data_version and the file
//! identity match the build's; any outside write makes the hit fall back.
//! Caveat (F5): the read and the position search run on the entry's one
//! connection, so hits on one vector queue behind each other; a seeking
//! request costs about log2(n) one-row probes, each prepared afresh.
use super::super::super::journal;
use super::super::cursor::Param;
use super::super::{cells, db, page_deadline, Plan, Result};
use super::registry::Entry;
use super::Spec;
use rusqlite::{params_from_iter, types::Value as SqlValue, Connection, ErrorCode};
use serde_json::{json, Value};
use std::ops::Range;
use std::sync::PoisonError;
use std::time::Instant;

/// The slow seek_index stops after this many anchors (seek_index.rs).
const ANCHORS_MAX: usize = 4096;

pub(super) enum Hit {
    Page(Value),
    /// The vector no longer describes the table.
    Stale,
    /// A writer holds the file's lock (rollback journal); the vector may still be good.
    Locked,
}

/// The hit holds the entry's mutex, so it gets the slow path's page deadline:
/// a runaway statement must not queue every later hit on this vector.
/// Caveat: the handler runs every 1000 VM steps, so time spent in the busy
/// handler or in one blocking read overruns the deadline.
pub(super) fn serve(entry: &Entry, plan: &mut Plan, spec: &Spec) -> Result<Hit> {
    let mut conn = entry.conn.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(test)]
    super::registry::run_hook(&entry.path);
    let deadline = Instant::now() + page_deadline(&entry.path);
    conn.progress_handler(1000, Some(move || Instant::now() >= deadline))
        .map_err(db)?;
    let hit = checked(&conn, entry, plan, spec);
    conn.progress_handler(0, None::<fn() -> bool>).map_err(db)?;
    hit
}

fn checked(conn: &Connection, entry: &Entry, plan: &mut Plan, spec: &Spec) -> Result<Hit> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    // The first read opens the snapshot that data_version then describes; in
    // rollback mode it is also where a writer's lock turns the reader away.
    let opened = tx.query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
        row.get::<_, i64>(0)
    });
    if let Err(err) = opened {
        return match err.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Ok(Hit::Locked),
            _ => Err(db(err)),
        };
    }
    let version: i64 = tx
        .query_row("PRAGMA data_version", [], |row| row.get(0))
        .map_err(db)?;
    let same_file = journal::check(&entry.path, false).ok() == Some(entry.identity);
    if version != entry.version || !same_file {
        return Ok(Hit::Stale);
    }
    let page = match plan.scan.as_ref().map(|scan| scan.stride) {
        Some(stride) => anchors(&tx, entry, plan, (spec, stride)),
        None => page(&tx, entry, plan, spec),
    };
    tx.rollback().map_err(db)?;
    Ok(page?.map_or(Hit::Stale, Hit::Page))
}

/// OI6: the offset applies to vector positions, so the SQL itself reads from 0.
fn page(conn: &Connection, entry: &Entry, plan: &mut Plan, spec: &Spec) -> Result<Option<Value>> {
    let offset = plan.params.pop();
    let skip = match &offset {
        Some(Param::Sql(SqlValue::Integer(n))) => usize::try_from(*n).unwrap_or(usize::MAX),
        _ => 0,
    };
    plan.params.push(Param::Sql(SqlValue::Integer(0)));
    let page = position(conn, entry, plan, spec).and_then(|at| {
        let range = window((plan.limit, plan.back), (at, skip), entry.rowids.len());
        let ids = ids(entry, range);
        read(conn, plan, spec, (&ids, entry.rowids.len()))
    });
    plan.params.pop();
    plan.params.extend(offset);
    page
}

fn read(
    conn: &Connection,
    plan: &mut Plan,
    spec: &Spec,
    (ids, total): (&[i64], usize),
) -> Result<Option<Value>> {
    let mut page = with_sql(plan, splice(plan, spec, ids), |plan| {
        cells::read(conn, plan)
    })?;
    // OI3: a rowid the vector holds but the table lost means the vector is stale.
    let got = page["rows"].as_array().map_or(0, Vec::len) + usize::from(page["has_more"] == true);
    if got != ids.len() {
        return Ok(None);
    }
    // The vector holds exactly the rows the scope matches, so its length is the count.
    // Caveat: a hit always answers an exact count, where the slow path may answer an
    // inexact count or none once its count budget runs out; a client sees the count
    // sharpen when the vector becomes ready.
    if plan.budget > 0 {
        page["count"] = json!({"n":total,"exact":true});
    }
    Ok(Some(page))
}

/// The vector positions a page reads: `limit` rows plus one to learn `has_more`.
pub(super) fn window(
    (limit, back): (usize, bool),
    (at, skip): (usize, usize),
    n: usize,
) -> Range<usize> {
    let span = limit.saturating_add(1);
    if back {
        let end = at.saturating_sub(skip);
        end.saturating_sub(span)..end
    } else {
        let start = at.saturating_add(skip).min(n);
        start..start.saturating_add(span).min(n)
    }
}

fn ids(entry: &Entry, range: Range<usize>) -> Vec<i64> {
    range.map(|index| entry.rowids.get(index)).collect()
}

/// OI7 (a): where the cursor falls in the vector, found by asking SQLite
/// whether a row passes the request's own seek predicate.
fn position(conn: &Connection, entry: &Entry, plan: &Plan, spec: &Spec) -> Result<usize> {
    let n = entry.rowids.len();
    if !spec.seeking {
        return Ok(if plan.back { n } else { 0 });
    }
    let (mut low, mut high) = (0, n);
    while low < high {
        let mid = low + (high - low) / 2;
        if probe(conn, plan, spec, entry.rowids.get(mid))? == plan.back {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    Ok(low)
}

fn probe(conn: &Connection, plan: &Plan, spec: &Spec, rowid: i64) -> Result<bool> {
    let mut statement = conn.prepare(&splice(plan, spec, &[rowid])).map_err(db)?;
    let mut rows = statement
        .query(params_from_iter(&plan.params))
        .map_err(db)?;
    Ok(rows.next().map_err(db)?.is_some())
}

/// seek_index: the k-th anchor is the row `k * stride` steps past the cursor.
/// seek_index refuses `before`, so the walk is forward only.
fn anchors(
    conn: &Connection,
    entry: &Entry,
    plan: &mut Plan,
    (spec, stride): (&Spec, usize),
) -> Result<Option<Value>> {
    let at = position(conn, entry, plan, spec)?;
    let rest = entry.rowids.len() - at;
    let scanned = rest.min(ANCHORS_MAX * stride);
    let ids: Vec<i64> = (1..=scanned / stride)
        .map(|k| entry.rowids.get(at + k * stride - 1))
        .collect();
    let found = with_sql(plan, splice(plan, spec, &ids), |plan| edges(conn, plan))?;
    Ok((found.len() == ids.len())
        .then(|| json!({"anchors":found,"scanned":scanned,"done":rest < ANCHORS_MAX * stride})))
}

fn edges(conn: &Connection, plan: &Plan) -> Result<Vec<Value>> {
    let mut statement = conn.prepare(&plan.sql).map_err(db)?;
    let mut rows = statement
        .query(params_from_iter(&plan.params))
        .map_err(db)?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().map_err(db)? {
        found.push(cells::edge(plan, cells::candidate(row, plan)?)?);
    }
    Ok(found)
}

/// Rowids go in as literals: the statement's parameter count is fixed by the plan.
fn splice(plan: &Plan, spec: &Spec, ids: &[i64]) -> String {
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let (head, tail) = plan.sql.split_at(spec.cut);
    format!("{head}{}rowid IN ({list}){tail}", spec.joiner)
}

fn with_sql<T>(plan: &mut Plan, sql: String, read: impl FnOnce(&Plan) -> T) -> T {
    let original = std::mem::replace(&mut plan.sql, sql);
    let result = read(plan);
    plan.sql = original;
    result
}
