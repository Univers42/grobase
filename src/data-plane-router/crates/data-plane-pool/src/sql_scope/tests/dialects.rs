use super::*;

// ---- quote_ident is applied to EVERY field-bearing arm ------------------

#[test]
fn quote_ident_is_applied_to_every_arm_field() {
    // A sentinel sink that wraps idents distinctively so we can confirm the
    // lowerer routes every field through quote_ident (never raw).
    #[derive(Default)]
    struct MarkSink {
        n: usize,
    }
    impl SqlParamSink for MarkSink {
        fn bind(&mut self, _v: &Value) -> String {
            self.n += 1;
            "?".to_string()
        }
        fn quote_ident(&self, name: &str) -> DataPlaneResult<String> {
            Ok(format!("<<{name}>>"))
        }
    }
    let arms: Vec<Filter> = vec![
        cmp("f1", CmpOp::Eq, json!(1)),
        Filter::In {
            field: "f2".into(),
            values: vec![json!(1)],
        },
        Filter::Like {
            field: "f3".into(),
            pattern: json!("a"),
            ci: false,
        },
        Filter::Like {
            field: "f4".into(),
            pattern: json!("a"),
            ci: true,
        },
        Filter::Between {
            field: "f5".into(),
            low: json!(1),
            high: json!(2),
        },
        Filter::IsNull {
            field: "f6".into(),
            negate: false,
        },
    ];
    for (i, f) in arms.iter().enumerate() {
        let mut sink = MarkSink::default();
        let sql = lower_filter(f, &mut sink).unwrap().unwrap();
        let field = format!("f{}", i + 1);
        assert!(
            sql.contains(&format!("<<{field}>>")),
            "arm {i} ({sql}) must quote its field via quote_ident"
        );
    }
}

#[test]
fn quote_ident_failure_propagates_from_any_arm() {
    // A sink whose quote_ident always fails proves the `?` propagation in
    // every arm (the lowerer returns Err, never panics or emits raw).
    #[derive(Default)]
    struct FailSink;
    impl SqlParamSink for FailSink {
        fn bind(&mut self, _v: &Value) -> String {
            "?".to_string()
        }
        fn quote_ident(&self, name: &str) -> DataPlaneResult<String> {
            Err(DataPlaneError::InvalidIdentifier {
                value: name.to_string(),
            })
        }
    }
    let arms: Vec<Filter> = vec![
        cmp("a", CmpOp::Eq, json!(1)),
        Filter::In {
            field: "a".into(),
            values: vec![json!(1)],
        },
        Filter::Like {
            field: "a".into(),
            pattern: json!("x"),
            ci: true,
        },
        Filter::Between {
            field: "a".into(),
            low: json!(1),
            high: json!(2),
        },
        Filter::IsNull {
            field: "a".into(),
            negate: true,
        },
    ];
    for f in &arms {
        let mut sink = FailSink;
        assert!(
            matches!(
                lower_filter(f, &mut sink),
                Err(DataPlaneError::InvalidIdentifier { .. })
            ),
            "arm {f:?} should propagate the quote_ident error"
        );
    }
    // Even an empty In validates (quotes) its field BEFORE the empty-list
    // short-circuit, so a bad field name is still rejected — the quoted
    // ident is just discarded when the list is empty (it renders "0 = 1").
    let mut sink = FailSink;
    let empty_in = Filter::In {
        field: "a".into(),
        values: vec![],
    };
    assert!(matches!(
        lower_filter(&empty_in, &mut sink),
        Err(DataPlaneError::InvalidIdentifier { .. })
    ));
    // With a permissive sink, the empty In renders "0 = 1" and the quoted
    // field is NOT emitted.
    let mut ok_sink = TestSink::default();
    let rendered = lower_filter(&empty_in, &mut ok_sink).unwrap().unwrap();
    assert_eq!(rendered, "0 = 1");
    assert!(
        !rendered.contains("\"a\""),
        "empty In discards its quoted field"
    );
}

// ---- Determinism: same filter lowers identically twice ------------------

#[test]
fn lowering_is_deterministic_across_repeats() {
    for f in [
        cmp("a", CmpOp::Eq, json!(1)),
        Filter::Or(vec![
            cmp("a", CmpOp::Eq, json!(1)),
            cmp("b", CmpOp::Ne, json!(2)),
        ]),
        Filter::And(vec![
            Filter::Between {
                field: "n".into(),
                low: json!(1),
                high: json!(9),
            },
            Filter::In {
                field: "s".into(),
                values: vec![json!("a"), json!("b")],
            },
        ]),
    ] {
        let first = lowered(&f);
        let second = lowered(&f);
        assert_eq!(first, second, "filter {f:?} must lower identically twice");
    }
}

// ---- The @P{n} numbered sink mirrors the invariant ----------------------

#[test]
fn numbered_sink_emits_sequential_placeholders() {
    let f = Filter::And(vec![
        cmp("a", CmpOp::Eq, json!(1)),
        cmp("b", CmpOp::Ne, json!(2)),
    ]);
    let (sql, n) = lowered_numbered(&f);
    assert_eq!(sql, "[a] = @P1 AND [b] <> @P2");
    assert_eq!(n, 2);
}

#[test]
fn numbered_sink_in_clause_numbers_each_element() {
    let f = Filter::In {
        field: "x".into(),
        values: vec![json!(1), json!(2), json!(3)],
    };
    let (sql, n) = lowered_numbered(&f);
    assert_eq!(sql, "[x] IN (@P1, @P2, @P3)");
    assert_eq!(n, 3);
}

#[test]
fn numbered_sink_between_and_like_number_in_bind_order() {
    let between = Filter::Between {
        field: "a".into(),
        low: json!(1),
        high: json!(2),
    };
    assert_eq!(lowered_numbered(&between).0, "[a] BETWEEN @P1 AND @P2");
    let like = Filter::Like {
        field: "n".into(),
        pattern: json!("p%"),
        ci: true,
    };
    assert_eq!(lowered_numbered(&like).0, "LOWER([n]) LIKE LOWER(@P1)");
}

proptest! {
    /// The numbered (`@P{n}`) dialect upholds the same invariant: distinct
    /// emitted placeholders == bound params == the highest index n.
    #[test]
    fn numbered_placeholder_count_equals_param_count(f in arb_filter()) {
        let (sql, params) = lowered_numbered(&f);
        prop_assert_eq!(count_at_p(&sql), params);
    }

    /// Determinism, fuzzed: lowering any tree twice gives the same SQL and
    /// the same param count (no hidden global/ordering state).
    #[test]
    fn lowering_is_deterministic_fuzz(f in arb_filter()) {
        let a = lowered(&f);
        let b = lowered(&f);
        prop_assert_eq!(a, b);
    }

    /// No-panic + structural invariant: for any generated tree the positional
    /// (`?`) and numbered (`@P{n}`) dialects record the SAME number of params
    /// (the dialect changes only the placeholder text, not the bind count).
    #[test]
    fn both_dialects_bind_the_same_param_count(f in arb_filter()) {
        let (_, pos) = lowered(&f);
        let (_, num) = lowered_numbered(&f);
        prop_assert_eq!(pos, num);
    }
}
