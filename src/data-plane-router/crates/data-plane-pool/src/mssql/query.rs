/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   query.rs                                           :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:27:38 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:27:40 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! SQL plan model (`SqlPlan`/`P`/`Binder`) + the pure per-operation plan
//! builders and owner-scoping helpers. All pure (no DB) and testable.
use super::convert::json_to_param;
use super::mutations::*;
use super::type_class::Column;
use super::udt_projection::projection;
use super::*;

// ── plan model ───────────────────────────────────────────────────────────────

pub(super) struct SqlPlan {
    pub(super) sql: String,
    pub(super) params: Vec<P>,
    pub(super) returns_rows: bool,
    pub(super) write_guard: Option<super::temporal_write::WriteGuard>,
}

/// A bound parameter (owned so it outlives the borrow tiberius needs).
pub(super) enum P {
    Null,
    Int(i64),
    Real(f64),
    Bool(bool),
    Text(String),
}

impl ToSql for P {
    fn to_sql(&self) -> ColumnData<'_> {
        match self {
            P::Null => ColumnData::String(None),
            P::Int(i) => ColumnData::I64(Some(*i)),
            P::Real(f) => ColumnData::F64(Some(*f)),
            P::Bool(b) => ColumnData::Bit(Some(*b)),
            P::Text(s) => ColumnData::String(Some(Cow::Borrowed(s.as_str()))),
        }
    }
}

/// Accumulates params and emits `@PN` placeholders in bind order.
#[derive(Default)]
pub(super) struct Binder {
    pub(super) params: Vec<P>,
}

impl Binder {
    /// Inherent binder: record a JSON value and return its `@PN` placeholder.
    /// Named distinctly from the trait method below so the trait `bind` can
    /// delegate here without recursing.
    pub(super) fn bind_value(&mut self, value: &Value) -> String {
        self.params.push(json_to_param(value));
        format!("@P{}", self.params.len())
    }
    fn bind_owned(&mut self, p: P) -> String {
        self.params.push(p);
        format!("@P{}", self.params.len())
    }
}

/// SQL Server binds named `@PN` params in declaration order (param order IS
/// binding order), so the shared filter lowerer drives the binder as its sink.
impl crate::sql_scope::SqlParamSink for Binder {
    fn bind(&mut self, value: &Value) -> String {
        self.bind_value(value)
    }
    fn quote_ident(&self, name: &str) -> DataPlaneResult<String> {
        quote_ident(name)
    }
}

// ── plan building (pure) ─────────────────────────────────────────────────────

pub(super) fn build_plan(
    op: &DataOperation,
    owner: Option<&str>,
    cols: &[Column],
) -> DataPlaneResult<SqlPlan> {
    let selection = if matches!(op.op, DataOperationKind::List | DataOperationKind::Get) {
        projection(&op.resource, cols)?
    } else {
        String::new()
    };
    super::udt_refusal::validate(op, cols)?;
    match op.op {
        DataOperationKind::List => build_list(op, owner, &selection),
        DataOperationKind::Get => build_get(op, owner, &selection),
        DataOperationKind::Insert => build_insert(op, owner),
        DataOperationKind::Update => build_update(op, owner),
        DataOperationKind::Delete => build_delete(op, owner),
        DataOperationKind::Upsert => build_upsert(op, owner),
        DataOperationKind::Aggregate => build_aggregate(op, owner),
        ref kind @ (DataOperationKind::Window
        | DataOperationKind::Changes
        | DataOperationKind::SeekIndex) => Err(crate::unsupported_window("mssql", kind)),
        DataOperationKind::Batch => Err(crate::nested_batch("nested batch is not allowed")),
    }
}

pub(super) fn build_list(
    op: &DataOperation,
    owner: Option<&str>,
    projection: &str,
) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    let mut binder = Binder::default();
    let where_sql = build_owner_filter(&mut binder, op.filter.as_ref(), owner)?;
    // OFFSET/FETCH requires an ORDER BY; synthesize a stable no-op when absent.
    let order_sql = match build_order_by(op.sort.as_ref())? {
        Some(s) => s,
        None => " ORDER BY (SELECT NULL)".to_string(),
    };
    let limit = op.limit.unwrap_or(100).min(500);
    let offset = op.offset.unwrap_or(0);
    Ok(SqlPlan {
        sql: format!(
            "SELECT {projection} FROM {table}{where_sql}{order_sql} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY"
        ),
        params: binder.params,
        returns_rows: true,
        write_guard: None,
    })
}

fn build_get(
    op: &DataOperation,
    owner: Option<&str>,
    projection: &str,
) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    let mut binder = Binder::default();
    let where_sql = build_owner_filter(&mut binder, op.filter.as_ref(), owner)?;
    Ok(SqlPlan {
        sql: format!("SELECT TOP 1 {projection} FROM {table}{where_sql}"),
        params: binder.params,
        returns_rows: true,
        write_guard: None,
    })
}

fn aggregate_spec(op: &DataOperation) -> DataPlaneResult<&data_plane_core::AggregateSpec> {
    let spec = op
        .aggregate
        .as_ref()
        .ok_or_else(|| DataPlaneError::InvalidRequest {
            message: "aggregate requires an `aggregate` spec".to_string(),
        })?;
    if spec.aggregates.is_empty() {
        return Err(DataPlaneError::InvalidRequest {
            message: "aggregate requires at least one aggregate function".to_string(),
        });
    }
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for name in spec
        .group_by
        .iter()
        .map(String::as_str)
        .chain(spec.aggregates.iter().map(|a| a.alias.as_str()))
    {
        if !seen.insert(name) {
            return Err(DataPlaneError::InvalidRequest {
                message: format!("duplicate aggregate output column '{name}'"),
            });
        }
    }
    Ok(spec)
}

fn build_aggregate(op: &DataOperation, owner: Option<&str>) -> DataPlaneResult<SqlPlan> {
    let table = quote_ident(&op.resource)?;
    let spec = aggregate_spec(op)?;
    let mut select_cols: Vec<String> = Vec::new();
    let mut group_cols: Vec<String> = Vec::new();
    for col in &spec.group_by {
        let ident = quote_ident(col)?;
        select_cols.push(ident.clone());
        group_cols.push(ident);
    }
    for agg in &spec.aggregates {
        select_cols.push(build_aggregate_expr(agg)?);
    }
    let mut binder = Binder::default();
    let where_sql = build_owner_filter(&mut binder, op.filter.as_ref(), owner)?;
    let group_sql = if group_cols.is_empty() {
        String::new()
    } else {
        format!(" GROUP BY {}", group_cols.join(", "))
    };
    let limit = op.limit.unwrap_or(1000).min(10_000);
    Ok(SqlPlan {
        sql: format!(
            "SELECT TOP {limit} {} FROM {table}{where_sql}{group_sql}",
            select_cols.join(", ")
        ),
        params: binder.params,
        returns_rows: true,
        write_guard: None,
    })
}

fn build_aggregate_expr(agg: &Aggregate) -> DataPlaneResult<String> {
    let alias = quote_ident(&agg.alias)?;
    let func = match agg.func {
        AggFunc::Count => "COUNT",
        AggFunc::Sum => "SUM",
        AggFunc::Avg => "AVG",
        AggFunc::Min => "MIN",
        AggFunc::Max => "MAX",
    };
    let arg = match (&agg.field, agg.func) {
        (Some(field), _) => quote_ident(field)?,
        (None, AggFunc::Count) if !agg.distinct => "*".to_string(),
        (None, _) => {
            return Err(DataPlaneError::InvalidRequest {
                message: format!("aggregate '{func}' requires a `field`"),
            })
        }
    };
    if agg.distinct {
        Ok(format!("{func}(DISTINCT {arg}) AS {alias}"))
    } else {
        Ok(format!("{func}({arg}) AS {alias}"))
    }
}

// ── shared pure helpers ──────────────────────────────────────────────────────

pub(super) fn owner_of(identity: &RequestIdentity) -> String {
    identity.owner_principal().to_string()
}

pub(super) fn build_owner_filter(
    binder: &mut Binder,
    filter: Option<&Value>,
    owner: Option<&str>,
) -> DataPlaneResult<String> {
    let mut clauses: Vec<String> = Vec::new();
    if let Some(filter_value) = filter {
        let cleaned = crate::sql_scope::strip_reserved_top_level(filter_value, RESERVED_COLUMNS);
        let tree = Filter::parse(&cleaned)?;
        if let Some(sql) = crate::sql_scope::lower_filter(&tree, binder)? {
            clauses.push(format!("({sql})"));
        }
    }
    if let Some(owner) = owner {
        let ph = binder.bind_owned(P::Text(owner.to_string()));
        clauses.push(format!("[owner_id] = {ph}"));
    }
    if clauses.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!(" WHERE {}", clauses.join(" AND ")))
    }
}

fn build_order_by(sort: Option<&BTreeMap<String, String>>) -> DataPlaneResult<Option<String>> {
    let Some(map) = sort else { return Ok(None) };
    if map.is_empty() {
        return Ok(None);
    }
    let mut parts: Vec<String> = Vec::with_capacity(map.len());
    for (col, dir) in map {
        let dir_sql = if dir.eq_ignore_ascii_case("desc") {
            "DESC"
        } else {
            "ASC"
        };
        parts.push(format!("{} {dir_sql}", quote_ident(col)?));
    }
    Ok(Some(format!(" ORDER BY {}", parts.join(", "))))
}

/// SQL Server identifier quoting (`[col]`, escaping `]` as `]]`).
pub(super) fn quote_ident(ident: &str) -> DataPlaneResult<String> {
    if ident.is_empty()
        || ident.len() > 128
        || ident.contains('\0')
        || ident.chars().any(char::is_control)
    {
        return Err(DataPlaneError::InvalidIdentifier {
            value: ident.to_string(),
        });
    }
    Ok(format!("[{}]", ident.replace(']', "]]")))
}
