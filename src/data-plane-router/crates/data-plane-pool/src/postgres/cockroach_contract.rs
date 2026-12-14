//! Pure CockroachDB column contract: catalog facts → [`ColumnContract`]. No I/O.
//! `information_schema.columns.data_type` borrows PostgreSQL spellings (INT4
//! reads "integer", a capped STRING(40) reads "text"), so the declared type is
//! read from CockroachDB's own `crdb_sql_type` instead.

use super::contract::PgColumnFacts;
use data_plane_core::{
    type_contract::ColumnContract,
    type_family::Family,
    type_lexicon::{contract_of, lexicon},
    type_token::{tokenize, Declared, TypeArg},
};

pub(super) fn contract(facts: &PgColumnFacts<'_>) -> ColumnContract {
    if facts.data_type == "USER-DEFINED" && facts.is_enum {
        return ColumnContract {
            family: Family::Enum,
            ..ColumnContract::default()
        };
    }
    let Some(sql_type) = facts.sql_type else {
        return unknown();
    };
    // The element type of an array is a later unit; describe the array itself.
    let declared = if facts.data_type == "ARRAY" {
        Declared {
            key: "ARRAY".to_string(),
            ..Declared::default()
        }
    } else {
        declared(sql_type, facts.char_len)
    };
    let mut c = match lexicon("cockroachdb").and_then(|lex| lex.get(&declared.key)) {
        Some(entry) => contract_of(entry, &declared),
        // A schema-qualified user type that is not an enum has no lexicon entry.
        None => unknown(),
    };
    c.auto = super::contract::auto_of(facts);
    c.text_input =
        matches!(facts.udt, "inet" | "interval" | "bit" | "varbit") && facts.accepts_text_input();
    c
}

fn unknown() -> ColumnContract {
    ColumnContract {
        family: Family::Unknown,
        ..ColumnContract::default()
    }
}

fn declared(sql_type: &str, char_len: Option<i32>) -> Declared {
    // Caveat: cutting at the first " COLLATE" would also clip a quoted type
    // name containing that substring; catalog type spellings never do.
    let base = sql_type.split_once(" COLLATE").map_or(sql_type, |(t, _)| t);
    let tokenized = tokenize(base);
    let mut args = tokenized.args;
    // A bare CHAR is CHAR(1); only the catalog's character_maximum_length says so.
    if args.is_empty() {
        args.extend(char_len.map(|n| TypeArg::Number(n.into())));
    }
    Declared {
        // The catalog prints `"char"`; the lexicon key is `"CHAR"`, quotes included.
        key: tokenized.key.to_ascii_uppercase(),
        args,
        array_depth: 0,
        clipped: false,
    }
}

#[cfg(test)]
#[path = "cockroach_contract_tests.rs"]
mod tests;
