use super::*;

use data_plane_core::EngineCapabilities;

fn fixture(size: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT, owner_id TEXT);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{size})
        INSERT INTO t SELECT i, CASE WHEN i%5!=0 THEN 'x'||(i%7) END,i%2 FROM n"
    ))
    .unwrap();
    conn
}

fn seek(order: Value) -> Value {
    json!({"op":"seek_index","resource":"t","order":order,"stride":1024,"budget_ms":2000})
}

fn page(conn: &Connection, value: &Value, owner: Option<&str>) -> Value {
    run(conn, &request(value.clone()), owner, &[7; 32]).unwrap()
}

fn walk(conn: &Connection, value: &Value, owner: Option<&str>) -> Vec<Value> {
    let mut op = json!({"op":"window","resource":"t","order":value["order"],"limit":1,
        "filter":value["filter"],"offset":value["stride"].as_u64().unwrap()-1});
    let mut anchors = Vec::new();
    loop {
        let result = page(conn, &op, owner);
        if result["rows"].as_array().unwrap().is_empty() {
            return anchors;
        }
        op["after"] = result["last_key"].clone();
        anchors.push(op["after"].clone());
    }
}

#[test]
fn seek_index_equals_walk() {
    let conn = fixture(10002);
    let mut filtered = seek(json!([["label", "desc"]]));
    filtered["filter"] = json!({"id":{"$lte":5001}});
    for (op, owner, total) in [
        (seek(json!([])), None, 10002),
        (seek(json!([["id", "desc"]])), None, 10002),
        (seek(json!([["label", "asc"]])), None, 10002),
        (seek(json!([["label", "desc"]])), None, 10002),
        (filtered, None, 5001),
        (seek(json!([])), Some("0"), 5001),
    ] {
        let result = page(&conn, &op, owner);
        assert_eq!(result["done"], true);
        assert_eq!(result["scanned"], total);
        assert_eq!(result["anchors"], json!(walk(&conn, &op, owner)));
    }
}

#[test]
fn seek_index_cap_resume() {
    let conn = fixture(64 * 4097 + 3);
    let mut op = seek(json!([]));
    op["stride"] = json!(64);
    let first = page(&conn, &op, None);
    assert_eq!(first["done"], false);
    assert_eq!(first["scanned"], 64 * 4096);
    let mut all = first["anchors"].as_array().unwrap().clone();
    assert_eq!(all.len(), 4096);
    op["after"] = all.last().unwrap().clone();
    let last = page(&conn, &op, None);
    assert_eq!(last["scanned"], 67);
    assert_eq!(last["done"], true);
    all.extend_from_slice(last["anchors"].as_array().unwrap());
    assert_eq!(all, walk(&conn, &op, None));
}

#[test]
fn seek_index_budget_resume() {
    let conn = fixture(250_001);
    let mut op = seek(json!([["label", "asc"]]));
    op["stride"] = json!(65);
    let expected = page(&conn, &op, None);
    assert_eq!(expected["done"], true);
    op["budget_ms"] = json!(10);
    let first = page(&conn, &op, None);
    assert_eq!(first["done"], false);
    let mut anchors = first["anchors"].as_array().unwrap().clone();
    assert_eq!(
        anchors.len() as u64,
        first["scanned"].as_u64().unwrap() / 65
    );
    if let Some(after) = anchors.last() {
        op["after"] = after.clone();
    }
    op["budget_ms"] = json!(2000);
    let rest = page(&conn, &op, None);
    assert_eq!(rest["done"], true);
    assert_eq!(
        anchors.len() as u64 * 65 + rest["scanned"].as_u64().unwrap(),
        250_001
    );
    anchors.extend_from_slice(rest["anchors"].as_array().unwrap());
    assert_eq!(json!(anchors), expected["anchors"]);
}

#[test]
fn seek_index_bounds() {
    let conn = fixture(1);
    for (name, bad) in [
        ("stride", json!([63, 4097, 64.5, null])),
        ("budget_ms", json!([9, 2001, 10.5, null])),
    ] {
        for value in bad.as_array().unwrap() {
            let mut op = seek(json!([]));
            if value.is_null() {
                op.as_object_mut().unwrap().remove(name);
            } else {
                op[name] = value.clone();
            }
            assert!(matches!(
                run(&conn, &request(op), None, &[0; 32]),
                Err(DataPlaneError::InvalidRequest { .. })
            ));
        }
    }
    for name in [
        "unknown", "before", "limit", "offset", "fields", "count", "data", "sort",
    ] {
        let mut op = seek(json!([]));
        op[name] = Value::Null;
        assert!(serde_json::from_value::<DataOperation>(op).is_err());
    }
}

#[test]
fn seek_index_capability() {
    let wire = seek(json!([]));
    let op = request(wire.clone());
    assert_eq!(serde_json::to_value(&op).unwrap(), wire);
    let caps = EngineCapabilities::sqlite();
    assert!(caps.seek_index && caps.supports_op(&op.op));
    assert!(crate::sqlite::supported_ops().contains(&op.op));
    for mask in [
        json!({"read":false}),
        json!({"window":false}),
        json!({"seek_index":false}),
    ] {
        assert!(data_plane_core::tier_gate(&op, &caps, Some(&mask)).is_err());
    }
    for other in [
        EngineCapabilities::postgresql(),
        EngineCapabilities::mysql(),
        EngineCapabilities::mongodb(),
        EngineCapabilities::mssql(),
        EngineCapabilities::redis(),
        EngineCapabilities::http(),
        EngineCapabilities::dynamodb(),
    ] {
        assert!(!other.seek_index);
        assert!(matches!(
            data_plane_core::validate_operation(&op, "other", &other),
            Err(DataPlaneError::UnsupportedCapability { .. })
        ));
    }
    data_plane_core::capability::test_window(false);
    assert!(serde_json::from_value::<DataOperation>(wire).is_err());
    assert!(!crate::sqlite::supported_ops().contains(&op.op));
    assert!(serde_json::to_value(EngineCapabilities::sqlite())
        .unwrap()
        .get("seek_index")
        .is_none());
}

#[tokio::test]
async fn seek_index_waits() {
    use crate::sqlite::readers::ReaderPool;
    let file = std::env::temp_dir().join(format!("seek-{}.db", uuid::Uuid::now_v7()));
    let path = file.to_str().unwrap();
    Connection::open(path)
        .unwrap()
        .execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY);INSERT INTO t VALUES(1)")
        .unwrap();
    let pool = ReaderPool::open(path, rusqlite::OpenFlags::default());
    // The exact page below is the switch-off shape; OI12 adds a field when on.
    data_plane_core::capability::test_order_index(false);
    let first = limiter::ROUTER.acquire(path).await.unwrap();
    let _second = limiter::ROUTER.acquire(path).await.unwrap();
    let third = execute(
        pool.get().await.unwrap(),
        request(seek(json!([]))),
        (None, "t".into()),
        [0; 32],
    );
    tokio::pin!(third);
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut third)
        .await
        .is_err());
    drop(first);
    assert_eq!(
        third.await.unwrap().rows,
        vec![json!({"anchors":[],"scanned":1,"done":true})]
    );
    pool.close();
    std::fs::remove_file(file).unwrap();
}

#[test]
#[ignore = "generates five million rows"]
fn seek_index_measure() {
    let conn = fixture(5_000_000);
    let mut op = seek(json!([["id", "asc"]]));
    let start = std::time::Instant::now();
    let mut total = 0;
    loop {
        let result = page(&conn, &op, None);
        if result["done"] == true {
            total += result["scanned"].as_u64().unwrap();
            break;
        }
        let anchors = result["anchors"].as_array().unwrap();
        total += anchors.len() as u64 * 1024;
        op["after"] = anchors.last().unwrap().clone();
    }
    assert_eq!(total, 5_000_000);
    println!(
        "PK order measured on this machine: {:.0} rows/s",
        total as f64 / start.elapsed().as_secs_f64()
    );
}

fn request(value: Value) -> DataOperation {
    data_plane_core::capability::test_window(true);
    serde_json::from_value(value).unwrap()
}

#[test]
fn seek_index_wire_page() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES(1)")
        .unwrap();
    let op =
        request(json!({"op":"seek_index","resource":"t","order":[],"stride":1024,"budget_ms":250}));
    assert_eq!(
        run(&conn, &op, None, &[0; 32]).unwrap(),
        json!({"anchors":[],"scanned":1,"done":true})
    );
}
