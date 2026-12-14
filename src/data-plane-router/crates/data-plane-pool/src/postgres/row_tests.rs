/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   row_tests.rs                                       :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/12 00:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/12 00:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

use super::row::parse_row_json;
use serde_json::Value;

const F64_MAX_INT: &str = "179769313486231570814527423731704356798070567525844996598917476803157260780028538760589558632766878171540458953514382464234321326889464182768467546703537516986049910576551282076245490090389328944075868508455133942304583236903222948165808559332123348274797826204144723168738177180919299881250404026184124858368";

#[test]
fn serde_json_behavior_on_309_digit_and_1e308() {
    let int_json = format!(r#"{{"x":{F64_MAX_INT}}}"#);
    let integer: Value = serde_json::from_str(&int_json).unwrap();
    assert_eq!(integer["x"].as_f64(), Some(f64::MAX));

    let exp_json = r#"{"x":1.7976931348623157e308}"#;
    let parsed: Value = serde_json::from_str(exp_json).unwrap();
    assert_eq!(parsed["x"].as_f64(), Some(f64::MAX));
}

fn assert_exact(value: &Value, digits: &str, double: f64) {
    assert_eq!(value, digits);
    assert_eq!(value.as_str().unwrap().parse::<f64>().unwrap(), double);
}

#[test]
fn parse_row_json_handles_f64_max_309_digits() {
    let input = format!(r#"{{"val":{F64_MAX_INT}}}"#);
    let v = parse_row_json(&input).expect("309-digit f64::MAX must parse");
    assert_exact(&v["val"], F64_MAX_INT, f64::MAX);
}

#[test]
fn parse_row_json_handles_neg_f64_max_309_digits() {
    let input = format!(r#"{{"val":-{F64_MAX_INT}}}"#);
    let v = parse_row_json(&input).expect("negative 309-digit f64::MIN must parse");
    assert_exact(&v["val"], &format!("-{F64_MAX_INT}"), f64::MIN);
}

#[test]
fn parse_row_json_handles_normal_and_nested_rows() {
    let normal = r#"{"id":42,"name":"alice","active":true,"note":null}"#;
    let v = parse_row_json(normal).unwrap();
    assert_eq!(v["id"], 42);
    assert_eq!(v["name"], "alice");
    assert_eq!(v["active"], true);
    assert_eq!(v["note"], Value::Null);

    let nested = format!(r#"{{"meta":{{"tags":["a","b"],"max":{F64_MAX_INT}}},"ok":false}}"#);
    let nv = parse_row_json(&nested).unwrap();
    assert_eq!(nv["meta"]["tags"][1], "b");
    assert_eq!(nv["meta"]["max"].as_f64(), Some(f64::MAX));
    assert_eq!(nv["ok"], false);
}

#[test]
fn exact_decimal_row_json() {
    let num40 = "1234567890123456789012345678901234567890";
    let input =
        format!(r#"{{"n":{num40},"cells":[12.50,-12345678901234.12345600,9007199254740993]}}"#);
    let v = parse_row_json(&input).unwrap();
    assert_eq!(v["n"], num40);
    assert_eq!(
        v["cells"],
        serde_json::json!([12.5, "-12345678901234.12345600", 9007199254740993u64])
    );
}

#[test]
fn parse_row_json_rejects_invalid_text_without_panic() {
    for bad in [
        "",
        "{",
        r#"{"a":}"#,
        r#"{"a":01}"#,
        r#"{12345678901234.123456:1}"#,
        r#"{"a":12345678901234.123456,}"#,
        r#"{"a":12345678901234.123456,"b":true} junk"#,
        r#"{"a":012345678901234567890.123456789}"#,
        r#"{"a":1.234567890123456789.2}"#,
        r#"{"a":1e400}"#,
        r#"{"a":1} extra"#,
    ] {
        assert!(parse_row_json(bad).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn parse_row_json_leaves_digits_inside_strings_and_fractions_alone() {
    let digits = "7".repeat(400);
    let input = format!(r#"{{"s":"a\\\"{digits}","f":0.{digits},"n":{F64_MAX_INT}}}"#);
    let v = parse_row_json(&input).unwrap();
    assert_eq!(v["s"].as_str(), Some(format!("a\\\"{digits}").as_str()));
    assert_exact(&v["f"], &format!("0.{digits}"), 0.7777777777777778);
    assert_exact(&v["n"], F64_MAX_INT, f64::MAX);
}

#[test]
fn exact_decimal_paths() {
    let digits = "12345678901234.123456";
    let row = format!(
        r#"{{"doc":{{"amount":{digits}}},"docs":[{{"amount":{digits}}}],"n":[{digits},[{digits}]]}}"#
    );
    let value = parse_row_json(&row).unwrap();
    assert!(value["doc"]["amount"].is_number());
    assert!(value["docs"][0]["amount"].is_number());
    assert_eq!(value["n"], serde_json::json!([digits, [digits]]));
    assert!(parse_row_json(&format!(r#"[{{"n":{digits}}}]"#)).unwrap()[0]["n"].is_number());
}

#[test]
fn exact_decimal_trailing_zero_and_integer_bounds() {
    let value = parse_row_json(r#"{"exact":100000000000000000000.0,"max":18446744073709551615,"min":-9223372036854775808}"#).unwrap();
    assert!(value["exact"].is_number());
    assert_eq!(value["max"], u64::MAX);
    assert_eq!(value["min"], i64::MIN);
}

fn plain_jsonb_float(value: f64) -> String {
    let sci = serde_json::Number::from_f64(value).unwrap().to_string();
    let Some((mantissa, exp)) = sci.split_once(['e', 'E']) else {
        return sci;
    };
    let exp: i32 = exp.parse().unwrap();
    let (sign, unsigned) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa),
    };
    let (whole, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = format!("{whole}{frac}");
    let point = whole.len() as i32 + exp;
    if point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-point) as usize))
    } else if point as usize >= digits.len() {
        format!(
            "{sign}{digits}{}",
            "0".repeat(point as usize - digits.len())
        )
    } else {
        let (left, right) = digits.split_at(point as usize);
        format!("{sign}{left}.{right}")
    }
}

#[test]
fn row_float_arrays() {
    for (digits, first, second) in [
        ("10000000000000000000000".to_owned(), 1e22_f64, 2.0),
        (
            format!("17976931348623157{}", "0".repeat(292)),
            f64::MAX,
            0.5,
        ),
    ] {
        let row = parse_row_json(&format!(r#"{{"id":1,"vals":[{digits},{second}]}}"#)).unwrap();
        assert_eq!(row["vals"].as_array().unwrap().len(), 2);
        assert_eq!(row["vals"][0].as_f64().unwrap().to_bits(), first.to_bits());
        assert_eq!(row["vals"][1].as_f64(), Some(second));
    }
}

#[test]
fn row_nested_float() {
    let row = parse_row_json(r#"{"id":1,"doc":{"x":10000000000000000000000}}"#).unwrap();
    assert_eq!(
        row["doc"]["x"].as_f64().unwrap().to_bits(),
        1e22_f64.to_bits()
    );
}

#[test]
fn row_duplicate_last_wins() {
    for suffix in ["", r#","doc":{}"#] {
        let input = format!(r#"{{"x":10000000000000000000000,"x":"last"{suffix}}}"#);
        assert_eq!(parse_row_json(&input).unwrap()["x"], "last");
    }
}

fn sweep_doubles() -> Vec<f64> {
    let mut doubles = vec![
        0.1,
        1e22,
        1e-300,
        f64::MAX,
        f64::MIN_POSITIVE,
        5e-324,
        1.2345678901234567e25,
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    while doubles.len() < 2000 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let value = f64::from_bits(state);
        if value.is_finite() && value.to_bits() != (-0.0_f64).to_bits() {
            doubles.push(value);
        }
    }
    doubles
}

#[test]
fn parse_row_json_preserves_plain_float8_sweep() {
    let doubles = sweep_doubles();
    for group in doubles.chunks(3) {
        let digits = group
            .iter()
            .copied()
            .map(plain_jsonb_float)
            .collect::<Vec<_>>();
        let input = format!(r#"{{"id":1,"vals":[{}]}}"#, digits.join(","));
        let row = parse_row_json(&input).unwrap();
        let vals = row["vals"].as_array().unwrap();
        assert_eq!(vals.len(), group.len());
        for (actual, expected) in vals.iter().zip(group) {
            assert_eq!(actual.as_f64().unwrap().to_bits(), expected.to_bits());
        }
    }
    for value in doubles {
        check_float_fields(value);
    }
}

fn check_float_fields(value: f64) {
    let numeric = "12345678901234.123456";
    let token = plain_jsonb_float(value);
    let single = format!(r#"{{"f":{token}}}"#);
    let decoded = parse_row_json(&single).unwrap_or_else(|e| panic!("{value:e} ({token}): {e}"));
    assert_eq!(decoded["f"].as_f64().unwrap().to_bits(), value.to_bits());

    let flat =
        format!(r#"{{"id":1,"f":{token},"num":{numeric},"name":"ok","flag":true,"note":null}}"#);
    let flat_val = parse_row_json(&flat).unwrap_or_else(|e| panic!("flat {value:e}: {e}"));
    assert_eq!(flat_val["f"].as_f64().unwrap().to_bits(), value.to_bits());
    assert_eq!(flat_val["num"], numeric);

    let nested = format!(
        r#"{{"id":1,"f":{token},"num":{numeric},"meta":{{"k":"v"}},"flag":true,"note":null}}"#
    );
    let nested_val = parse_row_json(&nested).unwrap_or_else(|e| panic!("nested {value:e}: {e}"));
    assert_eq!(nested_val["f"].as_f64().unwrap().to_bits(), value.to_bits());
    assert_eq!(nested_val["num"], numeric);
}
