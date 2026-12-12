//! A key whose slow path timed out while its vector builds is answered at
//! once, without a scan, until the build ends.
use super::super::{shorten, PAGE_DEADLINE};
use super::harness::{file, pool, provoke, request, settle, window};
use super::registry;
use super::test_cap;
use super::tests::MIXED;
use data_plane_core::DataPlaneError;
use serde_json::{json, Value};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn noted(path: &str, what: &str) -> usize {
    registry::outcomes(path)
        .iter()
        .filter(|at| **at == what)
        .count()
}

fn state_of(err: &DataPlaneError) -> Option<&'static str> {
    assert!(err.to_string().contains("window_page_timeout"), "{err}");
    err.order_index().1
}

/// Hold the next build of `path` inside its hook, and return once the slow
/// path has timed out for it at least once; dropping the sender releases it.
pub(super) async fn hold_doomed(
    pool: &crate::sqlite::readers::ReaderPool,
    path: &str,
    req: &Value,
) -> mpsc::Sender<()> {
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    registry::on_next(path, move || {
        entered.send(()).unwrap();
        let _ = held.recv();
    });
    let start = Instant::now();
    let mut is_held = false;
    while !is_held || noted(path, "timeout") == 0 {
        is_held |= reached.try_recv().is_ok();
        let _ = window(pool, req, (None, true)).await;
        assert!(start.elapsed() < Duration::from_secs(30), "no doomed build");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    release
}

#[tokio::test]
async fn order_index_doomed_key_skips_the_scan_until_ready() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    shorten(&path, Duration::ZERO);
    let release = hold_doomed(&pool, &path, &req).await;
    let (timeouts, skipped) = (noted(&path, "timeout"), noted(&path, "skipped"));
    let err = window(&pool, &req, (None, true)).await.unwrap_err();
    assert_eq!(state_of(&err), Some("building"));
    assert_eq!(noted(&path, "skipped"), skipped + 1);
    assert_eq!(noted(&path, "timeout"), timeouts, "a doomed key scanned");
    let scan = json!({"op":"seek_index","resource":"t","order":[["a","asc"]],"stride":64,"budget_ms":2000});
    let err = window(&pool, &scan, (None, true)).await.unwrap_err();
    assert_eq!(state_of(&err), Some("building"));
    assert_eq!(noted(&path, "skipped"), skipped + 2);
    drop(release);
    shorten(&path, PAGE_DEADLINE);
    settle(&pool, &path, &req, None).await;
    let page = window(&pool, &req, (None, true)).await.unwrap();
    assert_eq!(page["order_index"], "ready");
}

/// A refused key has no build left to wait for: its slow path runs again.
/// Every request times out, so the build's starter dooms it before it ends.
#[tokio::test]
async fn order_index_refused_key_scans_again() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    shorten(&path, Duration::ZERO);
    test_cap(Some(4096));
    provoke(&pool, &path, &req, "refused").await;
    test_cap(None);
    assert!(noted(&path, "timeout") > 0, "the build was never doomed");
    let skipped = noted(&path, "skipped");
    let err = window(&pool, &req, (None, true)).await.unwrap_err();
    assert_eq!(state_of(&err), Some("refused"));
    assert_eq!(
        noted(&path, "skipped"),
        skipped,
        "a refused key skipped its scan"
    );
    shorten(&path, PAGE_DEADLINE);
}
