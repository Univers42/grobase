use bytes::BytesMut;
use serde_json::Value;
use tokio_postgres::types::{IsNull, Type};

/// Format and payload must agree or eight bytes of money text can become a binary amount.
pub(crate) fn text_wire_eligible(value: &Value, ty: &Type) -> bool {
    value.is_string()
        && matches!(
            *ty,
            Type::INTERVAL
                | Type::INET
                | Type::CIDR
                | Type::MACADDR
                | Type::MONEY
                | Type::XML
                | Type::BIT
                | Type::VARBIT
                | Type::INT4_RANGE
                | Type::TS_RANGE
                | Type::POINT
                | Type::TS_VECTOR
        )
}

pub(super) fn write(
    input: &str,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    if input.as_bytes().contains(&0) {
        return Err("cannot bind PostgreSQL text containing NUL; remove the NUL byte".into());
    }
    out.extend_from_slice(input.as_bytes());
    Ok(IsNull::No)
}

#[cfg(test)]
mod tests {
    use super::super::convert::{as_param_refs, json_param};
    use bytes::BytesMut;
    use serde_json::{json, Value};
    use tokio_postgres::types::{Format, IsNull, Kind, Type, WrongType};

    fn format(value: Value, ty: &Type) -> Format {
        as_param_refs(&[json_param(&value)])[0].encode_format(ty)
    }

    fn custom(kind: Kind) -> Type {
        Type::new("custom".into(), 50000, kind, "public".into())
    }

    #[test]
    fn bind_format_is_selective() {
        let address = json!("10.0.0.1");
        assert!(matches!(format(address.clone(), &Type::INET), Format::Text));
        for ty in [
            Type::INT4,
            Type::TEXT,
            Type::NUMERIC,
            Type::UUID,
            Type::TIMESTAMPTZ,
            Type::INET_ARRAY,
            Type::TEXT_ARRAY,
            Type::MACADDR8,
            Type::TSTZ_RANGE,
            custom(Kind::Enum(vec!["label".into()])),
            custom(Kind::Domain(Type::INET)),
        ] {
            assert!(matches!(format(address.clone(), &ty), Format::Binary));
        }
        for value in [json!(5), json!(null), json!(true), json!([]), json!({})] {
            assert!(matches!(format(value, &Type::INET), Format::Binary));
        }
    }

    #[test]
    fn text_format_and_bytes_agree() {
        for (ty, input) in [
            (Type::INTERVAL, "1 day"),
            (Type::INET, "10.0.0.1"),
            (Type::CIDR, "10.0.0.0/8"),
            (Type::MACADDR, "08:00:2b:01:02:03"),
            (Type::MONEY, "12345.67"),
            (Type::XML, "<x>é</x>"),
            (Type::BIT, "1"),
            (Type::VARBIT, "101"),
            (Type::INT4_RANGE, "[1,2)"),
            (Type::TS_RANGE, "[2025-01-01,)"),
            (Type::POINT, "(1.5,2.25)"),
            (Type::TS_VECTOR, "'word'"),
            (Type::INET, ""),
            (Type::XML, ""),
        ] {
            let params = [json_param(&json!(input))];
            let param = as_param_refs(&params)[0];
            assert!(matches!(param.encode_format(&ty), Format::Text), "{ty}");
            let mut out = BytesMut::new();
            let state = param.to_sql_checked(&ty, &mut out).unwrap();
            assert!(matches!(state, IsNull::No));
            assert_eq!(&out[..], input.as_bytes());
        }
    }

    #[test]
    fn inet_null_is_sql_null() {
        let mut out = BytesMut::new();
        let state = json_param(&Value::Null)
            .to_sql_checked(&Type::INET, &mut out)
            .unwrap();
        assert!(matches!(state, IsNull::Yes));
        assert!(out.is_empty());
    }

    #[test]
    fn string_still_refused_for_non_listed_types() {
        for (ty, input) in [
            (Type::INT2, "42"),
            (Type::INT4, "42"),
            (Type::FLOAT4, "42"),
            (Type::FLOAT8, "42"),
            (Type::BOOL, "t"),
            (custom(Kind::Domain(Type::INT4)), "x"),
        ] {
            let mut out = BytesMut::new();
            let Err(error) = json_param(&json!(input)).to_sql_checked(&ty, &mut out) else {
                panic!("unexpected string bind for {ty}");
            };
            assert!(error.is::<WrongType>());
            assert!(out.is_empty());
        }
    }

    #[test]
    fn nul_fails_before_writing() {
        let mut out = BytesMut::new();
        let param = json_param(&json!("10.0.0.1\0suffix"));
        let Err(error) = param.to_sql_checked(&Type::INET, &mut out) else {
            panic!("accepted embedded NUL");
        };
        assert!(error.to_string().contains("NUL"));
        assert!(out.is_empty());
    }
}
