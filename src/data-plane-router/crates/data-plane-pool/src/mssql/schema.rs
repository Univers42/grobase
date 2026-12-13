//! Catalog introspection — the `describe_schema` body, factored out so the
//! trait impl in [`super::pool`] stays a thin guard+delegate. Three catalog
//! reads (columns, primary keys, foreign keys) joined in memory, plus one
//! session-property read for the contract's `enforced` flag.

use super::contract::{contract, MssqlColumnFacts};
use super::convert::normalize_mssql_type;
use super::dial::DialManager;
use super::error::backend;
use super::*;

// Caveat: tables match by bare name across schemas — two schemas holding a
//   same-named table merge their columns and keys into one entry.
pub(super) async fn describe_schema(
    conn: &mut bb8::PooledConnection<'_, DialManager>,
) -> DataPlaneResult<SchemaDescriptor> {
    let ansi_warnings = read_ansi_warnings(conn).await;
    let rows = conn
        .query(
            "SELECT t.TABLE_NAME, c.COLUMN_NAME, c.DATA_TYPE, c.IS_NULLABLE, \
             c.CHARACTER_OCTET_LENGTH, c.NUMERIC_PRECISION, c.NUMERIC_SCALE, \
             COLUMNPROPERTY(OBJECT_ID(QUOTENAME(c.TABLE_SCHEMA) + '.' + QUOTENAME(c.TABLE_NAME)), c.COLUMN_NAME, 'IsIdentity') \
             FROM INFORMATION_SCHEMA.TABLES t \
             JOIN INFORMATION_SCHEMA.COLUMNS c ON c.TABLE_NAME = t.TABLE_NAME \
             WHERE t.TABLE_TYPE = 'BASE TABLE' \
             ORDER BY t.TABLE_NAME, c.ORDINAL_POSITION",
            &[],
        )
        .await
        .map_err(backend)?
        .into_first_result()
        .await
        .map_err(backend)?;
    let pks = key_columns(conn, PK_SQL, 2).await?;
    let mut fks: BTreeMap<(String, String), ForeignKeyRef> = BTreeMap::new();
    for cols in key_columns(conn, FK_SQL, 4).await? {
        if let [table, column, ref_table, ref_column] = cols.as_slice() {
            let target = ForeignKeyRef {
                table: ref_table.clone(),
                column: ref_column.clone(),
            };
            fks.insert((table.clone(), column.clone()), target);
        }
    }

    let mut tables: BTreeMap<String, Vec<ColumnSchema>> = BTreeMap::new();
    for row in rows {
        let table: &str = row.get(0).unwrap_or("");
        let col: &str = row.get(1).unwrap_or("");
        let native: &str = row.get(2).unwrap_or("");
        let nullable: &str = row.get(3).unwrap_or("YES");
        // A NULL or a decode mismatch is None, never a panic.
        let facts = MssqlColumnFacts {
            data_type: native,
            octets: row.try_get::<i32, _>(4).ok().flatten(),
            num_precision: row.try_get::<u8, _>(5).ok().flatten(),
            num_scale: row.try_get::<i32, _>(6).ok().flatten(),
            is_identity: row.try_get::<i32, _>(7).ok().flatten() == Some(1),
            ansi_warnings,
        };
        tables
            .entry(table.to_string())
            .or_default()
            .push(ColumnSchema {
                name: col.to_string(),
                native_type: native.to_string(),
                normalized_type: normalize_mssql_type(native),
                nullable: nullable.eq_ignore_ascii_case("YES"),
                default: None,
                enum_values: None,
                references: fks.remove(&(table.to_string(), col.to_string())),
                inferred: false,
                contract: Some(contract(&facts)),
            });
    }
    Ok(SchemaDescriptor {
        engine: "mssql".to_string(),
        tables: tables
            .into_iter()
            .map(|(name, columns)| TableSchema {
                read_only: false,
                primary_key: pks
                    .iter()
                    .filter(|k| k[0] == name)
                    .map(|k| k[1].clone())
                    .collect(),
                name,
                columns,
            })
            .collect(),
    })
}

// Anything but 1 (NULL, error shape) is false: with ANSI_WARNINGS OFF the engine
// truncates silently instead of refusing, so the contract is not enforced.
async fn read_ansi_warnings(conn: &mut bb8::PooledConnection<'_, DialManager>) -> bool {
    let Ok(stream) = conn
        .query("SELECT CAST(SESSIONPROPERTY('ANSI_WARNINGS') AS int)", &[])
        .await
    else {
        return false;
    };
    let Ok(rows) = stream.into_first_result().await else {
        return false;
    };
    rows.first()
        .and_then(|row| row.try_get::<i32, _>(0).ok().flatten())
        == Some(1)
}

// Primary-key columns in key order, (table, column).
const PK_SQL: &str = "SELECT kcu.TABLE_NAME, kcu.COLUMN_NAME \
     FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
     JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE kcu \
       ON kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.TABLE_NAME = tc.TABLE_NAME \
     WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' \
     ORDER BY kcu.TABLE_NAME, kcu.ORDINAL_POSITION";

// Foreign-key column pairs, (table, column, referenced table, referenced column).
const FK_SQL: &str = "SELECT OBJECT_NAME(fkc.parent_object_id), \
       COL_NAME(fkc.parent_object_id, fkc.parent_column_id), \
       OBJECT_NAME(fkc.referenced_object_id), \
       COL_NAME(fkc.referenced_object_id, fkc.referenced_column_id) \
     FROM sys.foreign_key_columns fkc";

/// Runs a catalog query whose first `width` columns are all names.
async fn key_columns(
    conn: &mut bb8::PooledConnection<'_, DialManager>,
    sql: &str,
    width: usize,
) -> DataPlaneResult<Vec<Vec<String>>> {
    let rows = conn
        .query(sql, &[])
        .await
        .map_err(backend)?
        .into_first_result()
        .await
        .map_err(backend)?;
    Ok(rows
        .iter()
        .map(|row| {
            (0..width)
                .map(|i| row.get::<&str, _>(i).unwrap_or("").to_string())
                .collect()
        })
        .collect())
}
