use super::{FromSql, JsonCell, Type};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::json;

fn pg_date_bytes(y: i32, m: u32, d: u32) -> [u8; 4] {
    let epoch = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
    let date = NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let days = i32::try_from(date.signed_duration_since(epoch).num_days()).unwrap();
    days.to_be_bytes()
}

fn pg_ts_bytes(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32, micros: u32) -> [u8; 8] {
    let epoch = NaiveDateTime::new(
        NaiveDate::from_ymd_opt(2000, 1, 1).unwrap(),
        NaiveTime::from_hms_opt(0, 0, 0).unwrap(),
    );
    let dt = NaiveDateTime::new(
        NaiveDate::from_ymd_opt(y, m, d).unwrap(),
        NaiveTime::from_hms_micro_opt(hh, mm, ss, micros).unwrap(),
    );
    let us = dt.signed_duration_since(epoch).num_microseconds().unwrap();
    us.to_be_bytes()
}

fn cell(ty: &Type, raw: &[u8]) -> serde_json::Value {
    JsonCell::from_sql(ty, raw).unwrap().0
}

#[test]
fn golden_binary_date_timestamp_and_timestamptz() {
    assert_eq!(
        cell(&Type::DATE, &pg_date_bytes(1, 1, 1)),
        json!("0001-01-01")
    );
    assert_eq!(
        cell(&Type::DATE, &pg_date_bytes(2024, 2, 29)),
        json!("2024-02-29")
    );
    assert_eq!(
        cell(&Type::DATE, &pg_date_bytes(9999, 12, 31)),
        json!("9999-12-31")
    );

    let ts_cases = [
        ((1, 1, 1, 0, 0, 0, 0), "0001-01-01T00:00:00"),
        (
            (2024, 2, 29, 13, 45, 10, 123_456),
            "2024-02-29T13:45:10.123456",
        ),
        ((2024, 2, 29, 13, 45, 10, 250_000), "2024-02-29T13:45:10.25"),
        ((2024, 2, 29, 13, 45, 10, 0), "2024-02-29T13:45:10"),
        (
            (9999, 12, 31, 23, 59, 59, 999_999),
            "9999-12-31T23:59:59.999999",
        ),
    ];
    for ((y, m, d, hh, mm, ss, us), expected) in ts_cases {
        let raw = pg_ts_bytes(y, m, d, hh, mm, ss, us);
        assert_eq!(cell(&Type::TIMESTAMP, &raw), json!(expected));
        assert_eq!(
            cell(&Type::TIMESTAMPTZ, &raw),
            json!(format!("{expected}+00:00"))
        );
    }
}
