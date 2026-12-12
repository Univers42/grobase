use super::*;
use serde_json::json;

#[test]
fn project_rows_keeps_only_requested_columns() {
    let mut rows = vec![
        json!({"id": 1, "title": "a", "secret": "x"}),
        json!({"id": 2, "title": "b", "secret": "y"}),
    ];
    DataOperation::project_rows(&Some(vec!["id".into(), "title".into()]), &mut rows);
    assert_eq!(rows[0], json!({"id": 1, "title": "a"}));
    assert_eq!(rows[1], json!({"id": 2, "title": "b"}));
}

#[test]
fn project_rows_noop_when_absent_or_empty() {
    let original = vec![json!({"id": 1, "x": 2})];
    let mut rows = original.clone();
    DataOperation::project_rows(&None, &mut rows);
    assert_eq!(rows, original);
    DataOperation::project_rows(&Some(vec![]), &mut rows);
    assert_eq!(rows, original, "empty projection means full rows, not none");
    // Unknown columns simply project to empty objects (no error).
    DataOperation::project_rows(&Some(vec!["nope".into()]), &mut rows);
    assert_eq!(rows, vec![json!({})]);
}

#[test]
fn fields_is_wire_optional() {
    let op: DataOperation = serde_json::from_value(json!({"op": "list", "resource": "t"})).unwrap();
    assert!(op.fields.is_none(), "absent fields deserializes to None");
    let op: DataOperation =
        serde_json::from_value(json!({"op": "list", "resource": "t", "fields": ["id"]})).unwrap();
    assert_eq!(op.fields.as_deref(), Some(["id".to_string()].as_slice()));
}
