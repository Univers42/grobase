use super::*;
use crate::sqlite::readers::ReaderPool;

fn request() -> Value {
    data_plane_core::capability::test_window(true);
    json!({"op":"window","resource":"t","limit":4,"order":[["id","asc"]],"count":"estimate"})
}

fn setup(sql: &str) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(sql).unwrap();
    conn
}

fn build(conn: &Connection, req: Value) -> Result<Plan> {
    let op = serde_json::from_value(req).unwrap();
    plan(conn, &op, None, &[7; 32])
}

#[test]
fn sqlite_declared_locators() {
    let conn = setup("CREATE TABLE t(oid TEXT,x); INSERT INTO t VALUES('a',0)");
    let mut op: DataOperation = serde_json::from_value(
        json!({"op":"update","resource":"t","filter":{"oid":"a"},"data":{"x":1}}),
    )
    .unwrap();
    data_plane_core::capability::test_window(true);
    let update = crate::sqlite::query::build_plan(&op, None).unwrap();
    assert!(update.guard.is_some());
    guard_write(&conn, &update.guard).unwrap();
    crate::sqlite::exec::run_plan(&conn, &update).unwrap();
    assert_eq!(
        conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        1
    );
    op.filter = Some(json!({"$or":[{"OID":"a"},{"rowid":1}]}));
    assert!(
        matches!(guard_write(&conn,&write_guard(&op)),Err(DataPlaneError::InvalidRequest{message}) if !message.starts_with("window:"))
    );
    op.filter = None;
    for alias in ["OID", "RowID", "_RoWiD_"] {
        op.data = Some(json!({(alias):1}));
        let declared = setup(&format!("CREATE TABLE t({alias} TEXT,x)"));
        guard_write(&declared, &write_guard(&op)).unwrap();
        let implicit = setup("CREATE TABLE t(x)");
        assert!(guard_write(&implicit, &write_guard(&op)).is_err());
    }
    data_plane_core::capability::test_window(false);
    assert!(write_guard(&op).is_none());
}

#[test]
fn sqlite_count_ceiling() {
    let conn = setup("CREATE TABLE t(id INTEGER PRIMARY KEY)");
    let mut req = request();
    req["count_budget_ms"] = json!(2000);
    assert_eq!(build(&conn, req.clone()).unwrap().budget, 2000);
    req["count_budget_ms"] = json!(2001);
    assert!(
        matches!(build(&conn,req),Err(DataPlaneError::InvalidRequest{message}) if message.contains("window_count_budget_ms"))
    );
}

#[test]
fn sqlite_internal_table() {
    let conn = setup("CREATE TABLE t(id INTEGER PRIMARY KEY AUTOINCREMENT)");
    let mut req = request();
    req["resource"] = json!("sqlite_sequence");
    req["order"] = json!([["name", "asc"]]);
    assert!(
        matches!(build(&conn,req),Err(DataPlaneError::InvalidRequest{message}) if message.contains("window_identity"))
    );
}

#[test]
fn sqlite_single_identity_term() {
    let conn = setup("CREATE TABLE t(id TEXT NOT NULL COLLATE NOCASE UNIQUE)");
    assert_eq!(build(&conn, request()).unwrap().keys, 1);
}

#[test]
fn sqlite_select_only() {
    let conn = setup("CREATE TABLE t(id INTEGER PRIMARY KEY)");
    for mode in ["none", "estimate", "exact"] {
        let mut req = request();
        req["count"] = json!(mode);
        let plan = build(&conn, req).unwrap();
        assert!(plan.sql.starts_with("SELECT "));
        assert!(plan.count_sql.starts_with("SELECT "));
    }
    let req = json!({"op":"seek_index","resource":"t","order":[],"stride":64,"budget_ms":10});
    let sql = build(&conn, req).unwrap().sql;
    assert!(sql.starts_with("SELECT ") && !sql.contains("OFFSET"));
    assert!(conn.prepare(&sql).unwrap().readonly());
}

#[test]
fn sqlite_middle_key() {
    let conn = setup("CREATE TABLE t(id BLOB PRIMARY KEY NOT NULL); INSERT INTO t VALUES(x'00'),(zeroblob(70000)),(x'ff')");
    let op = serde_json::from_value(request()).unwrap();
    let page = run(&conn, &op, None, &[7; 32]).unwrap();
    assert_eq!(page["count"], json!({"n":3,"exact":true}));
    assert_ne!(page["first_key"], page["last_key"]);
}

#[tokio::test]
async fn sqlite_reader_query_only() {
    data_plane_core::capability::test_window(true);
    let pool = ReaderPool::open(":memory:", rusqlite::OpenFlags::default());
    let reader = pool.get().await.unwrap();
    assert_eq!(
        reader
            .interact(|conn| conn.query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0)))
            .await
            .unwrap()
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn sqlite_page_deadline() {
    data_plane_core::capability::test_window(true);
    let pool = ReaderPool::open(":memory:", rusqlite::OpenFlags::default());
    let reader = pool.get().await.unwrap();
    let result = reader
        .interact(|conn| {
            conn.execute_batch(
                "PRAGMA query_only=0;
             CREATE TABLE t(id INTEGER PRIMARY KEY,x);
             WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000)
             INSERT INTO t SELECT i,-i FROM n;
             PRAGMA query_only=1",
            )
            .unwrap();
            let mut req = request();
            req["order"] = json!([["x", "asc"]]);
            let op = serde_json::from_value(req).unwrap();
            run_with_deadline(conn, &op, (None, &[7; 32]), Duration::ZERO)
        })
        .await
        .unwrap();
    assert!(
        matches!(result,Err(DataPlaneError::InvalidRequest{message}) if message.contains("window_page_timeout"))
    );
    drop(reader);
    let op = serde_json::from_value(request()).unwrap();
    let page = execute(pool.get().await.unwrap(), op, (None, "t".into()), [7; 32])
        .await
        .unwrap();
    assert_eq!(page.rows[0]["rows"][0], json!([1, -1]));
    assert_eq!(pool.status().size, 1);
}

#[test]
fn sqlite_pool_keys_differ() {
    assert_ne!(secret(), secret());
}
