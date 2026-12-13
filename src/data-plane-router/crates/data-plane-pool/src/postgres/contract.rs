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
    c
}

fn dialect_contract(dialect: PgDialect, facts: &PgColumnFacts<'_>) -> Option<ColumnContract> {
    match dialect {
        PgDialect::Postgres => Some(contract(facts)),
        PgDialect::Cockroach => Some(super::cockroach_contract::contract(facts)),
    }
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
    let labels = enums.get(&udt);
    let facts = PgColumnFacts {
        data_type: &data_type,
        udt: &udt,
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
    Ok(ColumnSchema {
        contract: dialect_contract(dialect, &facts),
        name,
        native_type: udt,
        normalized_type,
        nullable: is_nullable.eq_ignore_ascii_case("yes"),
        default,
        enum_values,
        references,
        inferred: false,
    })
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod auto_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn facts<'a>(data_type: &'a str, udt: &'a str) -> PgColumnFacts<'a> {
        PgColumnFacts {
            data_type,
            udt,
            char_len: None,
            num_precision: None,
            num_scale: None,
            is_enum: false,
            sql_type: None,
            identity: None,
            default: None,
        }
    }

    #[test]
    fn integer_ranges_ignore_catalog_bits_and_generation() {
        for (name, udt, bits, min, max) in [
            ("smallint", "int2", 16, -32768, 32767),
            ("integer", "int4", 32, -2147483648, 2147483647),
            ("bigint", "int8", 64, i64::MIN, i64::MAX),
        ] {
            let mut row = facts(name, udt);
            row.num_precision = Some(bits);
            row.num_scale = Some(0);
            let expected = ColumnContract {
                family: Family::Integer,
                min: Some(min.to_string()),
                max: Some(max.to_string()),
                ..ColumnContract::default()
            };
            assert_eq!(contract(&row), expected);
        }
    }

    #[test]
    fn float_bits_are_not_decimal_precision() {
        for (name, udt, bits) in [("real", "float4", 24), ("double precision", "float8", 53)] {
            let mut row = facts(name, udt);
            row.num_precision = Some(bits);
            let c = contract(&row);
            assert_eq!(c.family, Family::Float);
            assert_eq!(c.precision, None);
            assert!(!c.enforced);
        }
    }

    #[test]
    fn numeric_preserves_zero_scale_and_absent_limits() {
        for (precision, scale) in [(None, None), (Some(10), Some(2)), (Some(5), Some(0))] {
            let mut row = facts("numeric", "numeric");
            row.num_precision = precision;
            row.num_scale = scale;
            let expected = ColumnContract {
                family: Family::Decimal,
                precision: precision.map(|p| p as u32),
                scale,
                enforced: precision.is_some(),
                ..ColumnContract::default()
            };
            assert_eq!(contract(&row), expected);
        }
        let money = contract(&facts("money", "money"));
        assert_eq!(money.family, Family::Money);
        assert_eq!(money.min.as_deref(), Some("-92233720368547758.08"));
        assert_eq!(money.max.as_deref(), Some("92233720368547758.07"));
    }

    #[test]
    fn character_and_domain_lengths_are_caps_but_bits_are_not() {
        for (name, udt, len) in [
            ("character varying", "varchar", None),
            ("character varying", "varchar", Some(12)),
            ("character", "bpchar", Some(3)),
            ("\"char\"", "char", None),
        ] {
            let mut row = facts(name, udt);
            row.char_len = len;
            let c = contract(&row);
            assert_eq!(c.family, Family::Text);
            assert_eq!(c.max_chars, len.map(|n| n as u64));
            assert_eq!(c.enforced, len.is_some());
        }
        let mut row = facts("bit", "bit");
        row.char_len = Some(8);
        let bits = contract(&row);
        assert_eq!(bits.family, Family::Bits);
        assert_eq!(bits.max_chars, None);
        assert!(!bits.enforced);
    }

    #[test]
    fn catalog_names_and_user_defined_types() {
        let timestamp = facts("timestamp with time zone", "timestamptz");
        assert_eq!(contract(&timestamp).family, Family::DatetimeTz);
        let time = facts("time without time zone", "time");
        assert_eq!(contract(&time).family, Family::Time);
        assert_eq!(contract(&facts("ARRAY", "_int4")).family, Family::Array);
        let mut row = facts("USER-DEFINED", "mood");
        row.is_enum = true;
        let expected = ColumnContract {
            family: Family::Enum,
            ..ColumnContract::default()
        };
        assert_eq!(contract(&row), expected);
        let extension = facts("USER-DEFINED", "hstore");
        assert_eq!(contract(&extension), ColumnContract::default());
        let known = facts("USER-DEFINED", "tsvector");
        assert_eq!(contract(&known).family, Family::TextSearch);
    }

    #[test]
    fn postgres_and_cockroach_describe_a_capped_varchar() {
        let mut row = facts("character varying", "varchar");
        row.char_len = Some(40);
        let c = dialect_contract(PgDialect::Postgres, &row).unwrap();
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"family":"text","max_chars":40,"enforced":true}"#
        );
        row.sql_type = Some("VARCHAR(40)");
        let c = dialect_contract(PgDialect::Cockroach, &row).unwrap();
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"family":"text","max_chars":40,"enforced":true}"#
        );
    }
}
