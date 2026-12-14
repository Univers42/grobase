use super::*;
use data_plane_core::DataPlaneError;

#[test]
fn exact_decimal_average() {
    use tokio_postgres::types::{FromSql, Type};
    let raw = br#"{"avg":1.66666666666666666667}"#;
    let result = AggregateJson::<false>::from_sql(&Type::JSON, raw).unwrap();
    assert!(result.0["avg"].is_number());
}

#[test]
fn aggregate_expr_builds_safe_sql() {
    let agg = |func, field: Option<&str>, alias: &str| Aggregate {
        func,
        field: field.map(str::to_string),
        distinct: false,
        alias: alias.to_string(),
    };
    assert_eq!(
        build_aggregate_expr(&agg(AggFunc::Count, None, "cnt")).unwrap(),
        "count(*) AS \"cnt\""
    );
    assert_eq!(
        build_aggregate_expr(&agg(AggFunc::Sum, Some("amount"), "total")).unwrap(),
        "sum(\"amount\") AS \"total\""
    );
    assert_eq!(
        build_aggregate_expr(&agg(AggFunc::Avg, Some("age"), "avg_age")).unwrap(),
        "avg(\"age\") AS \"avg_age\""
    );
    assert_eq!(
        build_aggregate_expr(&agg(AggFunc::Count, Some("id"), "n")).unwrap(),
        "count(\"id\") AS \"n\""
    );
    // DISTINCT
    let cd = Aggregate {
        func: AggFunc::Count,
        field: Some("email".into()),
        distinct: true,
        alias: "uniq".into(),
    };
    assert_eq!(
        build_aggregate_expr(&cd).unwrap(),
        "count(DISTINCT \"email\") AS \"uniq\""
    );
    // count(DISTINCT *) is invalid → distinct requires a field
    let cd_nofield = Aggregate {
        func: AggFunc::Count,
        field: None,
        distinct: true,
        alias: "x".into(),
    };
    assert!(matches!(
        build_aggregate_expr(&cd_nofield).unwrap_err(),
        DataPlaneError::InvalidRequest { .. }
    ));
    // sum/avg/min/max require a field
    assert!(matches!(
        build_aggregate_expr(&agg(AggFunc::Sum, None, "x")).unwrap_err(),
        DataPlaneError::InvalidRequest { .. }
    ));
    // injection in field or alias → InvalidIdentifier (allowlist), never SQL
    assert!(matches!(
        build_aggregate_expr(&agg(AggFunc::Count, Some("a); DROP TABLE t;--"), "x")).unwrap_err(),
        DataPlaneError::InvalidIdentifier { .. }
    ));
    assert!(matches!(
        build_aggregate_expr(&agg(AggFunc::Count, None, "a\" FROM secrets;--")).unwrap_err(),
        DataPlaneError::InvalidIdentifier { .. }
    ));
}
