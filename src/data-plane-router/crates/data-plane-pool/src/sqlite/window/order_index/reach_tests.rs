//! How far one request reaches on a ready key: a seek_index covers the whole
//! table from the vector, and an absolute offset keeps the window's own cap.
use super::harness::{both, file, pool, request, settle, window};
use super::registry;
use super::tests::MIXED;
use serde_json::json;

/// The smallest budget the pool accepts: a whole-table answer at that budget
/// comes from the vector, and the hit count proves it was not the slow path.
#[tokio::test]
async fn order_index_seek_index_whole_table_from_ready_key() {
    let path = file(MIXED);
    let pool = pool(&path);
    let order = json!([["a", "asc"]]);
    settle(&pool, &path, &request(order.clone()), None).await;
    let before = registry::hits(&path);
    let scan = json!({"op":"seek_index","resource":"t","order":order,"stride":64,"budget_ms":10});
    let page = window(&pool, &scan, (None, true)).await.unwrap();
    assert_eq!(registry::hits(&path), before + 1);
    assert_eq!(page["order_index"], "ready");
    assert_eq!(page["done"], true, "{page}");
    assert_eq!(page["anchors"].as_array().unwrap().len(), 10_000 / 64);
}

/// HT5 caps an absolute offset at 1023 rows on the slow path; a ready key
/// answers past it (OI25), here past the end of the table.
#[tokio::test]
async fn order_index_deep_offset_past_the_cap_needs_the_vector() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    req["offset"] = json!(1023);
    let before = registry::hits(&path);
    both(&pool, &req, None).await;
    assert_eq!(registry::hits(&path), before + 1);
    req["offset"] = json!(6_000_000);
    let err = window(&pool, &req, (None, false)).await.unwrap_err();
    assert!(err.to_string().contains("window_offset"), "{err}");
    let page = window(&pool, &req, (None, true)).await.unwrap();
    assert_eq!(page["rows"], json!([]));
    assert_eq!(page["has_more"], false);
    assert_eq!(page["order_index"], "ready");
}
