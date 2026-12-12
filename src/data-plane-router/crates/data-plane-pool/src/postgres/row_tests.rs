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
    assert!(serde_json::from_str::<Value>(&int_json).is_err());

    let exp_json = r#"{"x":1.7976931348623157e308}"#;
    let parsed: Value = serde_json::from_str(exp_json).unwrap();
    assert_eq!(parsed["x"].as_f64(), Some(f64::MAX));
}

#[test]
fn parse_row_json_handles_f64_max_309_digits() {
    let input = format!(r#"{{"val":{F64_MAX_INT}}}"#);
    let v = parse_row_json(&input).expect("309-digit f64::MAX must parse");
    assert_eq!(v["val"].as_f64(), Some(f64::MAX));
}

#[test]
fn parse_row_json_handles_neg_f64_max_309_digits() {
    let input = format!(r#"{{"val":-{F64_MAX_INT}}}"#);
    let v = parse_row_json(&input).expect("negative 309-digit f64::MIN must parse");
    assert_eq!(v["val"].as_f64(), Some(f64::MIN));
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
fn parse_row_json_40_digit_numeric_loses_low_digits_to_f64() {
    let num40 = "1234567890123456789012345678901234567890";
    let input = format!(r#"{{"n":{num40}}}"#);
    let v = parse_row_json(&input).unwrap();
    // Without serde_json/arbitrary_precision, 40-digit integers are stored as f64 (~15-17 digits).
    assert!(v["n"].is_f64());
    let read = v["n"].as_f64().unwrap();
    assert!((read / 1.2345678901234568e39 - 1.0).abs() < 1e-15, "{read}");
}

#[test]
fn parse_row_json_rejects_invalid_text_without_panic() {
    for bad in [
        "",
        "{",
        r#"{"a":}"#,
        r#"{"a":01}"#,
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
    assert!((v["f"].as_f64().unwrap() - 0.7777777777777778).abs() < 1e-12);
    assert_eq!(v["n"].as_f64(), Some(f64::MAX));
}
