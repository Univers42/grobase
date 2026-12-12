//! OI2 rests on one SQLite property: inside a deferred read transaction, after its
//! first read, `PRAGMA data_version` does not move, whatever another connection
//! commits. These tests prove it on a real file in both journal modes before any
//! index code depends on it.
use rusqlite::{Connection, TransactionBehavior};
use std::path::PathBuf;

fn scratch(mode: &str, case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oi2-{}-{mode}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("snap.db");
    let conn = Connection::open(&path).unwrap();
    let applied: String = conn
        .query_row(&format!("PRAGMA journal_mode={mode}"), [], |r| r.get(0))
        .unwrap();
    assert_eq!(applied, mode);
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT); INSERT INTO t VALUES(1,'a')",
    )
    .unwrap();
    path
}

fn version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA main.data_version", [], |r| r.get(0))
        .unwrap()
}

fn rows(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0))
        .unwrap()
}

fn outside_insert(path: &PathBuf, id: i64) -> rusqlite::Result<usize> {
    let other = Connection::open(path)?;
    other.busy_timeout(std::time::Duration::ZERO)?;
    other.execute("INSERT INTO t VALUES(?1,'b')", [id])
}

fn stable_inside_one_read_txn(mode: &str) {
    let path = scratch(mode, "stable");
    let mut pinned = Connection::open(&path).unwrap();
    let txn = pinned
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .unwrap();
    assert_eq!(rows(&txn), 1);
    let pinned_version = version(&txn);
    let outside = outside_insert(&path, 2);
    // WAL lets the writer commit beside the reader; rollback mode refuses it
    // (the reader's SHARED lock). Either way the reader's version must not move.
    assert_eq!(outside.is_ok(), mode == "wal", "{mode}: {outside:?}");
    assert_eq!(
        version(&txn),
        pinned_version,
        "{mode}: moved inside the txn"
    );
    assert_eq!(rows(&txn), 1, "{mode}: the snapshot itself moved");
    txn.commit().unwrap();
    if mode != "wal" {
        outside_insert(&path, 2).unwrap();
    }
    assert_ne!(version(&pinned), pinned_version, "{mode}: commit not seen");
}

fn first_read_takes_the_snapshot(mode: &str) {
    let path = scratch(mode, "begin");
    let mut pinned = Connection::open(&path).unwrap();
    let before = version(&pinned);
    let txn = pinned
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .unwrap();
    // A commit between BEGIN and the first read belongs to the txn's snapshot,
    // so the version read after that read already reports it.
    outside_insert(&path, 3).unwrap();
    assert_eq!(rows(&txn), 2);
    assert_ne!(
        version(&txn),
        before,
        "{mode}: stale version after first read"
    );
    txn.commit().unwrap();
}

#[test]
fn order_index_data_version_stable_in_read_txn() {
    for mode in ["wal", "delete"] {
        stable_inside_one_read_txn(mode);
        first_read_takes_the_snapshot(mode);
    }
}
