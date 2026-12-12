//! OI32 to OI36: deep offsets at the edges of a ready vector — past the end,
//! in blocks over the whole table, after an outside write, and per owner.
use super::super::super::readers::ReaderPool;
use super::harness::{file, pool, request, settle, truth, window};
use super::slice;
use super::tests::MIXED;
use rusqlite::Connection;
use serde_json::{json, Value};

fn ids(page: &Value) -> Vec<String> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].to_string())
        .collect()
}

async fn at(pool: &ReaderPool, req: &Value, offset: usize) -> Value {
    let mut req = req.clone();
    req["offset"] = json!(offset);
    let page = window(pool, &req, (None, true)).await.unwrap();
    assert_eq!(page["order_index"], "ready", "{offset}");
    page
}

/// OI32: an offset at or past the end reads no vector position, in either
/// direction, so the page asks SQLite for no primary key at all.
#[test]
fn order_index_past_the_end_reads_no_rowids() {
    let n = 10_000;
    for skip in [n, n + 1, u32::MAX as usize, usize::MAX] {
        assert!(
            slice::window((97, false), (0, skip), n).is_empty(),
            "{skip}"
        );
        assert!(slice::window((97, true), (n, skip), n).is_empty(), "{skip}");
    }
}

/// OI32: past the end the page is empty with an exact count and no more rows.
#[tokio::test]
async fn order_index_deep_offset_past_the_end() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    req["count"] = json!("exact");
    settle(&pool, &path, &req, None).await;
    let n = truth(&path, "a,rowid").len();
    for offset in [n, n + 1, u32::MAX as usize] {
        let page = at(&pool, &req, offset).await;
        assert_eq!(page["rows"], json!([]), "{offset}");
        assert_eq!(page["has_more"], false, "{offset}");
        assert_eq!(page["count"], json!({"n":n,"exact":true}), "{offset}");
    }
}

/// OI33: the last row, the last full page and the first deep offset.
#[tokio::test]
async fn order_index_deep_offset_at_the_edges() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "desc"]]));
    settle(&pool, &path, &req, None).await;
    let expected = truth(&path, "a DESC,rowid");
    let n = expected.len();
    for offset in [n - 1, n - 97, 1024] {
        let page = at(&pool, &req, offset).await;
        let end = (offset + 97).min(n);
        assert_eq!(ids(&page), expected[offset..end], "{offset}");
        assert_eq!(page["has_more"], end < n, "{offset}");
    }
}

/// OI34: 256-row blocks by offset alone rebuild `ORDER BY`, ascending and descending.
#[tokio::test]
async fn order_index_deep_offset_blocks_equal_order_by() {
    let path = file(MIXED);
    let pool = pool(&path);
    for (order, sql) in [("asc", "a,rowid"), ("desc", "a DESC,rowid")] {
        let mut req = request(json!([["a", order]]));
        req["limit"] = json!(256);
        settle(&pool, &path, &req, None).await;
        let expected = truth(&path, sql);
        let mut got = Vec::new();
        for offset in (0..expected.len()).step_by(256) {
            got.extend(ids(&at(&pool, &req, offset).await));
        }
        assert_eq!(got, expected, "{order}");
    }
}

/// OI35: after a write from outside, a deep request is refused until a new
/// vector is ready, and that vector's tag is new and its rows are the new order.
#[tokio::test]
async fn order_index_deep_offset_outside_write() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    let before = at(&pool, &req, 6_000).await;
    Connection::open(&path)
        .unwrap()
        .execute_batch("UPDATE t SET a=-5 WHERE id<=500")
        .unwrap();
    let mut deep = req.clone();
    deep["offset"] = json!(6_000);
    let err = window(&pool, &deep, (None, true)).await.unwrap_err();
    assert!(err.order_index().1.is_some(), "{err:?}");
    settle(&pool, &path, &req, None).await;
    let after = at(&pool, &req, 6_000).await;
    assert_ne!(after["order_index_build"], before["order_index_build"]);
    assert_eq!(ids(&after), truth(&path, "a,rowid")[6_000..6_097]);
    assert_ne!(ids(&after), ids(&before));
}

/// OI36: two owners' deep pages come from separate vectors and never share a row.
#[tokio::test]
async fn order_index_deep_offset_owner_scoped() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    for owner in ["me", "you"] {
        settle(&pool, &path, &req, Some(owner)).await;
    }
    req["offset"] = json!(2_000);
    for (owner, parity) in [("me", 0), ("you", 1)] {
        let page = window(&pool, &req, (Some(owner), true)).await.unwrap();
        assert_eq!(page["order_index"], "ready", "{owner}");
        let rows = ids(&page);
        assert_eq!(rows.len(), 97, "{owner}");
        assert!(rows
            .iter()
            .all(|id| id.parse::<i64>().unwrap() % 2 == parity));
    }
}
