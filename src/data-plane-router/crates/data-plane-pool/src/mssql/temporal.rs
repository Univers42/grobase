//! SQL Server temporal `ColumnData` → JSON wire text via `data_plane_core::temporal`.

use super::convert::unsupported_column_value;
use super::Value;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike as _, Utc};
use data_plane_core::temporal;
use tiberius::{ColumnData, FromSql as _};

/// A decode error is not NULL because NULL claims the cell is empty when a value exists.
fn decode_or_placeholder<T, E>(
    res: Result<Option<T>, E>,
    format: impl FnOnce(T) -> String,
) -> Value {
    match res {
        Ok(Some(value)) => Value::String(format(value)),
        Ok(None) => Value::Null,
        Err(_) => unsupported_column_value(),
    }
}

/// SQL Server's own datetime text form rounds 1/300 s ticks to the nearest millisecond.
fn round_datetime_to_ms(dt: NaiveDateTime) -> NaiveDateTime {
    let rounded_nanos = ((dt.nanosecond() + 500_000) / 1_000_000) * 1_000_000;
    dt.with_nanosecond(rounded_nanos).unwrap_or(dt)
}

/// Decodes SQL Server date/time `ColumnData` variants using `tiberius`'s
/// `chrono` `FromSql` conversions and formats them with `data_plane_core::temporal`.
/// `DateTimeOffset` decodes via `DateTime<FixedOffset>` and converts to `Utc`
/// because `tiberius` 0.12's `DateTime<Utc>::from_sql` double-subtracts the
/// TDS offset from an already-UTC `datetime2` payload.
pub(super) fn column_to_json(cell: ColumnData<'static>) -> Value {
    match cell {
        ColumnData::Date(_) => {
            decode_or_placeholder(NaiveDate::from_sql(&cell), temporal::date_text)
        }
        ColumnData::Time(_) => {
            decode_or_placeholder(NaiveTime::from_sql(&cell), temporal::time_text)
        }
        ColumnData::DateTime(_) => decode_or_placeholder(NaiveDateTime::from_sql(&cell), |dt| {
            temporal::civil_text(round_datetime_to_ms(dt))
        }),
        ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            decode_or_placeholder(NaiveDateTime::from_sql(&cell), temporal::civil_text)
        }
        // Caveat: datetimeoffset reads as the UTC instant; the offset the row was stored with
        // (+02:00, …) is dropped from the text. The instant is exact.
        ColumnData::DateTimeOffset(_) => {
            decode_or_placeholder(DateTime::<FixedOffset>::from_sql(&cell), |dt| {
                temporal::instant_text(dt.with_timezone(&Utc))
            })
        }
        _ => unsupported_column_value(),
    }
}
