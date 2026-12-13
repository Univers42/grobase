//! MySQL/MariaDB temporal write-side guard and parameter resolution.

use super::convert::json_to_mysql_value;
use super::error::backend;
use super::*;
use chrono::Utc;
use data_plane_core::temporal::{date_text, parse_write_text, time_text, WriteText};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TemporalWrite {
    Send(String),
    Refuse(String),
    Verbatim,
}

pub(super) fn needs_column_type_lookup(columns: &[(String, Value)]) -> bool {
    columns.iter().any(|(_, val)| needs_type_check(val))
}

fn needs_type_check(val: &Value) -> bool {
    let Value::String(text) = val else {
        return false;
    };
    matches!(
        parse_write_text(text),
        Ok(WriteText::Instant(_) | WriteText::Civil(_) | WriteText::Date(_))
    )
}

pub(super) fn temporal_write(
    target: &str,
    column: &str,
    raw_text: &str,
    value: WriteText,
) -> TemporalWrite {
    let normalized = target.trim().to_ascii_lowercase();
    match (normalized.as_str(), value) {
        ("timestamp", WriteText::Instant(dt)) => {
            let utc = dt.with_timezone(&Utc).naive_utc();
            TemporalWrite::Send(format!(
                "{} {}",
                date_text(utc.date()),
                time_text(utc.time())
            ))
        }
        ("timestamp", WriteText::Civil(_) | WriteText::Date(_)) => TemporalWrite::Refuse(format!(
            "\"{raw_text}\" names no time zone but column {column} stores an instant. \
                 Send it with an offset, e.g. 2025-03-09T16:45:10+00:00."
        )),
        (t @ ("datetime" | "date" | "time" | "year"), WriteText::Instant(_)) => {
            let hint = match t {
                "date" => "Send YYYY-MM-DD.",
                "time" => "Send HH:MM:SS.",
                "year" => "Send YYYY.",
                _ => "Send YYYY-MM-DDTHH:MM:SS.",
            };
            TemporalWrite::Refuse(format!(
                "\"{raw_text}\" carries a time zone but column {column} stores a date and time without one. {hint}"
            ))
        }
        _ => TemporalWrite::Verbatim,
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
