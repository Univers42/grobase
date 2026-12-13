//! PostgreSQL `timetz` binary wire encoder (`TimeTzADT`: 8-byte microseconds + 4-byte west offset).

use bytes::BytesMut;
use chrono::{FixedOffset, NaiveTime, Timelike as _};
use std::error::Error;

fn parse_digits(raw: &str, full: &str, field: &str) -> Result<i32, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "invalid timetz {full:?}: {field} must contain only ASCII digits; use HH:MM:SS[.f]+HH[:MM] or Z"
        ));
    }
    raw.parse::<i32>()
        .map_err(|_| format!("invalid timetz {full:?}: {field} is out of range"))
}

fn parse_offset(off: &str, full: &str) -> Result<FixedOffset, String> {
    let bytes = off.as_bytes();
    let sign = match bytes.first() {
        Some(b'+') => 1_i32,
        Some(b'-') => -1_i32,
        _ => {
            return Err(format!(
                "invalid timetz {full:?}: timezone offset must start with + or - or be Z"
            ));
        }
    };
    let rest = &off[1..];
    let (h, m, s) = match rest.len() {
        2 => (parse_digits(rest, full, "offset hours")?, 0, 0),
        4 => (
            parse_digits(&rest[0..2], full, "offset hours")?,
            parse_digits(&rest[2..4], full, "offset minutes")?,
            0,
        ),
        5 if rest.as_bytes()[2] == b':' => (
            parse_digits(&rest[0..2], full, "offset hours")?,
            parse_digits(&rest[3..5], full, "offset minutes")?,
            0,
        ),
        8 if rest.as_bytes()[2] == b':' && rest.as_bytes()[5] == b':' => (
            parse_digits(&rest[0..2], full, "offset hours")?,
            parse_digits(&rest[3..5], full, "offset minutes")?,
            parse_digits(&rest[6..8], full, "offset seconds")?,
        ),
        _ => {
            return Err(format!(
                "invalid timetz {full:?}: expected offset +HH, +HH:MM, or Z"
            ));
        }
    };
    if h > 15 || m > 59 || s > 59 {
        return Err(format!(
            "invalid timetz {full:?}: timezone offset must be within -15:59..=+15:59"
        ));
    }
    let east_secs = sign * (h * 3600 + m * 60 + s);
    FixedOffset::east_opt(east_secs)
        .ok_or_else(|| format!("invalid timetz {full:?}: timezone offset out of range"))
}

fn split_timetz(s: &str) -> Result<(&str, FixedOffset), String> {
    if s.is_empty() || s.trim() != s {
        return Err(format!(
            "invalid timetz {s:?}: empty or whitespace-padded value is not allowed"
        ));
    }
    if let Some(time_part) = s.strip_suffix('Z') {
        let utc = FixedOffset::east_opt(0)
            .ok_or_else(|| format!("invalid timetz {s:?}: UTC offset unavailable"))?;
        return Ok((time_part, utc));
    }
    let Some(idx) = s.find(['+', '-']) else {
        return Err(format!(
            "invalid timetz {s:?}: missing timezone offset (expected +HH, +HH:MM, or Z)"
        ));
    };
    let offset = parse_offset(&s[idx..], s)?;
    Ok((&s[..idx], offset))
}

pub(super) fn write_timetz(
    s: &str,
    out: &mut BytesMut,
) -> Result<(), Box<dyn Error + Sync + Send>> {
    let (time_part, offset) =
        split_timetz(s).map_err(|e| -> Box<dyn Error + Sync + Send> { e.into() })?;
    let time: NaiveTime = time_part.parse().map_err(|e| {
        format!("invalid timetz {s:?}: bad time component ({e}); use HH:MM:SS[.f]+HH[:MM] or Z")
    })?;
    let micros = i64::from(time.num_seconds_from_midnight()) * 1_000_000
        + i64::from(time.nanosecond() / 1_000);
    // PostgreSQL TimeTzADT.zone stores seconds west of UTC (opposite sign of ISO-8601).
    let zone_west = -offset.local_minus_utc();
    out.extend_from_slice(&micros.to_be_bytes());
    out.extend_from_slice(&zone_west.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::convert::json_param;
    use bytes::BytesMut;
    use serde_json::json;
    use tokio_postgres::types::{IsNull, Type};

    fn encode_timetz(
        s: &str,
    ) -> Result<(bool, BytesMut), Box<dyn std::error::Error + Sync + Send>> {
        let val = json!(s);
        let mut buf = BytesMut::new();
        let is_null = json_param(&val).to_sql_checked(&Type::TIMETZ, &mut buf)?;
        Ok((matches!(is_null, IsNull::Yes), buf))
    }

    #[test]
    fn timetz_encodes_all_three_spellings_and_rejects_nonsense() {
        // 13:45:10 = 49_510 seconds = 49_510_000_000 microseconds
        let base_us: i64 = (13 * 3600 + 45 * 60 + 10) * 1_000_000;
        let frac_us: i64 = base_us + 123_456;
        // +02:00 is +7200s east of UTC => -7200s west of UTC in PG TimeTzADT.zone
        let plus_2h_west: i32 = -7200;

        let (null1, buf1) = encode_timetz("13:45:10.123456+02").expect("+02 spelling");
        assert!(!null1);
        assert_eq!(buf1.len(), 12);
        assert_eq!(&buf1[..8], &frac_us.to_be_bytes());
        assert_eq!(&buf1[8..12], &plus_2h_west.to_be_bytes());

        let (null2, buf2) = encode_timetz("13:45:10+02:00").expect("+02:00 spelling");
        assert!(!null2);
        assert_eq!(&buf2[..8], &base_us.to_be_bytes());
        assert_eq!(&buf2[8..12], &plus_2h_west.to_be_bytes());

        let (null3, buf3) = encode_timetz("13:45:10Z").expect("Z spelling");
        assert!(!null3);
        assert_eq!(&buf3[..8], &base_us.to_be_bytes());
        assert_eq!(&buf3[8..12], &0i32.to_be_bytes());

        let err = encode_timetz("not-a-timetz").unwrap_err().to_string();
        assert!(err.contains("not-a-timetz"), "{err}");

        let err_no_tz = encode_timetz("13:45:10").unwrap_err().to_string();
        assert!(err_no_tz.contains("13:45:10"), "{err_no_tz}");
    }
}
