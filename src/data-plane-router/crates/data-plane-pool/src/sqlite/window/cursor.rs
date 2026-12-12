use super::*;
use data_plane_core::binary::{hex_bytes, parse_hex_bytes};
use hmac::{Hmac, Mac};
use rusqlite::types::{ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub(super) type Signer = Hmac<Sha256>;

pub(super) fn signer(
    key: &[u8; 32],
    op: &DataOperation,
    order: &[query::Term],
    owner: Option<&str>,
) -> Result<Signer> {
    let mut mac = Signer::new_from_slice(key)
        .map_err(|_| invalid("window signing failed; reopen the mount"))?;
    let context =
        serde_json::to_vec(&(&op.resource, order, &op.filter, owner)).map_err(|_| bad())?;
    mac.update(&context);
    Ok(mac)
}

fn bad() -> DataPlaneError {
    invalid("window_cursor: invalid or stale cursor; restart from the first page")
}

#[derive(Serialize, Deserialize)]
pub(super) enum Key {
    Null,
    Integer(String),
    Real(String),
    Text(String),
    Blob(String),
}

impl From<ValueRef<'_>> for Key {
    fn from(value: ValueRef<'_>) -> Self {
        match value {
            ValueRef::Null => Self::Null,
            ValueRef::Integer(number) => Self::Integer(number.to_string()),
            ValueRef::Real(number) => Self::Real(number.to_bits().to_string()),
            ValueRef::Text(bytes) => Self::Text(hex_bytes(bytes)),
            ValueRef::Blob(bytes) => Self::Blob(hex_bytes(bytes)),
        }
    }
}

pub(crate) enum Param {
    Sql(SqlValue),
    Text(Vec<u8>),
}
impl ToSql for Param {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        match self {
            Self::Sql(value) => value.to_sql(),
            Self::Text(bytes) => Ok(ToSqlOutput::Borrowed(ValueRef::Text(bytes))),
        }
    }
}

impl Key {
    fn bind(self) -> Result<Param> {
        Ok(Param::Sql(match self {
            Self::Null => SqlValue::Null,
            Self::Integer(num) => SqlValue::Integer(num.parse().map_err(|_| bad())?),
            Self::Real(bits) => SqlValue::Real(f64::from_bits(bits.parse().map_err(|_| bad())?)),
            Self::Blob(hex) => SqlValue::Blob(parse_hex_bytes(&hex).ok_or_else(bad)?),
            Self::Text(hex) => return Ok(Param::Text(parse_hex_bytes(&hex).ok_or_else(bad)?)),
        }))
    }
}

pub(super) fn wide() -> DataPlaneError {
    invalid("window_cursor: key exceeds the request size; choose a shorter indexed order")
}

/// Caveat: an edge alone can consume the request limit. The envelope
/// and filter may reduce the available space further.
pub(super) fn issue(mac: &Signer, keys: &[Key]) -> Result<Value> {
    let bytes = serde_json::to_vec(keys).map_err(|_| bad())?;
    if bytes.len() * 2 + 80 > 262144 {
        return Err(wide());
    }
    let mut tag = mac.clone();
    tag.update(&bytes);
    Ok(json!([
        hex_bytes(&bytes),
        hex_bytes(&tag.finalize().into_bytes())
    ]))
}

pub(super) fn verify(mac: &Signer, cursor: &Value, len: usize) -> Result<Vec<Param>> {
    let [data, sig]: [String; 2] = serde_json::from_value(cursor.clone()).map_err(|_| bad())?;
    let bytes = parse_hex_bytes(&data).ok_or_else(bad)?;
    let mut tag = mac.clone();
    tag.update(&bytes);
    tag.verify_slice(&parse_hex_bytes(&sig).ok_or_else(bad)?)
        .map_err(|_| bad())?;
    let keys: Vec<Key> = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if keys.len() != len {
        return Err(bad());
    }
    keys.into_iter().map(Key::bind).collect()
}
