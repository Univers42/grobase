use super::*;

#[test]
fn exact_decimal_predicates() {
    use std::cmp::Ordering::*;
    for (left, right, order) in [
        (json!("100.123456789012345678"), json!(50), Greater),
        (json!("-10.000000000000000001"), json!(-10), Less),
        (json!("10x"), json!(2), Less),
    ] {
        for (op, expected) in [
            (Cmp::Lt, order.is_lt()),
            (Cmp::Lte, order.is_le()),
            (Cmp::Gt, order.is_gt()),
            (Cmp::Gte, order.is_ge()),
            (Cmp::Eq, order.is_eq()),
            (Cmp::Ne, order.is_ne()),
        ] {
            assert_eq!(
                eval_cmp(&left, op, &right),
                expected,
                "{left} {op:?} {right}"
            );
        }
    }
}

#[test]
fn exact_decimal_access_rule() {
    let row = json!({"balance":"100.123456789012345678","price":"12345678901234.123456"});
    assert!(!p("balance < 50").eval(&row));
    assert!(p("price = 12345678901234.123456").eval(&row));
}

#[test]
fn numexact3_string_comparisons_stay_text() {
    for code in ["01", "1.0", "+1", "1e0"] {
        assert!(!p("code = '1'").eval(&json!({ "code": code })), "{code}");
    }
    assert!(p("code = '1'").eval(&json!({ "code": "1" })));
    assert!(!p("code < '10'").eval(&json!({ "code": "2" })));
    assert!(!p("a < b").eval(&json!({
        "a": "9999999999999999.5",
        "b": "10000000000000000.5"
    })));
}

#[test]
fn numexact3_number_vs_engine_decimal_and_text() {
    for code in ["007", "+7", "7.", " 7"] {
        assert!(!p("code = 7").eval(&json!({ "code": code })), "{code}");
    }
    for code in ["7", "7.0", "7e0"] {
        assert!(p("code = 7").eval(&json!({ "code": code })), "{code}");
    }
    let bal = json!({ "balance": "100.12345678901234567" });
    assert!(!p("balance < 50").eval(&bal));
    assert!(p("balance > 50").eval(&bal));
    assert!(p("id = 9007199254740993").eval(&json!({ "id": "9007199254740993" })));
    assert!(!p("id = 9007199254740993").eval(&json!({ "id": "9007199254740992" })));
    assert!(p("id = 9007199254740993").eval(&json!({ "id": 9007199254740993u64 })));
    assert!(p("id != 9007199254740993").eval(&json!({ "id": "9007199254740992" })));
    let amt = json!({ "amount": "-0.50000000000000000001" });
    assert!(p("amount = -0.5").eval(&amt));
    assert!(p("amount <= -0.5").eval(&amt));
    assert!(p("amount >= -0.5").eval(&amt));
    assert!(!p("amount < -0.5").eval(&amt));
    assert!(!p("amount >= -0.4").eval(&amt));
}

#[test]
fn numexact3_lexer_numbers_are_json_numbers() {
    for raw in [
        "1",
        "1.5",
        "9007199254740993",
        "12345678901234.123456",
        "123456789012345678901234567890",
    ] {
        let toks = super::lexer::lex(raw).unwrap();
        assert!(
            matches!(toks.as_slice(), [super::lexer::Tok::Num(Value::Number(_))]),
            "{raw}: {toks:?}"
        );
    }
}

fn none(_: &str) -> Option<Value> {
    None
}
fn p(s: &str) -> PbExpr {
    parse(s, &none).unwrap()
}

#[test]
fn simple_predicates_lower_to_sql() {
    // unchanged fast path
    assert!(p("status = 'active'").to_engine_filter().is_some());
    assert!(p("n > 3 && title ~ 'a'").to_engine_filter().is_some());
    assert!(p("deleted = null").to_engine_filter().is_some());
    assert!(!p("status = 'active'").needs_memory());
}

#[test]
fn advanced_terms_force_memory() {
    assert!(p("tags:length > 2").needs_memory());
    assert!(p("name:lower = 'ada'").needs_memory());
    assert!(p("tags ?= 'x'").needs_memory());
    assert!(p("verified:isset = true").needs_memory());
    assert!(p("geoDistance(lon, lat, 2.3, 48.8) < 10").needs_memory());
}

#[test]
fn modifier_isset_and_length() {
    let rec = json!({ "tags": "[\"a\",\"b\",\"c\"]", "title": "hi", "empty": "" });
    assert!(p("tags:length > 2").eval(&rec));
    assert!(!p("tags:length > 5").eval(&rec));
    assert!(p("tags:isset = true").eval(&rec));
    assert!(p("empty:isset = false").eval(&rec));
    assert!(p("missing:isset = false").eval(&rec));
}

#[test]
fn modifier_lower_and_each() {
    let rec = json!({ "name": "ADA", "tags": "[\"x\",\"x\"]", "mixed": "[\"x\",\"y\"]" });
    assert!(p("name:lower = 'ada'").eval(&rec));
    assert!(p("tags:each = 'x'").eval(&rec));
    assert!(!p("mixed:each = 'x'").eval(&rec));
}

#[test]
fn multivalue_each_semantics() {
    // verified against PB v0.39.3
    let rec = json!({ "tags": "[\"a\",\"b\",\"c\"]" });
    // :each ?= → ANY element equals
    assert!(p("tags:each ?= 'c'").eval(&rec));
    assert!(!p("tags:each ?= 'z'").eval(&rec));
    // :each = → ALL elements equal
    assert!(!p("tags:each = 'c'").eval(&rec));
    assert!(p(r#"tags:each ?!= 'z'"#).eval(&rec));
    // plain `?=` does NOT decompose: compares the serialized array
    assert!(!p("tags ?= 'c'").eval(&rec));
    // `~` matches the serialized array substring (the PB idiom)
    assert!(p("tags ~ 'c'").eval(&rec));
}

#[test]
fn dotted_field_access_for_geopoint() {
    // geoPoint stored as a JSON object; place.lon traverses it
    let rec = json!({ "place": { "lon": 2.35, "lat": 48.85 } });
    let rec_str = json!({ "place": "{\"lon\":2.35,\"lat\":48.85}" });
    for r in [&rec, &rec_str] {
        assert!(p("geoDistance(place.lon, place.lat, 2.35, 48.85) < 1").eval(r));
    }
}

#[test]
fn geo_distance_km() {
    // Paris (2.3522,48.8566) → London (-0.1276,51.5072) ≈ 344 km
    let rec = json!({ "lon": 2.3522, "lat": 48.8566 });
    assert!(p("geoDistance(lon, lat, -0.1276, 51.5072) < 400").eval(&rec));
    assert!(!p("geoDistance(lon, lat, -0.1276, 51.5072) < 300").eval(&rec));
}

#[test]
fn folds_constant_request_terms() {
    let auth = |r: &str| (r == "@request.auth.id").then(|| json!("u1"));
    let e = parse("@request.auth.id != ''", &auth).unwrap();
    assert_eq!(e, PbExpr::Const(true));
    let e2 = parse("@request.auth.id = ''", &auth).unwrap();
    assert_eq!(e2, PbExpr::Const(false));
}

#[test]
fn request_substitution_against_field() {
    let auth = |r: &str| (r == "@request.auth.id").then(|| json!("u1"));
    let e = parse("owner = @request.auth.id", &auth).unwrap();
    // owner = 'u1' → SQL-expressible
    assert!(e.to_engine_filter().is_some());
}

#[test]
fn record_filter_rejects_request_refs() {
    assert!(parse("@request.auth.id = '1'", &none).is_err());
    assert!(parse("a = ", &none).is_err());
    assert!(parse("tags:nonsense = 1", &none).is_err());
}
