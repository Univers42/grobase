//! Unit tests for MySQL/MariaDB temporal write-side decisions and lookup predicates.

use super::temporal_write::{
    needs_column_type_lookup, resolve_single_param, temporal_write, TemporalWrite,
};
use super::{DataPlaneError, MysqlValue};
use data_plane_core::temporal::parse_write_text;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[test]
fn f4_timestamp_refuses_civil_and_date_without_zone() {
    let civil_text = "2025-03-09T16:45:10";
    let civil_val = parse_write_text(civil_text).expect("civil");
    match temporal_write("timestamp", "c_timestamp", civil_text, civil_val) {
        TemporalWrite::Refuse(msg) => {
            assert!(msg.contains("c_timestamp"), "missing column: {msg}");
            assert!(msg.contains(civil_text), "missing raw text: {msg}");
            assert!(
                msg.contains("offset") || msg.contains("+00:00"),
                "missing offset hint: {msg}"
            );
        }
        other => panic!("expected Refuse for civil -> timestamp, got {other:?}"),
    }

    let date_text = "2025-03-09";
    let date_val = parse_write_text(date_text).expect("date");
    match temporal_write("timestamp", "c_timestamp", date_text, date_val) {
        TemporalWrite::Refuse(msg) => {
            assert!(msg.contains("c_timestamp"), "missing column: {msg}");
            assert!(msg.contains(date_text), "missing raw text: {msg}");
            assert!(
                msg.contains("offset") || msg.contains("+00:00"),
                "missing offset hint: {msg}"
            );
        }
        other => panic!("expected Refuse for date -> timestamp, got {other:?}"),
    }
}

#[test]
fn f4_timestamp_accepts_instant_as_utc_civil() {
    let offset_text = "2024-02-29T13:45:10+02:00";
    let offset_val = parse_write_text(offset_text).expect("instant");
    assert_eq!(
        temporal_write("timestamp", "created_at", offset_text, offset_val),
        TemporalWrite::Send("2024-02-29 11:45:10".to_string())
    );

    let z_text = "2024-02-29T13:45:10.25Z";
    let z_val = parse_write_text(z_text).expect("instant");
    assert_eq!(
        temporal_write("timestamp", "created_at", z_text, z_val),
        TemporalWrite::Send("2024-02-29 13:45:10.25".to_string())
    );
}

#[test]
fn f4_unzoned_temporal_columns_refuse_instant_with_matching_hint() {
    let offset_text = "2024-02-29T13:45:10+02:00";
    let offset_val = parse_write_text(offset_text).expect("instant");
    let cases = [
        ("datetime", "Send YYYY-MM-DDTHH:MM:SS."),
        ("date", "Send YYYY-MM-DD."),
        ("time", "Send HH:MM:SS."),
        ("year", "Send YYYY."),
    ];
    for (dt, expected_hint) in cases {
        match temporal_write(dt, "due_at", offset_text, offset_val) {
            TemporalWrite::Refuse(msg) => {
                assert!(msg.contains("due_at"), "{dt}: {msg}");
                assert!(msg.contains(offset_text), "{dt}: {msg}");
                assert!(
                    msg.contains(expected_hint),
                    "{dt}: expected hint {expected_hint:?} in {msg:?}"
                );
            }
            other => panic!("expected Refuse for {dt}, got {other:?}"),
        }
    }
}

#[test]
fn f4_verbatim_for_civil_on_datetime_and_all_shapes_on_non_temporal() {
    let civil_text = "2025-03-09T16:45:10";
    let civil_val = parse_write_text(civil_text).expect("civil");
    assert_eq!(
        temporal_write("datetime", "due_at", civil_text, civil_val),
        TemporalWrite::Verbatim
    );

    let date_text = "2025-03-09";
    let date_val = parse_write_text(date_text).expect("date");
    let instant_text = "2025-03-09T16:45:10+02:00";
    let instant_val = parse_write_text(instant_text).expect("instant");

    for target in ["char", "varchar", "text", "json", "blob", ""] {
        assert_eq!(
            temporal_write(target, "payload", civil_text, civil_val),
            TemporalWrite::Verbatim,
            "civil on {target}"
        );
        assert_eq!(
            temporal_write(target, "payload", date_text, date_val),
            TemporalWrite::Verbatim,
            "date on {target}"
        );
        assert_eq!(
            temporal_write(target, "payload", instant_text, instant_val),
            TemporalWrite::Verbatim,
            "instant on {target}"
        );
    }
}

#[test]
fn f4_lookup_predicate_matches_instant_civil_date_only() {
    for no_lookup_val in [json!("13:45:10"), json!("hello"), json!(42), Value::Null] {
        let cols = vec![("col".to_string(), no_lookup_val.clone())];
        assert!(
            !needs_column_type_lookup(&cols),
            "expected no lookup for {no_lookup_val:?}"
        );
    }

    for lookup_val in [
        json!("2024-02-29T13:45:10+02:00"),
        json!("2024-02-29T13:45:10"),
        json!("2024-02-29"),
    ] {
        let cols = vec![
            ("name".to_string(), json!("alice")),
            ("ts".to_string(), lookup_val.clone()),
        ];
        assert!(
            needs_column_type_lookup(&cols),
            "expected lookup for {lookup_val:?}"
        );
    }
}

#[test]
fn f4_resolve_single_param_enforces_timestamp_and_passes_null() {
    let mut col_types = BTreeMap::new();
    col_types.insert("c_timestamp".to_string(), "timestamp".to_string());
    col_types.insert("c_text".to_string(), "varchar".to_string());

    let err = resolve_single_param("c_timestamp", &json!("2025-03-09T16:45:10"), &col_types)
        .expect_err("civil into timestamp must fail");
    assert!(matches!(err, DataPlaneError::Conflict { .. }));

    let ok_ts = resolve_single_param(
        "c_timestamp",
        &json!("2025-03-09T16:45:10+02:00"),
        &col_types,
    )
    .expect("instant into timestamp");
    assert_eq!(ok_ts, MysqlValue::Bytes(b"2025-03-09 14:45:10".to_vec()));

    let ok_null = resolve_single_param("c_timestamp", &Value::Null, &col_types).expect("null");
    assert_eq!(ok_null, MysqlValue::NULL);

    let ok_text = resolve_single_param("c_text", &json!("2025-03-09T16:45:10"), &col_types)
        .expect("civil into varchar");
    assert_eq!(ok_text, MysqlValue::Bytes(b"2025-03-09T16:45:10".to_vec()));
}

/// MySQL 8.0 rounds `DATETIME(0)` to `2025-01-01T00:00:00`; MariaDB 11.4 truncates to `2024-12-31T23:59:59`.
#[test]
fn tw9_civil_datetime_passes_overlong_fraction_verbatim() {
    let civil_text = "2024-12-31T23:59:59.6";
    let civil_val = parse_write_text(civil_text).expect("civil");
    assert_eq!(
        temporal_write("datetime", "due_at", civil_text, civil_val),
        TemporalWrite::Verbatim
    );
}

/// MySQL 8.0 rounds `TIMESTAMP(0)` to `2025-01-01T00:00:00+00:00`; MariaDB 11.4 truncates to `2024-12-31T23:59:59+00:00`.
#[test]
fn tw9_instant_timestamp_sends_utc_civil_with_fraction_intact() {
    let instant_text = "2024-12-31T23:59:59.6+00:00";
    let instant_val = parse_write_text(instant_text).expect("instant");
    assert_eq!(
        temporal_write("timestamp", "created_at", instant_text, instant_val),
        TemporalWrite::Send("2024-12-31 23:59:59.6".to_string())
    );
}

/// MySQL 8.0 rounds `TIMESTAMP(0)` to `2025-01-01T00:00:00+00:00`; MariaDB 11.4 truncates to `2024-12-31T23:59:59+00:00`.
#[test]
fn tw9_offset_instant_timestamp_sends_same_utc_text_with_fraction_intact() {
    let utc_text = "2024-12-31T23:59:59.6+00:00";
    let utc_val = parse_write_text(utc_text).expect("utc instant");
    let offset_text = "2025-01-01T05:29:59.6+05:30";
    let offset_val = parse_write_text(offset_text).expect("offset instant");
    assert_eq!(
        temporal_write("timestamp", "created_at", offset_text, offset_val),
        temporal_write("timestamp", "created_at", utc_text, utc_val)
    );
    assert_eq!(
        temporal_write("timestamp", "created_at", offset_text, offset_val),
        TemporalWrite::Send("2024-12-31 23:59:59.6".to_string())
    );
}
