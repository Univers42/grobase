//! Shared driving code for the order-index tests: real temp files, the real
//! reader pool and `window::execute`, so a hit and a fallback take the same
//! route a router request takes.
use super::super::super::readers::ReaderPool;
use super::registry;
use data_plane_core::capability::{test_order_index, test_window};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub(super) fn file(setup: &str) -> String {
    let path = std::env::temp_dir().join(format!("oi-{}.db", uuid::Uuid::now_v7()));
    Connection::open(&path)
        .unwrap()
        .execute_batch(setup)
        .unwrap();
    path.to_str().unwrap().to_owned()
}

pub(super) fn pool(path: &str) -> ReaderPool {
    ReaderPool::open(path, rusqlite::OpenFlags::default())
}

pub(super) async fn window(
    pool: &ReaderPool,
    req: &Value,
    (owner, indexed): (Option<&str>, bool),
) -> data_plane_core::DataPlaneResult<Value> {
    test_window(true);
    test_order_index(indexed);
    let op = serde_json::from_value(req.clone()).unwrap();
    let owner = owner.map(str::to_owned);
    let result = super::super::execute(pool.get().await?, op, (owner, "t".into()), [7; 32]).await?;
    Ok(result.rows[0].clone())
}

/// The same request with the switch off, then on, must answer byte for byte alike.
pub(super) async fn both(pool: &ReaderPool, req: &Value, owner: Option<&str>) -> Value {
    let slow = window(pool, req, (owner, false)).await.unwrap();
    let mut fast = window(pool, req, (owner, true)).await.unwrap();
    let fields = fast.as_object_mut().unwrap();
    fields.remove("order_index");
    fields.remove("order_index_build");
    assert_eq!(
        serde_json::to_string(&fast).unwrap(),
        serde_json::to_string(&slow).unwrap(),
        "{req}"
    );
    fast
}

/// Repeat `req` until one answer comes from the vector.
/// Caveat: a build that never finishes fails the test after 30 s rather than hanging.
pub(super) async fn settle(pool: &ReaderPool, path: &str, req: &Value, owner: Option<&str>) {
    let start = Instant::now();
    loop {
        let before = registry::hits(path);
        window(pool, req, (owner, true)).await.unwrap();
        if registry::hits(path) > before {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no index for {path}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Repeat `req` until a build of `path` records `what`: one request may find
/// no spare router permit while parallel tests hold them, and start nothing.
/// Errors are ignored because a hook may close the pool the request reads.
/// Caveat: fails after 30 s rather than hanging on a build that never ends.
pub(super) async fn provoke(pool: &ReaderPool, path: &str, req: &Value, what: &str) {
    let start = Instant::now();
    while !registry::outcomes(path).contains(&what) {
        let _ = window(pool, req, (None, true)).await;
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no {what} for {path}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub(super) fn request(order: Value) -> Value {
    json!({"op":"window","resource":"t","order":order,"fields":["id"],"limit":97,"after":null})
}

/// Walk the whole table one page at a time, comparing every page with the slow path.
pub(super) async fn traverse(pool: &ReaderPool, order: &Value, back: bool) -> Vec<String> {
    let mut req = request(order.clone());
    let (side, edge) = if back {
        ("before", "first_key")
    } else {
        ("after", "last_key")
    };
    req[side] = Value::Null;
    let mut ids = Vec::new();
    loop {
        let page = both(pool, &req, None).await;
        let mut block: Vec<_> = page["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[0].to_string())
            .collect();
        if back {
            block.reverse();
        }
        ids.extend(block);
        if page["has_more"] == false {
            break;
        }
        req[side] = page[edge].clone();
    }
    if back {
        ids.reverse();
    }
    ids
}

pub(super) fn truth(path: &str, order: &str) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare(&format!("SELECT json_quote(id) FROM t ORDER BY {order}"))
        .unwrap();
    let ids = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    ids
}
