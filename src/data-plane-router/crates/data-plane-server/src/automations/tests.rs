use super::*;

#[test]
fn exact_decimal_equals() {
    let rule = cond("price", "equals", Some(json!(12.5)));
    assert!(evaluate_condition(&json!({"price":"12.500"}), &rule));
    assert!(evaluate_condition(
        &json!({"price":"12.500000000000000001"}),
        &rule
    ));
    let num = cond("code", "equals", Some(json!(7)));
    assert!(evaluate_condition(&json!({"code":"7"}), &num));
    assert!(!evaluate_condition(&json!({"code":"007"}), &num));
    assert!(evaluate_condition(&json!({"code":"7.0"}), &num));
    let text = cond("code", "equals", Some(json!("1")));
    assert!(!evaluate_condition(&json!({"code":"01"}), &text));
}

#[test]
fn trigger_op_mapping() {
    assert!(trigger_matches("row_added", "insert"));
    assert!(trigger_matches("row_added", "upsert"));
    assert!(!trigger_matches("row_added", "update"));
    assert!(trigger_matches("row_updated", "update"));
    assert!(trigger_matches("row_updated", "upsert"));
    assert!(trigger_matches("row_deleted", "delete"));
    assert!(!trigger_matches("row_deleted", "insert"));
    assert!(!trigger_matches("nonsense", "insert"));
}

fn cond(column: &str, operator: &str, value: Option<Value>) -> Condition {
    Condition {
        column: column.into(),
        operator: operator.into(),
        value,
    }
}

#[test]
fn condition_evaluator_matches_ts_semantics() {
    let row = json!({ "status": "open", "count": 5, "note": "" });
    assert!(evaluate_condition(&row, &cond("note", "is_empty", None)));
    assert!(evaluate_condition(&row, &cond("missing", "is_empty", None)));
    assert!(evaluate_condition(
        &row,
        &cond("status", "is_not_empty", None)
    ));
    assert!(evaluate_condition(
        &row,
        &cond("status", "equals", Some(json!("open")))
    ));
    // loose equality bridges wire types (5 == "5")
    assert!(evaluate_condition(
        &row,
        &cond("count", "equals", Some(json!("5")))
    ));
    assert!(evaluate_condition(
        &row,
        &cond("count", "greater_than", Some(json!(3)))
    ));
    assert!(!evaluate_condition(
        &row,
        &cond("count", "less_than", Some(json!(3)))
    ));
    assert!(evaluate_condition(
        &row,
        &cond("status", "contains", Some(json!("PE")))
    ));
    assert!(!evaluate_condition(
        &row,
        &cond("status", "not_equals", Some(json!("open")))
    ));
    // unknown operator → false
    assert!(!evaluate_condition(&row, &cond("status", "bogus", None)));
}
