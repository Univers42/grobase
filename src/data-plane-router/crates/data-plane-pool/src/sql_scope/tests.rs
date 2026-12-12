use super::*;
use proptest::prelude::*;
use serde_json::json;

/// A positional-`?` sink that records bound values — mirrors the
/// sqlite/mysql binding. The placeholder/param invariant holds identically
/// for the `@Pn` dialect: `bind` is the only parameter source either way.
#[derive(Default)]
struct TestSink {
    params: Vec<Value>,
}
impl SqlParamSink for TestSink {
    fn bind(&mut self, value: &Value) -> String {
        self.params.push(value.clone());
        "?".to_string()
    }
    fn quote_ident(&self, name: &str) -> DataPlaneResult<String> {
        Ok(format!("\"{name}\""))
    }
}

fn cmp(field: &str, op: CmpOp, value: Value) -> Filter {
    Filter::Cmp {
        field: field.into(),
        op,
        value,
    }
}

fn lowered(f: &Filter) -> (String, usize) {
    let mut sink = TestSink::default();
    let sql = lower_filter(f, &mut sink).unwrap().unwrap_or_default();
    (sql, sink.params.len())
}

#[test]
fn each_arm_lowers_to_expected_sql_with_balanced_placeholders() {
    let cases: Vec<(Filter, &str)> = vec![
        (cmp("a", CmpOp::Eq, json!(1)), "\"a\" = ?"),
        (cmp("a", CmpOp::Ne, json!(1)), "\"a\" <> ?"),
        (cmp("a", CmpOp::Gte, json!(1)), "\"a\" >= ?"),
        (
            Filter::In {
                field: "a".into(),
                values: vec![json!(1), json!(2)],
            },
            "\"a\" IN (?, ?)",
        ),
        (
            Filter::In {
                field: "a".into(),
                values: vec![],
            },
            "0 = 1",
        ),
        (
            Filter::Like {
                field: "a".into(),
                pattern: json!("x%"),
                ci: false,
            },
            "\"a\" LIKE ?",
        ),
        (
            Filter::Like {
                field: "a".into(),
                pattern: json!("x%"),
                ci: true,
            },
            "LOWER(\"a\") LIKE LOWER(?)",
        ),
        (
            Filter::Between {
                field: "a".into(),
                low: json!(1),
                high: json!(9),
            },
            "\"a\" BETWEEN ? AND ?",
        ),
        (
            Filter::IsNull {
                field: "a".into(),
                negate: false,
            },
            "\"a\" IS NULL",
        ),
        (
            Filter::IsNull {
                field: "a".into(),
                negate: true,
            },
            "\"a\" IS NOT NULL",
        ),
        (
            Filter::Not(Box::new(cmp("a", CmpOp::Eq, json!(1)))),
            "NOT (\"a\" = ?)",
        ),
        (Filter::And(vec![]), ""),
        (Filter::Or(vec![]), "0 = 1"),
        (
            Filter::Or(vec![
                cmp("a", CmpOp::Eq, json!(1)),
                cmp("b", CmpOp::Eq, json!(2)),
            ]),
            "(\"a\" = ?) OR (\"b\" = ?)",
        ),
        (
            Filter::And(vec![
                cmp("a", CmpOp::Eq, json!(1)),
                cmp("b", CmpOp::Eq, json!(2)),
            ]),
            "\"a\" = ? AND \"b\" = ?",
        ),
    ];
    for (f, expect) in cases {
        let (sql, params) = lowered(&f);
        assert_eq!(sql, expect, "filter {f:?}");
        assert_eq!(
            sql.matches('?').count(),
            params,
            "balanced placeholders for {f:?}"
        );
    }
}

fn arb_filter() -> impl Strategy<Value = Filter> {
    let leaf = prop_oneof![
        ("[a-z]{1,4}", any::<i64>()).prop_map(|(f, v)| Filter::Cmp {
            field: f,
            op: CmpOp::Eq,
            value: json!(v)
        }),
        ("[a-z]{1,4}", prop::collection::vec(any::<i64>(), 0..4)).prop_map(|(f, vs)| {
            Filter::In {
                field: f,
                values: vs.into_iter().map(|v| json!(v)).collect(),
            }
        }),
        ("[a-z]{1,4}", any::<bool>()).prop_map(|(f, ci)| Filter::Like {
            field: f,
            pattern: json!("x%"),
            ci
        }),
        ("[a-z]{1,4}", any::<i64>(), any::<i64>()).prop_map(|(f, lo, hi)| Filter::Between {
            field: f,
            low: json!(lo),
            high: json!(hi)
        }),
        ("[a-z]{1,4}", any::<bool>()).prop_map(|(f, negate)| Filter::IsNull { field: f, negate }),
    ];
    leaf.prop_recursive(4, 48, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Filter::And),
            prop::collection::vec(inner.clone(), 0..4).prop_map(Filter::Or),
            inner.prop_map(|f| Filter::Not(Box::new(f))),
        ]
    })
}

proptest! {
    /// The devil's #3 guard, fuzzed: for ANY filter tree, the number of `?`
    /// placeholders in the emitted SQL equals the number of bound parameters
    /// — so a value can never bind to the wrong column by miscounting.
    #[test]
    fn placeholder_count_always_equals_bound_param_count(f in arb_filter()) {
        let (sql, params) = lowered(&f);
        prop_assert_eq!(sql.matches('?').count(), params);
    }
}

// ── extended edge-case coverage ─────────────────────────────────────────
//
// A SECOND sink that emits numbered `@P{n}` placeholders, mirroring the
// SQL-Server `Binder`. The placeholder/param invariant must hold here too:
// `bind` is the only parameter source either way, so the count of distinct
// emitted placeholders equals the number of recorded params.
#[derive(Default)]
struct NumberedSink {
    params: Vec<Value>,
}
impl SqlParamSink for NumberedSink {
    fn bind(&mut self, value: &Value) -> String {
        self.params.push(value.clone());
        format!("@P{}", self.params.len())
    }
    fn quote_ident(&self, name: &str) -> DataPlaneResult<String> {
        Ok(format!("[{}]", name.replace(']', "]]")))
    }
}

fn lowered_numbered(f: &Filter) -> (String, usize) {
    let mut sink = NumberedSink::default();
    let sql = lower_filter(f, &mut sink).unwrap().unwrap_or_default();
    (sql, sink.params.len())
}

/// Count distinct `@P{n}` tokens in a numbered-sink fragment.
fn count_at_p(sql: &str) -> usize {
    let mut seen = std::collections::HashSet::new();
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'@' && bytes[i + 1] == b'P' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 2 {
                seen.insert(sql[i..j].to_string());
            }
            i = j;
        } else {
            i += 1;
        }
    }
    seen.len()
}

const ALL_OPS: [CmpOp; 6] = [
    CmpOp::Eq,
    CmpOp::Ne,
    CmpOp::Lt,
    CmpOp::Lte,
    CmpOp::Gt,
    CmpOp::Gte,
];

// A diverse value menu reused across the value-type matrices.
fn value_menu() -> Vec<Value> {
    vec![
        Value::Null,
        json!(true),
        json!(false),
        json!(0),
        json!(-1),
        json!(i64::MAX),
        json!(i64::MIN),
        json!(u64::MAX),
        json!(2.5),
        json!(-2.5e10),
        json!(0.0),
        json!(""),
        json!("plain"),
        json!("emoji-🦀-中"),
        json!("has \" quote"),
        json!("has ' apostrophe"),
        json!([1, 2, 3]),
        json!([]),
        json!({ "nested": { "deep": [true, null] } }),
        json!({}),
    ]
}

mod dialects;
mod patterns_and_logic;
mod scope_and_comparisons;
