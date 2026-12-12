//! OI6 and OI9: tables without a usable rowid, views and vectors over the cap
//! never build or never serve, and every answer still equals the slow path.
use super::harness::{both, file, pool, provoke, request, window};
use super::registry;
use super::test_cap;
use super::tests::MIXED;
use serde_json::json;

const WITHOUT_ROWID: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a) WITHOUT ROWID;
WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<500)
INSERT INTO t SELECT i, i%7 FROM s";
const SHADOWED: &str = "CREATE TABLE t(id INTEGER NOT NULL UNIQUE, rowid TEXT, a);
WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<500)
INSERT INTO t SELECT i, 'r'||i, i%7 FROM s";

#[tokio::test]
async fn order_index_without_rowid_falls_back() {
    for setup in [WITHOUT_ROWID, SHADOWED] {
        let path = file(setup);
        let pool = pool(&path);
        let mut req = request(json!([["a", "asc"]]));
        for offset in [0, 200, 450] {
            req["offset"] = json!(offset);
            both(&pool, &req, None).await;
        }
        assert!(registry::outcomes(&path).is_empty(), "{setup}");
    }
}

#[tokio::test]
async fn order_index_view_is_refused_alike() {
    let path = file(&format!("{MIXED};CREATE VIEW v AS SELECT * FROM t"));
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    req["resource"] = json!("v");
    let slow = window(&pool, &req, (None, false)).await.unwrap_err();
    let fast = window(&pool, &req, (None, true)).await.unwrap_err();
    assert_eq!(fast.to_string(), slow.to_string());
    assert!(registry::outcomes(&path).is_empty());
}

#[tokio::test]
async fn order_index_over_cap_is_refused() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    test_cap(Some(4096));
    provoke(&pool, &path, &req, "refused").await;
    req["offset"] = json!(1000);
    both(&pool, &req, None).await;
    test_cap(None);
    assert!(!registry::outcomes(&path).contains(&"hit"));
}
