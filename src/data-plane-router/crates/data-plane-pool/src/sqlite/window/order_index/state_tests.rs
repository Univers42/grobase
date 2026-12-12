//! OI12: the additive `order_index` field tells the client whether its window
//! is served from a vector, and is absent whenever the switch is off.
use super::harness::{file, pool, provoke, request, settle, window};
use super::registry;
use super::test_cap;
use super::tests::MIXED;
use serde_json::json;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[tokio::test]
async fn order_index_state_field() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    let off = window(&pool, &req, (None, false)).await.unwrap();
    assert!(off.get("order_index").is_none(), "{off}");
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    registry::on_next(&path, move || {
        entered.send(()).unwrap();
        // A dropped sender (the test failed) lets the build go on.
        let _ = held.recv();
    });
    let start = Instant::now();
    while reached.try_recv().is_err() {
        let page = window(&pool, &req, (None, true)).await.unwrap();
        let state = page["order_index"].as_str().unwrap();
        assert!(["building", "waiting"].contains(&state), "{state}");
        assert!(start.elapsed() < Duration::from_secs(30), "no build");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let page = window(&pool, &req, (None, true)).await.unwrap();
    assert_eq!(page["order_index"], "building");
    release.send(()).unwrap();
    settle(&pool, &path, &req, None).await;
    let page = window(&pool, &req, (None, true)).await.unwrap();
    assert_eq!(page["order_index"], "ready");
    let off = window(&pool, &req, (None, false)).await.unwrap();
    assert!(off.get("order_index").is_none(), "{off}");
}

#[tokio::test]
async fn order_index_state_refused() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    test_cap(Some(4096));
    provoke(&pool, &path, &req, "refused").await;
    test_cap(None);
    let page = window(&pool, &req, (None, true)).await.unwrap();
    assert_eq!(page["order_index"], "refused");
}
