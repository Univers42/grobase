use serde_json::{json, Value};

use crate::temporal::parse_write_text;
use crate::temporal_fit::{needs_column_type_lookup, write_fit, ColumnKind, WriteFit};

#[test]
fn instant_is_refused_for_unzoned_columns_with_matching_hint() {
    let text = "2024-02-29T13:45:10+02:00";
    let parsed = parse_write_text(text).expect("instant");
    let cases = [
        (ColumnKind::Date, "Send YYYY-MM-DD."),
        (ColumnKind::Time, "Send HH:MM:SS."),
        (ColumnKind::Civil, "Send YYYY-MM-DDTHH:MM:SS."),
    ];
    for (kind, hint) in cases {
        match write_fit(kind, "due_at", &parsed) {
            WriteFit::Refuse(msg) => {
                assert!(msg.contains("due_at"), "{kind:?}: {msg}");
                assert!(msg.contains(text), "{kind:?}: {msg}");
                assert!(msg.contains(hint), "{kind:?}: {msg}");
            }
            other => panic!("expected Refuse for {kind:?}, got {other:?}"),
        }
    }
}

#[test]
fn z_instant_is_refused_for_unzoned_columns() {
    let parsed = parse_write_text("2025-03-09T16:45:10Z").expect("instant");
    for kind in [ColumnKind::Date, ColumnKind::Time, ColumnKind::Civil] {
        assert!(
            matches!(write_fit(kind, "ts", &parsed), WriteFit::Refuse(_)),
            "expected Refuse for Z into {kind:?}"
        );
    }
}

#[test]
fn civil_and_date_are_refused_for_instant_column() {
    for text in ["2025-03-09T16:45:10", "2025-03-09"] {
        let parsed = parse_write_text(text).expect("temporal");
        match write_fit(ColumnKind::Instant, "created_at", &parsed) {
            WriteFit::Refuse(msg) => {
                assert!(msg.contains("created_at"), "{text}: {msg}");
                assert!(msg.contains(text), "{text}: {msg}");
                assert!(
                    msg.contains("offset") || msg.contains("+00:00"),
                    "{text}: {msg}"
                );
            }
            other => panic!("expected Refuse for {text} -> Instant, got {other:?}"),
        }
    }
}

#[test]
fn matching_and_compatible_pairs_fit() {
    let date = parse_write_text("2025-03-09").expect("date");
    let time = parse_write_text("16:45:10").expect("time");
    let civil = parse_write_text("2025-03-09T16:45:10").expect("civil");
    let instant = parse_write_text("2025-03-09T16:45:10+02:00").expect("instant");
    let z = parse_write_text("2025-03-09T16:45:10Z").expect("z");

    assert_eq!(write_fit(ColumnKind::Date, "d", &date), WriteFit::Fits);
    assert_eq!(write_fit(ColumnKind::Time, "t", &time), WriteFit::Fits);
    assert_eq!(write_fit(ColumnKind::Civil, "c", &civil), WriteFit::Fits);
    assert_eq!(write_fit(ColumnKind::Civil, "c", &date), WriteFit::Fits);
    assert_eq!(
        write_fit(ColumnKind::Instant, "i", &instant),
        WriteFit::Fits
    );
    assert_eq!(write_fit(ColumnKind::Instant, "i", &z), WriteFit::Fits);
}

#[test]
fn lookup_predicate_matches_instant_civil_and_date_only() {
    for no_lookup in [json!("13:45:10"), json!("hello"), json!(42), Value::Null] {
        let cols = vec![("col".to_string(), no_lookup.clone())];
        assert!(
            !needs_column_type_lookup(&cols),
            "expected no lookup for {no_lookup:?}"
        );
    }
    for lookup in [
        json!("2024-02-29T13:45:10+02:00"),
        json!("2024-02-29T13:45:10"),
        json!("2024-02-29"),
    ] {
        let cols = vec![
            ("name".to_string(), json!("alice")),
            ("ts".to_string(), lookup.clone()),
        ];
        assert!(
            needs_column_type_lookup(&cols),
            "expected lookup for {lookup:?}"
        );
    }
}
