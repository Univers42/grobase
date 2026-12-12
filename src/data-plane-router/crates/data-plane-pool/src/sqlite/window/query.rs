use super::super::columns::scoped_filter;
use super::*;
use data_plane_core::Filter;

#[derive(serde::Serialize)]
pub(super) struct Term {
    pub(super) sql: String,
    pub(super) desc: bool,
    pub(super) nullable: bool,
}
pub(super) type Order = Vec<Term>;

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

fn fields(table: &Table, op: &DataOperation, scanning: bool) -> Result<Vec<Column>> {
    if scanning {
        return Ok(Vec::new());
    }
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

/// HT5: the slow path's OFFSET walks every skipped row, so it stops at 1023.
pub(super) fn offset_cap() -> DataPlaneError {
    invalid("window_offset: request at most 1023 rows")
}

/// Caveat: accepted page sizes bound individual rows and cells, not
/// the total payload on very wide tables.
/// `deep` lets an offset past 1023 through for the order index to answer; it
/// holds only without a cursor or a search, which the vector never serves.
fn limits(
    op: &DataOperation,
    opts: &Value,
    scanning: bool,
    deep: bool,
) -> Result<(u32, Option<Param>)> {
    if scanning {
        return Ok((0, None));
    }
    let limit = op
        .limit
        .filter(|n| (1..=512).contains(n))
        .ok_or_else(|| invalid("window_limit: supply 1 to 512 rows"))?;
    let cap = number(opts, "cell_cap", 4096)?;
    if cap > 65536 {
        return Err(invalid("window_cell_cap: request at most 65536 bytes"));
    }
    let cursorless = opts["before"].is_null() && opts["after"].is_null();
    let searching = op.search.is_some() || op.vector.is_some();
    if op.offset.unwrap_or_default() > 1023 && !(deep && cursorless && !searching) {
        return Err(offset_cap());
    }
    if op.search.is_some() || op.vector.is_some() {
        return Err(invalid("unsupported search: use a list filter"));
    }

    if !opts["before"].is_null() && !opts["after"].is_null() {
        return Err(invalid("choose either before or after"));
    }
    Ok((limit, Some(Param::Sql(i64::from(cap).into()))))
}

/// The slow path's plan: an offset past 1023 is the cap's 422.
pub(in crate::sqlite) fn plan(
    conn: &Connection,
    op: &DataOperation,
    owner: Option<&str>,
    key: &[u8; 32],
) -> Result<Plan> {
    assemble(conn, op, (owner, key), false)
}

/// OI25: with the order index on, a deep offset plans as `deep` so the vector
/// can answer it; whatever else goes wrong with that request is still the
/// cap's 422 (OI28), and the caller refuses a deep plan the vector did not serve.
pub(super) fn plan_indexed(
    conn: &Connection,
    op: &DataOperation,
    caller: (Option<&str>, &[u8; 32]),
    indexed: bool,
) -> Result<Plan> {
    let deep = indexed && op.offset.unwrap_or_default() > 1023;
    assemble(conn, op, caller, deep).map_err(|err| if deep { offset_cap() } else { err })
}

fn assemble(
    conn: &Connection,
    op: &DataOperation,
    (owner, key): (Option<&str>, &[u8; 32]),
    deep: bool,
) -> Result<Plan> {
    let opts = op
        .data
        .as_ref()
        .ok_or_else(|| invalid("missing order: supply an ordered column"))?;
    let scan = seek_index::Scan::parse(op, opts)?;
    let (limit, cap) = limits(op, opts, scan.is_some(), deep)?;
    let deep = deep && scan.is_none();
    let table = Table::read(conn, &op.resource)?;
    let order = order_by(&table, opts)?;
    let (scope, count_params) = scope(&table, op, owner)?;
    let mut plan = Plan {
        heavy: scan.is_some() || table.heavy(opts, op.filter.is_some() || owner.is_some()),
        sql: String::new(),
        params: cap
            .into_iter()
            .chain(count_params.iter().cloned().map(Param::Sql))
            .collect(),
        fields: fields(&table, op, scan.is_some())?,
        scan,
        signer: cursor::signer(key, op, &order, owner)?,
        keys: order.len(),
        limit: limit as usize,
        back: opts.get("before").is_some() && opts["after"].is_null(),
        count_sql: format!("SELECT count(*) FROM {}{scope}", table.name),
        count_params,
        budget: budget(opts)?,
        index: None,
        deep,
    };
    finish(&mut plan, opts, &order, (&table, &scope))?;
    if plan.scan.is_none() {
        plan.params.push(Param::Sql((i64::from(limit) + 1).into()));
        plan.params
            .push(Param::Sql(i64::from(op.offset.unwrap_or_default()).into()));
    }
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
        from.push_str(&seek::seek(plan, order, edge)?);
    }
    let (sql, cut) = select(plan, order, from)?;
    plan.sql = sql;
    plan.index = table.has_rowid.then(|| order_index::Spec {
        table: table.name.clone(),
        rows: format!(
            "SELECT rowid FROM {}{scope} ORDER BY {}",
            table.name,
            sort_clause(order, false)
        ),
        span: format!("SELECT min(rowid),max(rowid) FROM {}", table.name),
        cut,
        joiner: if scope.is_empty() && edge.is_null() {
            " WHERE "
        } else {
            " AND "
        },
        seeking: !edge.is_null(),
    });
    Ok(())
}

/// Returns the statement and the byte offset where its WHERE clause ends.
/// Caveat: a text/blob key becomes four times as large after the two
/// hex encodings. A key above 64 KiB cannot fit the 256 KiB request body.
/// Preserve an overflow flag instead of issuing a silently truncated edge.
fn select(plan: &Plan, order: &Order, from: String) -> Result<(String, usize)> {
    let mut projection = plan
        .fields
        .iter()
        .map(cells::projection)
        .collect::<Result<Vec<_>>>()?;
    for Term { sql: col, .. } in order {
        projection.push(format!("CASE WHEN octet_length({col})>65536 THEN NULL ELSE {col} END,coalesce(octet_length({col})>65536,0)"));
    }
    let paging = if plan.scan.is_some() {
        ""
    } else {
        " LIMIT ? OFFSET ?"
    };
    let head = format!("SELECT {} {from}", projection.join(","));
    let cut = head.len();
    Ok((
        format!("{head} ORDER BY {}{paging}", sort_clause(order, plan.back)),
        cut,
    ))
}

fn sort_clause(order: &Order, back: bool) -> String {
    order
        .iter()
        .map(|Term { sql: col, desc, .. }| {
            let direction = if desc ^ back {
                "DESC NULLS LAST"
            } else {
                "ASC NULLS FIRST"
            };
            format!("{col} {direction}")
        })
        .collect::<Vec<_>>()
        .join(",")
}
