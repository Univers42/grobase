use super::contract::{contract, session_of, MysqlColumnFacts, Session};
use data_plane_core::{type_contract::ColumnContract, type_family::Family, type_lexicon::lexicon};

const MYSQL: Session = Session {
    mariadb: false,
    strict: true,
};
const MARIA: Session = Session {
    mariadb: true,
    strict: true,
};
const LOOSE: Session = Session {
    mariadb: false,
    strict: false,
};

fn c(column_type: &str, octets: Option<u64>, session: Session) -> ColumnContract {
    let c = contract(&MysqlColumnFacts {
        column_type,
        octets,
        extra: "",
        session,
    });
    assert!(
        c.affinity.is_none() && !c.loose && c.auto.is_none(),
        "{column_type}"
    );
    c
}

fn family(engine: &str, key: &str) -> Family {
    lexicon(engine).unwrap().get(key).unwrap().bits.family()
}

#[test]
fn signed_and_unsigned_integers() {
    let i = c("int", None, MYSQL);
    assert_eq!(i.family, Family::Integer);
    assert_eq!(i.min.as_deref(), Some("-2147483648"));
    assert_eq!(i.max.as_deref(), Some("2147483647"));
    assert!(i.modifiers.is_empty());
    assert!(!i.enforced);
    let u = c("int unsigned", None, MYSQL);
    assert_eq!(u.family, Family::Integer);
    assert_eq!(u.modifiers, vec!["unsigned"]);
    assert_eq!(u.min.as_deref(), Some("0"));
    assert_eq!(u.max.as_deref(), Some("4294967295"));
    assert_eq!(c("int(8) unsigned zerofill", None, MYSQL), u);
    let big = c("bigint unsigned", None, MYSQL);
    assert_eq!(big.min.as_deref(), Some("0"));
    assert_eq!(big.max.as_deref(), Some("18446744073709551615"));
    let tiny = c("tinyint", None, MYSQL);
    assert_eq!(tiny.min.as_deref(), Some("-128"));
    assert_eq!(tiny.max.as_deref(), Some("127"));
    let tiny_u = c("tinyint unsigned", None, MYSQL);
    assert_eq!(tiny_u.min.as_deref(), Some("0"));
    assert_eq!(tiny_u.max.as_deref(), Some("255"));
    let small = c("smallint", None, MYSQL);
    assert_eq!(small.min.as_deref(), Some("-32768"));
    assert_eq!(small.max.as_deref(), Some("32767"));
    let medium_u = c("mediumint unsigned", None, MYSQL);
    assert_eq!(medium_u.min.as_deref(), Some("0"));
    assert_eq!(medium_u.max.as_deref(), Some("16777215"));
}

#[test]
fn display_widths_are_not_caps() {
    assert_eq!(c("int(11)", None, MARIA), c("int", None, MYSQL));
    assert_eq!(
        c("bigint(20) unsigned", None, MARIA),
        c("bigint unsigned", None, MYSQL)
    );
    assert_eq!(
        c("tinyint(3) unsigned", None, MARIA),
        c("tinyint unsigned", None, MYSQL)
    );
    assert_eq!(c("smallint(6)", None, MARIA), c("smallint", None, MYSQL));
    assert_eq!(
        c("mediumint(8) unsigned", None, MARIA),
        c("mediumint unsigned", None, MYSQL)
    );
    let b = c("tinyint(1)", None, MYSQL);
    assert_eq!(b.family, family("mysql", "BOOLEAN"));
    assert_eq!(b.min, None);
    assert_eq!(b.max, None);
    assert!(b.modifiers.is_empty());
    assert_eq!(c("tinyint(1) unsigned", None, MARIA), b);
}

#[test]
fn decimal_and_float_caps() {
    let d = c("decimal(10,2)", None, MYSQL);
    assert_eq!(d.family, Family::Decimal);
    assert_eq!(d.precision, Some(10));
    assert_eq!(d.scale, Some(2));
    assert!(d.enforced);
    let d0 = c("decimal(10,0)", None, MYSQL);
    assert_eq!(d0.precision, Some(10));
    assert_eq!(d0.scale, Some(0));
    assert!(d0.enforced);
    let du = c("decimal(6,3) unsigned", None, MYSQL);
    assert_eq!(du.family, Family::Decimal);
    assert_eq!(du.precision, Some(6));
    assert_eq!(du.scale, Some(3));
    assert_eq!(du.min.as_deref(), Some("0"));
    assert_eq!(du.max, None);
    assert_eq!(du.modifiers, vec!["unsigned"]);
    assert!(du.enforced);
    let f = c("float", None, MYSQL);
    assert_eq!(f.family, family("mysql", "FLOAT"));
    assert_eq!(f.modifiers, vec!["approximate"]);
    assert_eq!(f.max_chars, None);
    assert_eq!(f.precision, None);
    assert!(!f.enforced);
    assert_eq!(c("double", None, MYSQL), f);
    let d102 = c("double(10,2)", None, MYSQL);
    assert_eq!(d102.precision, Some(10));
    assert_eq!(d102.scale, Some(2));
    assert!(d102.enforced);
    let f73 = c("float(7,3)", None, MYSQL);
    assert_eq!(f73.precision, Some(7));
    assert_eq!(f73.scale, Some(3));
    assert!(f73.enforced);
    let fu = c("float unsigned", None, MYSQL);
    assert_eq!(fu.modifiers, vec!["unsigned", "approximate"]);
    assert_eq!(fu.min.as_deref(), Some("0"));
    assert_eq!(fu.max, None);
    let bit = c("bit(8)", None, MYSQL);
    assert_eq!(bit.family, family("mysql", "BIT"));
    assert_eq!(bit.max_bytes, None);
    assert_eq!(bit.precision, None);
    assert!(!bit.enforced);
}

#[test]
fn character_caps_and_byte_caps() {
    let ch = c("char(3)", Some(12), MYSQL);
    assert_eq!(ch.family, Family::Text);
    assert_eq!(ch.max_chars, Some(3));
    assert_eq!(ch.max_bytes, None);
    assert_eq!(ch.modifiers, vec!["fixed_length"]);
    assert!(ch.enforced);
    let v = c("varchar(40)", Some(160), MYSQL);
    assert_eq!(v.family, Family::Text);
    assert_eq!(v.max_chars, Some(40));
    assert_eq!(v.max_bytes, None);
    assert!(v.enforced);
    let loose = c("varchar(40)", Some(160), LOOSE);
    assert_eq!(loose.max_chars, Some(40));
    assert!(!loose.enforced);
    let t = c("tinytext", Some(255), MYSQL);
    assert_eq!(t.family, Family::Text);
    assert_eq!(t.max_bytes, Some(255));
    assert_eq!(t.max_chars, None);
    assert!(t.enforced);
    let tl = c("tinytext", Some(255), LOOSE);
    assert_eq!(tl.max_bytes, Some(255));
    assert!(!tl.enforced);
    for (ty, octets) in [
        ("text", 65535u64),
        ("mediumtext", 16777215),
        ("longtext", 4294967295),
    ] {
        let t = c(ty, Some(octets), MYSQL);
        assert_eq!(t.max_bytes, Some(octets), "{ty}");
        assert_eq!(t.modifiers, vec!["large"], "{ty}");
    }
}

#[test]
fn binary_byte_caps() {
    let b = c("binary(16)", Some(16), MYSQL);
    assert_eq!(b.family, Family::Binary);
    assert_eq!(b.max_bytes, Some(16));
    assert_eq!(b.modifiers, vec!["fixed_length"]);
    assert!(b.enforced);
    let vb = c("varbinary(255)", Some(255), MYSQL);
    assert_eq!(vb.family, Family::Binary);
    assert_eq!(vb.max_bytes, Some(255));
    assert!(vb.enforced);
    for (ty, octets) in [
        ("tinyblob", 255u64),
        ("blob", 65535),
        ("longblob", 4294967295),
    ] {
        let b = c(ty, Some(octets), MYSQL);
        assert_eq!(b.family, Family::Binary, "{ty}");
        assert_eq!(b.max_bytes, Some(octets), "{ty}");
    }
}

#[test]
fn temporal_year_and_json() {
    for (ty, key) in [
        ("date", "DATE"),
        ("time(3)", "TIME"),
        ("datetime(6)", "DATETIME"),
        ("timestamp", "TIMESTAMP"),
        ("timestamp(6)", "TIMESTAMP"),
    ] {
        let t = c(ty, None, MYSQL);
        assert_eq!(t.family, family("mysql", key), "{ty}");
        assert_eq!(t.max_bytes, None, "{ty}");
        assert_eq!(t.precision, None, "{ty}");
        assert!(!t.enforced, "{ty}");
    }
    let y = c("year", None, MYSQL);
    assert_eq!(y.family, family("mysql", "YEAR"));
    assert_eq!(y.min.as_deref(), Some("1901"));
    assert_eq!(y.max.as_deref(), Some("2155"));
    let my = c("year(4)", None, MARIA);
    assert_eq!(my.family, family("mariadb", "YEAR"));
    assert_eq!(my.min.as_deref(), Some("1901"));
    assert_eq!(my.max.as_deref(), Some("2155"));
    assert_eq!(c("json", None, MYSQL).family, family("mysql", "JSON"));
    let maria_json = c("longtext", Some(4294967295), MARIA);
    assert_eq!(maria_json.family, Family::Text);
    assert_eq!(maria_json.max_bytes, Some(4294967295));
}

#[test]
fn choices_geometry_and_unknown() {
    let e = c("enum('a','b','it''s')", Some(16), MYSQL);
    assert_eq!(e.family, family("mysql", "ENUM"));
    assert_eq!(e.max_bytes, None);
    assert_eq!(e.max_chars, None);
    assert!(!e.enforced);
    let eu = c("enum('x unsigned','y')", Some(40), MYSQL);
    assert_eq!(eu.family, family("mysql", "ENUM"));
    assert!(eu.modifiers.is_empty());
    assert_eq!(eu.min, None);
    let s = c("set('x','y')", Some(12), MYSQL);
    assert_eq!(s.family, family("mysql", "SET"));
    assert_eq!(s.max_bytes, None);
    for ty in ["point", "geometry", "linestring", "geomcollection"] {
        assert_eq!(
            c(ty, None, MYSQL).family,
            family("mysql", "GEOMETRY"),
            "{ty}"
        );
    }
    assert_eq!(
        c("geometrycollection", None, MARIA).family,
        family("mariadb", "GEOMETRY")
    );
    for (ty, key) in [("uuid", "UUID"), ("inet4", "INET4"), ("inet6", "INET6")] {
        assert_eq!(c(ty, None, MARIA).family, family("mariadb", key), "{ty}");
    }
    assert_eq!(c("uuid", None, MYSQL), ColumnContract::default());
    assert_eq!(c("frobnicate", None, MYSQL), ColumnContract::default());
    assert_eq!(c("", None, MYSQL), ColumnContract::default());
}

#[test]
fn session_facts() {
    let s = session_of(
        "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE",
        "8.0.46",
    );
    assert!(s.strict);
    assert!(!s.mariadb);
    let s = session_of(
        "STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO",
        "11.4.7-MariaDB-ubu2404",
    );
    assert!(s.strict);
    assert!(s.mariadb);
    let s = session_of("", "8.0.11-TiDB-v8.5.0");
    assert!(!s.strict);
    assert!(!s.mariadb);
    assert!(session_of("strict_all_tables", "x").strict);
    assert!(!session_of("NO_STRICT_TRANS_TABLES_LOOKALIKE", "x").strict);
}

#[test]
fn wire_json() {
    assert_eq!(
        serde_json::to_string(&c("varchar(40)", Some(160), MYSQL)).unwrap(),
        r#"{"family":"text","max_chars":40,"enforced":true}"#
    );
    assert_eq!(
        serde_json::to_string(&c("int unsigned", None, MYSQL)).unwrap(),
        r#"{"family":"integer","modifiers":["unsigned"],"min":"0","max":"4294967295"}"#
    );
}
