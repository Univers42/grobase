//! OI26, OI28, OI29 and OI37: a deep offset the vector does not answer is the
//! window cap's 422, tagged with the vector's state when the switch is on,
//! and never reaches a slow-path read (`deep_reads` stays 0 in every arm).
use super::super::super::readers::ReaderPool;
use super::super::query::offset_cap;
use super::super::{deep_reads, shorten, PAGE_DEADLINE};
use super::doomed_tests::hold_doomed;
use super::fallback_tests::{existing_pool, lock_next_hit};
use super::harness::{file, pool, provoke, request, settle, window};
use super::registry;
use super::test_cap;
use super::tests::MIXED;
use super::{failed, Served};
use data_plane_core::DataPlaneError;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const CAPPED: &str = "invalid request: window: window_offset: request at most 1023 rows";

fn deep(req: &Value) -> Value {
    let mut deep = req.clone();
    deep["offset"] = json!(6_000);
    deep
}

/// The deep request's OI12 state, after checking it got the cap's exact error.
async fn refused(pool: &ReaderPool, req: &Value, indexed: bool) -> Option<&'static str> {
    let err = window(pool, &deep(req), (None, indexed)).await.unwrap_err();
    let (inner, state) = err.order_index();
    assert!(
        matches!(inner, DataPlaneError::InvalidRequest { .. }),
        "{err:?}"
    );
    assert_eq!(inner.to_string(), CAPPED);
    assert_eq!(deep_reads(), 0, "a deep offset reached read_page");
    state
}

fn noted(path: &str, what: &str) -> usize {
    registry::outcomes(path)
        .iter()
        .filter(|at| **at == what)
        .count()
}

/// OI29: switch off, a cursor, or an order the slow path serves cheaply
/// keep today's plain 422 even on a ready key.
#[tokio::test]
async fn order_index_deep_offset_untagged_arms() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    assert_eq!(refused(&pool, &req, false).await, None);
    let page = window(&pool, &req, (None, true)).await.unwrap();
    let mut cursor = req.clone();
    cursor["after"] = page["last_key"].clone();
    assert_eq!(refused(&pool, &cursor, true).await, None);
    assert_eq!(refused(&pool, &request(json!([])), true).await, None);
}

/// OI37: a deep request on an absent key starts the build it needs, so a
/// client that comes back with the same request is served once it is ready.
#[tokio::test]
async fn order_index_deep_offset_absent_key_starts_a_build() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = deep(&request(json!([["a", "asc"]])));
    let start = Instant::now();
    loop {
        match window(&pool, &req, (None, true)).await {
            Ok(page) => break assert_eq!(page["order_index"], "ready"),
            Err(err) => {
                assert_eq!(err.order_index().0.to_string(), CAPPED);
                let state = err.order_index().1.unwrap();
                assert!(["building", "waiting"].contains(&state), "{state}");
            }
        }
        assert!(start.elapsed() < Duration::from_secs(30), "never ready");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(noted(&path, "hit") > 0);
    assert_eq!(deep_reads(), 0);
}

#[tokio::test]
async fn order_index_deep_offset_while_building() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    registry::on_next(&path, move || {
        entered.send(()).unwrap();
        let _ = held.recv();
    });
    let start = Instant::now();
    while reached.try_recv().is_err() {
        window(&pool, &req, (None, true)).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(30), "no build");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(refused(&pool, &req, true).await, Some("building"));
    release.send(()).unwrap();
    settle(&pool, &path, &req, None).await;
}

#[tokio::test]
async fn order_index_deep_offset_refused_key() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    test_cap(Some(4096));
    provoke(&pool, &path, &req, "refused").await;
    assert_eq!(refused(&pool, &req, true).await, Some("refused"));
    test_cap(None);
}

/// OI26: a stale, an errored and a writer-locked hit all fall back to the
/// guard, not to the slow path's OFFSET.
#[tokio::test]
async fn order_index_deep_offset_failed_hits() {
    let path = file(MIXED);
    let pool = pool(&path);
    let mut req = request(json!([["a", "asc"]]));
    req["limit"] = json!(512);
    settle(&pool, &path, &req, None).await;
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("UPDATE t SET a=-5 WHERE id=5000")
        .unwrap();
    let dropped = noted(&path, "dropped");
    assert_eq!(refused(&pool, &req, true).await, Some("waiting"));
    assert_eq!(noted(&path, "dropped"), dropped + 1, "stale");
    settle(&pool, &path, &req, None).await;
    let hooked = path.clone();
    registry::on_next(&path, move || shorten(&hooked, Duration::ZERO));
    let dropped = noted(&path, "dropped");
    assert_eq!(refused(&pool, &req, true).await, Some("waiting"));
    assert_eq!(noted(&path, "dropped"), dropped + 1, "errored");
    shorten(&path, PAGE_DEADLINE);
}

#[tokio::test]
async fn order_index_deep_offset_locked_hit() {
    let path = file(MIXED);
    let pool = existing_pool(&path);
    let req = request(json!([["a", "asc"]]));
    settle(&pool, &path, &req, None).await;
    let commit = lock_next_hit(&path);
    let locked = noted(&path, "locked");
    assert_eq!(refused(&pool, &req, true).await, Some("waiting"));
    let handle = commit.lock().unwrap().take().expect("hook ran");
    handle.join().unwrap().unwrap();
    assert_eq!(noted(&path, "locked"), locked + 1);
}

/// A doomed key skips the scan for its own window; a deep request has no
/// scan to skip and gets the cap's 422 instead of the timeout.
#[tokio::test]
async fn order_index_deep_offset_on_doomed_key() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    shorten(&path, Duration::ZERO);
    let release = hold_doomed(&pool, &path, &req).await;
    let skipped = noted(&path, "skipped");
    assert_eq!(refused(&pool, &req, true).await, Some("building"));
    assert_eq!(noted(&path, "skipped"), skipped);
    drop(release);
    shorten(&path, PAGE_DEADLINE);
    settle(&pool, &path, &req, None).await;
}

/// OI28: the tagged cap error leaves the build alone; only a timeout dooms.
#[test]
fn order_index_deep_offset_does_not_doom() {
    let build = registry::unclaimed([0xD0; 32], &Arc::from("deep-doom"));
    let err = failed(offset_cap(), &Served::building(Arc::clone(&build)));
    assert_eq!(err.order_index().1, Some("building"));
    assert_eq!(err.order_index().0.to_string(), CAPPED);
    assert!(!build.is_doomed());
}
