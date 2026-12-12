use super::*;

pub(in crate::sqlite) type WriteGuard = Option<(String, Vec<&'static str>)>;

fn references(value: &Value, alias: &str) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(name, item)| {
            name.eq_ignore_ascii_case(alias) || (name.starts_with('$') && references(item, alias))
        }),
        Value::Array(items) => items.iter().any(|item| references(item, alias)),
        _ => false,
    }
}

pub(in crate::sqlite) fn write_guard(op: &DataOperation) -> WriteGuard {
    if !data_plane_core::capability::window_enabled() {
        return None;
    }
    let names: Vec<_> = ["rowid", "_rowid_", "oid"]
        .into_iter()
        .filter(|alias| {
            op.filter
                .iter()
                .chain(&op.data)
                .any(|value| references(value, alias))
        })
        .collect();
    (!names.is_empty()).then(|| (op.resource.clone(), names))
}

/// Caveat: VACUUM may renumber implicit rowids. Check shadowing in the
/// writer transaction so a queued schema change cannot invalidate the check.
pub(in crate::sqlite) fn guard_write(conn: &Connection, guard: &WriteGuard) -> Result<()> {
    let Some((table, names)) = guard else {
        return Ok(());
    };
    for name in names {
        let declared: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_xinfo(?) WHERE name=? COLLATE NOCASE)",
                [table.as_str(), *name],
                |row| row.get(0),
            )
            .map_err(|err| DataPlaneError::Backend {
                message: format!(
                    "SQLite write column lookup failed: {err}; check the table schema and retry"
                ),
            })?;
        if !declared {
            return Err(DataPlaneError::InvalidRequest {
                message: format!(
                    "SQLite write refused: {name} is a display-only locator; use a declared key for writes"
                ),
            });
        }
    }
    Ok(())
}
