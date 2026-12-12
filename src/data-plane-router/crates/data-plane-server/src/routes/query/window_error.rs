//! A `window` / `seek_index` request the engine refuses is the caller's to fix
//! (an unindexed order, a page timeout), so it answers 422, not the generic 400.
use data_plane_core::{DataOperationKind, DataPlaneError};

pub(super) fn window_error(
    op: &DataOperationKind,
    err: &DataPlaneError,
) -> Option<axum::response::Response> {
    let DataPlaneError::InvalidRequest { message } = err else {
        return None;
    };
    matches!(op, DataOperationKind::Window | DataOperationKind::SeekIndex).then(|| {
        super::super::helpers::api_err(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_window",
            message,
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
}
