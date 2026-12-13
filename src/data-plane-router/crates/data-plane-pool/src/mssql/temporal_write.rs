//! SQL Server temporal write-side guard.
//!
//! Caveat (measured on SQL Server 2022): `time(3)` and `datetime2(3)` round
//! 7-digit fractions to 3 digits (`23:59:59.1234567` -> `...123`),
//! `time`/`datetime2`/`datetimeoffset` (default 7-digit scale) keep 7 digits
//! verbatim, `smalldatetime` rounds to the minute (`23:59:59` -> next minute
//! `00:00:00`, `16:45:10.25` -> `16:45:00`) and refuses 7-digit fractions, and
//! `datetime` refuses 7-digit fractions.

use super::dial::DialManager;
use super::error::backend;
use super::*;
use data_plane_core::temporal::{parse_write_text, WriteText};
pub(super) use data_plane_core::temporal_fit::needs_column_type_lookup;
use data_plane_core::temporal_fit::{write_fit, ColumnKind, WriteFit};

pub(super) struct WriteGuard {
    pub(super) resource: String,
    pub(super) columns: Vec<(String, Value)>,
}

pub(super) fn write_guard(resource: &str, columns: &[(String, Value)]) -> Option<WriteGuard> {
    if !needs_column_type_lookup(columns) {
        return None;
    }
    Some(WriteGuard {
        resource: resource.to_string(),
        columns: columns.to_vec(),
    })
}

pub(super) fn mssql_column_kind(target: &str) -> Option<ColumnKind> {
    let normalized = target.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "date" => Some(ColumnKind::Date),
        "time" => Some(ColumnKind::Time),
        "smalldatetime" | "datetime" | "datetime2" => Some(ColumnKind::Civil),
        "datetimeoffset" => Some(ColumnKind::Instant),
        _ => None,
    }
}

pub(super) fn column_lookup_query(resource: &str) -> (&'static str, Vec<&str>) {
    (
        "SELECT COLUMN_NAME, DATA_TYPE FROM INFORMATION_SCHEMA.COLUMNS \
         WHERE TABLE_SCHEMA = SCHEMA_NAME() AND TABLE_NAME = @P1",
        vec![resource],
    )
}

/// Caveat: issues one extra `INFORMATION_SCHEMA.COLUMNS` round trip per write
/// statement that carries a date-like string; a column the lookup does not
/// return is written verbatim, and a table reached through a synonym or living
/// outside the caller's default schema is not found by the lookup and is
/// written unguarded (the statement itself resolves the same unqualified name,
/// so for a plain table both agree).
async fn fetch_column_types(
    conn: &mut bb8::PooledConnection<'_, DialManager>,
    resource: &str,
) -> DataPlaneResult<BTreeMap<String, String>> {
    let (sql, args) = column_lookup_query(resource);
    let params: Vec<&dyn ToSql> = args.iter().map(|s| s as &dyn ToSql).collect();
    let rows = conn
        .query(sql, &params)
        .await
        .map_err(backend)?
        .into_first_result()
        .await
        .map_err(backend)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let Some(name) = row.try_get::<&str, _>(0).map_err(backend)? else {
            continue;
        };
        let Some(dt) = row.try_get::<&str, _>(1).map_err(backend)? else {
            continue;
        };
        if !name.is_empty() {
            out.insert(name.to_string(), dt.to_string());
        }
    }
    Ok(out)
}

fn lookup_column_type<'a>(col_types: &'a BTreeMap<String, String>, col: &str) -> Option<&'a str> {
    if let Some(dt) = col_types.get(col) {
        return Some(dt.as_str());
    }
    col_types
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(col))
        .map(|(_, v)| v.as_str())
}

pub(super) fn check_write_columns(
    columns: &[(String, Value)],
    col_types: &BTreeMap<String, String>,
) -> DataPlaneResult<()> {
    for (col, val) in columns {
        let Value::String(text) = val else {
            continue;
        };
        let Ok(parsed @ (WriteText::Instant(_) | WriteText::Civil(_) | WriteText::Date(_))) =
            parse_write_text(text)
        else {
            continue;
        };
        let Some(target) = lookup_column_type(col_types, col) else {
            continue;
        };
        let Some(kind) = mssql_column_kind(target) else {
            continue;
        };
        if let WriteFit::Refuse(message) = write_fit(kind, col, &parsed) {
            return Err(DataPlaneError::Conflict { message });
        }
    }
    Ok(())
}

pub(super) async fn verify_write(
    conn: &mut bb8::PooledConnection<'_, DialManager>,
    guard: &WriteGuard,
) -> DataPlaneResult<()> {
    if !needs_column_type_lookup(&guard.columns) {
        return Ok(());
    }
    let col_types = fetch_column_types(conn, &guard.resource).await?;
    check_write_columns(&guard.columns, &col_types)
}
