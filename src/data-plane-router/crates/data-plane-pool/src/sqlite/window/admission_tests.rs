use super::limiter::Limiter;
use super::*;
use crate::sqlite::readers::ReaderPool;
use tokio::time::timeout;

#[tokio::test]
async fn third_waits_and_cancelled_waiter_leaks_nothing() {
    let limits = Limiter::new();
    let first = limits.acquire("a").await.unwrap();
    let second = limits.acquire("a").await.unwrap();
    {
        let cancelled = limits.acquire("a");
        tokio::pin!(cancelled);
        assert!(futures::poll!(&mut cancelled).is_pending());
    }
    let third = limits.acquire("a");
    tokio::pin!(third);
    assert!(futures::poll!(&mut third).is_pending());
    drop(first);
    assert!(matches!(
        futures::poll!(&mut third),
        std::task::Poll::Ready(Ok(_))
    ));
    drop(second);
    assert!(limits.try_acquire("a").is_some());
}

#[tokio::test]
async fn fifth_waits_across_databases() {
    let limits = Limiter::new();
    let mut held = Vec::new();
    for db in ["a", "a", "b", "b"] {
        held.push(limits.acquire(db).await.unwrap());
    }
    let fifth = limits.acquire("c");
    tokio::pin!(fifth);
    assert!(futures::poll!(&mut fifth).is_pending());
    held.pop();
    assert!(matches!(
        futures::poll!(&mut fifth),
        std::task::Poll::Ready(Ok(_))
    ));
}

#[tokio::test]
async fn cancellation_at_router_releases_local_slot() {
    let limits = Limiter::new();
    let mut held = Vec::new();
    for db in ["a", "a", "b", "b"] {
        held.push(limits.acquire(db).await.unwrap());
    }
    {
        let waiter = limits.acquire("c");
        tokio::pin!(waiter);
        assert!(futures::poll!(&mut waiter).is_pending());
    }
    drop(held);
    let _first = limits.try_acquire("c").unwrap();
    let _second = limits.try_acquire("c").unwrap();
}

#[tokio::test]
async fn page_deadline_refuses_busy_window() {
    let limits = Limiter::new();
    let _first = limits.acquire("a").await.unwrap();
    let _second = limits.acquire("a").await.unwrap();
    let start = tokio::time::Instant::now();
    let result = timeout(PAGE_DEADLINE + Duration::from_secs(2), limits.acquire("a"))
        .await
        .unwrap();
    assert!(matches!(result, Err(DataPlaneError::WindowBusy)));
    assert!(start.elapsed() >= PAGE_DEADLINE);
}

#[tokio::test]
async fn opposite_database_order_completes() {
    let limits = std::sync::Arc::new(Limiter::new());
    let pair = |first, second| {
        let limits = limits.clone();
        tokio::spawn(async move {
            let _first = limits.acquire(first).await.unwrap();
            tokio::task::yield_now().await;
            let _second = limits.acquire(second).await.unwrap();
        })
    };
    timeout(Duration::from_secs(2), async {
        tokio::try_join!(pair("a", "b"), pair("b", "a")).unwrap();
    })
    .await
    .unwrap();
}

fn request(order: Value, count: &str) -> DataOperation {
    data_plane_core::capability::test_window(true);
    serde_json::from_value(
        json!({"op":"window","resource":"t","limit":4,"order":order,"count":count}),
    )
    .unwrap()
}

#[test]
fn classify_before_reading_rows() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY,x,owner_id); CREATE INDEX ix ON t(x)",
    )
    .unwrap();
    for (order, count, filter, heavy) in [
        (json!([]), "none", None, false),
        (json!([["id", "asc"]]), "none", None, false),
        (json!([["id", "desc"]]), "none", None, false),
        (json!([["x", "asc"]]), "none", None, true),
        (json!([]), "none", Some(json!({"x":1})), true),
        (json!([]), "none", Some(json!({"x":{"$like":"%q%"}})), true),
        (json!([]), "exact", None, true),
        (json!([]), "estimate", None, true),
        (json!([]), "exact", Some(json!({"id":1})), true),
    ] {
        let mut op = request(order, count);
        op.filter = filter;
        assert_eq!(plan(&conn, &op, None, &[0; 32]).unwrap().heavy, heavy);
    }
    assert!(
        plan(&conn, &request(json!([]), "none"), Some("owner"), &[0; 32])
            .unwrap()
            .heavy
    );
}

#[tokio::test]
async fn busy_file_allows_light_pages() {
    let file = std::env::temp_dir().join(format!("window-{}.db", uuid::Uuid::now_v7()));
    let path = file.to_str().unwrap();
    Connection::open(path)
        .unwrap()
        .execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY,x); INSERT INTO t VALUES(1,2)")
        .unwrap();
    let pool = ReaderPool::open(path, rusqlite::OpenFlags::default());
    let first = limiter::ROUTER.acquire(path).await.unwrap();
    let _second = limiter::ROUTER.acquire(path).await.unwrap();
    let third = execute(
        pool.get().await.unwrap(),
        request(json!([["x", "asc"]]), "none"),
        (None, "t".into()),
        [0; 32],
    );
    tokio::pin!(third);
    assert!(timeout(Duration::from_millis(100), &mut third)
        .await
        .is_err());
    let light = execute(
        pool.get().await.unwrap(),
        request(json!([]), "none"),
        (None, "t".into()),
        [0; 32],
    );
    let page = timeout(Duration::from_secs(1), light)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.rows[0]["rows"][0], json!([1, 2]));
    drop(first);
    timeout(Duration::from_secs(1), third)
        .await
        .unwrap()
        .unwrap();
    pool.close();
    std::fs::remove_file(file).unwrap();
}

#[test]
fn primary_order_requires_all_columns_in_one_direction() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(x,id,PRIMARY KEY(id,x)) WITHOUT ROWID")
        .unwrap();
    for (order, heavy) in [
        (json!([]), false),
        (json!([["id", "desc"], ["x", "desc"]]), false),
        (json!([["id", "desc"], ["x", "asc"]]), true),
        (json!([["id", "asc"]]), true),
        (json!([["x", "asc"], ["id", "asc"]]), true),
    ] {
        let op = request(order, "none");
        assert_eq!(plan(&conn, &op, None, &[0; 32]).unwrap().heavy, heavy);
    }
}
