use super::*;

// ---- Like: case-insensitive both ways, value types ----------------------

#[test]
fn like_case_sensitive_and_insensitive_shapes() {
    let cs = Filter::Like {
        field: "n".into(),
        pattern: json!("a%"),
        ci: false,
    };
    let ci = Filter::Like {
        field: "n".into(),
        pattern: json!("a%"),
        ci: true,
    };
    assert_eq!(lowered(&cs).0, "\"n\" LIKE ?");
    assert_eq!(lowered(&ci).0, "LOWER(\"n\") LIKE LOWER(?)");
    assert_eq!(lowered(&cs).1, 1);
    assert_eq!(lowered(&ci).1, 1);
}

#[test]
fn like_binds_any_pattern_value_type() {
    // The lowerer never inspects the pattern's JSON shape — it always binds
    // exactly one param, even for a non-string pattern.
    for pat in [json!("x%"), json!(""), json!(42), Value::Null, json!(["a"])] {
        for ci in [false, true] {
            let f = Filter::Like {
                field: "f".into(),
                pattern: pat.clone(),
                ci,
            };
            let (sql, n) = lowered(&f);
            assert_eq!(n, 1, "pattern {pat} ci {ci}");
            assert_eq!(sql.matches('?').count(), 1);
        }
    }
}

// ---- Between: shape, value types, low==high -----------------------------

#[test]
fn between_binds_low_then_high_in_order() {
    let f = Filter::Between {
        field: "age".into(),
        low: json!(18),
        high: json!(65),
    };
    let (sql, n) = lowered(&f);
    assert_eq!(sql, "\"age\" BETWEEN ? AND ?");
    assert_eq!(n, 2);
    let mut sink = TestSink::default();
    lower_filter(&f, &mut sink).unwrap();
    assert_eq!(sink.params, vec![json!(18), json!(65)]);
}

#[test]
fn between_over_value_types_always_binds_two() {
    for (lo, hi) in [
        (Value::Null, Value::Null),
        (json!(0.0), json!(1.0e9)),
        (json!("a"), json!("z")),
        (json!(i64::MIN), json!(i64::MAX)),
        (json!([1]), json!({ "k": 2 })),
        (json!(5), json!(5)), // low == high is still two params
    ] {
        let f = Filter::Between {
            field: "x".into(),
            low: lo.clone(),
            high: hi.clone(),
        };
        let (sql, n) = lowered(&f);
        assert_eq!(n, 2, "between {lo}..{hi}");
        assert_eq!(sql.matches('?').count(), 2);
    }
}

// ---- IsNull both directions, binds nothing ------------------------------

#[test]
fn is_null_both_directions_bind_no_params() {
    let yes = Filter::IsNull {
        field: "a".into(),
        negate: false,
    };
    let no = Filter::IsNull {
        field: "a".into(),
        negate: true,
    };
    assert_eq!(lowered(&yes), ("\"a\" IS NULL".to_string(), 0));
    assert_eq!(lowered(&no), ("\"a\" IS NOT NULL".to_string(), 0));
}

// ---- Not: single, double, over each leaf --------------------------------

#[test]
fn not_wraps_inner_and_preserves_param_count() {
    let inner = cmp("a", CmpOp::Eq, json!(1));
    let f = Filter::Not(Box::new(inner));
    assert_eq!(lowered(&f), ("NOT (\"a\" = ?)".to_string(), 1));
}

#[test]
fn double_not_nests_twice() {
    let f = Filter::Not(Box::new(Filter::Not(Box::new(cmp(
        "a",
        CmpOp::Gt,
        json!(0),
    )))));
    assert_eq!(lowered(&f), ("NOT (NOT (\"a\" > ?))".to_string(), 1));
}

#[test]
fn not_over_in_empty_wraps_the_false_constant() {
    // Not's map only fires on Some; In([]) is Some("0 = 1").
    let f = Filter::Not(Box::new(Filter::In {
        field: "a".into(),
        values: vec![],
    }));
    assert_eq!(lowered(&f), ("NOT (0 = 1)".to_string(), 0));
}

#[test]
fn not_of_empty_and_is_none_so_yields_empty_string() {
    // And([]) lowers to None; Not maps over None → None → "".
    let f = Filter::Not(Box::new(Filter::And(vec![])));
    assert_eq!(lowered(&f), (String::new(), 0));
}

// ---- And / Or: empty, singleton, many, nested-empty pruning -------------

#[test]
fn and_empty_is_none_or_empty_is_false_constant() {
    assert_eq!(lowered(&Filter::And(vec![])), (String::new(), 0));
    assert_eq!(lowered(&Filter::Or(vec![])), ("0 = 1".to_string(), 0));
}

#[test]
fn and_drops_none_children_keeps_real_ones() {
    // An inner And([]) contributes None and is skipped, not joined as empty.
    let f = Filter::And(vec![
        Filter::And(vec![]),
        cmp("a", CmpOp::Eq, json!(1)),
        Filter::And(vec![]),
        cmp("b", CmpOp::Ne, json!(2)),
    ]);
    let (sql, n) = lowered(&f);
    assert_eq!(sql, "\"a\" = ? AND \"b\" <> ?");
    assert_eq!(n, 2);
}

#[test]
fn and_of_only_none_children_is_none() {
    let f = Filter::And(vec![Filter::And(vec![]), Filter::And(vec![])]);
    assert_eq!(lowered(&f), (String::new(), 0));
}

#[test]
fn or_parenthesizes_each_branch() {
    let f = Filter::Or(vec![
        cmp("a", CmpOp::Eq, json!(1)),
        cmp("b", CmpOp::Lt, json!(2)),
        cmp("c", CmpOp::Gte, json!(3)),
    ]);
    let (sql, n) = lowered(&f);
    assert_eq!(sql, "(\"a\" = ?) OR (\"b\" < ?) OR (\"c\" >= ?)");
    assert_eq!(n, 3);
}

#[test]
fn or_skips_none_children_then_falls_to_false_if_all_none() {
    // Or over children that lower to None (And([])) → no branches → "0 = 1".
    let f = Filter::Or(vec![Filter::And(vec![]), Filter::And(vec![])]);
    assert_eq!(lowered(&f), ("0 = 1".to_string(), 0));
}

#[test]
fn or_single_real_branch_among_none_keeps_just_it() {
    let f = Filter::Or(vec![Filter::And(vec![]), cmp("a", CmpOp::Eq, json!(1))]);
    assert_eq!(lowered(&f), ("(\"a\" = ?)".to_string(), 1));
}

// ---- Deep nesting: stress recursion + param numbering -------------------

#[test]
fn deeply_nested_mixed_tree_keeps_placeholders_balanced() {
    let f = Filter::And(vec![
        cmp("a", CmpOp::Eq, json!(1)),
        Filter::Or(vec![
            cmp("b", CmpOp::Lt, json!(2)),
            Filter::Not(Box::new(Filter::Between {
                field: "c".into(),
                low: json!(3),
                high: json!(4),
            })),
            Filter::In {
                field: "d".into(),
                values: vec![json!(5), json!(6), json!(7)],
            },
        ]),
        Filter::Like {
            field: "e".into(),
            pattern: json!("x%"),
            ci: true,
        },
    ]);
    let (sql, n) = lowered(&f);
    // 1 (a) + 1 (b) + 2 (between) + 3 (in) + 1 (like) = 8.
    assert_eq!(n, 8);
    assert_eq!(sql.matches('?').count(), 8);
}

#[test]
fn left_leaning_not_chain_does_not_panic() {
    // 64-deep Not chain over a single Cmp — recursion must not overflow on
    // the kind of tree the parser's recursion limit permits.
    let mut f = cmp("a", CmpOp::Eq, json!(1));
    for _ in 0..64 {
        f = Filter::Not(Box::new(f));
    }
    let (sql, n) = lowered(&f);
    assert_eq!(n, 1);
    assert_eq!(sql.matches("NOT (").count(), 64);
}
