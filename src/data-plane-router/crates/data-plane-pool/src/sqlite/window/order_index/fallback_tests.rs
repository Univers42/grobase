//! OI6 and OI9: tables without a usable rowid, views and vectors over the cap
//! never build or never serve, and every answer still equals the slow path.
//! A hit locked out by a writer falls back without losing its vector.
use super::super::super::readers::ReaderPool;
use super::harness::{both, file, pool, provoke, request, settle, window};
use super::registry;
use super::test_cap;
use super::tests::MIXED;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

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

static PENDING: AtomicBool = AtomicBool::new(false);

/// The committing writer's busy handler: it signals that it holds PENDING and
/// keeps waiting for the plan reader's SHARED lock to go.
fn waiting(tries: i32) -> bool {
    PENDING.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(10));
    tries < 1000
}

type Commit = JoinHandle<rusqlite::Result<()>>;

/// Rollback journal: a writer committing while the plan reader holds SHARED
/// sits in PENDING, so the hit's own snapshot is refused. The page falls back to
/// the slow path on the plan's snapshot and the vector is kept.
#[tokio::test]
async fn order_index_locked_hit_keeps_vector() {
    let path = file(MIXED);
    let mut flags = OpenFlags::default();
    flags.remove(OpenFlags::SQLITE_OPEN_CREATE);
    let pool = ReaderPool::open(&path, flags);
    let req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    for entry in registry::held(&path) {
        let entry = entry.upgrade().unwrap();
        let conn = entry.conn.lock().unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
    }
    let commit: Arc<Mutex<Option<Commit>>> = Arc::default();
    let (slot, file_path) = (commit.clone(), path.clone());
    registry::on_next(&path, move || {
        let mut writer = Connection::open(&file_path).unwrap();
        writer
            .execute_batch("BEGIN IMMEDIATE; UPDATE t SET a=a WHERE id=1")
            .unwrap();
        writer.busy_handler(Some(waiting)).unwrap();
        let handle = std::thread::spawn(move || writer.execute_batch("COMMIT"));
        while !PENDING.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        *slot.lock().unwrap() = Some(handle);
    });
    let answered = window(&pool, &req, (None, true)).await;
    let handle = commit.lock().unwrap().take().expect("hook ran");
    handle.join().unwrap().unwrap();
    let outcomes = registry::outcomes(&path);
    assert!(answered.is_ok(), "{answered:?}");
    assert!(outcomes.contains(&"locked"), "{outcomes:?}");
    assert!(!outcomes.contains(&"dropped"), "{outcomes:?}");
    assert_eq!(registry::count(&path), 1);
}
