//! Shared write-side temporal fit rule across SQL engines.

use chrono::{DateTime, FixedOffset};
use serde_json::Value;

use crate::temporal::{civil_text, date_text, parse_write_text, WriteText};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    Date,
    Time,
    Civil,
    Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteFit {
    Fits,
    Refuse(String),
}

/// Decide whether `value` fits a column of `kind` without silently dropping
/// or inventing a time zone.
#[must_use]
pub fn write_fit(kind: ColumnKind, column: &str, value: &WriteText) -> WriteFit {
    match (kind, value) {
        (ColumnKind::Date, WriteText::Instant(dt)) => {
            refuse_instant_for_unzoned(dt, column, "Send YYYY-MM-DD.")
        }
        (ColumnKind::Time, WriteText::Instant(dt)) => {
            refuse_instant_for_unzoned(dt, column, "Send HH:MM:SS.")
        }
        (ColumnKind::Civil, WriteText::Instant(dt)) => {
            refuse_instant_for_unzoned(dt, column, "Send YYYY-MM-DDTHH:MM:SS.")
        }
        (ColumnKind::Instant, WriteText::Civil(dt)) => {
            let sent = civil_text(*dt);
            WriteFit::Refuse(format!(
                "\"{sent}\" names no time zone but column {column} stores an instant. \
                 Send it with an offset, e.g. 2025-03-09T16:45:10+00:00."
            ))
        }
        (ColumnKind::Instant, WriteText::Date(d)) => {
            let sent = date_text(*d);
            WriteFit::Refuse(format!(
                "\"{sent}\" names no time zone but column {column} stores an instant. \
                 Send it with an offset, e.g. 2025-03-09T16:45:10+00:00."
            ))
        }
        _ => WriteFit::Fits,
    }
}

fn refuse_instant_for_unzoned(dt: &DateTime<FixedOffset>, column: &str, hint: &str) -> WriteFit {
    let sent = format!("{}{}", civil_text(dt.naive_local()), dt.offset());
    WriteFit::Refuse(format!(
        "\"{sent}\" carries a time zone but column {column} stores a date and time without one. {hint}"
    ))
}

/// True when any written column carries a date, civil datetime, or instant string
/// that requires checking the target column's declared temporal kind.
#[must_use]
pub fn needs_column_type_lookup(columns: &[(String, Value)]) -> bool {
    columns.iter().any(|(_, val)| needs_type_check(val))
}

fn needs_type_check(val: &Value) -> bool {
    let Value::String(text) = val else {
        return false;
    };
    matches!(
        parse_write_text(text),
        Ok(WriteText::Instant(_) | WriteText::Civil(_) | WriteText::Date(_))
    )
}
