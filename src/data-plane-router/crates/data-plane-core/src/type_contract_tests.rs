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
    assert!(!lexicon("sqlite").unwrap().is_empty());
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
