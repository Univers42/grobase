//! Pure MySQL/MariaDB column contract: catalog facts → [`ColumnContract`]. No I/O.
//! Mirrors `mssql::contract`; the lexicon supplies family/modifiers/min/max,
//! this module decides which catalog numbers are a *declared* cap. One adapter
//! serves MySQL, MariaDB and TiDB — the session picks the lexicon.

use super::schema::normalize_mysql_type;
use data_plane_core::{
    type_contract::{Auto, ColumnContract},
    type_family::Family,
    type_lexicon::{contract_of, lexicon, Entry},
    type_token::{tokenize, Declared},
    NormalizedType,
};

pub(super) struct MysqlColumnFacts<'a> {
    /// information_schema.COLUMNS.COLUMN_TYPE, e.g. `int(8) unsigned zerofill`
    pub column_type: &'a str,
    /// CHARACTER_OCTET_LENGTH
    pub octets: Option<u64>,
    /// information_schema.COLUMNS.EXTRA
    pub extra: &'a str,
    /// The session facts read once per describe.
    pub session: Session,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Session {
    /// VERSION() names MariaDB → the `mariadb` lexicon, else the `mysql` one.
    pub mariadb: bool,
    /// The session sql_mode holds STRICT_TRANS_TABLES or STRICT_ALL_TABLES.
    pub strict: bool,
}

// Caveat: the MariaDB choice is by the server's version string — a fork that
//   hides it gets the MySQL lexicon, where `uuid`/`inet4`/`inet6` read as unknown.
pub(super) fn session_of(sql_mode: &str, version: &str) -> Session {
    Session {
        mariadb: version.to_ascii_lowercase().contains("mariadb"),
        // Whole-item match: `NO_STRICT_TRANS_TABLES_LOOKALIKE` is not strict.
        strict: sql_mode.split(',').any(|item| {
            item.trim().eq_ignore_ascii_case("STRICT_TRANS_TABLES")
                || item.trim().eq_ignore_ascii_case("STRICT_ALL_TABLES")
        }),
    }
}

pub(super) fn contract(facts: &MysqlColumnFacts<'_>) -> ColumnContract {
    // Caveat: a `tinyint(1)` holding numbers other than 0/1 still reads as
    //   boolean — the existing behaviour of `normalize_mysql_type`, reused here
    //   so the contract and `normalized_type` never disagree.
    if normalize_mysql_type(facts.column_type).0 == NormalizedType::Boolean {
        return bare_entry("BOOLEAN", facts.session);
    }
    let lower = facts.column_type.trim().to_ascii_lowercase();
    // The label list is data, not type text: never tokenize it nor look for
    // `unsigned` in it — `enum('x unsigned','y')` is a plain enum.
    if lower.starts_with("enum(") {
        return bare_entry("ENUM", facts.session);
    }
    if lower.starts_with("set(") {
        return bare_entry("SET", facts.session);
    }
    let (base, unsigned) = strip_attributes(&lower);
    let mut declared = tokenize(base);
    // MySQL 8 prints `geomcollection`; the lexicon key is GEOMETRYCOLLECTION.
    if declared.key == "GEOMCOLLECTION" {
        declared.key = "GEOMETRYCOLLECTION".to_string();
    }
    // Caveat: MariaDB stores JSON as `longtext` — the catalog cannot tell them
    //   apart, so a MariaDB JSON column's contract says text.
    let lex = lexicon(engine_of(facts.session));
    let Some(entry) = lex.and_then(|l| l.get(&declared.key)) else {
        return unknown();
    };
    let mut c = contract_of(entry, &declared);
    if unsigned {
        apply_unsigned(&mut c, entry);
    }
    c.max_bytes = byte_cap(&declared.key, facts.octets);
    // Caveat: strict is read once per describe on one pooled connection; another
    //   pooled connection could differ (the router never sets sql_mode). With
    //   strict off the engine clips the value and only warns. STRICT_TRANS_TABLES
    //   alone does not refuse on a non-transactional table (MyISAM) after the
    //   first row of a multi-row statement.
    c.enforced = facts.session.strict && (c.enforced || c.max_bytes.is_some());
    c.auto = auto_of(facts.extra);
    c
}

fn auto_of(extra: &str) -> Option<Auto> {
    extra
        .split_ascii_whitespace()
        .any(|w| w.eq_ignore_ascii_case("auto_increment"))
        .then_some(Auto::Identity)
}

fn engine_of(session: Session) -> &'static str {
    if session.mariadb {
        "mariadb"
    } else {
        "mysql"
    }
}

// A lexicon entry with no declared args (boolean, enum, set): no caps, so
// `contract_of` leaves `enforced` false.
fn bare_entry(key: &str, session: Session) -> ColumnContract {
    let declared = Declared {
        key: key.to_string(),
        ..Declared::default()
    };
    match lexicon(engine_of(session)).and_then(|lex| lex.get(key)) {
        Some(entry) => contract_of(entry, &declared),
        None => unknown(),
    }
}

// MySQL always prints the attributes in the order `unsigned zerofill`.
fn strip_attributes(lower: &str) -> (&str, bool) {
    let base = lower.strip_suffix(" zerofill").unwrap_or(lower);
    match base.strip_suffix(" unsigned") {
        Some(base) => (base, true),
        None => (base, false),
    }
}

fn apply_unsigned(c: &mut ColumnContract, entry: &Entry) {
    match c.family {
        Family::Integer => {
            c.min = Some("0".to_string());
            // 2 × signed max + 1 in i128 so BIGINT fits; an unparsable max
            // stays None rather than guessing a range.
            let signed_max = entry.max.as_deref().and_then(|m| m.parse::<i128>().ok());
            c.max = signed_max
                .and_then(|m| m.checked_mul(2)?.checked_add(1))
                .map(|m| m.to_string());
        }
        Family::Decimal | Family::Float => c.min = Some("0".to_string()),
        _ => return,
    }
    // `unsigned` is first in the canonical modifier order.
    if !c.modifiers.iter().any(|m| m == "unsigned") {
        c.modifiers.insert(0, "unsigned".to_string());
    }
}

// Caveat: max_bytes on the four TEXT keys counts bytes in the column's
//   character set, which the contract does not name (utf8mb4: up to 4 bytes
//   per character; latin1: 1). CHAR/VARCHAR/ENUM/SET caps are in characters —
//   their catalog octet number is chars × the charset's widest char, not a cap.
fn byte_cap(key: &str, octets: Option<u64>) -> Option<u64> {
    if !matches!(
        key,
        "BINARY"
            | "VARBINARY"
            | "TINYBLOB"
            | "BLOB"
            | "MEDIUMBLOB"
            | "LONGBLOB"
            | "TINYTEXT"
            | "TEXT"
            | "MEDIUMTEXT"
            | "LONGTEXT"
    ) {
        return None;
    }
    octets.filter(|&n| n > 0)
}

fn unknown() -> ColumnContract {
    ColumnContract {
        family: Family::Unknown,
        ..ColumnContract::default()
    }
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod auto_tests;
