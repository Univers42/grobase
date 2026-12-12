use super::*;

// ── structured DDL builders (typed collections) ─────────────────────────

fn col(name: &str, ty: NormalizedType) -> DdlColumnDef {
    DdlColumnDef {
        name: name.into(),
        normalized_type: ty,
        nullable: true,
        default: None,
        enum_values: None,
    }
}

#[test]
fn sqlite_sql_type_maps_to_affinities_and_rejects_the_rest() {
    use NormalizedType as N;
    for (ty, expected) in [
        (N::Text, "TEXT"),
        (N::Time, "TEXT"),
        (N::Integer, "INTEGER"),
        (N::Bigint, "INTEGER"),
        (N::Boolean, "INTEGER"),
        (N::Float, "REAL"),
        (N::Decimal, "NUMERIC"),
        (N::Binary, "BLOB"),
    ] {
        assert_eq!(sqlite_sql_type(&col("c", ty)).unwrap(), expected, "{ty:?}");
    }
    for ty in [N::Interval, N::Geometry, N::Vector, N::Objectid, N::Unknown] {
        assert!(sqlite_sql_type(&col("c", ty)).is_err(), "{ty:?}");
    }
}

#[test]
fn ddl_create_table_appends_owner_and_pk() {
    let req = SchemaDdlRequest {
        op: SchemaDdlOp::CreateTable,
        table: "posts".into(),
        column: None,
        column_name: None,
        columns: Some(vec![
            col("id", NormalizedType::Text),
            col("views", NormalizedType::Integer),
        ]),
        primary_key: Some(vec!["id".into()]),
    };
    let sql = build_sqlite_ddl(&req).unwrap();
    assert_eq!(
        sql,
        "CREATE TABLE \"posts\" (\"id\" TEXT, \"views\" INTEGER, \"owner_id\" TEXT, PRIMARY KEY (\"id\"))"
    );
}

#[test]
fn ddl_create_table_int_pk_inlines_autoincrement() {
    let req = SchemaDdlRequest {
        op: SchemaDdlOp::CreateTable,
        table: "notes".into(),
        column: None,
        column_name: None,
        columns: Some(vec![
            col("id", NormalizedType::Integer),
            col("body", NormalizedType::Text),
        ]),
        primary_key: Some(vec!["id".into()]),
    };
    let sql = build_sqlite_ddl(&req).unwrap();
    assert_eq!(
        sql,
        "CREATE TABLE \"notes\" (\"id\" INTEGER PRIMARY KEY, \"body\" TEXT, \"owner_id\" TEXT)"
    );
}

#[test]
fn ddl_enum_lowers_to_text_check() {
    let mut c = col("status", NormalizedType::Enum);
    c.enum_values = Some(vec!["new".into(), "it's".into()]);
    c.nullable = false;
    c.default = Some("'new'".into());
    let req = SchemaDdlRequest {
        op: SchemaDdlOp::AddColumn,
        table: "posts".into(),
        column: Some(c),
        column_name: None,
        columns: None,
        primary_key: None,
    };
    let sql = build_sqlite_ddl(&req).unwrap();
    assert_eq!(
        sql,
        "ALTER TABLE \"posts\" ADD COLUMN \"status\" TEXT NOT NULL DEFAULT 'new' CHECK (\"status\" IN ('new', 'it''s'))"
    );
}

#[test]
fn ddl_alter_column_type_is_honestly_rejected() {
    let req = SchemaDdlRequest {
        op: SchemaDdlOp::AlterColumnType,
        table: "posts".into(),
        column: Some(col("views", NormalizedType::Text)),
        column_name: None,
        columns: None,
        primary_key: None,
    };
    assert!(matches!(
        build_sqlite_ddl(&req),
        Err(DataPlaneError::InvalidRequest { .. })
    ));
}

#[test]
fn ddl_drop_column_and_table_quote_identifiers() {
    let drop_col = SchemaDdlRequest {
        op: SchemaDdlOp::DropColumn,
        table: "posts".into(),
        column: None,
        column_name: Some("views".into()),
        columns: None,
        primary_key: None,
    };
    assert_eq!(
        build_sqlite_ddl(&drop_col).unwrap(),
        "ALTER TABLE \"posts\" DROP COLUMN \"views\""
    );
    let drop_table = SchemaDdlRequest {
        op: SchemaDdlOp::DropTable,
        table: "posts".into(),
        column: None,
        column_name: None,
        columns: None,
        primary_key: None,
    };
    assert_eq!(
        build_sqlite_ddl(&drop_table).unwrap(),
        "DROP TABLE \"posts\""
    );
}

#[test]
fn ddl_default_expr_guard_applies() {
    let mut c = col("n", NormalizedType::Integer);
    c.default = Some("0; DROP TABLE x".into());
    let req = SchemaDdlRequest {
        op: SchemaDdlOp::AddColumn,
        table: "posts".into(),
        column: Some(c),
        column_name: None,
        columns: None,
        primary_key: None,
    };
    assert!(build_sqlite_ddl(&req).is_err());
}

// ── sqlite_literal: quote-doubling, no backslash escapes ─────────────────

#[test]
fn sqlite_literal_doubles_single_quotes_only() {
    assert_eq!(sqlite_literal("plain"), "'plain'");
    assert_eq!(sqlite_literal("it's"), "'it''s'");
    assert_eq!(sqlite_literal("''"), "''''''");
    // backslash is NOT an escape char in SQLite — it passes through literally.
    assert_eq!(sqlite_literal("a\\b"), "'a\\b'");
    assert_eq!(sqlite_literal(""), "''");
}
