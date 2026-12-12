//! Page deadlines around the order index: a hit runs under the slow path's
//! deadline (slice.rs), so a runaway statement cannot hold the vector.
use super::super::shorten;
use super::harness::{file, pool, request, settle, window};
use super::registry;
use super::tests::MIXED;
use serde_json::json;
use std::time::Duration;

/// The hook runs inside the hit before its deadline is taken, so only that
/// hit (and the fallback after it) sees a zero deadline.
#[tokio::test]
async fn order_index_hit_page_deadline() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    let hits = registry::hits(&path);
    let hooked = path.clone();
    registry::on_next(&path, move || shorten(&hooked, Duration::ZERO));
    req["limit"] = json!(512);
    let err = window(&pool, &req, (None, true)).await.unwrap_err();
    assert!(err.to_string().contains("window_page_timeout"), "{err}");
    assert_eq!(registry::hits(&path), hits);
    assert!(registry::outcomes(&path).contains(&"dropped"));
}
