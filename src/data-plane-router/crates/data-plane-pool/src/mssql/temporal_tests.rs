use super::convert::column_data_to_json;
use super::Value;
use chrono::NaiveDate;
use tiberius::time::{Date, DateTime, DateTime2, DateTimeOffset, SmallDateTime, Time};
use tiberius::ColumnData;

fn days_since(year: i32, y: i32, m: u32, d: u32) -> i64 {
    let base = NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
    let target = NaiveDate::from_ymd_opt(y, m, d).unwrap();
    target.signed_duration_since(base).num_days()
}

fn hms_secs(h: u64, m: u64, s: u64) -> u64 {
    h * 3600 + m * 60 + s
}

#[test]
fn s1_date_reads_iso_date_and_null() {
    let days = days_since(1, 2024, 2, 29) as u32;
    let cell = ColumnData::Date(Some(Date::new(days)));
    assert_eq!(
        column_data_to_json(cell),
        Value::String("2024-02-29".into())
    );
    assert_eq!(column_data_to_json(ColumnData::Date(None)), Value::Null);
}

#[test]
fn s1_s2_time_reads_trimmed_fraction_midnight_and_null() {
    let scale7 = hms_secs(13, 45, 10) * 10_000_000 + 1_234_567;
    assert_eq!(
        column_data_to_json(ColumnData::Time(Some(Time::new(scale7, 7)))),
        Value::String("13:45:10.1234567".into())
    );

    let scale3 = hms_secs(13, 45, 10) * 1_000 + 250;
    assert_eq!(
        column_data_to_json(ColumnData::Time(Some(Time::new(scale3, 3)))),
        Value::String("13:45:10.25".into())
    );

    assert_eq!(
        column_data_to_json(ColumnData::Time(Some(Time::new(0, 7)))),
        Value::String("00:00:00".into())
    );
    assert_eq!(column_data_to_json(ColumnData::Time(None)), Value::Null);
}

#[test]
fn s1_smalldatetime_reads_civil_text_and_null() {
    let days = days_since(1900, 2024, 2, 29) as u16;
    let mins = (13 * 60 + 45) as u16;
    let cell = ColumnData::SmallDateTime(Some(SmallDateTime::new(days, mins)));
    assert_eq!(
        column_data_to_json(cell),
        Value::String("2024-02-29T13:45:00".into())
    );
    assert_eq!(
        column_data_to_json(ColumnData::SmallDateTime(None)),
        Value::Null
    );
}

#[test]
fn s1_datetime_rounds_1_300s_ticks_to_millisecond_and_null() {
    let days = days_since(1900, 2024, 2, 29) as i32;
    let base_ticks = hms_secs(13, 45, 10) * 300;
    for (ticks, expected) in [
        (37, "2024-02-29T13:45:10.123"),
        (1, "2024-02-29T13:45:10.003"),
        (2, "2024-02-29T13:45:10.007"),
        (299, "2024-02-29T13:45:10.997"),
        (0, "2024-02-29T13:45:10"),
    ] {
        let cell = ColumnData::DateTime(Some(DateTime::new(days, (base_ticks + ticks) as u32)));
        assert_eq!(column_data_to_json(cell), Value::String(expected.into()));
    }
    assert_eq!(column_data_to_json(ColumnData::DateTime(None)), Value::Null);
}

#[test]
fn s1_datetime2_reads_civil_text_and_null() {
    let date = Date::new(days_since(1, 2024, 2, 29) as u32);
    let time = Time::new(hms_secs(13, 45, 10) * 1_000 + 250, 3);
    let cell = ColumnData::DateTime2(Some(DateTime2::new(date, time)));
    assert_eq!(
        column_data_to_json(cell),
        Value::String("2024-02-29T13:45:10.25".into())
    );
    assert_eq!(
        column_data_to_json(ColumnData::DateTime2(None)),
        Value::Null
    );
}

#[test]
fn s1_s3_datetimeoffset_reads_utc_instant_and_null() {
    // 2024-02-29 13:45:10 +02:00 is stored on the TDS wire as UTC 11:45:10 with offset +120.
    let date = Date::new(days_since(1, 2024, 2, 29) as u32);
    let time = Time::new(hms_secs(11, 45, 10) * 10_000_000, 7);
    let cell =
        ColumnData::DateTimeOffset(Some(DateTimeOffset::new(DateTime2::new(date, time), 120)));
    assert_eq!(
        column_data_to_json(cell),
        Value::String("2024-02-29T11:45:10+00:00".into())
    );
    assert_eq!(
        column_data_to_json(ColumnData::DateTimeOffset(None)),
        Value::Null
    );
}

#[test]
fn xml_preserves_text_and_null() {
    let text = "<root>α &amp; β</root>";
    let xml = tiberius::xml::XmlData::new(text);
    assert_eq!(
        column_data_to_json(ColumnData::Xml(Some(std::borrow::Cow::Owned(xml)))),
        Value::String(text.into())
    );
    assert_eq!(column_data_to_json(ColumnData::Xml(None)), Value::Null);
}
