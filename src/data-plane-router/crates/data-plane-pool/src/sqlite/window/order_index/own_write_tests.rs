//! OI18 and HT23: a commit by the router's own writer thread retires the
//! vector, and scrolling alone never does.
use super::super::super::adapter::tests::{adapter, identity, mount};
use super::harness::{both, file, pool, request, settle, traverse, truth};
use super::registry;
use super::tests::MIXED;
use data_plane_core::EngineAdapter;
use serde_json::json;

fn dropped(path: &str) -> usize {
    registry::outcomes(path)
        .iter()
        .filter(|what| **what == "dropped")
        .count()
}

#[tokio::test]
async fn order_index_own_write() {
    let path = file(MIXED);
    let mounted = adapter()
        .open_pool(mount(&format!("sqlite://{path}")))
        .await
        .unwrap();
    let pool = pool(&path);
    let order = json!([["a", "asc"]]);
    let mut req = request(order.clone());
    settle(&pool, &path, &req, None).await;
    // The table has owner_id, so the writer only touches the caller's rows.
    let mut me = identity();
    me.user_id = Some("me".into());
    let edit = json!({"op":"update","resource":"t","filter":{"id":2},"data":{"a":"inside"}});
    let wrote = mounted
        .execute(serde_json::from_value(edit).unwrap(), me)
        .await
        .unwrap();
    assert_eq!(wrote.affected_rows, 1);
    req["offset"] = json!(1000);
    both(&pool, &req, None).await;
    assert_eq!(dropped(&path), 1);
    settle(&pool, &path, &request(order.clone()), None).await;
    assert_eq!(
        traverse(&pool, &order, false).await,
        truth(&path, "a,rowid")
    );
    assert_eq!(traverse(&pool, &order, true).await, truth(&path, "a,rowid"));
    assert_eq!(dropped(&path), 1, "scrolling retired a vector");
    mounted.close().await.unwrap();
}
