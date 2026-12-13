use super::exec::describe_schema_blocking;
use rusqlite::Connection;

fn fixture() -> data_plane_core::SchemaDescriptor {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "
CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, name VARCHAR(40) NOT NULL,
  price DECIMAL(10,2), born DATE, made DATETIME, ok BOOLEAN, qty UNSIGNED BIG INT,
  ratio REAL, raw BLOB, bare, odd FOO, fp FLOATING POINT, doc JSON, label STRING);
CREATE TABLE s (id INTEGER PRIMARY KEY, v TEXT) STRICT;
CREATE TABLE w (k TEXT PRIMARY KEY, v INT) WITHOUT ROWID;
CREATE TABLE wi (id INTEGER PRIMARY KEY, v TEXT) WITHOUT ROWID;
CREATE TABLE c (a INTEGER, b INTEGER, PRIMARY KEY (a, b));
CREATE TABLE d (id INTEGER PRIMARY KEY DESC, v TEXT);
CREATE TABLE i (id INT PRIMARY KEY, v TEXT);
CREATE TABLE n (id INTEGER, v TEXT);
",
    )
    .unwrap();
    describe_schema_blocking(&conn, true).unwrap()
}

#[test]
fn sqlite_column_contracts() {
    let schema = fixture();
    use data_plane_core::NormalizedType::*;
    let expected = [
        ("c.a", "INTEGER", Integer, true, "integer", "integer"),
        ("c.b", "INTEGER", Integer, true, "integer", "integer"),
        ("d.id", "INTEGER", Integer, true, "integer", "integer"),
        ("d.v", "TEXT", Text, true, "text", "text"),
        ("i.id", "INT", Integer, true, "integer", "integer"),
        ("i.v", "TEXT", Text, true, "text", "text"),
        ("n.id", "INTEGER", Integer, true, "integer", "integer"),
        ("n.v", "TEXT", Text, true, "text", "text"),
        ("s.id", "INTEGER", Integer, true, "integer", "integer"),
        ("s.v", "TEXT", Text, true, "text", "text"),
        ("t.id", "INTEGER", Integer, true, "integer", "integer"),
        ("t.name", "VARCHAR(40)", Text, false, "text", "text"),
        (
            "t.price",
            "DECIMAL(10,2)",
            Decimal,
            true,
            "decimal",
            "numeric",
        ),
        ("t.born", "DATE", Datetime, true, "date", "numeric"),
        ("t.made", "DATETIME", Datetime, true, "datetime", "numeric"),
        ("t.ok", "BOOLEAN", Boolean, true, "boolean", "numeric"),
        (
            "t.qty",
            "UNSIGNED BIG INT",
            Integer,
            true,
            "integer",
            "integer",
        ),
        ("t.ratio", "REAL", Float, true, "float", "real"),
        ("t.raw", "BLOB", Binary, true, "binary", "blob"),
        ("t.bare", "", Unknown, true, "unknown", "blob"),
        ("t.odd", "FOO", Unknown, true, "unknown", "numeric"),
        ("t.fp", "FLOATING POINT", Integer, true, "float", "integer"),
        ("t.doc", "JSON", Unknown, true, "json", "numeric"),
        ("t.label", "STRING", Unknown, true, "text", "numeric"),
        ("w.k", "TEXT", Text, false, "text", "text"),
        ("w.v", "INT", Integer, true, "integer", "integer"),
        ("wi.id", "INTEGER", Integer, false, "integer", "integer"),
        ("wi.v", "TEXT", Text, true, "text", "text"),
    ];
    let cols = schema
        .tables
        .iter()
        .flat_map(|t| {
            t.columns
                .iter()
                .map(move |c| (format!("{}.{}", t.name, c.name), c))
        })
        .collect::<Vec<_>>();
    assert_eq!(cols.len(), expected.len());
    for ((key, c), (name, native, normalized, nullable, family, affinity)) in
        cols.into_iter().zip(expected)
    {
        assert_eq!(key, name);
        assert_eq!(
            (&*c.native_type, &c.normalized_type, c.nullable),
            (native, &normalized, nullable),
            "{name}"
        );
        assert_eq!((&c.default, &c.references), (&None, &None));
        check_contract(c.contract.as_ref().unwrap(), name, family, affinity);
    }
}

fn check_contract(
    contract: &data_plane_core::type_contract::ColumnContract,
    name: &str,
    family: &str,
    affinity: &str,
) {
    let v = serde_json::to_value(contract).unwrap();
    assert_eq!(v["family"], family, "{name}");
    assert_eq!(v["affinity"], affinity, "{name}");
    assert_eq!(
        v.get("loose").map(|x| x.as_bool()),
        (!name.starts_with("s.")).then_some(Some(true))
    );
    assert!(v.get("enforced").is_none());
    if matches!(name, "s.id" | "t.id") {
        assert_eq!(v["auto"], "rowid");
    } else {
        assert!(v.get("auto").is_none(), "{name}");
    }
    match name {
        "t.id" | "c.a" => {
            assert_eq!(v["min"], i64::MIN.to_string());
            assert_eq!(v["max"], i64::MAX.to_string());
        }
        "t.name" => assert_eq!(
            serde_json::to_string(contract).unwrap(),
            r#"{"family":"text","affinity":"text","max_chars":40,"loose":true}"#
        ),
        "t.price" => {
            assert_eq!(v["precision"], 10);
            assert_eq!(v["scale"], 2);
        }
        "t.qty" => assert_eq!(v["modifiers"], serde_json::json!(["unsigned"])),
        _ => {}
    }
}

#[test]
fn affinity_golden() {
    use data_plane_core::type_contract::Affinity::*;
    let check = |want, names: &[&str]| {
        for name in names {
            assert_eq!(super::contract::affinity(name), want, "{name}");
        }
    };
    check(
        Integer,
        &[
            "INT",
            "INTEGER",
            "TINYINT",
            "SMALLINT",
            "MEDIUMINT",
            "BIGINT",
            "UNSIGNED BIG INT",
            "INT2",
            "INT8",
            "FLOATING POINT",
            "CHARINT",
            "int",
        ],
    );
    check(
        Text,
        &[
            "CHARACTER(20)",
            "VARCHAR(255)",
            "VARYING CHARACTER(255)",
            "NCHAR(55)",
            "NATIVE CHARACTER(70)",
            "NVARCHAR(100)",
            "TEXT",
            "CLOB",
            "text",
        ],
    );
    check(Blob, &["BLOB", ""]);
    check(Real, &["REAL", "DOUBLE", "DOUBLE PRECISION", "FLOAT"]);
    check(
        Numeric,
        &[
            "NUMERIC",
            "DECIMAL(10,5)",
            "BOOLEAN",
            "DATE",
            "DATETIME",
            "STRING",
        ],
    );
}
