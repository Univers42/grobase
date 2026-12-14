use super::*;

#[test]
fn text_input_wire_contract() {
    for (name, udt, sql, expected) in [
        (
            "bigint",
            "int8",
            "INT8",
            r#"{"family":"integer","min":"-9223372036854775808","max":"9223372036854775807"}"#,
        ),
        ("text", "string", "STRING", r#"{"family":"text"}"#),
    ] {
        assert_eq!(
            serde_json::to_string(&contract(&facts(name, udt, Some(sql)))).unwrap(),
            expected
        );
    }
    assert_eq!(
        serde_json::json!(contract(&facts("inet", "inet", Some("INET"))))["text_input"],
        true
    );
}

#[test]
fn text_input_only_for_probed_types() {
    for ty in super::super::text_wire::TEXT_WIRE_TYPES {
        let name = ty.name();
        let sql = name.to_ascii_uppercase();
        let actual = contract(&facts(name, name, Some(&sql)));
        assert_eq!(
            actual.text_input,
            matches!(name, "inet" | "interval" | "bit" | "varbit"),
            "{name}"
        );
    }
}

fn facts<'a>(data_type: &'a str, udt: &'a str, sql_type: Option<&'a str>) -> PgColumnFacts<'a> {
    PgColumnFacts {
        data_type,
        udt,
        domain: None,
        char_len: None,
        num_precision: None,
        num_scale: None,
        is_enum: false,
        sql_type,
        identity: None,
        default: None,
    }
}

fn plain(family: Family) -> ColumnContract {
    ColumnContract {
        family,
        ..ColumnContract::default()
    }
}

fn int(min: &str, max: &str) -> ColumnContract {
    let mut c = plain(Family::Integer);
    c.min = Some(min.to_string());
    c.max = Some(max.to_string());
    c
}

fn decimal(precision: Option<u32>, scale: Option<i32>) -> ColumnContract {
    ColumnContract {
        family: Family::Decimal,
        precision,
        scale,
        enforced: precision.is_some(),
        ..ColumnContract::default()
    }
}

fn text(cap: Option<u64>, fixed: bool) -> ColumnContract {
    let mut c = plain(Family::Text);
    if fixed {
        c.modifiers.push("fixed_length".to_string());
    }
    c.max_chars = cap;
    c.enforced = cap.is_some();
    c
}

fn mods(family: Family, names: &[&str]) -> ColumnContract {
    ColumnContract {
        family,
        modifiers: names.iter().map(|s| s.to_string()).collect(),
        ..ColumnContract::default()
    }
}

// Family and modifiers come from the embedded lexicon, not from a guess.
fn lex_contract(key: &str) -> ColumnContract {
    let bits = lexicon("cockroachdb").unwrap().get(key).unwrap().bits;
    ColumnContract {
        family: bits.family(),
        modifiers: bits.modifier_names().map(String::from).collect(),
        ..ColumnContract::default()
    }
}

// `udt_name` is not an input of this contract, so the fixture leaves it out.
fn row(data_type: &str, sql_type: &str, char_len: Option<i32>) -> ColumnContract {
    let mut f = facts(data_type, "", Some(sql_type));
    f.char_len = char_len;
    contract(&f)
}

// Every row was read from a live CockroachDB v24.3.20 information_schema.columns.
#[test]
fn live_catalog_rows_describe_the_declared_type() {
    let int8 = int("-9223372036854775808", "9223372036854775807");
    assert_eq!(row("bigint", "INT8", None), int8);
    assert_eq!(
        row("integer", "INT4", None),
        int("-2147483648", "2147483647")
    );
    assert_eq!(row("smallint", "INT2", None), int("-32768", "32767"));
    assert_eq!(row("boolean", "BOOL", None), plain(Family::Boolean));
    assert_eq!(
        row("numeric", "DECIMAL(10,2)", None),
        decimal(Some(10), Some(2))
    );
    assert_eq!(row("numeric", "DECIMAL", None), decimal(None, None));
    assert_eq!(row("numeric", "DECIMAL(5)", None), decimal(Some(5), None));
    let approximate = mods(Family::Float, &["approximate"]);
    assert_eq!(row("double precision", "FLOAT8", None), approximate);
    assert_eq!(row("real", "FLOAT4", None), approximate);
    assert_eq!(row("text", "STRING", None), text(None, false));
    assert_eq!(row("text", "STRING(40)", Some(40)), text(Some(40), false));
    assert_eq!(
        row("character varying", "VARCHAR(40)", Some(40)),
        text(Some(40), false)
    );
    assert_eq!(row("character", "CHAR(3)", Some(3)), text(Some(3), true));
    assert_eq!(row("character", "CHAR", Some(1)), text(Some(1), true));
    assert_eq!(row("text", "STRING COLLATE en", None), text(None, false));
    assert_eq!(row("\"char\"", "\"char\"", None), text(None, true));
    assert_eq!(row("bytea", "BYTES", None), lex_contract("BYTES"));
    assert_eq!(
        row("bit", "BIT(8)", Some(8)),
        mods(Family::Bits, &["fixed_length"])
    );
    assert_eq!(
        row("bit varying", "VARBIT(16)", Some(16)),
        plain(Family::Bits)
    );
    assert_eq!(
        row("time without time zone", "TIME(3)", None),
        plain(Family::Time)
    );
    let timestamptz = lex_contract("TIMESTAMPTZ");
    assert_eq!(
        row("timestamp with time zone", "TIMESTAMPTZ", None),
        timestamptz
    );
    assert_eq!(row("uuid", "UUID", None), plain(Family::Uuid));
    assert_eq!(row("jsonb", "JSONB", None), plain(Family::Json));
    assert_eq!(row("ARRAY", "INT8[]", None), plain(Family::Array));
    assert_eq!(row("ARRAY", "STRING[]", None), plain(Family::Array));
    assert_eq!(
        row("USER-DEFINED", "GEOGRAPHY", None),
        lex_contract("GEOGRAPHY")
    );
}

#[test]
fn a_user_defined_enum_is_the_enum_family() {
    let mut f = facts("USER-DEFINED", "mood", Some("public.mood"));
    f.is_enum = true;
    assert_eq!(contract(&f), plain(Family::Enum));
}

#[test]
fn integer_in_the_catalog_is_int4_not_cockroach_integer() {
    let c = contract(&facts("integer", "int4", Some("INT4")));
    assert_eq!(c.family, Family::Integer);
    assert_eq!(c.min.as_deref(), Some("-2147483648"));
    assert_eq!(c.max.as_deref(), Some("2147483647"));
}

#[test]
fn a_column_without_its_sql_type_is_unknown() {
    assert_eq!(
        contract(&facts("text", "text", None)),
        ColumnContract::default()
    );
}

#[test]
fn a_user_type_that_is_not_an_enum_is_unknown() {
    let f = facts("USER-DEFINED", "thing", Some("public.thing"));
    assert_eq!(contract(&f), ColumnContract::default());
}

#[test]
fn string_cap_wire_json() {
    let mut f = facts("text", "text", Some("STRING(40)"));
    f.char_len = Some(40);
    assert_eq!(
        serde_json::to_string(&contract(&f)).unwrap(),
        r#"{"family":"text","max_chars":40,"enforced":true}"#
    );
}

#[test]
fn cockroach_auto_mapping_trap_and_out_cases() {
    use data_plane_core::type_contract::Auto;

    let mut always = facts("integer", "int4", Some("INT4"));
    always.identity = Some("ALWAYS");
    // CockroachDB trap: identity columns also carry a nextval(...) default.
    always.default = Some("nextval('public.t_c_seq'::REGCLASS)");
    assert_eq!(contract(&always).auto, Some(Auto::IdentityAlways));

    let mut by_default = facts("integer", "int4", Some("INT4"));
    by_default.identity = Some("BY DEFAULT");
    by_default.default = Some("nextval('public.t_d_seq'::REGCLASS)");
    assert_eq!(contract(&by_default).auto, Some(Auto::Identity));

    let mut nextval = facts("integer", "int4", Some("INT4"));
    nextval.default = Some("nextval('public.own_seq'::REGCLASS)");
    assert_eq!(contract(&nextval).auto, Some(Auto::Identity));

    let mut serial = facts("bigint", "int8", Some("INT8"));
    serial.default = Some("unique_rowid()");
    assert_eq!(contract(&serial).auto, Some(Auto::Identity));

    let mut uuid = facts("uuid", "uuid", Some("UUID"));
    uuid.default = Some("gen_random_uuid()");
    assert_eq!(contract(&uuid).auto, None);
}

#[test]
fn cockroach_plain_column_wire_has_no_auto_key() {
    let json = serde_json::to_string(&contract(&facts("integer", "int4", Some("INT4")))).unwrap();
    assert!(!json.contains("\"auto\""), "{json}");
}
