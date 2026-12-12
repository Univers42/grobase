use super::*;
use data_plane_core::binary::hex_bytes;
use rusqlite::{types::ValueRef, Row};

pub(in crate::sqlite) fn nonfinite(number: f64) -> &'static str {
    if number.is_nan() {
        "nan"
    } else if number.is_sign_negative() {
        "-inf"
    } else {
        "inf"
    }
}

fn integer(number: i64, native: &str) -> Value {
    let ty = native.to_ascii_uppercase();
    if ty == "BOOLEAN" && matches!(number, 0 | 1) {
        return json!(number == 1);
    }
    if number.unsigned_abs() > 9_007_199_254_740_991 || ty.contains("BIGINT") || ty.contains("INT8")
    {
        return json!(number.to_string());
    }
    json!(number)
}

/// Caveat: a trailing partial character may be either a split code point
/// or malformed input. Only discard it when the SQL byte cap took effect.
fn text_prefix(bytes: &[u8], len: Option<usize>) -> &[u8] {
    if len.is_some_and(|size| size > bytes.len()) {
        if let Err(err) = std::str::from_utf8(bytes) {
            if err.error_len().is_none() {
                return &bytes[..err.valid_up_to()];
            }
        }
    }
    bytes
}

fn cell(
    value: ValueRef<'_>,
    native: &str,
    len: Option<usize>,
    mut tag: impl FnMut(String),
) -> Value {
    let bytes = match value {
        ValueRef::Null => return Value::Null,
        ValueRef::Integer(number) => return integer(number, native),
        ValueRef::Real(number) if number.is_finite() => return json!(number),
        ValueRef::Real(number) => {
            tag(nonfinite(number).into());
            return Value::Null;
        }
        ValueRef::Blob(bytes) | ValueRef::Text(bytes) => bytes,
    };
    let output = if matches!(value, ValueRef::Blob(_)) {
        tag("bytes".into());
        json!(&hex_bytes(bytes)[2..])
    } else {
        let text = String::from_utf8_lossy(text_prefix(bytes, len));
        if matches!(text, std::borrow::Cow::Owned(_)) {
            tag("badutf8".into());
        }
        json!(text)
    };
    if let Some(size) = len.filter(|size| *size > bytes.len()) {
        tag(format!("trunc:{size}"));
    }
    output
}

fn decode(row: &Row<'_>, fields: &[Column], index: usize, tags: &mut Vec<Value>) -> Result<Value> {
    let mut values = Vec::with_capacity(fields.len());
    for (i, col) in fields.iter().enumerate() {
        let value = row.get_ref(i * 2).map_err(db)?;
        let len = row
            .get::<_, Option<u32>>(i * 2 + 1)
            .map_err(db)?
            .map(|n| n as usize);
        values.push(cell(value, &col.native, len, |tag| {
            tags.push(json!([index, i, tag]))
        }));
    }
    Ok(Value::Array(values))
}

/// SQLite invalidates borrowed values on the next step. Retain just the
/// latest raw sort tuple until we know whether the page ended early.
pub(super) fn candidate(row: &Row<'_>, plan: &Plan) -> Result<Option<Vec<Param>>> {
    let start = plan.fields.len() * 2;
    let mut keys = Vec::with_capacity(plan.keys);
    for index in 0..plan.keys {
        let pos = start + index * 2;
        if row.get::<_, bool>(pos + 1).map_err(db)? {
            return Ok(None);
        }
        keys.push(match row.get_ref(pos).map_err(db)? {
            ValueRef::Text(bytes) => Param::Text(bytes.to_vec()),
            _ => Param::Sql(row.get(pos).map_err(db)?),
        });
    }
    Ok(Some(keys))
}

pub(super) fn edge(plan: &Plan, raw: Option<Vec<Param>>) -> Result<Value> {
    let raw = raw.ok_or_else(cursor::wide)?;
    let keys = raw
        .iter()
        .map(|value| match value {
            Param::Text(bytes) => cursor::Key::from(ValueRef::Text(bytes)),
            Param::Sql(value) => cursor::Key::from(ValueRef::from(value)),
        })
        .collect::<Vec<_>>();
    cursor::issue(&plan.signer, &keys)
}

/// Caveat: NUMERIC affinity can already have rounded a literal on insert.
/// Format the stored REAL in SQLite with enough digits for a round trip.
/// Non-finite values still need the ordinary REAL tag path.
pub(super) fn projection(field: &Column) -> Result<String> {
    let col = quote(&field.name)?;
    let ty = field.native.to_ascii_uppercase();
    let value = if ty.contains("NUMERIC") || ty.contains("DECIMAL") || ty.contains("MONEY") {
        format!("CASE WHEN typeof({col})='real' AND abs({col})<1e999 THEN printf('%!.17g',{col}) WHEN typeof({col})='integer' THEN CAST({col} AS TEXT) ELSE {col} END")
    } else {
        col
    };
    let prefix = format!("coalesce(substr(CAST({value} AS BLOB),1,?1),x'')");
    Ok(format!(
        "CASE typeof({value}) WHEN 'text' THEN CAST({prefix} AS TEXT)
WHEN 'blob' THEN {prefix} ELSE {value} END,octet_length({value})"
    ))
}

pub(super) fn read(conn: &Connection, plan: &Plan) -> Result<Value> {
    let mut stmt = conn.prepare(&plan.sql).map_err(page_error)?;
    let mut stream = stmt
        .query(params_from_iter(&plan.params))
        .map_err(page_error)?;
    let mut rows = Vec::new();
    let mut tags = Vec::new();
    let mut first = Value::Null;
    let mut pending = None;
    let mut more = false;
    while let Some(row) = stream.next().map_err(page_error)? {
        if rows.len() == plan.limit {
            more = true;
            break;
        }
        if rows.is_empty() {
            first = edge(plan, candidate(row, plan)?)?;
        } else {
            pending = Some(candidate(row, plan)?);
        }
        rows.push(decode(row, &plan.fields, rows.len(), &mut tags)?);
    }
    let mut last = match pending {
        Some(keys) => edge(plan, keys)?,
        None => first.clone(),
    };
    if plan.back {
        rows.reverse();
        std::mem::swap(&mut first, &mut last);
        reverse_tags(&mut tags, rows.len())?;
    }
    let cols: Vec<_> = plan
        .fields
        .iter()
        .map(|col| json!({"name":col.name,"type":col.native}))
        .collect();
    Ok(
        json!({"cols":cols,"rows":rows,"tags":tags,"first_key":first,"last_key":last,"has_more":more}),
    )
}

fn reverse_tags(tags: &mut [Value], size: usize) -> Result<()> {
    for tag in tags.iter_mut() {
        let index = tag[0]
            .as_u64()
            .ok_or_else(|| invalid("invalid tag index; retry this window"))?;
        tag[0] = json!(size - 1 - index as usize);
    }
    tags.sort_by_key(|tag| tag[0].as_u64());
    Ok(())
}
