use serde_json::{Number, Value};
use std::borrow::Cow;
use std::cmp::Ordering;

/// Compare the digits clients see, since binary equality hides decimal rounding.
/// A token is a number when it is exactly the shortest round-trip spelling of a
/// double, padded or not; any other digits are kept as text.
pub fn exact_decimal_value(digits: &str) -> Value {
    let input = json_spelling(digits);
    if let Ok(number) = input.parse::<Number>() {
        let printed = number.to_string();
        if printed == input || compare_digits(&input, &printed) == Some(Ordering::Equal) {
            return Value::Number(number);
        }
    }
    if let Some(number) = exact_double(&input) {
        return Value::Number(number);
    }
    Value::String(digits.into())
}

fn exact_double(input: &str) -> Option<Number> {
    let double: f64 = input.parse().ok()?;
    let number = Number::from_f64(double)?;
    (compare_digits(input, &number.to_string()) == Some(Ordering::Equal)).then_some(number)
}

fn json_spelling(digits: &str) -> Cow<'_, str> {
    let unsigned = digits.strip_prefix('+').unwrap_or(digits);
    let magnitude = unsigned.strip_prefix('-').unwrap_or(unsigned);
    let trimmed = magnitude.trim_start_matches('0');
    if !magnitude.starts_with('0') || !magnitude.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        return Cow::Borrowed(unsigned);
    }
    let sign = if unsigned.starts_with('-') { "-" } else { "" };
    let zero = if trimmed.starts_with(|ch: char| ch.is_ascii_digit()) {
        ""
    } else {
        "0"
    };
    Cow::Owned(format!("{sign}{zero}{trimmed}"))
}

/// Return whether `s` matches `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`.
pub fn is_engine_decimal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            i += 1;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == b.len()
}

/// Compare the JSON spelling of numbers and decimal strings without binary rounding.
pub fn compare(left: &Value, right: &Value) -> Option<Ordering> {
    compare_digits(&spelling(left)?, &spelling(right)?)
}

fn spelling(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::String(text) if is_engine_decimal(text) => Some(Cow::Borrowed(text)),
        Value::Number(number) => Some(Cow::Owned(number.to_string())),
        _ => None,
    }
}

fn compare_digits(left: &str, right: &str) -> Option<Ordering> {
    let (sign, first) = canonical(left)?;
    let (other, second) = canonical(right)?;
    Some(sign.cmp(&other).then_with(|| {
        if sign < 0 {
            second.cmp(&first)
        } else {
            first.cmp(&second)
        }
    }))
}

/// Equal decimal positions allow lexical comparison once trailing zeros are removed.
fn canonical(input: &str) -> Option<(i8, (i128, String))> {
    let (mantissa, power) = input.split_once(['e', 'E']).unwrap_or((input, "0"));
    let power = power.parse::<i128>().ok()?;
    let unsigned = mantissa.strip_prefix(['-', '+']).unwrap_or(mantissa);
    let (whole, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = format!("{whole}{frac}");
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Some((0, (0, String::new())));
    }
    let position = power.checked_add(significant.len() as i128 - frac.len() as i128)?;
    let sign = if mantissa.starts_with('-') { -1 } else { 1 };
    Some((
        sign,
        (position, significant.trim_end_matches('0').to_owned()),
    ))
}

#[test]
fn exact_decimal_round_trip() {
    for (digits, expected) in [
        ("0", "0"),
        ("-0.0", "-0.0"),
        ("12.50", "12.5"),
        ("0.1", "0.1"),
        ("1e3", "1000.0"),
        ("9007199254740993", "9007199254740993"),
        ("+001.50", "1.5"),
        ("0.00000001", "1e-8"),
    ] {
        assert_eq!(
            exact_decimal_value(digits).to_string(),
            expected,
            "{digits}"
        );
    }
    for digits in [
        "12345678901234.123456",
        "0.1234567890123456789",
        "1234567890123456789012345678901234567890",
        "NaN",
        "Infinity",
        "-Infinity",
        "-0.00000000000000000012345678901234567890",
    ] {
        assert_eq!(exact_decimal_value(digits), digits);
    }
}

#[test]
fn plain_float8_spellings_stay_numbers() {
    let max_plain = format!("17976931348623157{}", "0".repeat(292));
    assert_eq!(exact_decimal_value(&max_plain).as_f64(), Some(f64::MAX));
    let min_plain = format!("-{max_plain}");
    assert_eq!(exact_decimal_value(&min_plain).as_f64(), Some(f64::MIN));

    let exact_f64_max_int = "179769313486231570814527423731704356798070567525844996598917476803157260780028538760589558632766878171540458953514382464234321326889464182768467546703537516986049910576551282076245490090389328944075868508455133942304583236903222948165808559332123348274797826204144723168738177180919299881250404026184124858368";
    assert_eq!(exact_decimal_value(exact_f64_max_int), exact_f64_max_int);

    let min_subnormal = format!("0.{}5", "0".repeat(323));
    assert_eq!(
        exact_decimal_value(&min_subnormal)
            .as_f64()
            .map(f64::to_bits),
        Some(5e-324_f64.to_bits())
    );
    let f: f64 = 1.2345678901234566e25;
    assert_eq!(
        exact_decimal_value("12345678901234566000000000")
            .as_f64()
            .map(f64::to_bits),
        Some(f.to_bits())
    );
    // 1.2345678901234567e25 rounds to 1.2345678901234566e25, so ...567000... is not shortest round-trip.
    assert_eq!(
        exact_decimal_value("12345678901234567000000000"),
        "12345678901234567000000000"
    );
    assert_eq!(exact_decimal_value("1e400"), "1e400");
    assert_eq!(
        exact_decimal_value("12345678901234.123456"),
        "12345678901234.123456"
    );
    assert_eq!(
        exact_decimal_value("9007199254740993").as_u64(),
        Some(9007199254740993)
    );
}

#[test]
fn engine_decimal_check() {
    for valid in ["0", "-0.5", "12.50", "1E+400", "1e-8"] {
        assert!(is_engine_decimal(valid), "{valid}");
    }
    for invalid in [
        "", "-", "+1", "01", "1.", ".5", "1e", "0x10", " 1", "1_000", "١٠", "NaN", "Infinity",
    ] {
        assert!(!is_engine_decimal(invalid), "{invalid}");
    }
}
