use super::{ApiError, DataPlaneError, IntoResponse, Json, StatusCode};

pub(crate) fn map_data_plane_error(err: &DataPlaneError) -> axum::response::Response {
    let (status, code) = error_status_code(err);
    (
        status,
        Json(ApiError {
            error: code.to_string(),
            message: public_message(err),
        }),
    )
        .into_response()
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
    }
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
