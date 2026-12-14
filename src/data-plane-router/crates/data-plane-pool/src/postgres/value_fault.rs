pub(super) fn is_value_fault(code: &str) -> bool {
    code.starts_with("23") || code.starts_with("22") || code == "54000"
}

#[test]
fn only_54000_joins_value_fault_classes() {
    for code in ["22P02", "23505", "54000"] {
        assert!(is_value_fault(code), "{code} should map to conflict");
    }
    for code in ["54001", "54011", "54023", "42P01", "08006"] {
        assert!(!is_value_fault(code), "{code} should retain its mapping");
    }
}
