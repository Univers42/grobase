use super::super::helpers::api_err;
use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use data_plane_core::DataOperationKind;
use serde::de::DeserializeOwned;

pub(crate) struct QueryBody<T>(pub T, pub usize);

#[cfg(test)]
#[path = "golden.rs"]
mod golden;

/// Measure actual body bytes including whitespace and chunked requests.
/// Keep Axum's normal rejection and content-type behavior for all operations.
#[axum::async_trait]
impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequest<S> for QueryBody<T> {
    type Rejection = Response;
    async fn from_request(req: Request, state: &S) -> Result<Self, Response> {
        let (req, size) = if data_plane_core::EngineCapabilities::sqlite().window {
            let (parts, body) = req.into_parts();
            let bytes = Bytes::from_request(Request::new(body), state)
                .await
                .map_err(IntoResponse::into_response)?;
            let size = bytes.len();
            (Request::from_parts(parts, Body::from(bytes)), size)
        } else {
            (req, 0)
        };
        let Json(request) = Json::from_request(req, state)
            .await
            .map_err(IntoResponse::into_response)?;
        Ok(Self(request, size))
    }
}

/// Caveat: the 256 KiB cap includes the mount and identity envelope,
/// so a large credential reference leaves less space for filters.
pub(crate) fn window_check(
    op: &DataOperationKind,
    size: usize,
    enabled: bool,
    transaction: bool,
) -> Result<(), Response> {
    if *op == DataOperationKind::Changes && transaction {
        return Err(api_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_changes",
            "Send changes outside a transaction",
        ));
    }
    if !matches!(op, DataOperationKind::Window | DataOperationKind::SeekIndex) {
        return Ok(());
    }
    let reason = if !enabled {
        "unknown operation window; use list"
    } else if transaction {
        "send window outside a transaction"
    } else if size > 262144 {
        "reduce the window request body to 256 KiB"
    } else {
        return Ok(());
    };
    Err(api_err(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_window",
        reason,
    ))
}
