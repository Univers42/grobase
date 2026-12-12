use super::super::columns::scoped_filter;
use super::*;
use data_plane_core::Filter;

#[derive(serde::Serialize)]
pub(super) struct Term {
    sql: String,
    desc: bool,
    nullable: bool,
}
type Order = Vec<Term>;

/// Caveat: the default byte cap can cut a UTF-8 sequence. The output
/// carries the original length so the client can request the complete cell.
fn number(options: &Value, name: &str, default: u32) -> Result<u32> {
    match options.get(name) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|n| n.try_into().ok())
            .ok_or_else(|| invalid(&format!("{name}: supply a nonnegative u32"))),
    }
}

/// A UNIQUE index can override a column's collation. A binary tie-break
/// distinguishes values that compare equal under the declared collation.
fn order_by(table: &Table, options: &Value) -> Result<Order> {
    let pairs: Vec<(String, String)> = serde_json::from_value(options["order"].clone())
        .map_err(|_| invalid("order: supply [column,direction] pairs"))?;
    if pairs.is_empty() && table.has_rowid {
        return Ok(vec![Term {
            sql: quote("rowid")?,
            desc: false,
            nullable: false,
        }]);
    }
    if pairs.len() > 8 {
        return Err(invalid("order: supply at most 8 keys"));
    }
    let mut order = Vec::new();
    for (name, direction) in &pairs {
        let column = table.column(name)?;
        let desc = match direction.as_str() {
            "asc" => false,
            "desc" => true,
            _ => return Err(invalid("direction: choose asc or desc")),
        };
        order.push(Term {
            sql: order_sql(table, &column.name)?,
            desc,
            nullable: !table.non_null(&column.name),
        });
    }
    for name in &table.identity {
        if pairs.iter().any(|(column, _)| column == name) {
            continue;
        }
        order.push(Term {
            sql: order_sql(table, name)?,
            desc: false,
            nullable: !table.non_null(name),
        });
    }
    Ok(order)
}

fn order_sql(table: &Table, name: &str) -> Result<String> {
    let mut sql = quote(name)?;
    if table.binary_tie && table.identity.iter().any(|column| column == name) {
        sql.push_str(" COLLATE BINARY");
    }
    Ok(sql)
}

fn fields(table: &Table, op: &DataOperation) -> Result<Vec<Column>> {
    match &op.fields {
        Some(fields) if !fields.is_empty() => fields
            .iter()
            .map(|name| table.column(name).cloned())
            .collect(),
        _ => Ok(table.cols.clone()),
    }
}

fn scope(
    table: &Table,
    op: &DataOperation,
    owner: Option<&str>,
) -> Result<(String, Vec<SqlValue>)> {
    if owner.is_some() {
        table.column("owner_id")?;
    }
    if let Some(filter) = &op.filter {
        table.validate(&Filter::parse(filter)?, 1, &mut 64)?;
    }
    scoped_filter(op.filter.as_ref(), owner, quote)
}

/// Caveat: SQLite estimates use the same two-second default as exact
/// counts. A slow filtered scan can leave either response without a count.
fn budget(options: &Value) -> Result<u32> {
    let ms = number(options, "count_budget_ms", 2000)?;
    if ms > 2000 {
        return Err(invalid(
            "window_count_budget_ms: count exceeds the time limit; request 0 to 2000 ms",
        ));
    }
    match options.get("count") {
        None => Ok(0),
        Some(value) => match value.as_str() {
            Some("none") => Ok(0),
            Some("exact" | "estimate") => Ok(ms),
            _ => Err(invalid("count: choose none, exact or estimate")),
        },
    }
}

/// Caveat: accepted page sizes bound individual rows and cells, not
/// the total payload on very wide tables.
fn limits(op: &DataOperation, opts: &Value) -> Result<(u32, u32)> {
    let limit = op
        .limit
        .filter(|n| (1..=512).contains(n))
        .ok_or_else(|| invalid("window_limit: supply 1 to 512 rows"))?;
    let cap = number(opts, "cell_cap", 4096)?;
    if cap > 65536 {
        return Err(invalid("window_cell_cap: request at most 65536 bytes"));
    }
    if op.offset.unwrap_or_default() > 1023 {
        return Err(invalid("window_offset: request at most 1023 rows"));
    }
    if op.search.is_some() || op.vector.is_some() {
        return Err(invalid("unsupported search: use a list filter"));
    }

    if !opts["before"].is_null() && !opts["after"].is_null() {
        return Err(invalid("choose either before or after"));
    }
    Ok((limit, cap))
}

pub(in crate::sqlite) fn plan(
    conn: &Connection,
    op: &DataOperation,
    owner: Option<&str>,
    key: &[u8; 32],
) -> Result<Plan> {
    let opts = op
        .data
        .as_ref()
        .ok_or_else(|| invalid("missing order: supply an ordered column"))?;
    let (limit, cap) = limits(op, opts)?;
    let table = Table::read(conn, &op.resource)?;
    let order = order_by(&table, opts)?;
    let (scope, count_params) = scope(&table, op, owner)?;
    let mut plan = Plan {
        heavy: table.heavy(opts, op.filter.is_some() || owner.is_some()),
        sql: String::new(),
        params: std::iter::once(Param::Sql(i64::from(cap).into()))
            .chain(count_params.iter().cloned().map(Param::Sql))
            .collect(),
        fields: fields(&table, op)?,
        signer: cursor::signer(key, op, &order, owner)?,
        keys: order.len(),
        limit: limit as usize,
        back: opts.get("before").is_some() && opts["after"].is_null(),
        count_sql: format!("SELECT count(*) FROM {}{scope}", table.name),
        count_params,
        budget: budget(opts)?,
    };
    finish(&mut plan, opts, &order, (&table, &scope))?;
    plan.params.extend(
        [
            i64::from(limit) + 1,
            i64::from(op.offset.unwrap_or_default()),
        ]
        .map(|n| Param::Sql(n.into())),
    );
    Ok(plan)
}

fn finish(
    plan: &mut Plan,
    opts: &Value,
    order: &Order,
    (table, scope): (&Table, &str),
) -> Result<()> {
    let edge = &opts[if plan.back { "before" } else { "after" }];
    let mut from = format!("FROM {}{scope}", table.name);
    if !edge.is_null() {
        from.push_str(if scope.is_empty() { " WHERE " } else { " AND " });
        from.push_str(&seek(plan, order, edge)?);
    }
    plan.sql = select(plan, order, from)?;
    Ok(())
}

/// SQLite can start directly at a composite index edge when all
/// directions agree and SQL three-valued comparisons cannot yield NULL.
fn tuple_seek(order: &Order, start: usize, back: bool) -> Option<String> {
    let first = order.first()?;
    if order
        .iter()
        .any(|term| term.nullable || term.desc != first.desc)
    {
        return None;
    }
    let columns = order
        .iter()
        .map(|term| term.sql.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let binds = (start..start + order.len())
        .map(|slot| format!("?{slot}"))
        .collect::<Vec<_>>()
        .join(",");
    let cmp = if first.desc ^ back { "<" } else { ">" };
    Some(format!("({columns}) {cmp} ({binds})"))
}

/// IS compares NULL prefixes as equal. Each branch advances only the
/// first differing component, reversing both direction and NULL placement.
fn seek(plan: &mut Plan, order: &Order, edge: &Value) -> Result<String> {
    let start = plan.params.len() + 1;
    plan.params
        .extend(cursor::verify(&plan.signer, edge, order.len())?);
    if let Some(predicate) = tuple_seek(order, start, plan.back) {
        return Ok(predicate);
    }
    let mut suffix = String::new();
    for (i, term) in order.iter().enumerate().rev() {
        let col = &term.sql;
        let bind = format!("?{}", start + i);
        let reverse = term.desc ^ plan.back;
        let cmp = if reverse { "<" } else { ">" };
        let mut step = format!("{col} {cmp} {bind}");
        if term.nullable {
            let null = if reverse {
                format!("{col} IS NULL AND {bind} IS NOT NULL")
            } else {
                format!("{bind} IS NULL AND {col} IS NOT NULL")
            };
            step = format!("({step} OR ({null}))");
        }
        suffix = if suffix.is_empty() {
            step
        } else {
            format!("({step} OR ({col} IS {bind} AND {suffix}))")
        };
    }
    Ok(suffix)
}

/// Caveat: NUMERIC affinity can already have rounded a literal on insert.
/// Format the stored REAL in SQLite with enough digits for a round trip.
/// Non-finite values still need the ordinary REAL tag path.
fn projection(field: &Column) -> Result<String> {
    let col = quote(&field.name)?;
    let ty = field.native.to_ascii_uppercase();
    let value = if ty.contains("NUMERIC") || ty.contains("DECIMAL") || ty.contains("MONEY") {
        format!("CASE WHEN typeof({col})='real' AND abs({col})<1e999 THEN printf('%!.17g',{col}) WHEN typeof({col})='integer' THEN CAST({col} AS TEXT) ELSE {col} END")
    } else {
        col
    };
    let prefix = format!("coalesce(substr(CAST({value} AS BLOB),1,?1),x'')");
    Ok(format!(
        "CASE typeof({value}) WHEN 'text' THEN CAST({prefix} AS TEXT)
WHEN 'blob' THEN {prefix} ELSE {value} END,octet_length({value})"
    ))
}

/// Caveat: a text/blob key becomes four times as large after the two
/// hex encodings. A key above 64 KiB cannot fit the 256 KiB request body.
/// Preserve an overflow flag instead of issuing a silently truncated edge.
fn select(plan: &Plan, order: &Order, from: String) -> Result<String> {
    let mut projection = plan
        .fields
        .iter()
        .map(projection)
        .collect::<Result<Vec<_>>>()?;
    let mut sort = Vec::new();
    for Term { sql: col, desc, .. } in order {
        let direction = if desc ^ plan.back {
            "DESC NULLS LAST"
        } else {
            "ASC NULLS FIRST"
        };
        sort.push(format!("{col} {direction}"));
        projection.push(format!("CASE WHEN octet_length({col})>65536 THEN NULL ELSE {col} END,coalesce(octet_length({col})>65536,0)"));
    }
    Ok(format!(
        "SELECT {} {from} ORDER BY {} LIMIT ? OFFSET ?",
        projection.join(","),
        sort.join(",")
    ))
}
