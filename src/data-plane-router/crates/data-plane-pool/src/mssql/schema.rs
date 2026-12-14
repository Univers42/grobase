//! Catalog introspection — the `describe_schema` body, factored out so the
//! trait impl in [`super::pool`] stays a thin guard+delegate. Three catalog
//! reads (columns, primary keys, foreign keys) joined in memory, plus one
//! session-property read for the contract's `enforced` flag.

use super::contract::{describe, MssqlColumnFacts};
use super::dial::DialManager;
use super::error::backend;
use super::type_class::Class;
use super::*;

// Caveat: tables match by bare name across schemas — two schemas holding a
//   same-named table merge their columns and keys into one entry.
pub(super) async fn describe_schema(
    conn: &mut bb8::PooledConnection<'_, DialManager>,
) -> DataPlaneResult<SchemaDescriptor> {
    let ansi_warnings = read_ansi_warnings(conn).await;
    let rows = conn
        .query(DESCRIBE_SQL, &[])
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
        let references = fks.remove(&(table.to_string(), col.to_string()));
        tables.entry(table.to_string()).or_default().push(column(
            &row,
            col,
            references,
            ansi_warnings,
        )?);
    }
    Ok(descriptor(tables, &pks))
}

const DESCRIBE_SQL: &str = "SELECT t.TABLE_NAME, c.COLUMN_NAME, c.DATA_TYPE, c.IS_NULLABLE, \
             c.CHARACTER_OCTET_LENGTH, c.NUMERIC_PRECISION, c.NUMERIC_SCALE, \
             COLUMNPROPERTY(OBJECT_ID(QUOTENAME(c.TABLE_SCHEMA) + '.' + QUOTENAME(c.TABLE_NAME)), c.COLUMN_NAME, 'IsIdentity'), \
             sc.user_type_id, sc.system_type_id, \
             CAST(COALESCE(st.is_assembly_type, CASE WHEN sc.system_type_id = 240 THEN 1 ELSE 0 END) AS bit), \
             COALESCE(st.name, TYPE_NAME(sc.system_type_id)) \
             FROM INFORMATION_SCHEMA.TABLES t \
             JOIN INFORMATION_SCHEMA.COLUMNS c ON c.TABLE_NAME = t.TABLE_NAME \
             JOIN sys.columns sc ON sc.object_id = OBJECT_ID(QUOTENAME(c.TABLE_SCHEMA) + '.' + QUOTENAME(c.TABLE_NAME)) AND sc.name = c.COLUMN_NAME \
             LEFT JOIN sys.types st ON st.user_type_id = sc.user_type_id \
             WHERE t.TABLE_TYPE = 'BASE TABLE' \
             ORDER BY t.TABLE_NAME, c.ORDINAL_POSITION";

#[cfg(test)]
#[test]
fn schema_hidden_type_facts() {
    assert!(DESCRIBE_SQL.contains("LEFT JOIN sys.types st ON st.user_type_id = sc.user_type_id"));
    assert!(DESCRIBE_SQL.contains("sc.user_type_id, sc.system_type_id"));
    assert!(DESCRIBE_SQL.contains(
        "CAST(COALESCE(st.is_assembly_type, CASE WHEN sc.system_type_id = 240 THEN 1 ELSE 0 END) AS bit)"
    ));
    assert!(DESCRIBE_SQL.contains("COALESCE(st.name, TYPE_NAME(sc.system_type_id))"));
}

fn column(
    row: &tiberius::Row,
    col: &str,
    references: Option<ForeignKeyRef>,
    ansi_warnings: bool,
) -> DataPlaneResult<ColumnSchema> {
    let (_, class) = super::catalog::facts(row, 8)?;
    let native: &str = row
        .get(if class == Class::Plain { 2 } else { 11 })
        .unwrap_or("");
    let nullable: &str = row.get(3).unwrap_or("YES");
    let facts = MssqlColumnFacts {
        data_type: native,
        octets: row.try_get::<i32, _>(4).ok().flatten(),
        num_precision: row.try_get::<u8, _>(5).ok().flatten(),
        num_scale: row.try_get::<i32, _>(6).ok().flatten(),
        is_identity: row.try_get::<i32, _>(7).ok().flatten() == Some(1),
        ansi_warnings,
    };
    let (normalized_type, descriptor) = describe(&facts, class);
    Ok(ColumnSchema {
        name: col.to_string(),
        native_type: native.to_string(),
        normalized_type,
        nullable: nullable.eq_ignore_ascii_case("YES"),
        default: None,
        enum_values: None,
        references,
        inferred: false,
        contract: Some(descriptor),
    })
}

pub(super) fn descriptor(
    tables: BTreeMap<String, Vec<ColumnSchema>>,
    pks: &[Vec<String>],
) -> SchemaDescriptor {
    SchemaDescriptor {
        engine: "mssql".to_string(),
        tables: tables
            .into_iter()
            .map(|(name, columns)| {
                let primary_key: Vec<_> = pks
                    .iter()
                    .filter(|k| k[0] == name)
                    .map(|k| k[1].clone())
                    .collect();
                TableSchema {
                    read_only: read_only(&columns, &primary_key),
                    primary_key,
                    name,
                    columns,
                }
            })
            .collect(),
    }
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

pub(super) fn read_only(columns: &[ColumnSchema], keys: &[String]) -> bool {
    let unreadable = |col: &ColumnSchema| {
        col.contract
            .as_ref()
            .is_some_and(|descriptor| descriptor.unreadable)
    };
    columns.iter().all(unreadable)
        || columns
            .iter()
            .any(|col| unreadable(col) && keys.contains(&col.name))
}
