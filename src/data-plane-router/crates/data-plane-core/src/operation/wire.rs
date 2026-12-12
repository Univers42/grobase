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

/// Keep duplicate fields visible to Serde and supply the internal empty
/// resource only for a standalone database-wide poll.
struct OperationVisitor;

impl<'de> serde::de::Visitor<'de> for OperationVisitor {
    type Value = Wire;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a data operation object")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Wire, M::Error> {
        let mut fields = Vec::new();
        while let Some(entry) = map.next_entry::<String, Value>()? {
            fields.push(entry);
        }
        if fields
            .iter()
            .any(|(key, value)| key == "op" && value == "seek_index")
        {
            for (name, _) in &fields {
                if !matches!(
                    name.as_str(),
                    "op" | "resource" | "order" | "after" | "filter" | "stride" | "budget_ms"
                ) {
                    return Err(serde::de::Error::custom(format!(
                        "seek_index: unsupported field {name}; remove it"
                    )));
                }
            }
        }
        if fields
            .iter()
            .any(|(key, value)| key == "op" && value == "changes")
        {
            if fields.len() != 1 {
                return Err(serde::de::Error::custom(
                    "changes is database-wide; send only op",
                ));
            }
            fields.push(("resource".into(), Value::String(String::new())));
        }
        Wire::deserialize(
            serde::de::value::MapDeserializer::<_, serde_json::Error>::new(fields.into_iter()),
        )
        .map_err(serde::de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for DataOperation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::capability::window_enabled() {
            return Self::deserialize(deserializer);
        }
        let Wire { mut base, options } = deserializer.deserialize_map(OperationVisitor)?;
        if matches!(
            base.op,
            DataOperationKind::Window | DataOperationKind::SeekIndex
        ) {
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
        if self.op == DataOperationKind::Changes {
            return serde_json::json!({"op":"changes"}).serialize(serializer);
        }
        if !matches!(
            self.op,
            DataOperationKind::Window | DataOperationKind::SeekIndex
        ) {
            return Self::serialize(self, serializer);
        }
        let mut base = Self::serialize(self, serde_json::value::Serializer)
            .map_err(serde::ser::Error::custom)?;
        if let Some(map) = base.as_object_mut() {
            if self.op == DataOperationKind::SeekIndex {
                map.retain(|_, value| !value.is_null());
            }
            if let Some(Value::Object(options)) = map.remove("data") {
                map.extend(options);
            }
        }
        base.serialize(serializer)
    }
}
