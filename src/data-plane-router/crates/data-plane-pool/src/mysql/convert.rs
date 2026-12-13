/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   convert.rs                                         :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:28:34 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:28:35 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! JSON ↔ native `mysql_async::Value` conversion + row materialization.

use super::*;

pub(super) fn json_to_mysql_value(v: &Value) -> MysqlValue {
    match v {
        Value::Null => MysqlValue::NULL,
        Value::Bool(b) => MysqlValue::Int(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                MysqlValue::Int(i)
            } else if let Some(u) = n.as_u64() {
                MysqlValue::UInt(u)
            } else {
                MysqlValue::Double(n.as_f64().unwrap_or(0.0))
            }
        }
        // Caveat: a fraction longer than the column's precision is rounded by the server, not
        // refused; 23:59:59.6 into a precision-0 column moves to the next second (and the next day).
        Value::String(s) => MysqlValue::Bytes(s.clone().into_bytes()),
        // Arrays + objects become JSON strings — MySQL 5.7+ has a JSON type
        // that accepts string literals.
        other => MysqlValue::Bytes(serde_json::to_vec(other).unwrap_or_default()),
    }
}

// ponytail: irreducible value-conversion match — one arm per `mysql_async::Value`
//   variant (date/time formatting included); each arm is the canonical mapping,
//   nothing to factor out.
pub(super) fn mysql_value_to_json(v: MysqlValue) -> Value {
    match v {
        MysqlValue::NULL => Value::Null,
        MysqlValue::Int(i) => Value::Number(i.into()),
        MysqlValue::UInt(u) => Value::Number(u.into()),
        MysqlValue::Float(f) => json_number_from_f64(f64::from(f)),
        MysqlValue::Double(d) => json_number_from_f64(d),
        // Caveat: the text protocol sends strings and blobs alike as bytes, so
        // a BLOB that happens to be valid UTF-8 reads as text; only invalid
        // UTF-8 is known to be binary and renders as `\x` hex.
        MysqlValue::Bytes(bytes) => match String::from_utf8(bytes) {
            Ok(s) => Value::String(s),
            Err(e) => Value::String(data_plane_core::binary::hex_bytes(e.as_bytes())),
        },
        MysqlValue::Date(y, mo, d, h, mi, s, us) => super::temporal::format_mysql_date(
            super::temporal::TemporalKind::Datetime,
            super::temporal::DateParts {
                y,
                mo,
                d,
                h,
                mi,
                s,
                us,
            },
        ),
        MysqlValue::Time(neg, days, h, mi, s, us) => {
            super::temporal::format_mysql_time(neg, days, h, mi, s, us)
        }
    }
}

pub(super) fn json_number_from_f64(f: f64) -> Value {
    serde_json::Number::from_f64(f)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

pub(super) fn row_to_json(mut row: Row) -> Value {
    let columns: Vec<Column> = row.columns_ref().to_vec();
    let mut out = JsonMap::with_capacity(columns.len());
    for (idx, col) in columns.iter().enumerate() {
        let name = col.name_str().into_owned();
        let raw: MysqlValue = row.take(idx).unwrap_or(MysqlValue::NULL);
        out.insert(
            name,
            super::temporal::mysql_value_to_json_for_column(raw, col.column_type()),
        );
    }
    Value::Object(out)
}
