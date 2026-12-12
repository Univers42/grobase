//! OI4, OI14, OI15 and OI16: a page served from the rowid vector equals the
//! slow path byte for byte, and a traversal through it equals `ORDER BY`.
use super::harness::{both, file, pool, request, settle, traverse, truth, window};
use super::registry;
use serde_json::{json, Value};
use std::time::Duration;

pub(super) const MIXED: &str = "CREATE TABLE t(id INTEGER, a, b TEXT, owner_id TEXT);
WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<10000)
INSERT INTO t SELECT i, CASE i%5 WHEN 1 THEN 1 WHEN 2 THEN 0.125 WHEN 3 THEN 'a' WHEN 4 THEN x'61' END,
CASE WHEN i%3>0 THEN 'dup' END,CASE WHEN i%2=0 THEN 'me' ELSE 'you' END FROM n";
const NOCASE: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT COLLATE NOCASE);
WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<3000)
INSERT INTO t SELECT i, CASE i%4 WHEN 0 THEN NULL WHEN 1 THEN 'Abc' WHEN 2 THEN 'aBC' ELSE char(97+i%26) END FROM s";
const TEXT_PK: &str = "CREATE TABLE t(id TEXT PRIMARY KEY NOT NULL, a);
WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<3000)
INSERT INTO t SELECT printf('k%05d',(i*7919)%3001), CASE WHEN i%7=0 THEN NULL ELSE i%13 END FROM s";
const BINARY_TIE: &str = "CREATE TABLE t(id TEXT NOT NULL COLLATE NOCASE, x);
CREATE UNIQUE INDEX ux ON t(id COLLATE BINARY);
WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<2000)
INSERT INTO t SELECT CASE WHEN i%2=0 THEN upper(printf('v%04d',i/2)) ELSE printf('v%04d',i/2) END,
CASE WHEN i%5=0 THEN NULL ELSE i%3 END FROM s";

async fn partition(setup: &str, order: Value, truth_sql: &str) {
    let path = file(setup);
    let pool = pool(&path);
    settle(&pool, &path, &request(order.clone()), None).await;
    let expected = truth(&path, truth_sql);
    for back in [false, true] {
        assert_eq!(
            traverse(&pool, &order, back).await,
            expected,
            "{order} back={back}"
        );
    }
    assert!(registry::outcomes(&path).contains(&"hit"), "{order}");
    assert!(!registry::outcomes(&path).contains(&"dropped"), "{order}");
}

#[tokio::test]
async fn window_order_index_partition_sqlite() {
    for (setup, order, truth_sql) in [
        (MIXED, json!([["a", "asc"]]), "a,rowid"),
        (MIXED, json!([["a", "desc"]]), "a DESC,rowid"),
        (
            MIXED,
            json!([["b", "asc"], ["a", "desc"]]),
            "b,a DESC,rowid",
        ),
        (
            MIXED,
            json!([["b", "desc"], ["a", "asc"]]),
            "b DESC,a,rowid",
        ),
        (NOCASE, json!([["n", "asc"]]), "n,id"),
        (NOCASE, json!([["n", "desc"]]), "n DESC,id"),
        (TEXT_PK, json!([["a", "asc"]]), "a,id"),
        (TEXT_PK, json!([["a", "desc"]]), "a DESC,id"),
        (BINARY_TIE, json!([["x", "asc"]]), "x,id COLLATE BINARY"),
        (
            BINARY_TIE,
            json!([["x", "desc"]]),
            "x DESC,id COLLATE BINARY",
        ),
    ] {
        partition(setup, order, truth_sql).await;
    }
}

#[tokio::test]
async fn window_order_index_truth_tsv() {
    let path = file(MIXED);
    let pool = pool(&path);
    let order = json!([["a", "asc"], ["b", "desc"]]);
    settle(&pool, &path, &request(order.clone()), None).await;
    let expected: Vec<String> = crate::sqlite::window_tests::truth_ids()
        .iter()
        .map(i64::to_string)
        .collect();
    assert_eq!(traverse(&pool, &order, false).await, expected);
}

/// Offsets, counts, seek_index scans and a deep keyset page all match the slow path.
#[tokio::test]
async fn order_index_matches_slow_path() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["b", "desc"], ["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    let before = registry::hits(&path);
    req["count"] = json!("exact");
    req["offset"] = json!(1000);
    let deep = both(&pool, &req, None).await;
    assert_eq!(deep["count"]["n"], 10000);
    req["after"] = deep["last_key"].clone();
    both(&pool, &req, None).await;
    for stride in [64, 4096] {
        let scan = json!({"op":"seek_index","resource":"t","order":[["b","desc"],["a","asc"]],"stride":stride,"budget_ms":2000});
        let anchors = both(&pool, &scan, None).await;
        let mut resume = scan.clone();
        resume["after"] = anchors["anchors"][1].clone();
        both(&pool, &resume, None).await;
    }
    // A fast call that silently fell back would still match; the hit count proves it did not.
    assert_eq!(registry::hits(&path) - before, 6);
    assert!(!registry::outcomes(&path).contains(&"dropped"));
}

#[tokio::test]
async fn order_index_handover() {
    let path = file(MIXED);
    let pool = pool(&path);
    let order = json!([["a", "desc"], ["b", "asc"]]);
    let mut req = request(order.clone());
    let mut ids = Vec::new();
    let mut cached = Vec::new();
    for _ in 0..5 {
        let page = window(&pool, &req, (None, false)).await.unwrap();
        ids.extend(
            page["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r[0].to_string()),
        );
        cached.push((req.clone(), page["rows"].clone()));
        req["after"] = page["last_key"].clone();
    }
    settle(&pool, &path, &request(order.clone()), None).await;
    loop {
        let page = window(&pool, &req, (None, true)).await.unwrap();
        ids.extend(
            page["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r[0].to_string()),
        );
        if page["has_more"] == false {
            break;
        }
        req["after"] = page["last_key"].clone();
    }
    assert_eq!(ids, truth(&path, "a DESC,b,rowid"));
    for (old, rows) in cached {
        assert_eq!(
            window(&pool, &old, (None, true)).await.unwrap()["rows"],
            rows
        );
    }
}

/// OI14: with every heavy slot of the mount taken, four deep pages still answer.
#[tokio::test]
async fn order_index_hit_is_light() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    let _held = (
        super::super::limiter::ROUTER.acquire(&path).await.unwrap(),
        super::super::limiter::ROUTER.acquire(&path).await.unwrap(),
    );
    req["offset"] = json!(1023);
    let before = registry::hits(&path);
    let pages = (0..4).map(|_| window(&pool, &req, (None, true)));
    let answered = tokio::time::timeout(Duration::from_secs(1), futures::future::join_all(pages))
        .await
        .expect("a hit queued behind heavy permits");
    assert!(answered.iter().all(Result::is_ok));
    assert_eq!(registry::hits(&path) - before, 4);
}

/// OI4: two owners on one file get disjoint rows from separate vectors.
#[tokio::test]
async fn order_index_owner_scoped() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["b", "asc"]]));
    for owner in ["me", "you"] {
        settle(&pool, &path, &req, Some(owner)).await;
    }
    let me = both(&pool, &req, Some("me")).await;
    let you = both(&pool, &req, Some("you")).await;
    let ids = |page: &Value| -> Vec<i64> {
        page["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[0].as_i64().unwrap())
            .collect()
    };
    assert!(ids(&me).iter().all(|id| id % 2 == 0));
    assert!(ids(&you).iter().all(|id| id % 2 == 1));
    assert_eq!(registry::count(&path), 2);
}
