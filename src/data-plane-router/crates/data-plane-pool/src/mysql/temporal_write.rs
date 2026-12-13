//! MySQL/MariaDB temporal write-side guard and parameter resolution.
//!
//! Caveat: fraction digits beyond a column's declared precision are sent as given, so the
//! stored value differs between MySQL and MariaDB for the same request (measured 2026-12-13
//! through the router with session pinned to UTC on `mysql:8.0` and `mariadb:11.4.7`):
//! MySQL rounds half up and the carry can move the value to the next second, day, or year
//! (`23:59:59.6` into `TIME(0)` reads back `24:00:00`, `2024-12-31T23:59:59.6` into
//! `DATETIME(0)` reads back `2025-01-01T00:00:00`, `2024-12-31T23:59:59.6+00:00` into
//! `TIMESTAMP(0)` reads back `2025-01-01T00:00:00+00:00`, and 6 fraction digits into a
//! precision-3 column round to 3). MariaDB truncates instead unless `TIME_ROUND_FRACTIONAL`
//! is set in `sql_mode` (yielding `23:59:59`, `2024-12-31T23:59:59`, `2024-12-31T23:59:59+00:00`,
//! and 3 truncated digits). A caller that needs the exact stored value must read the row back.

use super::convert::json_to_mysql_value;
use super::error::backend;
use super::*;
use chrono::Utc;
use data_plane_core::temporal::{date_text, parse_write_text, time_text, WriteText};
pub(super) use data_plane_core::temporal_fit::needs_column_type_lookup;
use data_plane_core::temporal_fit::{write_fit, ColumnKind, WriteFit};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TemporalWrite {
    Send(String),
    Refuse(String),
    Verbatim,
}

fn mysql_column_kind(normalized: &str) -> Option<ColumnKind> {
    match normalized {
        "date" => Some(ColumnKind::Date),
        "time" => Some(ColumnKind::Time),
        "datetime" => Some(ColumnKind::Civil),
        "timestamp" => Some(ColumnKind::Instant),
        _ => None,
    }
}

pub(super) fn temporal_write(
    target: &str,
    column: &str,
    raw_text: &str,
    value: WriteText,
) -> TemporalWrite {
    let normalized = target.trim().to_ascii_lowercase();
    if normalized == "timestamp" {
        if let WriteText::Instant(dt) = value {
            let utc = dt.with_timezone(&Utc).naive_utc();
            return TemporalWrite::Send(format!(
                "{} {}",
                date_text(utc.date()),
                time_text(utc.time())
            ));
        }
    }
    if normalized == "year" {
        if let WriteText::Instant(_) = value {
            return TemporalWrite::Refuse(format!(
                "\"{raw_text}\" carries a time zone but column {column} stores a date and time without one. Send YYYY."
            ));
        }
        return TemporalWrite::Verbatim;
    }
    let Some(kind) = mysql_column_kind(&normalized) else {
        return TemporalWrite::Verbatim;
    };
    match write_fit(kind, column, &value) {
        WriteFit::Fits => TemporalWrite::Verbatim,
        WriteFit::Refuse(msg) => TemporalWrite::Refuse(msg),
    }
}

/// Caveat: issues one extra `information_schema.COLUMNS` read per write statement
/// that carries a date-like string.
async fn fetch_column_types(
    q: &mut impl Queryable,
    resource: &str,
) -> DataPlaneResult<BTreeMap<String, String>> {
    let (sql, args) = match resource.split_once('.') {
        Some((schema, table)) => (
            "SELECT COLUMN_NAME, DATA_TYPE FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
            vec![
                MysqlValue::Bytes(schema.as_bytes().to_vec()),
                MysqlValue::Bytes(table.as_bytes().to_vec()),
            ],
        ),
        None => (
            "SELECT COLUMN_NAME, DATA_TYPE FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?",
            vec![MysqlValue::Bytes(resource.as_bytes().to_vec())],
        ),
    };
    let rows: Vec<(String, String)> = q
        .exec(sql, Params::Positional(args))
        .await
        .map_err(backend)?;
    Ok(rows
        .into_iter()
        .map(|(name, dt)| (name.to_ascii_lowercase(), dt))
        .collect())
}

pub(super) async fn resolve_write_params(
    q: &mut impl Queryable,
    resource: &str,
    columns: &[(String, Value)],
) -> DataPlaneResult<Vec<MysqlValue>> {
    if !needs_column_type_lookup(columns) {
        return Ok(columns
            .iter()
            .map(|(_, val)| json_to_mysql_value(val))
            .collect());
    }
    let col_types = fetch_column_types(q, resource).await?;
    let mut params = Vec::with_capacity(columns.len());
    for (col, val) in columns {
        let resolved = resolve_single_param(col, val, &col_types)?;
        params.push(resolved);
    }
    Ok(params)
}

pub(super) fn resolve_single_param(
    col: &str,
    val: &Value,
    col_types: &BTreeMap<String, String>,
) -> DataPlaneResult<MysqlValue> {
    let Value::String(text) = val else {
        return Ok(json_to_mysql_value(val));
    };
    let Ok(parsed @ (WriteText::Instant(_) | WriteText::Civil(_) | WriteText::Date(_))) =
        parse_write_text(text)
    else {
        return Ok(json_to_mysql_value(val));
    };
    let target = col_types
        .get(&col.to_ascii_lowercase())
        .map(String::as_str)
        .unwrap_or("");
    match temporal_write(target, col, text, parsed) {
        TemporalWrite::Send(formatted) => Ok(MysqlValue::Bytes(formatted.into_bytes())),
        TemporalWrite::Refuse(message) => Err(DataPlaneError::Conflict { message }),
        TemporalWrite::Verbatim => Ok(json_to_mysql_value(val)),
    }
}
