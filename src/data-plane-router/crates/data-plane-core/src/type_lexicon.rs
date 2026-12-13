use crate::{
    type_contract::ColumnContract,
    type_family::{modifier, Family, TypeBits},
    type_token::{Declared, TypeArg},
};
use serde::Deserialize;
use std::{collections::HashMap, sync::OnceLock};

#[derive(Debug, Deserialize)]
pub struct Param {
    pub meaning: String,
    pub enforced: bool,
}

#[derive(Debug)]
pub struct Entry {
    pub bits: TypeBits,
    pub params: Vec<Param>,
    pub min: Option<String>,
    pub max: Option<String>,
}

#[derive(Deserialize)]
struct File {
    types: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    key: String,
    family: Family,
    #[serde(default)]
    modifiers: Vec<String>,
    #[serde(default)]
    params: Vec<Param>,
    min: Option<String>,
    max: Option<String>,
}

#[derive(Debug)]
pub struct Lexicon(HashMap<String, Entry>);

impl Lexicon {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        let file: File = serde_json::from_str(json)?;
        let mut entries = HashMap::with_capacity(file.types.len());
        for r in file.types {
            let flags = r
                .modifiers
                .iter()
                .filter_map(|m| modifier::from_name(m))
                .fold(0, |a, b| a | b);
            entries.insert(
                r.key,
                Entry {
                    bits: TypeBits::new(r.family, flags),
                    params: r.params,
                    min: r.min,
                    max: r.max,
                },
            );
        }
        Ok(Self(entries))
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.0.get(key)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub fn lexicon(engine: &str) -> Option<&'static Lexicon> {
    // Caveat: a malformed embedded file stays unavailable until a corrected binary is deployed.
    static SQLITE: OnceLock<Option<Lexicon>> = OnceLock::new();
    static POSTGRESQL: OnceLock<Option<Lexicon>> = OnceLock::new();
    static MSSQL: OnceLock<Option<Lexicon>> = OnceLock::new();
    static COCKROACHDB: OnceLock<Option<Lexicon>> = OnceLock::new();
    static MYSQL: OnceLock<Option<Lexicon>> = OnceLock::new();
    static MARIADB: OnceLock<Option<Lexicon>> = OnceLock::new();
    match engine {
        "sqlite" => SQLITE
            .get_or_init(|| Lexicon::parse(include_str!("../lexicon/sqlite.json")).ok())
            .as_ref(),
        "postgresql" => POSTGRESQL
            .get_or_init(|| Lexicon::parse(include_str!("../lexicon/postgresql.json")).ok())
            .as_ref(),
        "mssql" => MSSQL
            .get_or_init(|| Lexicon::parse(include_str!("../lexicon/mssql.json")).ok())
            .as_ref(),
        "cockroachdb" => COCKROACHDB
            .get_or_init(|| Lexicon::parse(include_str!("../lexicon/cockroachdb.json")).ok())
            .as_ref(),
        "mysql" => MYSQL
            .get_or_init(|| Lexicon::parse(include_str!("../lexicon/mysql.json")).ok())
            .as_ref(),
        "mariadb" => MARIADB
            .get_or_init(|| Lexicon::parse(include_str!("../lexicon/mariadb.json")).ok())
            .as_ref(),
        _ => None,
    }
}

pub fn contract_of(entry: &Entry, declared: &Declared) -> ColumnContract {
    let mut c = ColumnContract {
        family: entry.bits.family(),
        modifiers: entry.bits.modifier_names().map(String::from).collect(),
        min: entry.min.clone(),
        max: entry.max.clone(),
        ..ColumnContract::default()
    };
    let mut all_enforced = true;
    for (param, arg) in entry.params.iter().zip(&declared.args) {
        let TypeArg::Number(n) = *arg else { continue };
        let applied = match param.meaning.as_str() {
            "max_chars" => set_cap(&mut c.max_chars, n),
            "precision" => set_cap(&mut c.precision, n),
            "scale" => set_cap(&mut c.scale, n),
            _ => false,
        };
        if applied {
            all_enforced &= param.enforced;
        }
    }
    c.enforced =
        all_enforced && (c.max_chars.is_some() || c.precision.is_some() || c.scale.is_some());
    c
}

fn set_cap<T: TryFrom<i64>>(cap: &mut Option<T>, n: i64) -> bool {
    let Ok(value) = T::try_from(n) else {
        return false;
    };
    *cap = Some(value);
    true
}
