use super::{
    type_class::{Class, Column},
    *,
};

#[derive(Clone, Copy)]
enum Usage {
    Compare,
    Group,
    Write,
}

fn reject(capability: String) -> DataPlaneError {
    DataPlaneError::UnsupportedCapability {
        engine: "mssql".into(),
        capability,
    }
}

/// On mixed tables fail closed on unresolved names. SQL Server collation may
/// otherwise resolve an accent or width variant to a native CLR column.
fn check(cols: &[Column], field: &str, usage: Usage) -> DataPlaneResult<()> {
    let name = field.trim_end_matches(' ');
    let col = cols
        .iter()
        .find(|col| col.name == name)
        .or_else(|| cols.iter().find(|col| col.name.eq_ignore_ascii_case(name)))
        .ok_or_else(|| reject(format!("unresolved column {field}")))?;
    match (col.class, usage) {
        (Class::Plain, _) | (Class::HierarchyPath, Usage::Compare) => Ok(()),
        (_, Usage::Write) => Err(reject(format!(
            "column {} ({}) is read-only here",
            col.name, col.native
        ))),
        _ => Err(reject(format!(
            "operation on column {} ({})",
            col.name, col.native
        ))),
    }
}

fn filter(cols: &[Column], tree: &Filter) -> DataPlaneResult<()> {
    match tree {
        Filter::And(parts) | Filter::Or(parts) => {
            parts.iter().try_for_each(|part| filter(cols, part))
        }
        Filter::Not(part) => filter(cols, part),
        Filter::Cmp { field, .. }
        | Filter::In { field, .. }
        | Filter::Like { field, .. }
        | Filter::Between { field, .. }
        | Filter::IsNull { field, .. } => check(cols, field, Usage::Compare),
    }
}

fn aggregate(cols: &[Column], op: &DataOperation) -> DataPlaneResult<()> {
    let Some(spec) = &op.aggregate else {
        return Ok(());
    };
    for field in &spec.group_by {
        check(cols, field, Usage::Group)?;
    }
    for agg in &spec.aggregates {
        let Some(field) = &agg.field else { continue };
        let usage = match agg.func {
            AggFunc::Count => continue,
            AggFunc::Min | AggFunc::Max => Usage::Group,
            AggFunc::Avg | AggFunc::Sum => Usage::Compare,
        };
        check(cols, field, usage)?;
    }
    Ok(())
}

/// Hierarchy comparisons preserve SQL Server's native depth-first sort order.
/// The MSSQL adapter has no full-text lowering, so an implicit search never
/// expands to a list of native CLR fields.
pub(super) fn validate(op: &DataOperation, cols: &[Column]) -> DataPlaneResult<()> {
    use DataOperationKind::*;
    if op.op == Delete || cols.iter().all(|col| col.class == Class::Plain) {
        return Ok(());
    }
    if matches!(op.op, Insert | Update | Upsert) {
        if let Some(Value::Object(data)) = &op.data {
            for field in data.keys() {
                check(cols, field, Usage::Write)?;
            }
        }
    }
    if let Some(value) = &op.filter {
        let cleaned = crate::sql_scope::strip_reserved_top_level(value, RESERVED_COLUMNS);
        filter(cols, &Filter::parse(&cleaned)?)?;
    }
    if let Some(sort) = &op.sort {
        for field in sort.keys() {
            check(cols, field, Usage::Compare)?;
        }
    }
    if let Some(search) = &op.search {
        for field in &search.columns {
            check(cols, field, Usage::Compare)?;
        }
    }
    aggregate(cols, op)
}
