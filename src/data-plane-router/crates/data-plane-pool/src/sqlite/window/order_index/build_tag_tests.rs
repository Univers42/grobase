//! OI30: a page from a ready vector names that vector with an opaque
//! `order_index_build` tag, so a client can tell two builds apart.
use super::harness::{file, pool, request, settle, window};
use super::tests::MIXED;
use rusqlite::Connection;
use serde_json::{json, Value};

fn build_tag(page: &Value) -> &str {
    page["order_index_build"].as_str().unwrap()
}

/// The tag is a decimal u64 in a string, the same for one vector, new after a
/// write rebuilds it, and absent whenever the page is not from a ready vector.
#[tokio::test]
async fn order_index_build_tag_names_one_vector() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    let first = window(&pool, &req, (None, true)).await.unwrap();
    assert_ne!(first["order_index"], "ready", "{first}");
    assert!(first.get("order_index_build").is_none(), "{first}");
    settle(&pool, &path, &req, None).await;
    let one = window(&pool, &req, (None, true)).await.unwrap();
    let again = window(&pool, &req, (None, true)).await.unwrap();
    assert_eq!(build_tag(&one), build_tag(&again));
    build_tag(&one).parse::<u64>().unwrap();
    let off = window(&pool, &req, (None, false)).await.unwrap();
    assert!(off.get("order_index_build").is_none(), "{off}");
    Connection::open(&path)
        .unwrap()
        .execute_batch("UPDATE t SET a=-5 WHERE id=5000")
        .unwrap();
    let stale = window(&pool, &req, (None, true)).await.unwrap();
    assert!(stale.get("order_index_build").is_none(), "{stale}");
    settle(&pool, &path, &req, None).await;
    let rebuilt = window(&pool, &req, (None, true)).await.unwrap();
    assert_ne!(build_tag(&rebuilt), build_tag(&one));
}
