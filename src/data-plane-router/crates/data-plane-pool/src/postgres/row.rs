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

//! Decode PostgreSQL records without rounding inexact NUMERIC fields or array
//! elements. Documents and aggregates retain JSON numbers, including a fallback
//! for the 309-digit integer PostgreSQL emits for f64::MAX.
//! i64/u64 stay JSON numbers. JSON.parse clients can round BIGINT above 2^53.

use super::convert::backend;
use super::row_json::{parse_json, parse_row_json as decode_row_json};
use data_plane_core::{DataPlaneError, DataPlaneResult};
use serde_json::Value;
use std::error::Error;
use tokio_postgres::types::{FromSql, FromSqlOwned, Type};
use tokio_postgres::Row;

#[cfg(test)]
pub(super) use super::row_json::parse_row_json;

/// Only record reads need lossless decimal write-back.
pub(super) struct TolerantJson<const RECORD: bool = false>(pub(super) Value);

impl<'a, const RECORD: bool> FromSql<'a> for TolerantJson<RECORD> {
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
        let value = if RECORD {
            decode_row_json(text)
        } else {
            parse_json(text, false)
        };
        Ok(Self(value?))
    }

    fn accepts(ty: &Type) -> bool {
        matches!(*ty, Type::JSONB | Type::JSON)
    }
}

/// Decode the `"row"` `to_jsonb(t)` column from a single PostgreSQL `Row`,
/// returning a `DataPlaneError::Backend` naming `table` instead of panicking.
pub(super) fn decode_row(row: &Row, table: &str) -> DataPlaneResult<Value> {
    row.try_get::<_, TolerantJson<true>>("row")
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
