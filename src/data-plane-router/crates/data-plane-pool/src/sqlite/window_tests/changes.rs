use super::*;
use data_plane_core::{DataOperation, DataResult};
use rusqlite::Connection;
use serde_json::{json, Value};

fn changes() -> DataOperation {
    data_plane_core::capability::test_window(true);
    serde_json::from_value(json!({"op":"changes"})).unwrap()
}

async fn token(pool: &dyn EnginePool) -> String {
    let result = pool.execute(changes(), identity()).await.unwrap();
    result.rows[0]["token"].as_str().unwrap().to_owned()
}

async fn run(pool: &dyn EnginePool, request: Value) -> DataResult {
    pool.execute(serde_json::from_value(request).unwrap(), identity())
        .await
        .unwrap()
}

async fn scroll(pool: &dyn EnginePool) {
    let before = token(pool).await;
    let mut page =
        json!({"op":"window","resource":"t","limit":2,"order":[["id","asc"]],"count":"exact"});
    for _ in 0..200 {
        let result = run(pool, page.clone()).await;
        assert_eq!(result.rows[0]["count"]["n"], 400);
        assert_eq!(result.rows[0]["rows"].as_array().unwrap().len(), 2);
        page["after"] = result.rows[0]["last_key"].clone();
        assert_eq!(token(pool).await, before);
    }
    run(pool, json!({"op":"list","resource":"t"})).await;
    run(pool, json!({"op":"aggregate","resource":"t","aggregate":{"aggregates":[{"func":"count","alias":"n"}]}})).await;
    assert_eq!(token(pool).await, before);
}

async fn fixture(name: &str, mode: &str) -> (Connection, Box<dyn EnginePool>) {
    let path = scratch(&format!("changes-{name}")).join("user.db");
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", mode).unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, owner_id TEXT, label TEXT);
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<400)
            INSERT INTO t SELECT i,'t','old' FROM n",
    )
    .unwrap();
    let mut engine = adapter();
    engine.preserve_journal = true;
    let pool = engine
        .open_pool(mount(path.to_str().unwrap()))
        .await
        .unwrap();
    (conn, pool)
}

#[tokio::test]
#[ignore = "HT23 requires a full minute of scrolling"]
async fn sqlite_changes_ht23() {
    let (conn, pool) = fixture("ht23", "wal").await;
    let pool = pool.as_ref();
    let before = token(pool).await;
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < 60 {
        scroll(pool).await;
        assert_eq!(token(pool).await, before);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    check_writes(pool, &conn).await;
}

#[tokio::test]
async fn sqlite_changes_journals() {
    for mode in ["wal", "delete"] {
        let (conn, pool) = fixture(mode, mode).await;
        let pool = pool.as_ref();
        scroll(pool).await;
        assert_eq!(
            conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
                .unwrap(),
            mode
        );
        check_writes(pool, &conn).await;
    }
}

async fn check_writes(pool: &dyn EnginePool, conn: &Connection) {
    let before = token(pool).await;
    conn.execute("UPDATE t SET label='outside' WHERE id=1", [])
        .unwrap();
    let committed = std::time::Instant::now();
    let after = token(pool).await;
    assert!(committed.elapsed() < std::time::Duration::from_secs(2));
    assert_ne!(before, after);
    assert_eq!(after, token(pool).await);
    let update = json!({"op":"update","resource":"t","filter":{"id":1},"data":{"label":"inside"}});
    assert_eq!(run(pool, update).await.affected_rows, 1);
    assert_ne!(after, token(pool).await);
    let mut other = identity();
    other.tenant_id = "other".into();
    assert!(pool.execute(changes(), other).await.is_err());
}

#[tokio::test]
#[ignore = "allocates a 1 GiB SQLite fixture"]
async fn sqlite_changes_gib() {
    let path = scratch("changes-gib").join("large.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE t(payload BLOB);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1024)
        INSERT INTO t SELECT zeroblob(1048576) FROM n",
    )
    .unwrap();
    drop(conn);
    assert!(path.metadata().unwrap().len() >= 1 << 30);
    let pool = adapter()
        .open_pool(mount(path.to_str().unwrap()))
        .await
        .unwrap();
    let before = token(pool.as_ref()).await;
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        assert_eq!(token(pool.as_ref()).await, before);
    }
    let mean = start.elapsed() / 1000;
    println!("1 GiB mean poll {mean:?}, token {before}");
    drop(pool);
    std::fs::remove_file(path).unwrap();
    assert!(mean < std::time::Duration::from_micros(500));
}

#[test]
fn sqlite_changes_wire_and_tier() {
    let op = changes();
    assert!(serde_json::from_str::<DataOperation>(r#"{"op":"list","op":"changes"}"#).is_err());
    assert_eq!(serde_json::to_value(&op).unwrap(), json!({"op":"changes"}));
    for extra in [
        json!({"op":"changes","resource":"t"}),
        json!({"op":"changes","filter":{"id":1}}),
    ] {
        assert!(serde_json::from_value::<DataOperation>(extra).is_err());
    }
    let caps = EngineCapabilities::sqlite();
    assert!(caps.supports_op(&op.op));
    for mask in [
        json!({"read":false}),
        json!({"window":false}),
        json!({"changes":false}),
    ] {
        assert!(data_plane_core::tier_gate(&op, &caps, Some(&mask)).is_err());
    }
    data_plane_core::capability::test_window(false);
    assert!(serde_json::from_value::<DataOperation>(json!({"op":"changes"})).is_err());
    assert!(serde_json::to_value(EngineCapabilities::sqlite())
        .unwrap()
        .get("changes")
        .is_none());
}

#[test]
fn sqlite_changes_unsupported() {
    let result = data_plane_core::validate_operation(
        &changes(),
        "postgresql",
        &EngineCapabilities::postgresql(),
    );
    assert!(matches!(
        result,
        Err(DataPlaneError::UnsupportedCapability { .. })
    ));
}
