//! Unit tests for MySQL/MariaDB temporal wire formatting, UTC session pin, and zoned writes.

use super::dial::{build_pool_opts, pinned_opts};
use super::temporal::mysql_value_to_json_for_column;
use super::temporal_write::{temporal_write, TemporalWrite};
use super::{MysqlValue, Opts, PoolOpts};
use data_plane_core::temporal::{parse_write_text, WriteText};
use mysql_async::consts::ColumnType;
use serde_json::{json, Value};
use std::net::IpAddr;

// M1: every temporal column type reads the ruled wire shape on both binary and text paths.
#[test]
fn m1_temporal_columns_read_ruled_wire_shape_binary_and_text() {
    use ColumnType as CT;
    let cases = [
        (
            "date",
            CT::MYSQL_TYPE_DATE,
            MysqlValue::Date(2024, 2, 29, 0, 0, 0, 0),
            &b"2024-02-29"[..],
            "2024-02-29",
        ),
        (
            "newdate",
            CT::MYSQL_TYPE_NEWDATE,
            MysqlValue::Date(2024, 2, 29, 0, 0, 0, 0),
            b"2024-02-29",
            "2024-02-29",
        ),
        (
            "datetime fsp 0",
            CT::MYSQL_TYPE_DATETIME,
            MysqlValue::Date(2024, 2, 29, 13, 45, 10, 0),
            b"2024-02-29 13:45:10",
            "2024-02-29T13:45:10",
        ),
        (
            "datetime2 fsp 2",
            CT::MYSQL_TYPE_DATETIME2,
            MysqlValue::Date(2024, 2, 29, 13, 45, 10, 250_000),
            b"2024-02-29 13:45:10.250000",
            "2024-02-29T13:45:10.25",
        ),
        (
            "datetime fsp 6",
            CT::MYSQL_TYPE_DATETIME,
            MysqlValue::Date(2024, 2, 29, 13, 45, 10, 123_456),
            b"2024-02-29 13:45:10.123456",
            "2024-02-29T13:45:10.123456",
        ),
        (
            "timestamp fsp 0",
            CT::MYSQL_TYPE_TIMESTAMP,
            MysqlValue::Date(2024, 2, 29, 13, 45, 10, 0),
            b"2024-02-29 13:45:10",
            "2024-02-29T13:45:10+00:00",
        ),
        (
            "timestamp2 fsp 2",
            CT::MYSQL_TYPE_TIMESTAMP2,
            MysqlValue::Date(2024, 2, 29, 13, 45, 10, 250_000),
            b"2024-02-29 13:45:10.250000",
            "2024-02-29T13:45:10.25+00:00",
        ),
        (
            "timestamp fsp 6",
            CT::MYSQL_TYPE_TIMESTAMP,
            MysqlValue::Date(2024, 2, 29, 13, 45, 10, 123_456),
            b"2024-02-29 13:45:10.123456",
            "2024-02-29T13:45:10.123456+00:00",
        ),
        (
            "time fsp 0",
            CT::MYSQL_TYPE_TIME,
            MysqlValue::Time(false, 0, 13, 45, 10, 0),
            b"13:45:10",
            "13:45:10",
        ),
        (
            "time2 fsp 2",
            CT::MYSQL_TYPE_TIME2,
            MysqlValue::Time(false, 0, 13, 45, 10, 250_000),
            b"13:45:10.250000",
            "13:45:10.25",
        ),
        (
            "time fsp 6",
            CT::MYSQL_TYPE_TIME,
            MysqlValue::Time(false, 0, 13, 45, 10, 123_456),
            b"13:45:10.123456",
            "13:45:10.123456",
        ),
    ];

    for (label, col_type, bin_val, text_bytes, want) in cases {
        assert_eq!(
            mysql_value_to_json_for_column(bin_val, col_type),
            json!(want),
            "{label} binary"
        );
        assert_eq!(
            mysql_value_to_json_for_column(MysqlValue::Bytes(text_bytes.to_vec()), col_type),
            json!(want),
            "{label} text"
        );
    }
    assert_eq!(
        mysql_value_to_json_for_column(MysqlValue::Int(2024), CT::MYSQL_TYPE_YEAR),
        json!(2024)
    );
}

// M2: zero and partial dates read as JSON null on both value paths.
#[test]
fn m2_zero_and_partial_dates_read_null_on_both_paths() {
    let cases = [
        (
            ColumnType::MYSQL_TYPE_DATE,
            MysqlValue::Date(0, 0, 0, 0, 0, 0, 0),
            b"0000-00-00".to_vec(),
        ),
        (
            ColumnType::MYSQL_TYPE_DATE,
            MysqlValue::Date(2025, 0, 15, 0, 0, 0, 0),
            b"2025-00-15".to_vec(),
        ),
        (
            ColumnType::MYSQL_TYPE_DATETIME,
            MysqlValue::Date(0, 0, 0, 0, 0, 0, 0),
            b"0000-00-00 00:00:00".to_vec(),
        ),
        (
            ColumnType::MYSQL_TYPE_TIMESTAMP,
            MysqlValue::Date(0, 0, 0, 0, 0, 0, 0),
            b"0000-00-00 00:00:00".to_vec(),
        ),
    ];

    for (col_type, bin_val, text_bytes) in cases {
        assert_eq!(
            mysql_value_to_json_for_column(bin_val, col_type),
            Value::Null
        );
        assert_eq!(
            mysql_value_to_json_for_column(MysqlValue::Bytes(text_bytes), col_type),
            Value::Null
        );
    }
}

// M3: TIME duration extremes and >24h values on both binary and text paths.
#[test]
fn m3_time_durations_negative_and_over_24h() {
    let cases = [
        (MysqlValue::Time(true, 34, 22, 59, 59, 0), "-838:59:59"),
        (MysqlValue::Time(false, 34, 22, 59, 59, 0), "838:59:59"),
        (MysqlValue::Time(false, 1, 2, 3, 4, 5), "26:03:04.000005"),
    ];
    for (bin_val, want) in cases {
        assert_eq!(
            mysql_value_to_json_for_column(bin_val, ColumnType::MYSQL_TYPE_TIME),
            json!(want)
        );
        assert_eq!(
            mysql_value_to_json_for_column(
                MysqlValue::Bytes(want.as_bytes().to_vec()),
                ColumnType::MYSQL_TYPE_TIME
            ),
            json!(want)
        );
    }
}

// M5: built Opts pins session time_zone to +00:00 and survives pinned_opts.
#[test]
fn m5_built_opts_pins_session_time_zone_utc() {
    let base = Opts::from_url("mysql://u:pw@db.example:3306/app").expect("opts");
    let opts = build_pool_opts(base, PoolOpts::default(), None);
    assert!(
        opts.init().iter().any(|s| s == "SET time_zone = '+00:00'"),
        "expected UTC session pin in {:?}",
        opts.init()
    );
    let ip: IpAddr = "93.184.216.34".parse().expect("ip");
    let pinned = pinned_opts(&opts, &[ip]);
    assert!(
        pinned
            .init()
            .iter()
            .any(|s| s == "SET time_zone = '+00:00'"),
        "pinned_opts must preserve UTC session pin: {:?}",
        pinned.init()
    );
}

// M8: round-trip by construction from M1 wire outputs through parse_write_text and temporal_write.
#[test]
fn m8_round_trip_by_construction() {
    let date_wire = mysql_value_to_json_for_column(
        MysqlValue::Date(2024, 2, 29, 0, 0, 0, 0),
        ColumnType::MYSQL_TYPE_DATE,
    );
    assert!(matches!(
        parse_write_text(date_wire.as_str().expect("str")),
        Ok(WriteText::Date(_))
    ));

    let dt_wire = mysql_value_to_json_for_column(
        MysqlValue::Date(2024, 2, 29, 13, 45, 10, 250_000),
        ColumnType::MYSQL_TYPE_DATETIME,
    );
    assert!(matches!(
        parse_write_text(dt_wire.as_str().expect("str")),
        Ok(WriteText::Civil(_))
    ));

    let time_wire = mysql_value_to_json_for_column(
        MysqlValue::Time(false, 0, 13, 45, 10, 250_000),
        ColumnType::MYSQL_TYPE_TIME,
    );
    assert!(matches!(
        parse_write_text(time_wire.as_str().expect("str")),
        Ok(WriteText::Time(_))
    ));

    let ts_wire = mysql_value_to_json_for_column(
        MysqlValue::Date(2024, 2, 29, 13, 45, 10, 250_000),
        ColumnType::MYSQL_TYPE_TIMESTAMP,
    );
    let ts_str = ts_wire.as_str().expect("str");
    let parsed = parse_write_text(ts_str).expect("instant");
    assert!(matches!(parsed, WriteText::Instant(_)));
    assert_eq!(
        temporal_write("timestamp", "ts", ts_str, parsed),
        TemporalWrite::Send("2024-02-29 13:45:10.25".to_string())
    );
}

// F3: non-zero calendar/clock values refused by chrono return the server's own text,
// while zero/partial dates still return null.
#[test]
fn f3_invalid_calendar_date_returns_server_text_not_null() {
    let cases = [
        (
            ColumnType::MYSQL_TYPE_DATE,
            MysqlValue::Date(2025, 2, 30, 0, 0, 0, 0),
            b"2025-02-30".to_vec(),
            "2025-02-30",
        ),
        (
            ColumnType::MYSQL_TYPE_DATETIME,
            MysqlValue::Date(2025, 2, 30, 0, 0, 0, 0),
            b"2025-02-30 00:00:00".to_vec(),
            "2025-02-30 00:00:00",
        ),
        (
            ColumnType::MYSQL_TYPE_DATETIME,
            MysqlValue::Date(2025, 2, 30, 13, 45, 10, 250_000),
            b"2025-02-30 13:45:10.250000".to_vec(),
            "2025-02-30 13:45:10.250000",
        ),
        (
            ColumnType::MYSQL_TYPE_DATETIME,
            MysqlValue::Date(2025, 2, 28, 25, 0, 0, 0),
            b"2025-02-28 25:00:00".to_vec(),
            "2025-02-28 25:00:00",
        ),
    ];
    for (col_type, bin_val, text_bytes, want) in cases {
        assert_eq!(
            mysql_value_to_json_for_column(bin_val, col_type),
            json!(want)
        );
        assert_eq!(
            mysql_value_to_json_for_column(MysqlValue::Bytes(text_bytes), col_type),
            json!(want)
        );
    }
    assert_eq!(
        mysql_value_to_json_for_column(
            MysqlValue::Date(0, 0, 0, 0, 0, 0, 0),
            ColumnType::MYSQL_TYPE_DATE
        ),
        Value::Null
    );
    assert_eq!(
        mysql_value_to_json_for_column(
            MysqlValue::Date(2025, 0, 15, 0, 0, 0, 0),
            ColumnType::MYSQL_TYPE_DATE
        ),
        Value::Null
    );
}
