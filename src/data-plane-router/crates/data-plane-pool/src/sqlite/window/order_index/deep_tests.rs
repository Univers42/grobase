//! OI25 and OI33: past 1023 rows a cursorless offset on a heavy order is
//! answered from a ready vector, and the answer is that slice of `ORDER BY`.
use super::harness::{both, file, pool, request, settle, truth, window};
use super::tests::MIXED;
use serde_json::{json, Value};

fn ids(page: &Value) -> Vec<String> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].to_string())
        .collect()
}

#[tokio::test]
async fn order_index_deep_offset_served_from_ready_key() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    let expected = truth(&path, "a,rowid");
    let n = expected.len();
    for offset in [1024, 6_000, n - 97, n - 1] {
        req["offset"] = json!(offset);
        let page = window(&pool, &req, (None, true)).await.unwrap();
        assert_eq!(page["order_index"], "ready", "{offset}");
        let end = (offset + 97).min(n);
        assert_eq!(ids(&page), expected[offset..end], "{offset}");
        assert_eq!(page["has_more"], end < n, "{offset}");
    }
}

/// `before: null` counts the offset from the end; the slow path at 1000
/// pins down which rows that is, and the vector keeps it past 1023.
#[tokio::test]
async fn order_index_deep_offset_from_the_end() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    req["before"] = Value::Null;
    settle(&pool, &path, &req, None).await;
    let expected = truth(&path, "a,rowid");
    let n = expected.len();
    for offset in [1000, 1024, 6_000, n - 97, n - 1] {
        req["offset"] = json!(offset);
        if offset <= 1023 {
            both(&pool, &req, None).await;
        }
        let page = window(&pool, &req, (None, true)).await.unwrap();
        assert_eq!(page["order_index"], "ready", "{offset}");
        let start = (n - offset).saturating_sub(97);
        assert_eq!(ids(&page), expected[start..n - offset], "{offset}");
        assert_eq!(page["has_more"], start > 0, "{offset}");
    }
}
