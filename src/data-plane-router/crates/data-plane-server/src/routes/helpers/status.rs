use super::{ApiError, DataPlaneError, IntoResponse, Json, StatusCode};

pub(crate) fn map_data_plane_error(err: &DataPlaneError) -> axum::response::Response {
    let (inner, order_index) = err.order_index();
    let (status, code) = error_status_code(inner);
    error_body(status, code, &public_message(inner), order_index)
}

/// OI12: an error from a request the order index applies to also says what the
/// index is doing, so a client can tell "wait for the build" from "narrow it".
#[derive(serde::Serialize)]
struct WithOrderIndex {
    #[serde(flatten)]
    error: ApiError,
    order_index: &'static str,
}

/// The `{error, message}` body, plus a top-level `order_index` only when a state
/// is given — without one the bytes are exactly today's.
pub(crate) fn error_body(
    status: StatusCode,
    code: &str,
    message: &str,
    order_index: Option<&'static str>,
) -> axum::response::Response {
    let error = ApiError {
        error: code.to_string(),
        message: message.to_string(),
    };
    match order_index {
        None => (status, Json(error)).into_response(),
        Some(order_index) => (status, Json(WithOrderIndex { error, order_index })).into_response(),
    }
}

/// The message a caller may see for `err`. A `Backend` (502) failure carries
/// transport/pool detail — hosts, DSN fragments, upstream URLs — so the caller
/// gets a fixed sentence and the detail goes to the server log (M-1). Every
/// caller-actionable class (conflict, invalid request, not found, …) keeps its text.
fn public_message(err: &DataPlaneError) -> String {
    if let DataPlaneError::Backend { .. } = err {
        tracing::warn!(error = %err, "data-plane backend error (detail withheld from the response)");
        return "the data backend failed to process the request".to_string();
    }
    err.to_string()
}

/// The HTTP (status, error-code) a `DataPlaneError` variant maps to. Split out of
/// `map_data_plane_error` so the response-build tail stays small; this is the
/// irreducible exhaustive variant→status table, every arm load-bearing.
// ponytail: exhaustive error→status match — data table, one arm per DataPlaneError variant
pub(super) fn error_status_code(err: &DataPlaneError) -> (StatusCode, &'static str) {
    match err {
        DataPlaneError::WindowBusy => (StatusCode::TOO_MANY_REQUESTS, "window_busy"),
        DataPlaneError::NotImplemented { .. } => (StatusCode::NOT_IMPLEMENTED, "not_implemented"),
        // G6: an (engine, op) the engine cannot serve is a *semantically*
        // invalid request — the body is well-formed but the capability is
        // unavailable — so 422 Unprocessable Entity, distinct from a malformed
        // request (400). Only this variant flips; InvalidRequest/Identifier
        // stay 400.
        DataPlaneError::UnsupportedCapability { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_capability")
        }
        // Phase 4: the engine CAN serve the op, but the tenant's package tier
        // excludes it — an authorization decision (403), not a 422. The client
        // must upgrade the package, not fix the request.
        DataPlaneError::CapabilityGated { .. } => (StatusCode::FORBIDDEN, "capability_gated"),
        DataPlaneError::PermissionDenied { .. } => (StatusCode::FORBIDDEN, "permission_denied"),
        DataPlaneError::InvalidIdentifier { .. } => (StatusCode::BAD_REQUEST, "invalid_identifier"),
        DataPlaneError::InvalidRequest { .. } => (StatusCode::BAD_REQUEST, "invalid_request"),
        DataPlaneError::MountNotFound { .. } => (StatusCode::NOT_FOUND, "mount_not_found"),
        DataPlaneError::TransactionNotFound { .. } => {
            (StatusCode::NOT_FOUND, "transaction_not_found")
        }
        DataPlaneError::CredentialUnavailable { .. } => {
            (StatusCode::BAD_GATEWAY, "credential_unavailable")
        }
        // A configured provider was reached but failed (transport/non-2xx/missing
        // field). Mirror CredentialUnavailable's status (502) — an upstream
        // credential source we depend on did not deliver, so it is a gateway
        // failure, not a client (422) error.
        DataPlaneError::CredentialProviderFailed { .. } => {
            (StatusCode::BAD_GATEWAY, "credential_provider_failed")
        }
        DataPlaneError::MountUnreachable { .. } => {
            (StatusCode::SERVICE_UNAVAILABLE, "mount_unreachable")
        }
        DataPlaneError::Backend { .. } => (StatusCode::BAD_GATEWAY, "backend_error"),
        DataPlaneError::Conflict { .. } => (StatusCode::CONFLICT, "conflict"),
        DataPlaneError::OrderIndex { inner, .. } => error_status_code(inner),
    }
}

#[cfg(test)]
async fn body_text(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn permission_denied_status() {
    let err = data_plane_pool::permission_denied("sqlserver", 229, "denied");
    assert_eq!(
        error_status_code(&err),
        (StatusCode::FORBIDDEN, "permission_denied")
    );
}

#[tokio::test]
async fn permission_denied_hides_engine_detail() {
    let err =
        data_plane_pool::permission_denied("sqlserver", 229, "'bob'@'%' denied on dbo.secret");
    let body = body_text(map_data_plane_error(&err)).await;
    assert!(!body.contains("bob") && !body.contains("dbo.secret"));
    assert_eq!(
        body,
        r#"{"error":"permission_denied","message":"the database login lacks a privilege for this table or row (sqlserver 229)"}"#
    );
}

#[tokio::test]
async fn window_busy_body_carries_order_index_only_when_tagged() {
    let plain = map_data_plane_error(&DataPlaneError::WindowBusy);
    assert_eq!(plain.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body_text(plain).await,
        r#"{"error":"window_busy","message":"SQLite window timed out waiting for heavy query capacity. Please retry later."}"#
    );
    let tagged = map_data_plane_error(&DataPlaneError::OrderIndex {
        inner: Box::new(DataPlaneError::WindowBusy),
        state: "waiting",
    });
    assert_eq!(tagged.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body_text(tagged).await,
        r#"{"error":"window_busy","message":"SQLite window timed out waiting for heavy query capacity. Please retry later.","order_index":"waiting"}"#
    );
}

#[test]
fn window_busy_is_retryable() {
    let err = DataPlaneError::WindowBusy;
    assert_eq!(
        error_status_code(&err),
        (StatusCode::TOO_MANY_REQUESTS, "window_busy")
    );
    assert!(err.to_string().contains("retry later"));
}
