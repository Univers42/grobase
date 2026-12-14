use super::contract::{contract, MssqlColumnFacts};
use data_plane_core::{type_contract::ColumnContract, type_family::Family};

fn facts(data_type: &str) -> MssqlColumnFacts<'_> {
    MssqlColumnFacts {
        data_type,
        octets: None,
        num_precision: None,
        num_scale: None,
        is_identity: false,
        ansi_warnings: true,
    }
}

// The catalog's digits/bits for integers, float and money are not declared caps.
#[test]
fn catalog_digits_are_not_declared_caps() {
    for (dt, prec, scale, family, min, max, mods) in [
        (
            "int",
            Some(10),
            Some(0),
            Family::Integer,
            Some("-2147483648"),
            Some("2147483647"),
            vec![],
        ),
        (
            "tinyint",
            Some(3),
            Some(0),
            Family::Integer,
            Some("0"),
            Some("255"),
            vec!["unsigned"],
        ),
        (
            "smallint",
            Some(5),
            Some(0),
            Family::Integer,
            Some("-32768"),
            Some("32767"),
            vec![],
        ),
        (
            "bigint",
            Some(19),
            Some(0),
            Family::Integer,
            Some("-9223372036854775808"),
            Some("9223372036854775807"),
            vec![],
        ),
        (
            "bit",
            None,
            None,
            Family::Boolean,
            Some("0"),
            Some("1"),
            vec![],
        ),
        (
            "money",
            Some(19),
            Some(4),
            Family::Money,
            Some("-922337203685477.5808"),
            Some("922337203685477.5807"),
            vec![],
        ),
        (
            "float",
            Some(53),
            None,
            Family::Float,
            None,
            None,
            vec!["approximate"],
        ),
        (
            "real",
            Some(24),
            None,
            Family::Float,
            None,
            None,
            vec!["approximate"],
        ),
    ] {
        let mut f = facts(dt);
        f.num_precision = prec;
        f.num_scale = scale;
        let c = contract(&f);
        assert_eq!(c.family, family, "{dt}");
        assert_eq!((c.min.as_deref(), c.max.as_deref()), (min, max), "{dt}");
        assert_eq!(c.modifiers, mods, "{dt}");
        assert_eq!(
            (c.precision, c.scale, c.max_bytes, c.max_chars),
            (None, None, None, None),
            "{dt}"
        );
        assert!(!c.enforced, "{dt}");
        assert!(c.affinity.is_none() && !c.loose && c.auto.is_none(), "{dt}");
    }
}

#[test]
fn decimal_precision_and_scale_follow_ansi_warnings() {
    for (dt, prec, scale, p, s) in [
        ("decimal", Some(10), Some(2), 10u32, 2i32),
        ("numeric", Some(5), Some(0), 5, 0),
        ("decimal", Some(18), Some(0), 18, 0),
    ] {
        let mut f = facts(dt);
        f.num_precision = prec;
        f.num_scale = scale;
        let c = contract(&f);
        assert_eq!(c.family, Family::Decimal, "{dt}");
        assert_eq!((c.precision, c.scale), (Some(p), Some(s)), "{dt}");
        assert!(c.enforced, "{dt}");
        f.ansi_warnings = false;
        assert!(!contract(&f).enforced, "{dt}");
    }
}

#[test]
fn byte_caps_only_for_declared_byte_types() {
    for (dt, octets, family, cap, mods) in [
        (
            "char",
            Some(3),
            Family::Text,
            Some(3u64),
            vec!["fixed_length"],
        ),
        ("varchar", Some(40), Family::Text, Some(40), vec!["large"]),
        ("varchar", Some(-1), Family::Text, None, vec!["large"]),
        (
            "nchar",
            Some(6),
            Family::Text,
            Some(6),
            vec!["fixed_length", "national"],
        ),
        (
            "nvarchar",
            Some(80),
            Family::Text,
            Some(80),
            vec!["large", "national"],
        ),
        (
            "nvarchar",
            Some(256),
            Family::Text,
            Some(256),
            vec!["large", "national"],
        ),
        ("text", Some(2147483647), Family::Text, None, vec!["large"]),
        (
            "ntext",
            Some(2147483646),
            Family::Text,
            None,
            vec!["large", "national"],
        ),
        (
            "binary",
            Some(8),
            Family::Binary,
            Some(8),
            vec!["fixed_length"],
        ),
        (
            "varbinary",
            Some(16),
            Family::Binary,
            Some(16),
            vec!["large"],
        ),
        ("varbinary", Some(-1), Family::Binary, None, vec!["large"]),
        (
            "image",
            Some(2147483647),
            Family::Binary,
            None,
            vec!["large"],
        ),
        ("xml", Some(-1), Family::Xml, None, vec!["large"]),
        ("sql_variant", Some(0), Family::Unknown, None, vec![]),
        ("hierarchyid", Some(892), Family::Unknown, None, vec![]),
        ("geography", Some(-1), Family::Geometry, None, vec![]),
    ] {
        let mut f = facts(dt);
        f.octets = octets;
        let c = contract(&f);
        assert_eq!(c.family, family, "{dt}");
        assert_eq!(c.max_bytes, cap, "{dt}");
        assert_eq!(c.max_chars, None, "{dt}");
        assert_eq!(c.modifiers, mods, "{dt}");
        assert_eq!(c.enforced, cap.is_some(), "{dt}");
    }
}

#[test]
fn temporal_uuid_rowversion_and_clr() {
    for (dt, family) in [
        ("date", Family::Date),
        ("time", Family::Time),
        ("datetime2", Family::Datetime),
        ("datetimeoffset", Family::DatetimeTz),
        ("uniqueidentifier", Family::Uuid),
        // SQL Server's `timestamp` is rowversion, NOT a date.
        ("timestamp", Family::Binary),
        // A CLR user type has no lexicon entry: unknown, no panic.
        ("Point", Family::Unknown),
    ] {
        let c = contract(&facts(dt));
        assert_eq!(c.family, family, "{dt}");
        assert_eq!((c.max_bytes, c.precision), (None, None), "{dt}");
    }
    assert_eq!(
        contract(&facts("datetimeoffset")).modifiers,
        ["with_time_zone"]
    );
    assert_eq!(contract(&facts("timestamp")).modifiers, ["fixed_length"]);
    assert_eq!(contract(&facts("Point")), ColumnContract::default());
}

#[test]
fn nvarchar_wire_json() {
    let mut f = facts("nvarchar");
    f.octets = Some(80);
    assert_eq!(
        serde_json::to_string(&contract(&f)).unwrap(),
        r#"{"family":"text","modifiers":["large","national"],"max_bytes":80,"enforced":true}"#
    );
    f.ansi_warnings = false;
    assert_eq!(
        serde_json::to_string(&contract(&f)).unwrap(),
        r#"{"family":"text","modifiers":["large","national"],"max_bytes":80}"#
    );
}

#[test]
fn mssql_identity_sets_identity_always_and_non_identity_omits_auto() {
    use data_plane_core::type_contract::Auto;

    let mut id = facts("int");
    id.is_identity = true;
    assert_eq!(contract(&id).auto, Some(Auto::IdentityAlways));

    let plain = facts("int");
    assert_eq!(contract(&plain).auto, None);
    let json = serde_json::to_string(&contract(&plain)).unwrap();
    assert!(!json.contains("\"auto\""), "{json}");
}

#[test]
fn plain_schema_golden() {
    let facts = MssqlColumnFacts {
        data_type: "int",
        octets: None,
        num_precision: Some(10),
        num_scale: Some(0),
        is_identity: false,
        ansi_warnings: true,
    };
    let (normalized_type, descriptor) =
        super::contract::describe(&facts, super::type_class::Class::Plain);
    let column = super::ColumnSchema {
        name: "id".into(),
        native_type: "int".into(),
        normalized_type,
        nullable: false,
        default: None,
        enum_values: None,
        references: None,
        inferred: false,
        contract: Some(descriptor),
    };
    let schema = super::schema::descriptor(
        std::collections::BTreeMap::from([("t".into(), vec![column])]),
        &[],
    );
    assert_eq!(
        serde_json::to_string(&schema).unwrap(),
        r#"{"engine":"mssql","tables":[{"name":"t","primary_key":[],"columns":[{"name":"id","native_type":"int","normalized_type":"integer","nullable":false,"default":null,"enum_values":null,"references":null,"inferred":false,"contract":{"family":"integer","min":"-2147483648","max":"2147483647"}}]}]}"#
    );
}
