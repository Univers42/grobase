use super::journal::read_error;
use data_plane_core::{
    type_contract::{Affinity, Auto, ColumnContract},
    type_family::Family,
    type_lexicon::{contract_of, lexicon},
    type_token::tokenize,
    DataPlaneResult,
};
use rusqlite::Connection;

pub(super) fn affinity(declared: &str) -> Affinity {
    let t = declared.to_ascii_uppercase();
    if t.contains("INT") {
        Affinity::Integer
    } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
        Affinity::Text
    } else if t.is_empty() || t.contains("BLOB") {
        Affinity::Blob
    } else if t.contains("REAL") || t.contains("FLOA") || t.contains("DOUB") {
        Affinity::Real
    } else {
        Affinity::Numeric
    }
}

pub(super) struct TableFacts {
    pub name: String,
    strict: bool,
    without_rowid: bool,
    pk_index: bool,
}

pub(super) fn tables(conn: &Connection, preserve: bool) -> DataPlaneResult<Vec<TableFacts>> {
    let backend = read_error(preserve);
    // A separate PK index distinguishes INTEGER PRIMARY KEY DESC from a rowid alias.
    let mut stmt = conn
        .prepare(
            "SELECT t.name, t.strict, t.wr,
        EXISTS(SELECT 1 FROM pragma_index_list(t.name, 'main') WHERE origin='pk')
 FROM pragma_table_list AS t
 WHERE t.schema='main' AND t.type <> 'view' AND t.name NOT LIKE 'sqlite_%'
 ORDER BY t.name",
        )
        .map_err(backend)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TableFacts {
                name: row.get(0)?,
                strict: row.get(1)?,
                without_rowid: row.get(2)?,
                pk_index: row.get(3)?,
            })
        })
        .map_err(backend)?;
    if preserve {
        rows.collect::<rusqlite::Result<_>>().map_err(backend)
    } else {
        Ok(rows.filter_map(Result::ok).collect())
    }
}

impl TableFacts {
    pub fn contract(&self, native: &str, sole_pk: bool) -> ColumnContract {
        let storage = affinity(native);
        let declared = tokenize(native);
        let mut c = match lexicon("sqlite").and_then(|lex| lex.get(&declared.key)) {
            Some(entry) => contract_of(entry, &declared),
            None => ColumnContract {
                family: fallback(storage, native),
                ..ColumnContract::default()
            },
        };
        c.affinity = Some(storage);
        c.loose = !self.strict;
        if c.family == Family::Integer {
            c.min.get_or_insert_with(|| i64::MIN.to_string());
            c.max.get_or_insert_with(|| i64::MAX.to_string());
        }
        if sole_pk
            && !self.without_rowid
            && !self.pk_index
            && native.eq_ignore_ascii_case("INTEGER")
        {
            c.auto = Some(Auto::Rowid);
        }
        c
    }
}

fn fallback(storage: Affinity, native: &str) -> Family {
    match storage {
        Affinity::Integer => Family::Integer,
        Affinity::Text => Family::Text,
        Affinity::Real => Family::Float,
        Affinity::Blob if !native.is_empty() => Family::Binary,
        _ => Family::Unknown,
    }
}
