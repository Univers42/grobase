pub(super) fn classify(code: &str, detail: &str) -> Option<data_plane_core::DataPlaneError> {
    (code == "42501").then(|| crate::permission_denied("postgres", 42501, detail))
}

#[test]
fn postgres_permission_codes() {
    assert!(matches!(
        classify("42501", "denied"),
        Some(data_plane_core::DataPlaneError::PermissionDenied {
            engine: "postgres",
            code: 42501
        })
    ));
    for code in ["28P01", "42502", "42P01"] {
        assert!(classify(code, "42501 denied").is_none());
    }
}
