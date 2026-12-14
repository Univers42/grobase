use crate::type_family::Family;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Affinity {
    Integer,
    Real,
    Text,
    Blob,
    Numeric,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auto {
    Rowid,
    /// The engine assigns the next key when the client sends none; a client value is accepted.
    Identity,
    /// The engine assigns the key and refuses a client value on insert and on update.
    IdentityAlways,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ColumnContract {
    pub family: Family,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affinity: Option<Affinity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
    /// On this connection the engine rejects a value over max_chars, max_bytes, precision or
    /// scale. This says nothing about min/max, the range the family can hold exactly in this
    /// engine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enforced: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loose: bool,
    /// The router binds a JSON string to this column as the engine's text input form; the engine validates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text_input: bool,
    /// Present in the descriptor but omitted from row objects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<Auto>,
}

#[test]
fn unreadable_is_opt_in() {
    let old = r#"{"family":"unknown"}"#;
    let mut contract: ColumnContract = serde_json::from_str(old).unwrap();
    assert!(!contract.unreadable);
    assert_eq!(serde_json::to_string(&contract).unwrap(), old);
    contract.unreadable = true;
    assert_eq!(serde_json::to_value(contract).unwrap()["unreadable"], true);
}
