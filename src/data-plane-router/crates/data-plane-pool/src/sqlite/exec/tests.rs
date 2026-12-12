use super::*;

#[test]
fn normalize_sqlite_type_reads_declared_affinity() {
    use NormalizedType as N;
    for (native, want) in [
        ("INTEGER", N::Integer),
        ("BIGINT", N::Bigint),
        ("INT8", N::Bigint),
        ("VARCHAR(20)", N::Text),
        ("REAL", N::Float),
        ("NUMERIC", N::Decimal),
        ("BOOLEAN", N::Boolean),
        ("BLOB", N::Binary),
        ("DATETIME", N::Datetime),
        ("", N::Unknown),
    ] {
        assert_eq!(normalize_sqlite_type(native), want, "{native}");
    }
}

#[test]
fn describe_reports_foreign_keys_explicit_and_implicit() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE parent (id INTEGER PRIMARY KEY, code TEXT UNIQUE); \
         CREATE TABLE child (id INTEGER PRIMARY KEY, \
           parent_id INTEGER REFERENCES parent(id), \
           parent_code TEXT REFERENCES parent(code), \
           implicit_id INTEGER REFERENCES parent, note TEXT)",
    )
    .unwrap();
    let schema = describe_schema_blocking(&conn, false).unwrap();
    let child = schema.tables.iter().find(|t| t.name == "child").unwrap();
    let refs: Vec<(&str, Option<(&str, &str)>)> = child
        .columns
        .iter()
        .map(|c| {
            let r = c.references.as_ref();
            (
                c.name.as_str(),
                r.map(|r| (r.table.as_str(), r.column.as_str())),
            )
        })
        .collect();
    assert_eq!(
        refs,
        vec![
            ("id", None),
            ("parent_id", Some(("parent", "id"))),
            ("parent_code", Some(("parent", "code"))),
            ("implicit_id", Some(("parent", "id"))),
            ("note", None),
        ]
    );
}

/// A cached `SELECT *` re-prepares inside its first step after a schema
/// change; names read before that step belong to the old layout (seen live:
/// an added column missing, a recreated table's values under other names).
#[test]
fn cached_select_star_follows_a_schema_change() {
    let conn = Connection::open_in_memory().unwrap();
    let sql = "SELECT * FROM t";
    conn.execute_batch("CREATE TABLE t (id INTEGER, a TEXT); INSERT INTO t VALUES (1, 'x')")
        .unwrap();
    assert_eq!(query_rows(&conn, sql, &[]).unwrap()[0]["a"], "x");

    conn.execute_batch("ALTER TABLE t ADD COLUMN b TEXT; UPDATE t SET b = 'y'")
        .unwrap();
    assert_eq!(query_rows(&conn, sql, &[]).unwrap()[0]["b"], "y");

    conn.execute_batch(
        "DROP TABLE t; CREATE TABLE t (id INTEGER, b TEXT, a TEXT); \
         INSERT INTO t VALUES (2, 'B', 'A')",
    )
    .unwrap();
    let row = &query_rows(&conn, sql, &[]).unwrap()[0];
    assert_eq!(
        (&row["a"], &row["b"]),
        (&Value::from("A"), &Value::from("B"))
    );
}
