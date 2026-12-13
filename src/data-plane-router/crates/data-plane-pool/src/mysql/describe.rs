//! Catalog introspection — the `describe_schema` body, factored out so the
//! trait impl in [`super::pool`] stays a thin guard+delegate. Three catalog
//! reads (PK, FK, columns) joined in memory, plus one session read for the
//! contract's lexicon choice and `enforced` flag.

use super::contract::{contract, session_of, MysqlColumnFacts, Session};
use super::error::backend;
use super::schema::normalize_mysql_type;
use super::*;

// One information_schema.COLUMNS row, in select order.
type ColumnRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    Option<u64>,
    String,
);

// ponytail: irreducible introspection — three information_schema queries
//   (PK, FK, columns) each feeding one accumulator, then assembled; the
//   three are sequential data dependencies, not independently extractable.
pub(super) async fn describe_schema(conn: &mut Conn) -> DataPlaneResult<SchemaDescriptor> {
    // Primary keys, per table, in key ordinal order.
    let pk_rows: Vec<(String, String)> = conn
        .query(
            "SELECT TABLE_NAME, COLUMN_NAME \
             FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = DATABASE() AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY TABLE_NAME, ORDINAL_POSITION",
        )
        .await
        .map_err(backend)?;
    let mut pks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (table, column) in pk_rows {
        pks.entry(table).or_default().push(column);
    }

    // Foreign keys: (table, column) → referenced (table, column).
    let fk_rows: Vec<(String, String, String, String)> = conn
        .query(
            "SELECT TABLE_NAME, COLUMN_NAME, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME \
             FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = DATABASE() AND REFERENCED_TABLE_NAME IS NOT NULL",
        )
        .await
        .map_err(backend)?;
    let mut fks: BTreeMap<(String, String), ForeignKeyRef> = BTreeMap::new();
    for (table, column, ref_table, ref_column) in fk_rows {
        fks.insert(
            (table, column),
            ForeignKeyRef {
                table: ref_table,
                column: ref_column,
            },
        );
    }

    let session = read_session(conn).await;

    // Columns of every table and view on the connected database: for a read-mostly
    // customer the views are the reporting layer.
    let col_rows: Vec<ColumnRow> = conn
        .query(
            "SELECT c.TABLE_NAME, c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, \
             c.COLUMN_DEFAULT, t.TABLE_TYPE, c.CHARACTER_OCTET_LENGTH, c.EXTRA \
             FROM information_schema.COLUMNS c \
             JOIN information_schema.TABLES t \
               ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
             WHERE c.TABLE_SCHEMA = DATABASE() \
               AND t.TABLE_TYPE IN ('BASE TABLE', 'VIEW') \
               AND c.TABLE_NAME <> '_baas_migrations' \
             ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION",
        )
        .await
        .map_err(backend)?;
    let mut tables: BTreeMap<String, Vec<ColumnSchema>> = BTreeMap::new();
    let mut views = std::collections::BTreeSet::new();
    for (table, name, column_type, is_nullable, default, table_type, octets, extra) in col_rows {
        if table_type.eq_ignore_ascii_case("view") {
            views.insert(table.clone());
        }
        let (normalized_type, enum_values) = normalize_mysql_type(&column_type);
        let references = fks.get(&(table.clone(), name.clone())).cloned();
        let facts = MysqlColumnFacts {
            column_type: &column_type,
            octets,
            extra: &extra,
            session,
        };
        let column_contract = contract(&facts);
        tables.entry(table).or_default().push(ColumnSchema {
            name,
            native_type: column_type,
            normalized_type,
            nullable: is_nullable.eq_ignore_ascii_case("yes"),
            default,
            enum_values,
            references,
            inferred: false,
            contract: Some(column_contract),
        });
    }

    Ok(SchemaDescriptor {
        engine: "mysql".to_string(),
        tables: tables
            .into_iter()
            .map(|(name, columns)| TableSchema {
                read_only: views.contains(&name),
                primary_key: pks.remove(&name).unwrap_or_default(),
                name,
                columns,
            })
            .collect(),
    })
}

// A failed or empty read is the default session (not strict, MySQL lexicon):
// the describe must not fail because a session variable could not be read.
async fn read_session(conn: &mut Conn) -> Session {
    let Ok(Some((mode, version))) = conn
        .query_first::<(String, String), _>("SELECT @@SESSION.sql_mode, VERSION()")
        .await
    else {
        return Session::default();
    };
    session_of(&mode, &version)
}
