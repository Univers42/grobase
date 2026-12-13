//! Unit tests for SQL Server temporal write-side guard.

use super::temporal_write::{
    check_write_columns, column_lookup_query, mssql_column_kind, needs_column_type_lookup,
    write_guard,
};
use super::DataPlaneError;
use data_plane_core::temporal_fit::ColumnKind;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[test]
fn kind_map_covers_all_mssql_temporal_types_and_ignores_others() {
    assert_eq!(mssql_column_kind("date"), Some(ColumnKind::Date));
    assert_eq!(mssql_column_kind("DATE"), Some(ColumnKind::Date));
    assert_eq!(mssql_column_kind("time"), Some(ColumnKind::Time));
    assert_eq!(mssql_column_kind("smalldatetime"), Some(ColumnKind::Civil));
    assert_eq!(mssql_column_kind("datetime"), Some(ColumnKind::Civil));
    assert_eq!(mssql_column_kind("datetime2"), Some(ColumnKind::Civil));
    assert_eq!(
        mssql_column_kind("datetimeoffset"),
        Some(ColumnKind::Instant)
    );
    for non_temporal in ["varchar", "nvarchar", "int", "uniqueidentifier", ""] {
        assert_eq!(
            mssql_column_kind(non_temporal),
            None,
            "{non_temporal} should not map to a temporal kind"
        );
    }
}

#[test]
fn unzoned_columns_refuse_offset_and_z_instants() {
    let mut col_types = BTreeMap::new();
    col_types.insert("c_date".to_string(), "date".to_string());
    col_types.insert("c_time".to_string(), "time".to_string());
    col_types.insert("c_small".to_string(), "smalldatetime".to_string());
    col_types.insert("c_dt".to_string(), "datetime".to_string());
    col_types.insert("c_dt2".to_string(), "datetime2".to_string());

    for col in ["c_date", "c_time", "c_small", "c_dt", "c_dt2"] {
        for text in ["2025-03-09T16:45:10+02:00", "2025-03-09T16:45:10Z"] {
            let cols = vec![(col.to_string(), json!(text))];
            let err = check_write_columns(&cols, &col_types)
                .expect_err(&format!("{text} into {col} must be refused"));
            assert!(
                matches!(err, DataPlaneError::Conflict { .. }),
                "{text} into {col} -> {err:?}"
            );
        }
    }
}

#[test]
fn datetimeoffset_refuses_civil_and_date_only() {
    let mut col_types = BTreeMap::new();
    col_types.insert("c_off".to_string(), "datetimeoffset".to_string());

    for text in ["2025-03-09T16:45:10", "2025-03-09"] {
        let cols = vec![("c_off".to_string(), json!(text))];
        let err = check_write_columns(&cols, &col_types)
            .expect_err(&format!("{text} into datetimeoffset must be refused"));
        assert!(
            matches!(err, DataPlaneError::Conflict { .. }),
            "{text} into datetimeoffset -> {err:?}"
        );
    }
}

#[test]
fn matching_and_non_temporal_pairs_pass() {
    let mut col_types = BTreeMap::new();
    col_types.insert("c_date".to_string(), "date".to_string());
    col_types.insert("c_time".to_string(), "time".to_string());
    col_types.insert("c_small".to_string(), "smalldatetime".to_string());
    col_types.insert("c_dt".to_string(), "datetime".to_string());
    col_types.insert("c_dt2".to_string(), "datetime2".to_string());
    col_types.insert("c_off".to_string(), "datetimeoffset".to_string());
    col_types.insert("c_text".to_string(), "nvarchar".to_string());

    let passing = [
        ("c_date", json!("2025-03-09")),
        ("c_time", json!("16:45:10")),
        ("c_small", json!("2025-03-09T16:45:10")),
        ("c_dt", json!("2025-03-09T16:45:10")),
        ("c_dt2", json!("2025-03-09T16:45:10.1234567")),
        ("c_dt2", json!("2025-03-09")),
        ("c_off", json!("2025-03-09T16:45:10+05:30")),
        ("c_off", json!("2025-03-09T16:45:10Z")),
        ("c_text", json!("2025-03-09T16:45:10+05:30")),
        ("c_off", Value::Null),
        ("missing_col", json!("2025-03-09T16:45:10+05:30")),
    ];
    for (col, val) in passing {
        let cols = vec![(col.to_string(), val.clone())];
        check_write_columns(&cols, &col_types)
            .unwrap_or_else(|e| panic!("expected {val:?} into {col} to pass, got {e:?}"));
    }
}

#[test]
fn no_lookup_when_no_date_like_string() {
    for val in [json!("13:45:10"), json!("hello"), json!(42), Value::Null] {
        let cols = vec![("col".to_string(), val.clone())];
        assert!(
            !needs_column_type_lookup(&cols),
            "expected no lookup for {val:?}"
        );
        assert!(
            write_guard("events", &cols).is_none(),
            "expected no guard for {val:?}"
        );
    }
    let cols = vec![("ts".to_string(), json!("2025-03-09T16:45:10Z"))];
    assert!(write_guard("events", &cols).is_some());
}

#[test]
fn column_lookup_query_binds_resource_whole_as_single_param() {
    let (sql, params) = column_lookup_query("audit.events");
    assert!(sql.contains("SCHEMA_NAME()"), "{sql}");
    assert!(sql.contains("@P1"), "{sql}");
    assert!(!sql.contains("@P2"), "{sql}");
    assert_eq!(params, vec!["audit.events"]);
}

#[test]
fn check_write_columns_prefers_exact_case_before_case_insensitive_match() {
    let mut col_types = BTreeMap::new();
    col_types.insert("Stamp".to_string(), "datetimeoffset".to_string());
    col_types.insert("stamp".to_string(), "datetime2".to_string());

    let pass_cols = vec![("stamp".to_string(), json!("2025-03-09T16:45:10"))];
    check_write_columns(&pass_cols, &col_types).unwrap_or_else(|e| {
        panic!("expected civil text into stamp (datetime2) to pass, got {e:?}")
    });

    let refuse_cols = vec![("Stamp".to_string(), json!("2025-03-09T16:45:10"))];
    let err = check_write_columns(&refuse_cols, &col_types)
        .expect_err("expected civil text into Stamp (datetimeoffset) to be refused");
    assert!(matches!(err, DataPlaneError::Conflict { .. }), "{err:?}");

    let fallback_cols = vec![("STAMP".to_string(), json!("2025-03-09T16:45:10"))];
    let err = check_write_columns(&fallback_cols, &col_types)
        .expect_err("expected case-insensitive fallback to match a temporal column and refuse");
    assert!(matches!(err, DataPlaneError::Conflict { .. }), "{err:?}");
}
