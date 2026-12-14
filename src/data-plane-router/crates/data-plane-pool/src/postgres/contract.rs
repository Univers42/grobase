/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   contract.rs                                        :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:29:19 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:29:25 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

use super::{ddl::normalize_pg_type, row::decode_col, PgDialect};
use data_plane_core::{
    type_contract::{Auto, ColumnContract},
    type_family::Family,
    type_lexicon::{contract_of, lexicon},
    type_token::{Declared, TypeArg},
    ColumnSchema, DataPlaneResult, ForeignKeyRef, NormalizedType,
};
use std::collections::BTreeMap;

pub(super) struct PgColumnFacts<'a> {
    pub data_type: &'a str,
    pub udt: &'a str,
    pub domain: Option<&'a str>,
    pub char_len: Option<i32>,
    pub num_precision: Option<i32>,
    pub num_scale: Option<i32>,
    pub is_enum: bool,
    /// CockroachDB's own type spelling (`crdb_sql_type`); None on PostgreSQL.
    pub sql_type: Option<&'a str>,
    /// `information_schema.columns.identity_generation` (`ALWAYS` or `BY DEFAULT`).
    pub identity: Option<&'a str>,
    /// `information_schema.columns.column_default`.
    pub default: Option<&'a str>,
}

/// A domain reports its base UDT even when the bind parameter has a distinct OID.
impl PgColumnFacts<'_> {
    pub(super) fn accepts_text_input(&self) -> bool {
        self.domain.is_none()
            && !self.is_enum
            && !matches!(self.data_type, "ARRAY" | "USER-DEFINED")
            && super::text_wire::announces_text_input(self.udt)
    }
}

fn arguments(facts: &PgColumnFacts<'_>) -> Vec<TypeArg> {
    if let Some(len) = facts.char_len {
        return vec![TypeArg::Number(len.into())];
    }
    // Caveat: outside numeric, catalog precision can count bits, not declared digits.
    if let ("numeric", Some(precision)) = (facts.data_type, facts.num_precision) {
        let mut args = vec![TypeArg::Number(precision.into())];
        if let Some(scale) = facts.num_scale {
            args.push(TypeArg::Number(scale.into()));
        }
        return args;
    }
    Vec::new()
}

pub(super) fn auto_of(facts: &PgColumnFacts<'_>) -> Option<Auto> {
    // Check identity_generation before column_default: CockroachDB identity
    // columns also carry a `nextval(...)` default, which would mask ALWAYS.
    match facts.identity {
        Some(g) if g.eq_ignore_ascii_case("ALWAYS") => return Some(Auto::IdentityAlways),
        Some(g) if g.eq_ignore_ascii_case("BY DEFAULT") => return Some(Auto::Identity),
        _ => {}
    }
    let default = facts.default?;
    if default.starts_with("nextval(") || default == "unique_rowid()" {
        return Some(Auto::Identity);
    }
    None
}

pub(super) fn contract(facts: &PgColumnFacts<'_>) -> ColumnContract {
    let key = match facts.data_type {
        "USER-DEFINED" if facts.is_enum => {
            return ColumnContract {
                family: Family::Enum,
                ..ColumnContract::default()
            };
        }
        // Caveat: extension lookup by UDT name alone can confuse namesakes in other schemas.
        "USER-DEFINED" => facts.udt,
        name => name,
    };
    let declared = Declared {
        key: key.to_ascii_uppercase(),
        args: arguments(facts),
        array_depth: 0,
        clipped: false,
    };
    let mut c = match lexicon("postgresql").and_then(|lex| lex.get(&declared.key)) {
        Some(entry) => contract_of(entry, &declared),
        None => ColumnContract {
            family: Family::Unknown,
            ..ColumnContract::default()
        },
    };
    c.auto = auto_of(facts);
    c.text_input = facts.accepts_text_input();
    c
}

fn dialect_contract(
    dialect: PgDialect,
    facts: &PgColumnFacts<'_>,
    inferred: bool,
) -> Option<ColumnContract> {
    let mut column = match dialect {
        PgDialect::Postgres => contract(facts),
        PgDialect::Cockroach => super::cockroach_contract::contract(facts),
    };
    column.text_input &= !inferred;
    Some(column)
}

pub(super) fn decode_column(
    row: &tokio_postgres::Row,
    table: &str,
    dialect: PgDialect,
    enums: &BTreeMap<String, Vec<String>>,
    fks: &BTreeMap<(String, String), ForeignKeyRef>,
) -> DataPlaneResult<ColumnSchema> {
    const SOURCE: &str = "information_schema.columns";
    let name: String = decode_col(row, 1, SOURCE)?;
    let udt: String = decode_col(row, 2, SOURCE)?;
    let data_type: String = decode_col(row, 3, SOURCE)?;
    let is_nullable: String = decode_col(row, 4, SOURCE)?;
    let default: Option<String> = decode_col(row, 5, SOURCE)?;
    let sql_type: Option<String> = decode_col(row, 10, SOURCE)?;
    let identity: Option<String> = decode_col(row, 11, SOURCE)?;
    let domain: Option<String> = decode_col(row, 12, SOURCE)?;
    let labels = enums.get(&udt);
    let facts = PgColumnFacts {
        data_type: &data_type,
        udt: &udt,
        domain: domain.as_deref(),
        char_len: decode_col(row, 7, SOURCE)?,
        num_precision: decode_col(row, 8, SOURCE)?,
        num_scale: decode_col(row, 9, SOURCE)?,
        is_enum: labels.is_some(),
        sql_type: sql_type.as_deref(),
        identity: identity.as_deref(),
        default: default.as_deref(),
    };
    let enum_values = labels.filter(|_| data_type == "USER-DEFINED").cloned();
    let normalized_type = if enum_values.is_some() {
        NormalizedType::Enum
    } else {
        normalize_pg_type(&udt)
    };
    let references = fks.get(&(table.to_owned(), name.clone())).cloned();
    let inferred = false;
    Ok(ColumnSchema {
        contract: dialect_contract(dialect, &facts, inferred),
        name,
        native_type: udt,
        normalized_type,
        nullable: is_nullable.eq_ignore_ascii_case("yes"),
        default,
        enum_values,
        references,
        inferred,
    })
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod auto_tests;

#[cfg(test)]
#[path = "contract_tests.rs"]
mod tests;
