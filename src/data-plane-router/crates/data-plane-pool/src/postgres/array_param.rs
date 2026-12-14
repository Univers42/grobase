use super::convert::JsonParam;
use bytes::{BufMut, BytesMut};
use serde_json::Value;
use tokio_postgres::types::{IsNull, Kind, ToSql, Type};

/// Mirror types shared by the scalar decoder in cell.rs and the scalar encoder.
/// cell.rs does not decode arrays. CRUD reads use RETURNING to_jsonb(t).
fn supported(element: &Type) -> bool {
    matches!(element.kind(), Kind::Enum(_))
        || matches!(
            *element,
            Type::BOOL
                | Type::INT2
                | Type::INT4
                | Type::INT8
                | Type::FLOAT4
                | Type::FLOAT8
                | Type::NUMERIC
                | Type::TEXT
                | Type::VARCHAR
                | Type::BPCHAR
                | Type::NAME
                | Type::UUID
                | Type::JSON
                | Type::JSONB
                | Type::DATE
                | Type::TIMESTAMP
                | Type::TIMESTAMPTZ
                | Type::BYTEA
        )
}

/// PostgreSQL sends zero dimensions for an empty array, whereas the driver's
/// slice encoder always declares one dimension.
pub(super) fn write(
    values: &[Value],
    array: &Type,
    element: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    if values.iter().any(Value::is_array) {
        return Err(format!(
            "{}: only one-dimensional arrays can be written",
            array.name()
        )
        .into());
    }
    if !supported(element) {
        return Err(format!(
            "array element type {} is not writable; cast the column to text[] or write it with SQL",
            element.name()
        )
        .into());
    }
    if values.is_empty() {
        out.put_i32(0);
        out.put_i32(0);
        out.put_u32(element.oid());
        return Ok(IsNull::No);
    }
    let params: Vec<_> = values
        .iter()
        .map(|value| JsonParam(std::borrow::Cow::Borrowed(value)))
        .collect();
    params.to_sql(array, out)
}

#[cfg(test)]
mod tests {
    use super::super::convert::json_param;
    use bytes::BytesMut;
    use serde_json::{json, Value};
    use tokio_postgres::types::{FromSql, IsNull, Type};

    fn encode(value: Value, ty: &Type) -> Result<BytesMut, String> {
        let mut out = BytesMut::new();
        let state = json_param(&value)
            .to_sql_checked(ty, &mut out)
            .map_err(|error| error.to_string())?;
        assert_eq!(matches!(state, IsNull::Yes), value.is_null());
        Ok(out)
    }

    #[test]
    fn text_wire_format() {
        let bytes = encode(json!(["red", "green"]), &Type::TEXT_ARRAY).unwrap();
        assert_eq!(
            &bytes[..],
            b"\0\0\0\x01\0\0\0\0\0\0\0\x19\0\0\0\x02\0\0\0\x01\0\0\0\x03red\0\0\0\x05green"
        );
    }

    #[test]
    fn empty_and_null_arrays() {
        let bytes = encode(json!([]), &Type::TEXT_ARRAY).unwrap();
        assert_eq!(&bytes[..], b"\0\0\0\0\0\0\0\0\0\0\0\x19");
        assert!(encode(Value::Null, &Type::TEXT_ARRAY).unwrap().is_empty());
    }

    #[test]
    fn null_element() {
        let bytes = encode(json!(["a", null]), &Type::TEXT_ARRAY).unwrap();
        assert_eq!(&bytes[4..8], &1_i32.to_be_bytes());
        assert_eq!(&bytes[20..], b"\0\0\0\x01a\xff\xff\xff\xff");
    }

    #[test]
    fn typed_elements() {
        let ints = encode(json!([1, 2]), &Type::INT4_ARRAY).unwrap();
        assert_eq!(
            Vec::<i32>::from_sql(&Type::INT4_ARRAY, &ints).unwrap(),
            [1, 2]
        );
        let flags = encode(json!([true]), &Type::BOOL_ARRAY).unwrap();
        assert_eq!(
            Vec::<bool>::from_sql(&Type::BOOL_ARRAY, &flags).unwrap(),
            [true]
        );
    }

    #[test]
    fn varchar_and_uuid() {
        let text = encode(json!(["tag"]), &Type::VARCHAR_ARRAY).unwrap();
        assert_eq!(
            Vec::<String>::from_sql(&Type::VARCHAR_ARRAY, &text).unwrap(),
            ["tag"]
        );
        let id = uuid::Uuid::from_u128(42);
        let bytes = encode(json!([id.to_string()]), &Type::UUID_ARRAY).unwrap();
        assert_eq!(
            Vec::<uuid::Uuid>::from_sql(&Type::UUID_ARRAY, &bytes).unwrap(),
            [id]
        );
    }

    #[test]
    fn scalar_errors() {
        for value in [
            json!(5_000_000_000_i64),
            json!(true),
            json!("x"),
            json!("2"),
        ] {
            let scalar = encode(value.clone(), &Type::INT4).unwrap_err();
            assert_eq!(
                encode(json!([value]), &Type::INT4_ARRAY).unwrap_err(),
                scalar
            );
        }
    }

    #[test]
    fn rejected_shapes_and_types() {
        assert_eq!(
            encode(json!([["a"]]), &Type::TEXT_ARRAY).unwrap_err(),
            "_text: only one-dimensional arrays can be written"
        );
        assert!(encode(json!("x"), &Type::TEXT_ARRAY).is_err());
        assert!(encode(json!({}), &Type::TEXT_ARRAY).is_err());
        assert_eq!(
            encode(json!([]), &Type::INET_ARRAY).unwrap_err(),
            "array element type inet is not writable; cast the column to text[] or write it with SQL"
        );
    }

    #[test]
    fn refuses_money_array() {
        assert_eq!(
            encode(json!(["$1.00"]), &Type::MONEY_ARRAY).unwrap_err(),
            "array element type money is not writable; cast the column to text[] or write it with SQL"
        );
    }

    #[test]
    fn refuses_oid_array() {
        assert_eq!(
            encode(json!([1]), &Type::OID_ARRAY).unwrap_err(),
            "array element type oid is not writable; cast the column to text[] or write it with SQL"
        );
    }

    #[test]
    fn filter_refuses_list_compared_to_scalar_column() {
        assert!(encode(json!(["red", "green"]), &Type::TEXT).is_err());
    }

    #[test]
    fn equality_filter_on_array_column() {
        let bytes = encode(json!(["red", "green"]), &Type::TEXT_ARRAY).unwrap();
        assert_eq!(
            Vec::<String>::from_sql(&Type::TEXT_ARRAY, &bytes).unwrap(),
            ["red", "green"]
        );
    }

    #[test]
    fn json_documents() {
        assert_eq!(
            &encode(json!(["a"]), &Type::JSONB).unwrap()[..],
            b"\x01[\"a\"]"
        );
        assert_eq!(&encode(json!(["a"]), &Type::JSON).unwrap()[..], b"[\"a\"]");
    }
}
