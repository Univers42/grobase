use super::*;

// ---- strip_reserved_top_level: borrow vs. clone, nesting ----------------

#[test]
fn strip_reserved_borrows_when_no_reserved_key_present() {
    let v = json!({ "name": "a", "age": 1 });
    let out = strip_reserved_top_level(&v, &["owner_id", "tenant_id"]);
    assert!(matches!(out, Cow::Borrowed(_)), "no reserved key → borrow");
    assert_eq!(&*out, &v);
}

#[test]
fn strip_reserved_removes_only_top_level_reserved_keys() {
    let v = json!({ "owner_id": "x", "tenant_id": "y", "name": "keep" });
    let out = strip_reserved_top_level(&v, &["owner_id", "tenant_id"]);
    assert!(matches!(out, Cow::Owned(_)), "a reserved key → clone");
    assert_eq!(&*out, &json!({ "name": "keep" }));
}

#[test]
fn strip_reserved_leaves_nested_reserved_keys_untouched() {
    // Only TOP-level keys are stripped; a nested owner_id stays.
    let v = json!({ "owner_id": "x", "meta": { "owner_id": "nested" } });
    let out = strip_reserved_top_level(&v, &["owner_id"]);
    assert_eq!(&*out, &json!({ "meta": { "owner_id": "nested" } }));
}

#[test]
fn strip_reserved_on_non_object_borrows_unchanged() {
    for v in [json!([1, 2]), json!("s"), json!(7), Value::Null] {
        let out = strip_reserved_top_level(&v, &["owner_id"]);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, &v);
    }
}

#[test]
fn strip_reserved_empty_reserved_list_is_a_noop_borrow() {
    let v = json!({ "owner_id": "x" });
    let out = strip_reserved_top_level(&v, &[]);
    assert!(matches!(out, Cow::Borrowed(_)));
    assert_eq!(&*out, &v);
}

// ---- guard_constraining_filter: refuses full-table mutations ------------

#[test]
fn guard_refuses_none_and_tautologies() {
    let reserved = ["owner_id", "tenant_id"];
    let unconstrained = [
        None,
        Some(json!({})),
        Some(json!({ "$and": [] })),
        Some(json!({ "$not": { "$or": [] } })),
        Some(json!({ "owner_id": "x" })), // empty after strip
        Some(json!({ "owner_id": "x", "tenant_id": "y" })),
    ];
    for f in unconstrained {
        let err = guard_constraining_filter(f.as_ref(), &reserved).unwrap_err();
        assert!(
            matches!(err, DataPlaneError::InvalidRequest { .. }),
            "{f:?} → {err:?}"
        );
    }
}

#[test]
fn guard_accepts_a_constraining_filter() {
    let reserved = ["owner_id"];
    for f in [
        json!({ "id": 1 }),
        json!({ "age": { "$gte": 18 } }),
        json!({ "owner_id": "x", "name": "real" }), // survives the strip
        json!({ "$or": [] }),                       // matches nothing, but constrains
    ] {
        assert!(
            guard_constraining_filter(Some(&f), &reserved).is_ok(),
            "filter {f} should be accepted"
        );
    }
}

#[test]
fn guard_propagates_parse_errors() {
    // A malformed filter (unknown operator) is a parse error, not a silent
    // full-table pass.
    let err = guard_constraining_filter(Some(&json!({ "a": { "$drop": 1 } })), &[]).unwrap_err();
    assert!(
        matches!(err, DataPlaneError::InvalidRequest { .. }),
        "{err:?}"
    );
}

// ---- Cmp × every CmpOp × every value type -------------------------------

#[test]
fn cmp_every_op_emits_correct_symbol_and_one_param() {
    for op in ALL_OPS {
        let (sql, n) = lowered(&cmp("c", op, json!(1)));
        assert_eq!(sql, format!("\"c\" {} ?", cmp_op_sql(op)), "op {op:?}");
        assert_eq!(n, 1, "op {op:?} binds exactly one param");
    }
}

#[test]
fn cmp_op_sql_is_total_and_distinct() {
    let mut seen = std::collections::HashSet::new();
    for op in ALL_OPS {
        let sym = cmp_op_sql(op);
        assert!(!sym.is_empty());
        assert!(seen.insert(sym), "duplicate symbol for {op:?}");
    }
    assert_eq!(seen.len(), 6, "all six operators map to a distinct token");
}

#[test]
fn cmp_eq_over_every_value_type_binds_exactly_one_param() {
    for v in value_menu() {
        let (sql, n) = lowered(&cmp("col", CmpOp::Eq, v.clone()));
        assert_eq!(sql, "\"col\" = ?", "value {v}");
        assert_eq!(n, 1, "value {v} must bind exactly one param");
    }
}

#[test]
fn cmp_records_the_exact_value_object_unchanged() {
    for v in value_menu() {
        let mut sink = TestSink::default();
        lower_filter(&cmp("c", CmpOp::Ne, v.clone()), &mut sink).unwrap();
        assert_eq!(sink.params, vec![v.clone()], "round-trip {v}");
    }
}

// ---- In: empty / 1 / many, value types ----------------------------------

#[test]
fn in_empty_renders_false_constant_and_binds_nothing() {
    let f = Filter::In {
        field: "a".into(),
        values: vec![],
    };
    let (sql, n) = lowered(&f);
    assert_eq!(sql, "0 = 1");
    assert_eq!(n, 0, "an empty IN binds no params");
}

#[test]
fn in_single_value_has_one_placeholder() {
    let f = Filter::In {
        field: "a".into(),
        values: vec![json!("x")],
    };
    let (sql, n) = lowered(&f);
    assert_eq!(sql, "\"a\" IN (?)");
    assert_eq!(n, 1);
}

#[test]
fn in_many_values_placeholder_count_matches_list_len() {
    for len in [2usize, 3, 7, 50, 1000] {
        let values: Vec<Value> = (0..len).map(|i| json!(i as i64)).collect();
        let f = Filter::In {
            field: "a".into(),
            values,
        };
        let (sql, n) = lowered(&f);
        assert_eq!(n, len, "len {len}");
        assert_eq!(sql.matches('?').count(), len, "len {len}");
        assert!(sql.starts_with("\"a\" IN ("));
    }
}

#[test]
fn in_mixed_value_types_each_bind_one_placeholder() {
    let values = value_menu();
    let len = values.len();
    let f = Filter::In {
        field: "mix".into(),
        values: values.clone(),
    };
    let (sql, n) = lowered(&f);
    assert_eq!(n, len);
    assert_eq!(sql.matches('?').count(), len);
    // bind preserves order & identity
    let mut sink = TestSink::default();
    lower_filter(&f, &mut sink).unwrap();
    assert_eq!(sink.params, values);
}
