use super::{FromSql, JsonCell, Type};
use crate::postgres::convert::json_param;
use bytes::BytesMut;
use data_plane_core::DataResult;

#[test]
fn raw_response_preserves_negative_zero() {
    let double = JsonCell::from_sql(&Type::FLOAT8, &(-0.0f64).to_be_bytes()).unwrap();
    let real = JsonCell::from_sql(&Type::FLOAT4, &(-0.0f32).to_be_bytes()).unwrap();
    let row = serde_json::json!({"double": double.0, "real": real.0});
    let response = serde_json::to_string(&DataResult::new(vec![row], 1)).unwrap();
    assert!(response.contains(r#""double":-0.0"#), "{response}");
    assert!(response.contains(r#""real":-0.0"#), "{response}");
}

fn serialized(ty: &Type, raw: &[u8]) -> String {
    JsonCell::from_sql(ty, raw).unwrap().0.to_string()
}

#[test]
fn negative_zero_keeps_its_sign() {
    assert_eq!(serialized(&Type::FLOAT8, &(-0.0f64).to_be_bytes()), "-0.0");
    assert_eq!(serialized(&Type::FLOAT4, &(-0.0f32).to_be_bytes()), "-0.0");
}

#[test]
fn float8_write_preserves_negative_zero_bits() {
    let value = serde_json::from_str("-0.0").unwrap();
    let mut bytes = BytesMut::new();
    json_param(&value)
        .to_sql_checked(&Type::FLOAT8, &mut bytes)
        .unwrap();
    assert_eq!(&bytes[..], &(-0.0f64).to_be_bytes());
}

#[test]
fn real_uses_single_precision_digits() {
    for (value, expected) in [
        (0.1f32, "0.1"),
        (f32::MAX, "3.4028235e+38"),
        (f32::from_bits(1), "1e-45"),
    ] {
        let actual = serialized(&Type::FLOAT4, &value.to_be_bytes());
        assert_eq!(actual, expected);
        assert_eq!(actual.parse::<f32>().unwrap().to_bits(), value.to_bits());
    }
}

#[test]
fn float8_output_is_stable() {
    for (value, expected) in [
        (0.0, "0.0"),
        (1.0, "1.0"),
        (0.10000000149011612, "0.10000000149011612"),
        (f64::MAX, "1.7976931348623157e+308"),
        (f64::from_bits(1), "5e-324"),
    ] {
        assert_eq!(serialized(&Type::FLOAT8, &value.to_be_bytes()), expected);
    }
}

#[test]
fn nonfinite_cells_remain_strings() {
    for (value, expected) in [
        (f64::NAN, r#""NaN""#),
        (f64::INFINITY, r#""Infinity""#),
        (f64::NEG_INFINITY, r#""-Infinity""#),
    ] {
        assert_eq!(serialized(&Type::FLOAT8, &value.to_be_bytes()), expected);
        assert_eq!(
            serialized(&Type::FLOAT4, &(value as f32).to_be_bytes()),
            expected
        );
    }
}
