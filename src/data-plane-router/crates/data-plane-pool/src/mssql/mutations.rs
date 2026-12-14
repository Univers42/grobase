use super::{
    query::{build_owner_filter, quote_ident, Binder, SqlPlan},
    *,
};
pub(super) fn build_insert(op: &DataOperation, owner: Option<&str>) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    let columns = build_owned_columns(op.data.as_ref(), owner)?;
    if columns.is_empty() {
        return Err(DataPlaneError::InvalidRequest {
            message: "insert `data` must not be empty".to_string(),
        });
    }
    let mut binder = Binder::default();
    let (col_sql, ph) = render_columns(&mut binder, &columns)?;
    Ok(SqlPlan {
        sql: format!("INSERT INTO {table} ({col_sql}) VALUES ({ph})"),
        params: binder.params,
        returns_rows: false,
        write_guard: super::temporal_write::write_guard(&op.resource, &columns),
    })
}

pub(super) fn build_update(op: &DataOperation, owner: Option<&str>) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    crate::sql_scope::guard_constraining_filter(op.filter.as_ref(), RESERVED_COLUMNS)?;
    let set_cols = build_safe_columns(op.data.as_ref())?;
    if set_cols.is_empty() {
        return Err(DataPlaneError::InvalidRequest {
            message: "update `data` must not be empty".to_string(),
        });
    }
    let mut binder = Binder::default();
    let mut set_parts = Vec::with_capacity(set_cols.len());
    for (col, val) in &set_cols {
        let ph = binder.bind_value(val);
        set_parts.push(format!("{} = {ph}", quote_ident(col)?));
    }
    let where_sql = build_owner_filter(&mut binder, op.filter.as_ref(), owner)?;
    Ok(SqlPlan {
        sql: format!("UPDATE {table} SET {}{where_sql}", set_parts.join(", ")),
        params: binder.params,
        returns_rows: false,
        write_guard: super::temporal_write::write_guard(&op.resource, &set_cols),
    })
}

pub(super) fn build_delete(op: &DataOperation, owner: Option<&str>) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    crate::sql_scope::guard_constraining_filter(op.filter.as_ref(), RESERVED_COLUMNS)?;
    let mut binder = Binder::default();
    let where_sql = build_owner_filter(&mut binder, op.filter.as_ref(), owner)?;
    Ok(SqlPlan {
        sql: format!("DELETE FROM {table}{where_sql}"),
        params: binder.params,
        returns_rows: false,
        write_guard: None,
    })
}

/// Upsert via MERGE arbitrated on (owner_id, sorted filter keys). A foreign
/// owner's id collision is NOT matched (different owner_id) → MERGE tries INSERT
/// → id PRIMARY KEY violation → error, never an overwrite (cross-owner guard).
pub(super) fn build_upsert(op: &DataOperation, owner: Option<&str>) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    let filter = require_object(op.filter.as_ref(), "filter")?;
    let columns = build_owned_columns(op.data.as_ref(), owner)?;
    if columns.is_empty() {
        return Err(DataPlaneError::InvalidRequest {
            message: "upsert `data` must not be empty".to_string(),
        });
    }
    let match_cols = match_columns(filter, owner)?;
    let (on_clause, when_matched) = merge_clauses(&match_cols, &columns)?;
    let mut binder = Binder::default();
    let mut src_cols: Vec<String> = Vec::with_capacity(columns.len());
    let mut src_vals: Vec<String> = Vec::with_capacity(columns.len());
    for (col, val) in &columns {
        src_cols.push(quote_ident(col)?);
        src_vals.push(binder.bind_value(val));
    }
    let insert_cols = src_cols.join(", ");
    let insert_vals = src_cols
        .iter()
        .map(|c| format!("src.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "MERGE {table} AS tgt USING (VALUES ({})) AS src ({}) ON {on_clause}{when_matched} \
         WHEN NOT MATCHED THEN INSERT ({insert_cols}) VALUES ({insert_vals});",
        src_vals.join(", "),
        src_cols.join(", ")
    );
    Ok(SqlPlan {
        sql,
        params: binder.params,
        returns_rows: false,
        write_guard: super::temporal_write::write_guard(&op.resource, &columns),
    })
}

fn build_owned_columns(
    data: Option<&Value>,
    owner: Option<&str>,
) -> DataPlaneResult<Vec<(String, Value)>> {
    let map = require_object(data, "data")?;
    let mut columns: Vec<(String, Value)> = Vec::with_capacity(map.len() + 1);
    for (col, val) in map {
        if RESERVED_COLUMNS.contains(&col.as_str()) {
            continue;
        }
        columns.push((col.clone(), val.clone()));
    }
    if let Some(owner) = owner {
        columns.push(("owner_id".to_string(), Value::String(owner.to_string())));
    }
    Ok(columns)
}

fn build_safe_columns(data: Option<&Value>) -> DataPlaneResult<Vec<(String, Value)>> {
    let map = require_object(data, "data")?;
    let mut out: Vec<(String, Value)> = Vec::with_capacity(map.len());
    for (col, val) in map {
        if RESERVED_COLUMNS.contains(&col.as_str()) {
            continue;
        }
        out.push((col.clone(), val.clone()));
    }
    Ok(out)
}

fn render_columns(
    binder: &mut Binder,
    columns: &[(String, Value)],
) -> DataPlaneResult<(String, String)> {
    let mut col_sql = Vec::with_capacity(columns.len());
    let mut ph = Vec::with_capacity(columns.len());
    for (col, val) in columns {
        col_sql.push(quote_ident(col)?);
        ph.push(binder.bind_value(val));
    }
    Ok((col_sql.join(", "), ph.join(", ")))
}

fn require_object<'a>(
    data: Option<&'a Value>,
    what: &str,
) -> DataPlaneResult<&'a JsonMap<String, Value>> {
    match data {
        Some(Value::Object(map)) => Ok(map),
        Some(other) => Err(DataPlaneError::InvalidRequest {
            message: format!("{what} must be a JSON object, got {other:?}"),
        }),
        None => Err(DataPlaneError::InvalidRequest {
            message: format!("{what} is required"),
        }),
    }
}

fn match_columns(
    filter: &JsonMap<String, Value>,
    owner: Option<&str>,
) -> DataPlaneResult<Vec<String>> {
    let mut keys: Vec<&str> = filter
        .keys()
        .map(String::as_str)
        .filter(|k| *k != "owner_id")
        .collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return Err(DataPlaneError::InvalidRequest {
            message: "upsert `filter` (conflict key) must not be empty".to_string(),
        });
    }
    let mut match_cols: Vec<String> = Vec::new();
    if owner.is_some() {
        match_cols.push("owner_id".to_string());
    }
    match_cols.extend(keys.iter().map(|k| (*k).to_string()));
    Ok(match_cols)
}

fn merge_clauses(
    match_cols: &[String],
    columns: &[(String, Value)],
) -> DataPlaneResult<(String, String)> {
    let conflict_set: std::collections::BTreeSet<&str> =
        match_cols.iter().map(String::as_str).collect();

    let on_clause = match_cols
        .iter()
        .map(|c| {
            let q = quote_ident(c)?;
            Ok(format!("tgt.{q} = src.{q}"))
        })
        .collect::<DataPlaneResult<Vec<_>>>()?
        .join(" AND ");
    let update_set = columns
        .iter()
        .filter(|(c, _)| !conflict_set.contains(c.as_str()))
        .map(|(c, _)| {
            let q = quote_ident(c)?;
            Ok(format!("tgt.{q} = src.{q}"))
        })
        .collect::<DataPlaneResult<Vec<_>>>()?;
    let when_matched = if update_set.is_empty() {
        String::new()
    } else {
        format!(" WHEN MATCHED THEN UPDATE SET {}", update_set.join(", "))
    };
    Ok((on_clause, when_matched))
}
