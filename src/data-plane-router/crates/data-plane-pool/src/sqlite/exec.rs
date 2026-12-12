/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   exec.rs                                            :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:30:02 by dlesieur          #+#    #+#             */
/*   Updated: 2026/10/29 22:40:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Blocking executors (run inside `interact` / the writer thread, sync
//! rusqlite): run a built [`SqlPlan`], query/execute raw SQL, and the schema
//! introspection that maps `PRAGMA table_info` back to engine-neutral columns.

use std::collections::BTreeMap;

use data_plane_core::{
    ColumnSchema, DataPlaneResult, DataResult, ForeignKeyRef, NormalizedType, SchemaDescriptor,
    TableSchema,
};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};
use serde_json::{Map as JsonMap, Value};

use super::columns::quote_ident;
use super::convert::sql_to_json;
use super::journal::read_error;
use super::query::SqlPlan;

pub(super) fn run_plan(conn: &Connection, plan: &SqlPlan) -> rusqlite::Result<DataResult> {
    if plan.returns_rows {
        let rows = query_rows(conn, &plan.sql, &plan.params)?;
        let affected = rows.len() as u64;
        Ok(DataResult::new(rows, affected))
    } else {
        let affected = exec_write(conn, &plan.sql, &plan.params)?;
        Ok(DataResult::new(vec![], affected))
    }
}

pub(super) fn query_rows(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> rusqlite::Result<Vec<Value>> {
    // prepare_cached reuses the compiled VDBE program for a fixed query shape
    // (rusqlite's default per-connection cache, 16 statements), removing a SQL
    // parse + recompile from every read — what PocketBase already amortizes.
    // The names are read after the first step: a cached statement whose table
    // changed re-prepares inside that step, so names read before it describe
    // the old layout while the values follow the new one.
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query(params_from_iter(params.iter()))?;
    let mut col_names: Vec<String> = Vec::new();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        if col_names.is_empty() {
            col_names = row.as_ref().column_names().map(String::from).collect();
        }
        let mut obj = JsonMap::with_capacity(col_names.len());
        for (i, name) in col_names.iter().enumerate() {
            obj.insert(name.clone(), sql_to_json(row.get::<_, SqlValue>(i)?));
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}

pub(super) fn exec_write(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> rusqlite::Result<u64> {
    let n = conn.execute(sql, params_from_iter(params.iter()))?;
    Ok(n as u64)
}

/// Column → referenced (table, column) for one table. A `REFERENCES parent`
/// without a column list stores `to` as NULL and means the parent's primary
/// key, so that case resolves to the parent's first PK column.
fn foreign_keys_of(
    conn: &Connection,
    table: &str,
    preserve: bool,
) -> DataPlaneResult<BTreeMap<String, ForeignKeyRef>> {
    let backend = read_error(preserve);
    let mut stmt = conn
        .prepare("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list(?1)")
        .map_err(backend)?;
    let rows = stmt
        .query_map([table], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(backend)?;
    let mut fks = BTreeMap::new();
    for r in rows {
        let (from, parent, to) = r.map_err(backend)?;
        let column = match to {
            Some(column) => column,
            None => conn
                .query_row(
                    "SELECT name FROM pragma_table_info(?1) WHERE pk = 1",
                    [&parent],
                    |row| row.get::<_, String>(0),
                )
                .map_err(backend)?,
        };
        fks.insert(
            from,
            ForeignKeyRef {
                table: parent,
                column,
            },
        );
    }
    Ok(fks)
}

pub(super) fn describe_schema_blocking(
    conn: &Connection,
    preserve: bool,
) -> DataPlaneResult<SchemaDescriptor> {
    let mut tables: Vec<TableSchema> = Vec::new();
    for table in table_names(conn, preserve)? {
        tables.push(describe_table(conn, table, preserve)?);
    }
    Ok(SchemaDescriptor {
        engine: "sqlite".to_string(),
        tables,
    })
}

fn table_names(conn: &Connection, preserve: bool) -> DataPlaneResult<Vec<String>> {
    let backend = read_error(preserve);
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(backend)?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(backend)?;
    if preserve {
        names.collect::<rusqlite::Result<_>>().map_err(backend)
    } else {
        Ok(names.filter_map(Result::ok).collect())
    }
}

type ColumnInfo = (String, String, bool, Option<String>, i64);

fn column_info(row: &rusqlite::Row<'_>) -> rusqlite::Result<ColumnInfo> {
    Ok((
        row.get(1)?,
        row.get(2)?,
        row.get::<_, i64>(3)? == 0,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn describe_table(
    conn: &Connection,
    table: String,
    preserve: bool,
) -> DataPlaneResult<TableSchema> {
    let backend = read_error(preserve);
    let mut columns: Vec<ColumnSchema> = Vec::new();
    let mut primary_key: Vec<(i64, String)> = Vec::new();
    let mut fks = foreign_keys_of(conn, &table, preserve)?;
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({})", quote_ident(&table)?))
        .map_err(backend)?;
    let rows = stmt.query_map([], column_info).map_err(backend)?;
    for r in rows {
        let (name, native, nullable, default, pk) = r.map_err(backend)?;
        if pk > 0 {
            primary_key.push((pk, name.clone()));
        }
        let normalized = normalize_sqlite_type(&native);
        let references = fks.remove(&name);
        columns.push(ColumnSchema {
            name,
            native_type: native,
            normalized_type: normalized,
            nullable,
            default,
            enum_values: None,
            references,
            inferred: false,
        });
    }
    primary_key.sort_by_key(|(rank, _)| *rank);
    Ok(TableSchema {
        read_only: false,
        name: table,
        primary_key: primary_key.into_iter().map(|(_, n)| n).collect(),
        columns,
    })
}

fn normalize_sqlite_type(native: &str) -> NormalizedType {
    let t = native.to_ascii_lowercase();
    if t.contains("bigint") || t.contains("int8") {
        NormalizedType::Bigint
    } else if t.contains("int") {
        NormalizedType::Integer
    } else if t.contains("char") || t.contains("clob") || t.contains("text") {
        NormalizedType::Text
    } else if t.contains("real") || t.contains("floa") || t.contains("doub") {
        NormalizedType::Float
    } else if t.contains("num") || t.contains("dec") {
        NormalizedType::Decimal
    } else if t.contains("bool") {
        NormalizedType::Boolean
    } else if t.contains("blob") {
        NormalizedType::Binary
    } else if t.contains("date") || t.contains("time") {
        NormalizedType::Datetime
    } else {
        NormalizedType::Unknown
    }
}

#[cfg(test)]
mod tests;
