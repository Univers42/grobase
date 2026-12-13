use crate::{
    type_family::Family,
    type_lexicon::{contract_of, lexicon, Lexicon},
    type_token::tokenize,
    ColumnSchema,
};

#[test]
fn legacy_column_wire() {
    let wire = r#"{"name":"v","native_type":"TEXT","normalized_type":"text","nullable":true,"default":null,"enum_values":null,"references":null,"inferred":false}"#;
    let col: ColumnSchema = serde_json::from_str(wire).unwrap();
    assert!(col.contract.is_none());
    assert_eq!(serde_json::to_string(&col).unwrap(), wire);
}

#[test]
fn embedded_lexicons() {
    for engine in [
        "sqlite",
        "postgresql",
        "mssql",
        "cockroachdb",
        "mysql",
        "mariadb",
    ] {
        let lex = lexicon(engine).unwrap();
        assert!(!lex.is_empty(), "{engine}");
        assert!(lex.get("NO SUCH TYPE").is_none());
    }
}

// TC9: max_bytes is filled only by engines that declare a byte cap; the SQLite and
// PostgreSQL contracts must serialize byte-for-byte as they did before it existed.
#[test]
fn max_bytes_leaves_sqlite_and_postgres_wire_unchanged() {
    for (engine, declared, wire) in [
        (
            "sqlite",
            "VARCHAR(40)",
            r#"{"family":"text","max_chars":40}"#,
        ),
        (
            "postgresql",
            "CHARACTER VARYING(40)",
            r#"{"family":"text","max_chars":40,"enforced":true}"#,
        ),
    ] {
        let d = tokenize(declared);
        let lex = lexicon(engine).unwrap();
        let c = contract_of(lex.get(&d.key).unwrap(), &d);
        assert_eq!(serde_json::to_string(&c).unwrap(), wire, "{engine}");
    }
}

// SQLite accepts any type name; a name PostgreSQL or MySQL documents carries their family.
#[test]
fn sqlite_borrows_documented_names() {
    let lex = lexicon("sqlite").unwrap();
    for (name, family) in [
        ("YEAR", Family::Year),
        ("UUID", Family::Uuid),
        ("TIMESTAMPTZ", Family::DatetimeTz),
        ("TIMESTAMP", Family::Datetime),
        ("LONGTEXT", Family::Text),
    ] {
        let entry = lex.get(&tokenize(name).key).unwrap();
        assert_eq!(entry.bits.family(), family, "{name}");
        // Only the family is lent: MySQL's YEAR stops at 2155, a SQLite column does not.
        assert!(entry.params.is_empty() && entry.min.is_none() && entry.max.is_none());
    }
    assert!(lex.get("FOO").is_none());
}

#[test]
fn positional_caps_and_future_names() {
    let lex = Lexicon::parse(
        r#"{"types":[
 {"key":"A","family":"future","modifiers":["future","unsigned"]},
 {"key":"B","family":"date","borrowed":"other"},
 {"key":"C","family":"decimal","min":"0","max":"99","params":[
 {"meaning":"precision","enforced":false},{"meaning":"scale","enforced":true},
 {"meaning":"future","enforced":false},{"meaning":"max_chars","enforced":true}]}]}"#,
    )
    .unwrap();
    let get = |s| {
        let d = tokenize(s);
        contract_of(lex.get(&d.key).unwrap(), &d)
    };
    let a = get("A");
    assert_eq!(a.family, Family::Unknown);
    assert_eq!(a.modifiers, ["unsigned"]);
    assert_eq!(get("B").family, Family::Date);
    let c = get("C(foo,-2,99,4,50)");
    assert_eq!(
        (c.precision, c.scale, c.max_chars, c.enforced),
        (None, Some(-2), Some(4), true)
    );
    assert_eq!(
        (c.min.as_deref(), c.max.as_deref()),
        (Some("0"), Some("99"))
    );
    assert!(!get("C(5,2)").enforced);
    let invalid = get("C(-1,2147483648,1,-2)");
    assert_eq!(
        (
            invalid.precision,
            invalid.scale,
            invalid.max_chars,
            invalid.enforced
        ),
        (None, None, None, false)
    );
}

#[test]
fn auto_variants_serialize_and_round_trip() {
    use crate::type_contract::Auto;
    for (variant, json) in [
        (Auto::Identity, r#""identity""#),
        (Auto::IdentityAlways, r#""identity_always""#),
    ] {
        assert_eq!(serde_json::to_string(&variant).unwrap(), json);
        assert_eq!(serde_json::from_str::<Auto>(json).unwrap(), variant);
    }
}
