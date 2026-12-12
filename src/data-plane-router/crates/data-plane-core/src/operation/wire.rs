use super::*;

/// Keep Serde's original variant list and error location on disabled mounts.
#[derive(Deserialize)]
#[serde(remote = "DataOperationKind", rename_all = "snake_case")]
enum LegacyKind {
    List,
    Get,
    Insert,
    Update,
    Delete,
    Upsert,
    Batch,
    Aggregate,
}

pub(super) fn kind<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<DataOperationKind, D::Error> {
    if crate::capability::window_enabled() {
        DataOperationKind::deserialize(input)
    } else {
        LegacyKind::deserialize(input)
    }
}

/// Window options occupy the otherwise unused read payload internally. Keeping
/// them flat on the wire preserves existing operation literals and list JSON.
#[derive(Deserialize)]
struct Wire {
    #[serde(flatten, with = "DataOperation")]
    base: DataOperation,
    #[serde(flatten)]
    options: serde_json::Map<String, Value>,
}

impl<'de> Deserialize<'de> for DataOperation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::capability::window_enabled() {
            return Self::deserialize(deserializer);
        }
        let Wire { mut base, options } = Wire::deserialize(deserializer)?;
        if base.op == DataOperationKind::Window {
            if base.data.is_some() {
                return Err(serde::de::Error::custom(
                    "window does not accept data; send order and cursors at the top level",
                ));
            }
            base.data = Some(Value::Object(options));
        }
        Ok(base)
    }
}

impl Serialize for DataOperation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.op != DataOperationKind::Window {
            return Self::serialize(self, serializer);
        }
        let mut base = Self::serialize(self, serde_json::value::Serializer)
            .map_err(serde::ser::Error::custom)?;
        if let Some(map) = base.as_object_mut() {
            if let Some(Value::Object(options)) = map.remove("data") {
                map.extend(options);
            }
        }
        base.serialize(serializer)
    }
}
