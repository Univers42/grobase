/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   temporal.rs                                        :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/13 21:15:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/13 21:15:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! The one wire text for dates, times, civil datetimes and instants, and the
//! strict parser for text written back. Every engine adapter formats through
//! here, so a value reads the same whichever engine holds it.

use std::fmt;

use chrono::{
    DateTime, Datelike as _, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone as _,
    Timelike as _, Utc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteText {
    Date(NaiveDate),
    Time(NaiveTime),
    Civil(NaiveDateTime),
    Instant(DateTime<FixedOffset>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporalTextError {
    input: String,
    reason: String,
}

impl TemporalTextError {
    fn new(input: &str, reason: impl Into<String>) -> Self {
        Self {
            input: input.to_owned(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for TemporalTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not a date or time this column can take: {}. \
             Use YYYY-MM-DD, HH:MM:SS, YYYY-MM-DDTHH:MM:SS, or the last one followed by Z or +HH:MM.",
            self.input, self.reason
        )
    }
}

impl std::error::Error for TemporalTextError {}

fn push_fraction(out: &mut String, nanos: u32) {
    // Chrono encodes a leap second as nanos >= 1e9; the wire keeps 9 digits.
    let subsec = nanos % 1_000_000_000;
    if subsec == 0 {
        return;
    }
    let buf = format!("{subsec:09}");
    out.push('.');
    out.push_str(buf.trim_end_matches('0'));
}

#[must_use]
pub fn date_text(date: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

#[must_use]
pub fn time_text(time: NaiveTime) -> String {
    let mut out = format!(
        "{:02}:{:02}:{:02}",
        time.hour(),
        time.minute(),
        time.second()
    );
    push_fraction(&mut out, time.nanosecond());
    out
}

/// MySQL TIME is a duration: it goes over 24 h and below zero, so it is not a NaiveTime.
#[must_use]
pub fn duration_time_text(
    negative: bool,
    hours: u32,
    minutes: u8,
    seconds: u8,
    micros: u32,
) -> String {
    let sign = if negative { "-" } else { "" };
    let mut out = format!("{sign}{hours:02}:{minutes:02}:{seconds:02}");
    push_fraction(&mut out, (micros % 1_000_000) * 1_000);
    out
}

#[must_use]
pub fn civil_text(value: NaiveDateTime) -> String {
    format!("{}T{}", date_text(value.date()), time_text(value.time()))
}

#[must_use]
pub fn instant_text(value: DateTime<Utc>) -> String {
    format!("{}+00:00", civil_text(value.naive_utc()))
}

/// True when `nanos` has no digit beyond `precision` fractional digits (0..=9).
#[must_use]
pub fn fits_precision(nanos: u32, precision: u8) -> bool {
    if precision >= 9 {
        return true;
    }
    let step = 10_u32.pow(9 - u32::from(precision));
    nanos.is_multiple_of(step)
}

fn parse_digits(raw: &str, text: &str, field: &str) -> Result<u32, TemporalTextError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TemporalTextError::new(
            text,
            format!("{field} must contain only ASCII digits"),
        ));
    }
    raw.parse::<u32>()
        .map_err(|_| TemporalTextError::new(text, format!("{field} is out of range")))
}

fn parse_date_part(part: &str, text: &str) -> Result<NaiveDate, TemporalTextError> {
    let bytes = part.as_bytes();
    if !part.is_ascii() || bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(TemporalTextError::new(
            text,
            "expected a 4-digit year date in YYYY-MM-DD form",
        ));
    }
    let year = parse_digits(&part[0..4], text, "year")?;
    let month = parse_digits(&part[5..7], text, "month")?;
    let day = parse_digits(&part[8..10], text, "day")?;
    // Chrono accepts astronomical year 0000, whereas the wire contract is 0001..=9999.
    if year == 0 {
        return Err(TemporalTextError::new(
            text,
            "year 0000 is outside the allowed 0001..=9999 range",
        ));
    }
    if !(1..=12).contains(&month) {
        return Err(TemporalTextError::new(
            text,
            format!("month {month} does not exist"),
        ));
    }
    NaiveDate::from_ymd_opt(year as i32, month, day)
        .ok_or_else(|| TemporalTextError::new(text, format!("calendar date {part} does not exist")))
}

fn parse_fraction(frac: &str, text: &str) -> Result<u32, TemporalTextError> {
    if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TemporalTextError::new(
            text,
            "fractional seconds must have 1 to 9 digits",
        ));
    }
    let val = parse_digits(frac, text, "fractional seconds")?;
    let scale = 10_u32.pow(9 - frac.len() as u32);
    Ok(val * scale)
}

fn parse_time_part(part: &str, text: &str) -> Result<NaiveTime, TemporalTextError> {
    let (base, nanos) = match part.split_once('.') {
        Some((hms, frac)) => (hms, parse_fraction(frac, text)?),
        None => (part, 0),
    };
    let bytes = base.as_bytes();
    let has_seconds = match bytes.len() {
        5 if base.is_ascii() && bytes[2] == b':' => false,
        8 if base.is_ascii() && bytes[2] == b':' && bytes[5] == b':' => true,
        _ => {
            return Err(TemporalTextError::new(
                text,
                "expected time in HH:MM or HH:MM:SS[.f] form",
            ));
        }
    };
    let hour = parse_digits(&base[0..2], text, "hour")?;
    let minute = parse_digits(&base[3..5], text, "minute")?;
    if !has_seconds && nanos != 0 {
        return Err(TemporalTextError::new(
            text,
            "a fraction needs seconds before it (HH:MM:SS.f)",
        ));
    }
    let second = if has_seconds {
        parse_digits(&base[6..8], text, "second")?
    } else {
        0
    };
    if hour > 23 || minute > 59 || second > 59 {
        return Err(TemporalTextError::new(
            text,
            "time components must be within 00:00:00..=23:59:59",
        ));
    }
    NaiveTime::from_hms_nano_opt(hour, minute, second, nanos)
        .ok_or_else(|| TemporalTextError::new(text, format!("invalid time value {part}")))
}

fn parse_offset(part: &str, text: &str) -> Result<FixedOffset, TemporalTextError> {
    if part == "Z" {
        return FixedOffset::east_opt(0)
            .ok_or_else(|| TemporalTextError::new(text, "invalid UTC offset"));
    }
    let bytes = part.as_bytes();
    if !part.is_ascii() || bytes.len() != 6 || bytes[3] != b':' {
        return Err(TemporalTextError::new(
            text,
            "timezone offset must be Z or +HH:MM / -HH:MM",
        ));
    }
    let sign = match bytes[0] {
        b'+' => 1_i32,
        b'-' => -1_i32,
        _ => {
            return Err(TemporalTextError::new(
                text,
                "timezone offset must start with + or -",
            ));
        }
    };
    let hours = parse_digits(&part[1..3], text, "offset hours")?;
    let minutes = parse_digits(&part[4..6], text, "offset minutes")?;
    if hours > 14 || minutes > 59 {
        return Err(TemporalTextError::new(
            text,
            "timezone offset must be within -14:59..=+14:59",
        ));
    }
    let total_secs = sign * (hours as i32 * 3600 + minutes as i32 * 60);
    FixedOffset::east_opt(total_secs)
        .ok_or_else(|| TemporalTextError::new(text, format!("invalid timezone offset {part}")))
}

fn instant(
    date: NaiveDate,
    time: &str,
    offset: &str,
    text: &str,
) -> Result<WriteText, TemporalTextError> {
    let local = NaiveDateTime::new(date, parse_time_part(time, text)?);
    parse_offset(offset, text)?
        .from_local_datetime(&local)
        .single()
        .map(WriteText::Instant)
        .ok_or_else(|| TemporalTextError::new(text, "ambiguous or invalid instant"))
}

fn parse_civil_or_instant(text: &str, sep_idx: usize) -> Result<WriteText, TemporalTextError> {
    let date = parse_date_part(&text[..sep_idx], text)?;
    let rest = &text[sep_idx + 1..];
    if let Some(time_part) = rest.strip_suffix('Z') {
        return instant(date, time_part, "Z", text);
    }
    if let Some(off_idx) = rest.find(['+', '-']) {
        return instant(date, &rest[..off_idx], &rest[off_idx..], text);
    }
    let time = parse_time_part(rest, text)?;
    Ok(WriteText::Civil(NaiveDateTime::new(date, time)))
}

/// Strict: the whole text must be one of the accepted spellings.
pub fn parse_write_text(text: &str) -> Result<WriteText, TemporalTextError> {
    if text.is_empty() {
        return Err(TemporalTextError::new(text, "empty value is not allowed"));
    }
    if text.trim() != text {
        return Err(TemporalTextError::new(
            text,
            "leading or trailing whitespace is not allowed",
        ));
    }
    if let Some(sep_idx) = text.find(['T', ' ']) {
        return parse_civil_or_instant(text, sep_idx);
    }
    if text.len() == 10 && text.as_bytes().get(4) == Some(&b'-') {
        return parse_date_part(text, text).map(WriteText::Date);
    }
    if text.as_bytes().get(2) == Some(&b':') {
        return parse_time_part(text, text).map(WriteText::Time);
    }
    Err(TemporalTextError::new(
        text,
        "unrecognized date or time format",
    ))
}
