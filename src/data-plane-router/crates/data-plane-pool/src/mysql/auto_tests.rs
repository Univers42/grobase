use super::*;
use data_plane_core::type_contract::Auto;

fn mysql_facts(extra: &str) -> MysqlColumnFacts<'_> {
    MysqlColumnFacts {
        column_type: "int",
        octets: None,
        extra,
        session: Session {
            mariadb: false,
            strict: true,
        },
    }
}

#[test]
fn mysql_auto_word_match_and_out_cases() {
    assert_eq!(
        contract(&mysql_facts("auto_increment")).auto,
        Some(Auto::Identity)
    );
    assert_eq!(
        contract(&mysql_facts("AUTO_INCREMENT")).auto,
        Some(Auto::Identity)
    );
    assert_eq!(contract(&mysql_facts("not_auto_increment_x")).auto, None);
    assert_eq!(contract(&mysql_facts("DEFAULT_GENERATED")).auto, None);
    assert_eq!(contract(&mysql_facts("STORED GENERATED")).auto, None);
    assert_eq!(
        contract(&mysql_facts("on update CURRENT_TIMESTAMP")).auto,
        None
    );
}

#[test]
fn mysql_plain_column_wire_has_no_auto_key() {
    let json = serde_json::to_string(&contract(&mysql_facts(""))).unwrap();
    assert!(!json.contains("\"auto\""), "{json}");
}
