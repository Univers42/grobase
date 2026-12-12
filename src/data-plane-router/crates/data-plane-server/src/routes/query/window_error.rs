//! A `window` / `seek_index` request the engine refuses is the caller's to fix
//! (an unindexed order, a page timeout), so it answers 422, not the generic 400.
use data_plane_core::{DataOperationKind, DataPlaneError};

pub(super) fn window_error(
    op: &DataOperationKind,
    err: &DataPlaneError,
) -> Option<axum::response::Response> {
    let (inner, order_index) = err.order_index();
    let DataPlaneError::InvalidRequest { message } = inner else {
        return None;
    };
    matches!(op, DataOperationKind::Window | DataOperationKind::SeekIndex).then(|| {
        super::super::helpers::error_body(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_window",
            message,
            order_index,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::query_emit;

    #[test]
    fn sqlite_window_error_by_operation() {
        let err = DataPlaneError::InvalidRequest {
            message: "window: write".into(),
        };
        assert!(window_error(&DataOperationKind::Update, &err).is_none());
        assert_eq!(query_emit::finalize_error(&err).status(), 400);
        let timeout = DataPlaneError::InvalidRequest {
            message: "window_page_timeout".into(),
        };
        assert_eq!(
            window_error(&DataOperationKind::Window, &timeout)
                .unwrap()
                .status(),
            422
        );
    }

    async fn body_of(err: &DataPlaneError) -> String {
        let response = window_error(&DataOperationKind::Window, err).unwrap();
        assert_eq!(response.status(), 422);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn page_timeout_body_carries_order_index_only_when_tagged() {
        let timeout = DataPlaneError::InvalidRequest {
            message: "window: window_page_timeout: x".into(),
        };
        assert_eq!(
            body_of(&timeout).await,
            r#"{"error":"invalid_window","message":"window: window_page_timeout: x"}"#
        );
        let tagged = DataPlaneError::OrderIndex {
            inner: Box::new(timeout),
            state: "building",
        };
        assert_eq!(
            body_of(&tagged).await,
            r#"{"error":"invalid_window","message":"window: window_page_timeout: x","order_index":"building"}"#
        );
    }

    /// OI27 and OI28: the client contract's deep-offset 422, with the message the
    /// sqlite engine produces (`deep_arms_tests::CAPPED`), untagged and tagged.
    #[tokio::test]
    async fn deep_offset_body_is_the_cap_with_the_vector_state() {
        let capped = DataPlaneError::InvalidRequest {
            message: "window: window_offset: request at most 1023 rows".into(),
        };
        assert_eq!(
            body_of(&capped).await,
            r#"{"error":"invalid_window","message":"window: window_offset: request at most 1023 rows"}"#
        );
        let waiting = DataPlaneError::OrderIndex {
            inner: Box::new(capped),
            state: "waiting",
        };
        assert_eq!(
            body_of(&waiting).await,
            r#"{"error":"invalid_window","message":"window: window_offset: request at most 1023 rows","order_index":"waiting"}"#
        );
    }
}
