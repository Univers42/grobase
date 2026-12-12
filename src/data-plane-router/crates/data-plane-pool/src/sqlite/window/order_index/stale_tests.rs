//! OI17, OI19 and the unmount cancel: a vector the file moved past is never
//! served, and a build stopped halfway leaves nothing behind.
use super::super::limiter::ROUTER;
use super::harness::{file, pool, provoke, request, settle, traverse, truth};
use super::registry;
use super::tests::MIXED;
use rusqlite::Connection;
use serde_json::json;
use std::sync::Arc;

/// OI17: a second connection writes after the vector is ready.
#[tokio::test]
async fn order_index_outside_write() {
    let reuse = "DELETE FROM t WHERE rowid=(SELECT max(rowid) FROM t);
        INSERT INTO t VALUES(-1,'zz',NULL,'me')";
    let resort = "UPDATE t SET a=-5 WHERE id=5000";
    for (setup, write) in [
        (String::from(MIXED), reuse),
        (String::from(MIXED), resort),
        (format!("{MIXED};DELETE FROM t WHERE id%7=0"), "VACUUM"),
    ] {
        let path = file(&setup);
        let pool = pool(&path);
        let order = json!([["a", "asc"]]);
        settle(&pool, &path, &request(order.clone()), None).await;
        Connection::open(&path)
            .unwrap()
            .execute_batch(write)
            .unwrap();
        assert_eq!(
            traverse(&pool, &order, false).await,
            truth(&path, "a,rowid"),
            "{write}"
        );
        assert!(registry::outcomes(&path).contains(&"dropped"), "{write}");
    }
}

/// OI19: a commit inside the build's transaction discards the vector.
#[tokio::test]
async fn order_index_mid_build_write() {
    let path = file(&format!("PRAGMA journal_mode=WAL;{MIXED}"));
    let pool = pool(&path);
    let writer = path.clone();
    registry::on_build(&path, move || {
        let conn = Connection::open(&writer).unwrap();
        conn.execute("UPDATE t SET a=-1 WHERE id=1", []).unwrap();
    });
    let order = json!([["a", "asc"]]);
    settle(&pool, &path, &request(order.clone()), None).await;
    let outcomes = registry::outcomes(&path);
    let ready = outcomes.iter().position(|what| *what == "ready").unwrap();
    assert_eq!(outcomes[0], "discarded", "{outcomes:?}");
    assert!(!outcomes[..ready].contains(&"hit"), "{outcomes:?}");
    assert_eq!(
        traverse(&pool, &order, false).await,
        truth(&path, "a,rowid")
    );
}

/// OI11: unmounting mid-build cancels it and gives both heavy slots back.
#[tokio::test]
async fn order_index_unmount_cancels_build() {
    let path = file(MIXED);
    let pool = Arc::new(pool(&path));
    let closing = Arc::clone(&pool);
    registry::on_build(&path, move || closing.close());
    provoke(&pool, &path, &request(json!([["a", "asc"]])), "cancelled").await;
    assert!(!registry::outcomes(&path).contains(&"ready"));
    let _both = (
        ROUTER.acquire(&path).await.unwrap(),
        ROUTER.acquire(&path).await.unwrap(),
    );
}
