//! MySQL/MariaDB temporal wire-shape formatting and session UTC pin.

use super::convert::mysql_value_to_json;
use super::*;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use data_plane_core::temporal::{civil_text, date_text, duration_time_text, instant_text};
use mysql_async::consts::ColumnType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TemporalKind {
    Date,
    Datetime,
    Timestamp,
    Time,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DateParts {
    pub(super) y: u16,
    pub(super) mo: u8,
    pub(super) d: u8,
    pub(super) h: u8,
    pub(super) mi: u8,
    pub(super) s: u8,
    pub(super) us: u32,
}

impl DateParts {
    fn ymd(y: u16, mo: u8, d: u8) -> Self {
        Self {
            y,
            mo,
            d,
            h: 0,
            mi: 0,
            s: 0,
            us: 0,
        }
    }
}

pub(super) fn temporal_kind(col_type: ColumnType) -> Option<TemporalKind> {
    match col_type {
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => Some(TemporalKind::Date),
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => {
            Some(TemporalKind::Datetime)
        }
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => {
            Some(TemporalKind::Timestamp)
        }
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => Some(TemporalKind::Time),
        _ => None,
    }
}

/// Format a MySQL value using the column's declared type so binary and text
/// protocol rows produce identical wire shapes.
pub(super) fn mysql_value_to_json_for_column(v: MysqlValue, col_type: ColumnType) -> Value {
    let Some(kind) = temporal_kind(col_type) else {
        return mysql_value_to_json(v);
    };
    match v {
        MysqlValue::NULL => Value::Null,
        MysqlValue::Date(y, mo, d, h, mi, s, us) => format_mysql_date(
            kind,
            DateParts {
                y,
                mo,
                d,
                h,
                mi,
                s,
                us,
            },
        ),
        MysqlValue::Time(neg, days, h, mi, s, us) => format_mysql_time(neg, days, h, mi, s, us),
        MysqlValue::Bytes(bytes) => parse_mysql_text_temporal(kind, &bytes),
        other => mysql_value_to_json(other),
    }
}

pub(super) fn format_mysql_date(kind: TemporalKind, p: DateParts) -> Value {
    // MySQL zero/partial dates (0000-00-00, 2025-00-15) must read as null;
    // chrono accepts year 0000 as astronomical 1 BCE, so reject zero components explicitly.
    if p.y == 0 || p.mo == 0 || p.d == 0 {
        return Value::Null;
    }
    let Some(date) = NaiveDate::from_ymd_opt(i32::from(p.y), u32::from(p.mo), u32::from(p.d))
    else {
        return raw_mysql_date_text(kind, p);
    };
    if kind == TemporalKind::Date {
        return Value::String(date_text(date));
    }
    let Some(time) =
        NaiveTime::from_hms_micro_opt(u32::from(p.h), u32::from(p.mi), u32::from(p.s), p.us)
    else {
        return raw_mysql_date_text(kind, p);
    };
    let dt = NaiveDateTime::new(date, time);
    match kind {
        TemporalKind::Timestamp => {
            Value::String(instant_text(DateTime::from_naive_utc_and_offset(dt, Utc)))
        }
        _ => Value::String(civil_text(dt)),
    }
}

// Non-zero invalid dates/times hold server data; returning null would misreport a populated cell as empty.
fn raw_mysql_date_text(kind: TemporalKind, p: DateParts) -> Value {
    if kind == TemporalKind::Date {
        return Value::String(format!("{:04}-{:02}-{:02}", p.y, p.mo, p.d));
    }
    let base = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        p.y, p.mo, p.d, p.h, p.mi, p.s
    );
    if p.us == 0 {
        Value::String(base)
    } else {
        Value::String(format!("{base}.{:06}", p.us))
    }
}

pub(super) fn format_mysql_time(neg: bool, days: u32, h: u8, mi: u8, s: u8, us: u32) -> Value {
    let total_hours = days * 24 + u32::from(h);
    Value::String(duration_time_text(neg, total_hours, mi, s, us))
}

fn parse_mysql_text_temporal(kind: TemporalKind, bytes: &[u8]) -> Value {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Value::String(data_plane_core::binary::hex_bytes(bytes));
    };
    let parsed = match kind {
        TemporalKind::Date => parse_ymd(text).map(|p| format_mysql_date(TemporalKind::Date, p)),
        TemporalKind::Datetime | TemporalKind::Timestamp => {
            parse_datetime_text(text).map(|p| format_mysql_date(kind, p))
        }
        TemporalKind::Time => parse_duration_text(text)
            .map(|(neg, h, mi, s, us)| Value::String(duration_time_text(neg, h, mi, s, us))),
    };
    // Caveat: if a temporal column arrives on the text protocol in an unparseable
    // shape, pass the UTF-8 string through unchanged rather than failing the row.
    parsed.unwrap_or_else(|| Value::String(text.to_owned()))
}

fn parse_ymd(s: &str) -> Option<DateParts> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y = s[0..4].parse::<u16>().ok()?;
    let mo = s[5..7].parse::<u8>().ok()?;
    let d = s[8..10].parse::<u8>().ok()?;
    Some(DateParts::ymd(y, mo, d))
}

fn parse_fraction_us(frac: &str) -> Option<u32> {
    if frac.is_empty() || frac.len() > 6 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let raw = frac.parse::<u32>().ok()?;
    let scale = 10_u32.pow(6 - frac.len() as u32);
    Some(raw * scale)
}

fn parse_hms_us(s: &str) -> Option<(u8, u8, u8, u32)> {
    let (hms, us) = match s.split_once('.') {
        Some((base, frac)) => (base, parse_fraction_us(frac)?),
        None => (s, 0),
    };
    let b = hms.as_bytes();
    if b.len() != 8 || b[2] != b':' || b[5] != b':' {
        return None;
    }
    let h = hms[0..2].parse::<u8>().ok()?;
    let mi = hms[3..5].parse::<u8>().ok()?;
    let sec = hms[6..8].parse::<u8>().ok()?;
    Some((h, mi, sec, us))
}

fn parse_datetime_text(s: &str) -> Option<DateParts> {
    let (date_part, time_part) = s.split_once([' ', 'T'])?;
    let date = parse_ymd(date_part)?;
    let (h, mi, s, us) = parse_hms_us(time_part)?;
    Some(DateParts {
        h,
        mi,
        s,
        us,
        ..date
    })
}

fn parse_duration_text(s: &str) -> Option<(bool, u32, u8, u8, u32)> {
    let (neg, rest) = match s.strip_prefix('-') {
        Some(tail) => (true, tail),
        None => (false, s),
    };
    let (hms, us) = match rest.split_once('.') {
        Some((base, frac)) => (base, parse_fraction_us(frac)?),
        None => (rest, 0),
    };
    let mut parts = hms.split(':');
    let h_str = parts.next()?;
    let m_str = parts.next()?;
    let s_str = parts.next()?;
    if parts.next().is_some() || h_str.is_empty() || m_str.len() != 2 || s_str.len() != 2 {
        return None;
    }
    let hours = h_str.parse::<u32>().ok()?;
    let minutes = m_str.parse::<u8>().ok()?;
    let seconds = s_str.parse::<u8>().ok()?;
    if minutes > 59 || seconds > 59 {
        return None;
    }
    Some((neg, hours, minutes, seconds, us))
}
