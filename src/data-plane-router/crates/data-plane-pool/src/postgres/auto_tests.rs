use super::*;
use data_plane_core::type_contract::Auto;

fn pg_facts<'a>(identity: Option<&'a str>, default: Option<&'a str>) -> PgColumnFacts<'a> {
    PgColumnFacts {
        data_type: "integer",
        udt: "int4",
        domain: None,
        char_len: None,
        num_precision: None,
        num_scale: None,
        is_enum: false,
        sql_type: None,
        identity,
        default,
    }
}

#[test]
fn postgres_auto_mapping_and_out_cases() {
    assert_eq!(
        contract(&pg_facts(Some("ALWAYS"), None)).auto,
        Some(Auto::IdentityAlways)
    );
    assert_eq!(
        contract(&pg_facts(Some("BY DEFAULT"), None)).auto,
        Some(Auto::Identity)
    );
    assert_eq!(
        contract(&pg_facts(None, Some("nextval('t_a_seq'::regclass)"))).auto,
        Some(Auto::Identity)
    );
    assert_eq!(
        contract(&pg_facts(None, Some("gen_random_uuid()"))).auto,
        None
    );
    assert_eq!(contract(&pg_facts(None, Some("5"))).auto, None);
}

#[test]
fn postgres_plain_column_wire_has_no_auto_key() {
    let json = serde_json::to_string(&contract(&pg_facts(None, None))).unwrap();
    assert!(!json.contains("\"auto\""), "{json}");
}
