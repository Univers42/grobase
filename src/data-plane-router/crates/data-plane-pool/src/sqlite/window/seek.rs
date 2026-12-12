use super::query::Order;
use super::*;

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
pub(super) fn seek(plan: &mut Plan, order: &Order, edge: &Value) -> Result<String> {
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
