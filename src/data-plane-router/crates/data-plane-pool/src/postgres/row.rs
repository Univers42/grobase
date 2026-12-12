/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   row.rs                                             :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/12 00:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/12 00:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Tolerant `jsonb`/`json` row decoder for PostgreSQL `to_jsonb(t)` results.
//!
//! `tokio_postgres`'s `FromSql for serde_json::Value` delegates to `serde_json`,
//! which rejects 309-digit integers produced by `to_jsonb(f64::MAX)` when
//! `arbitrary_precision` is off. In `nano` builds (`panic = "abort"`), calling
//! `Row::get` on such a row aborts the entire router process.
//!
//! Non-finite `float8` values (`NaN`, `Infinity`, `-Infinity`) are rendered by
//! PostgreSQL `to_jsonb` as JSON strings (`"NaN"`, `"Infinity"`, `"-Infinity"`),
//! which `serde_json` decodes as `Value::String` without error or panic.

use super::convert::backend;
use data_plane_core::{DataPlaneError, DataPlaneResult};
use serde_json::Value;
use std::error::Error;
use tokio_postgres::types::{FromSql, FromSqlOwned, Type};
use tokio_postgres::Row;

/// Wire wrapper for `jsonb`/`json` columns that tolerates large integer tokens
/// (such as `to_jsonb(f64::MAX)`'s 309-digit integer) by falling back to `f64`.
pub(super) struct TolerantJson(pub(super) Value);

impl<'a> FromSql<'a> for TolerantJson {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        let json_bytes = if *ty == Type::JSONB {
            let (&version, rest) = raw
                .split_first()
                .ok_or("empty jsonb payload from postgres")?;
            if version != 1 {
                return Err(format!("unsupported jsonb wire version {version}").into());
            }
            rest
        } else {
            raw
        };
        let text = std::str::from_utf8(json_bytes)?;
        let value =
            parse_row_json(text).map_err(|e| -> Box<dyn Error + Sync + Send> { e.into() })?;
        Ok(Self(value))
    }

    fn accepts(ty: &Type) -> bool {
        matches!(*ty, Type::JSONB | Type::JSON)
    }
}

/// Decode the `"row"` `to_jsonb(t)` column from a single PostgreSQL `Row`,
/// returning a `DataPlaneError::Backend` naming `table` instead of panicking.
pub(super) fn decode_row(row: &Row, table: &str) -> DataPlaneResult<Value> {
    row.try_get::<_, TolerantJson>("row")
        .map(|t| t.0)
        .map_err(|e| decode_err(table, &e))
}

/// Decode the `"row"` `to_jsonb(t)` column from every row in a query result.
pub(super) fn decode_rows(rows: &[Row], table: &str) -> DataPlaneResult<Vec<Value>> {
    rows.iter().map(|r| decode_row(r, table)).collect()
}

/// Decode a positional column from a PostgreSQL `Row` without panicking.
pub(super) fn decode_col<T: FromSqlOwned>(
    row: &Row,
    idx: usize,
    table: &str,
) -> DataPlaneResult<T> {
    row.try_get::<_, T>(idx).map_err(|e| decode_err(table, &e))
}

fn decode_err(table: &str, e: &tokio_postgres::Error) -> DataPlaneError {
    match backend(e) {
        DataPlaneError::Backend { message } => DataPlaneError::Backend {
            message: format!("table {table}: row value could not be decoded ({message})"),
        },
        other => other,
    }
}

/// Parse a JSON row text into `serde_json::Value`.
///
/// `serde_json::from_str` decides every normal row, so their values are what
/// they were. Only when it refuses the text are over-long integer tokens
/// rewritten in exponent form and the text parsed again.
///
/// Caveat: a rewritten integer keeps its first 17 significant digits, so it
/// reads as the nearest double or its neighbour. An integer beyond the double
/// range (a `numeric` over ~1.8e308) is still refused, as an error.
pub(super) fn parse_row_json(text: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(value),
        Err(_) => serde_json::from_str(&shorten_long_integers(text)).map_err(|e| e.to_string()),
    }
}

/// Digits serde_json reads exactly as an integer or a plain double.
const SAFE_INTEGER_DIGITS: usize = 300;
const KEPT_DIGITS: usize = 17;

/// Rewrites each integer token longer than [`SAFE_INTEGER_DIGITS`] outside a
/// JSON string as `<17 digits>e<dropped digit count>`.
fn shorten_long_integers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut pos = 0;
    while pos < bytes.len() {
        let byte = bytes[pos];
        if in_string || !byte.is_ascii_digit() {
            // A backslash inside a string escapes the next byte, a quote included.
            let step = if in_string && byte == b'\\' { 2 } else { 1 };
            if byte == b'"' {
                in_string = !in_string;
            }
            let end = (pos + step).min(bytes.len());
            out.push_str(text.get(pos..end).unwrap_or_default());
            pos = end;
            continue;
        }
        let end = pos
            + bytes[pos..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
        // A fraction's digits (after '.') and a number with a fraction or exponent stay as written.
        let is_integer = !matches!(bytes.get(end), Some(b'.' | b'e' | b'E'))
            && !matches!(pos.checked_sub(1).and_then(|i| bytes.get(i)), Some(b'.'));
        if end - pos > SAFE_INTEGER_DIGITS && is_integer {
            out.push_str(&text[pos..pos + KEPT_DIGITS]);
            out.push_str(&format!("e{}", end - pos - KEPT_DIGITS));
        } else {
            out.push_str(&text[pos..end]);
        }
        pos = end;
    }
    out
}
