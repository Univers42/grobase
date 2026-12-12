//! OI12 on errors: a page timeout or a busy router says what the vector is
//! doing, and is the plain error whenever the switch is off.
use super::super::{shorten, PAGE_DEADLINE};
use super::harness::{file, pool, request, settle, window};
use super::registry;
use super::tests::MIXED;
use super::{failed, Served};
use data_plane_core::DataPlaneError;
use serde_json::json;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn state_of(err: &DataPlaneError) -> Option<&'static str> {
    assert!(err.to_string().contains("window_page_timeout"), "{err}");
    err.order_index().1
}

#[test]
fn order_index_failed_tags_only_retried_errors() {
    let busy = failed(DataPlaneError::WindowBusy, &Served::state("waiting"));
    assert_eq!(busy.order_index().1, Some("waiting"));
    assert!(matches!(busy.order_index().0, DataPlaneError::WindowBusy));
    let off = failed(DataPlaneError::WindowBusy, &Served::default());
    assert!(matches!(off, DataPlaneError::WindowBusy));
    let other = DataPlaneError::InvalidRequest {
        message: "window_limit".into(),
    };
    assert_eq!(failed(other, &Served::state("ready")).order_index().1, None);
    let deep = DataPlaneError::InvalidRequest {
        message: "window: window_offset: request at most 1023 rows".into(),
    };
    let deep = failed(deep, &Served::state("waiting"));
    assert_eq!(deep.order_index().1, Some("waiting"));
}

/// Every read of this file times out, so the build is the only thing that
/// can make progress; it is held until the test lets it go.
#[tokio::test]
async fn order_index_timeout_carries_state() {
    let path = file(MIXED);
    let pool = pool(&path);
    let req = request(json!([["a", "asc"]]));
    shorten(&path, Duration::ZERO);
    let off = window(&pool, &req, (None, false)).await.unwrap_err();
    assert_eq!(state_of(&off), None);
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    registry::on_next(&path, move || {
        entered.send(()).unwrap();
        let _ = held.recv();
    });
    let start = Instant::now();
    while reached.try_recv().is_err() {
        let err = window(&pool, &req, (None, true)).await.unwrap_err();
        let state = state_of(&err).unwrap();
        assert!(["building", "waiting"].contains(&state), "{state}");
        assert!(start.elapsed() < Duration::from_secs(30), "no build");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let err = window(&pool, &req, (None, true)).await.unwrap_err();
    assert_eq!(state_of(&err), Some("building"));
    release.send(()).unwrap();
    shorten(&path, PAGE_DEADLINE);
    settle(&pool, &path, &req, None).await;
}
