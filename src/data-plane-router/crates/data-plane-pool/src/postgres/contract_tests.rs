use super::*;

fn facts<'a>(data_type: &'a str, udt: &'a str) -> PgColumnFacts<'a> {
    PgColumnFacts {
        data_type,
        udt,
        domain: None,
        char_len: None,
        num_precision: None,
        num_scale: None,
        is_enum: false,
        sql_type: None,
        identity: None,
        default: None,
    }
}

#[test]
fn integer_ranges_ignore_catalog_bits_and_generation() {
    for (name, udt, bits, min, max) in [
        ("smallint", "int2", 16, -32768, 32767),
        ("integer", "int4", 32, -2147483648, 2147483647),
        ("bigint", "int8", 64, i64::MIN, i64::MAX),
    ] {
        let mut row = facts(name, udt);
        row.num_precision = Some(bits);
        row.num_scale = Some(0);
        let expected = ColumnContract {
            family: Family::Integer,
            min: Some(min.to_string()),
            max: Some(max.to_string()),
            ..ColumnContract::default()
        };
        assert_eq!(contract(&row), expected);
    }
}

#[test]
fn float_bits_are_not_decimal_precision() {
    for (name, udt, bits) in [("real", "float4", 24), ("double precision", "float8", 53)] {
        let mut row = facts(name, udt);
        row.num_precision = Some(bits);
        let c = contract(&row);
        assert_eq!(c.family, Family::Float);
        assert_eq!(c.precision, None);
        assert!(!c.enforced);
    }
}

#[test]
fn numeric_preserves_zero_scale_and_absent_limits() {
    for (precision, scale) in [(None, None), (Some(10), Some(2)), (Some(5), Some(0))] {
        let mut row = facts("numeric", "numeric");
        row.num_precision = precision;
        row.num_scale = scale;
        let expected = ColumnContract {
            family: Family::Decimal,
            precision: precision.map(|p| p as u32),
            scale,
            enforced: precision.is_some(),
            ..ColumnContract::default()
        };
        assert_eq!(contract(&row), expected);
    }
    let money = contract(&facts("money", "money"));
    assert_eq!(money.family, Family::Money);
    assert_eq!(money.min.as_deref(), Some("-92233720368547758.08"));
    assert_eq!(money.max.as_deref(), Some("92233720368547758.07"));
}

#[test]
fn character_and_domain_lengths_are_caps_but_bits_are_not() {
    for (name, udt, len) in [
        ("character varying", "varchar", None),
        ("character varying", "varchar", Some(12)),
        ("character", "bpchar", Some(3)),
        ("\"char\"", "char", None),
    ] {
        let mut row = facts(name, udt);
        row.char_len = len;
        let c = contract(&row);
        assert_eq!(c.family, Family::Text);
        assert_eq!(c.max_chars, len.map(|n| n as u64));
        assert_eq!(c.enforced, len.is_some());
    }
    let mut row = facts("bit", "bit");
    row.char_len = Some(8);
    let bits = contract(&row);
    assert_eq!(bits.family, Family::Bits);
    assert_eq!(bits.max_chars, None);
    assert!(!bits.enforced);
}

#[test]
fn catalog_names_and_user_defined_types() {
    let timestamp = facts("timestamp with time zone", "timestamptz");
    assert_eq!(contract(&timestamp).family, Family::DatetimeTz);
    let time = facts("time without time zone", "time");
    assert_eq!(contract(&time).family, Family::Time);
    assert_eq!(contract(&facts("ARRAY", "_int4")).family, Family::Array);
    let mut row = facts("USER-DEFINED", "mood");
    row.is_enum = true;
    let expected = ColumnContract {
        family: Family::Enum,
        ..ColumnContract::default()
    };
    assert_eq!(contract(&row), expected);
    let extension = facts("USER-DEFINED", "hstore");
    assert_eq!(contract(&extension), ColumnContract::default());
    let known = facts("USER-DEFINED", "tsvector");
    assert_eq!(contract(&known).family, Family::TextSearch);
}

#[test]
fn postgres_and_cockroach_describe_a_capped_varchar() {
    let mut row = facts("character varying", "varchar");
    row.char_len = Some(40);
    let c = dialect_contract(PgDialect::Postgres, &row, false).unwrap();
    assert_eq!(
        serde_json::to_string(&c).unwrap(),
        r#"{"family":"text","max_chars":40,"enforced":true}"#
    );
    row.sql_type = Some("VARCHAR(40)");
    let c = dialect_contract(PgDialect::Cockroach, &row, false).unwrap();
    assert_eq!(
        serde_json::to_string(&c).unwrap(),
        r#"{"family":"text","max_chars":40,"enforced":true}"#
    );
}

#[test]
fn text_input_wire_contract() {
    for (name, udt, expected) in [
        (
            "integer",
            "int4",
            r#"{"family":"integer","min":"-2147483648","max":"2147483647"}"#,
        ),
        ("text", "text", r#"{"family":"text"}"#),
        ("numeric", "numeric", r#"{"family":"decimal"}"#),
        ("uuid", "uuid", r#"{"family":"uuid"}"#),
        (
            "timestamp with time zone",
            "timestamptz",
            r#"{"family":"datetime_tz","modifiers":["with_time_zone"]}"#,
        ),
    ] {
        let old: ColumnContract = serde_json::from_str(expected).unwrap();
        assert!(!old.text_input);
        assert_eq!(
            serde_json::to_string(&contract(&facts(name, udt))).unwrap(),
            expected
        );
    }
    assert_eq!(
        serde_json::json!(contract(&facts("inet", "inet")))["text_input"],
        true
    );
}

use super::super::text_wire::{text_wire_eligible, TEXT_WIRE_TYPES};
use serde_json::json;
use tokio_postgres::types::Type;

#[test]
fn text_input_matches_string_binding() {
    for ty in TEXT_WIRE_TYPES {
        assert!(contract(&facts(ty.name(), ty.name())).text_input, "{ty}");
        assert!(text_wire_eligible(&json!("x"), &ty), "{ty}");
    }
}

#[test]
fn text_input_excludes_binary_types() {
    for ty in [
        Type::INT2,
        Type::INT4,
        Type::TEXT,
        Type::NUMERIC,
        Type::UUID,
        Type::TIMESTAMPTZ,
        Type::INET_ARRAY,
        Type::TEXT_ARRAY,
        Type::BOOL,
        Type::FLOAT4,
        Type::FLOAT8,
        Type::JSON,
        Type::JSONB,
        Type::MACADDR8,
        Type::TSTZ_RANGE,
        Type::DATE_RANGE,
    ] {
        assert!(!contract(&facts(ty.name(), ty.name())).text_input, "{ty}");
        assert!(!text_wire_eligible(&json!("x"), &ty), "{ty}");
    }
}

#[test]
fn text_input_excludes_arrays() {
    for udt in ["_inet", "inet"] {
        assert!(!contract(&facts("ARRAY", udt)).text_input);
    }
}

#[test]
fn text_input_excludes_extensions() {
    assert!(!contract(&facts("USER-DEFINED", "tsvector")).text_input);
}

#[test]
fn text_input_excludes_enums() {
    let mut row = facts("inet", "inet");
    row.is_enum = true;
    assert!(!contract(&row).text_input);
}

#[test]
fn text_input_excludes_domains() {
    let mut row = facts("inet", "inet");
    row.domain = Some("ip");
    assert!(!contract(&row).text_input);
}

#[test]
fn text_input_excludes_inferred_columns() {
    let mut row = facts("inet", "inet");
    row.sql_type = Some("INET");
    for dialect in [PgDialect::Postgres, PgDialect::Cockroach] {
        assert!(!dialect_contract(dialect, &row, true).unwrap().text_input);
    }
}
