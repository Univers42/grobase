//! Pure SQL Server column contract: catalog facts → [`ColumnContract`]. No I/O.
//! Mirrors `postgres::contract`; the lexicon supplies family/modifiers/min/max,
//! this module decides which catalog numbers are a *declared* cap.

use data_plane_core::{
    type_contract::{Auto, ColumnContract},
    type_family::Family,
    type_lexicon::{contract_of, lexicon},
    type_token::{Declared, TypeArg},
};

pub(super) struct MssqlColumnFacts<'a> {
    /// INFORMATION_SCHEMA.COLUMNS.DATA_TYPE
    pub data_type: &'a str,
    /// CHARACTER_OCTET_LENGTH
    pub octets: Option<i32>,
    /// NUMERIC_PRECISION (tinyint)
    pub num_precision: Option<u8>,
    /// NUMERIC_SCALE
    pub num_scale: Option<i32>,
    /// COLUMNPROPERTY(..., 'IsIdentity') = 1
    pub is_identity: bool,
    /// SESSIONPROPERTY('ANSI_WARNINGS') = 1 on this connection
    pub ansi_warnings: bool,
}

// The catalog reports digits for integers (int → 10), BITS for float (53) and
// 19/4 for money — none is a declared cap, so only decimal/numeric pass args.
fn arguments(key: &str, facts: &MssqlColumnFacts<'_>) -> Vec<TypeArg> {
    if !matches!(key, "DECIMAL" | "NUMERIC") {
        return Vec::new();
    }
    let Some(precision) = facts.num_precision else {
        return Vec::new();
    };
    let mut args = vec![TypeArg::Number(precision.into())];
    if let Some(scale) = facts.num_scale {
        args.push(TypeArg::Number(scale.into()));
    }
    args
}

// -1 is `(max)`: no cap. TEXT/NTEXT/IMAGE/XML/HIERARCHYID/SQL_VARIANT report an
// engine limit, not a declaration, so they never carry a byte cap either.
fn byte_cap(key: &str, octets: Option<i32>) -> Option<u64> {
    if !matches!(
        key,
        "CHAR" | "VARCHAR" | "NCHAR" | "NVARCHAR" | "BINARY" | "VARBINARY"
    ) {
        return None;
    }
    u64::try_from(octets?).ok().filter(|&n| n > 0)
}

pub(super) fn contract(facts: &MssqlColumnFacts<'_>) -> ColumnContract {
    let key = facts.data_type.to_ascii_uppercase();
    let Some(entry) = lexicon("mssql").and_then(|lex| lex.get(&key)) else {
        // CLR user types (e.g. dbo.Point) have no lexicon entry.
        return ColumnContract {
            family: Family::Unknown,
            ..ColumnContract::default()
        };
    };
    let declared = Declared {
        args: arguments(&key, facts),
        key,
        array_depth: 0,
        clipped: false,
    };
    let mut c = contract_of(entry, &declared);
    // Caveat: max_bytes counts bytes in the column's stored encoding, which the
    //   contract does not name: UTF-16 for the national types (so it is 2 × the
    //   declared n), the collation's code page for char/varchar (UTF-8 only under
    //   a _UTF8 collation). A client cannot count varchar bytes exactly without
    //   the collation.
    c.max_bytes = byte_cap(&declared.key, facts.octets);
    // Caveat: enforced is read once per describe on one pooled connection; another
    //   pooled connection with a different ANSI_WARNINGS would behave differently
    //   (the router never sets it). With ANSI_WARNINGS OFF the engine truncates
    //   silently instead of refusing.
    c.enforced = facts.ansi_warnings
        && (c.precision.is_some() || c.scale.is_some() || c.max_bytes.is_some());
    if facts.is_identity {
        c.auto = Some(Auto::IdentityAlways);
    }
    c
}

pub(super) fn describe(
    facts: &MssqlColumnFacts<'_>,
    class: super::type_class::Class,
) -> (super::NormalizedType, ColumnContract) {
    use super::{type_class::Class, NormalizedType};
    let (normalized, family) = match class {
        Class::Plain => {
            return (
                super::convert::normalize_mssql_type(facts.data_type),
                contract(facts),
            )
        }
        Class::SpatialText => (NormalizedType::Geometry, Family::Geometry),
        Class::HierarchyPath | Class::Excluded => (NormalizedType::Unknown, Family::Unknown),
    };
    (
        normalized,
        ColumnContract {
            family,
            unreadable: class == Class::Excluded,
            ..Default::default()
        },
    )
}
