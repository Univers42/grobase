use super::*;

#[tokio::test]
async fn permission_denied_returns_pb_forbidden() {
    let err = data_plane_pool::permission_denied("mysql", 1142, "'bob'@'%' denied on dbo.secret");
    let response = map_engine_error(&err);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"status":403,"message":err.to_string(),"data":{}})
    );
}
