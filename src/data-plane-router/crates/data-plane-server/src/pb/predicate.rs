//! PB predicate AST — the full PocketBase filter/rule grammar, including the
//! constructs the engine-neutral [`data_plane_core::Filter`] cannot express:
//! `:modifiers` (`:isset/:length/:each/:lower`), multi-value any-of (`?op`
//! over JSON-array columns), and `geoDistance()`.
//!
//! Two lowerings:
//!   - [`PbExpr::to_engine_filter`] returns `Some(Filter)` when the whole
//!     predicate is SQL-expressible (the fast WHERE path — unchanged for the
//!     simple filters the certificate already covers);
//!   - [`PbExpr::eval`] evaluates the predicate IN MEMORY against a record
//!     (used when an advanced term is present: the caller fetches candidate
//!     rows with the SQL-expressible part, then filters in Rust). Outcome is
//!     PB-identical; only the advanced predicates pay the fetch-then-filter
//!     cost — the hot CRUD/filter path stays on SQL.
//!
//! `@collection.*` cross-collection joins are parsed but need an async
//! sub-query and are handled by the records layer (see `expand`-style
//! resolution); a plain record filter still rejects every `@`-reference.

use chrono::{Datelike, Timelike};
use data_plane_core::{CmpOp, Filter};
use serde_json::{json, Value};

const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PbExpr {
    And(Vec<PbExpr>),
    Or(Vec<PbExpr>),
    Cmp {
        left: Operand,
        op: Cmp,
        right: Operand,
        /// `?`-prefixed "any of": the comparison holds if ANY pair across the
        /// (possibly multi-value) operands satisfies it.
        any: bool,
    },
    /// Constant truth (an `@request.*`-only comparison folded at parse time).
    Const(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Operand {
    Field {
        name: String,
        modifier: Option<Mod>,
    },
    Lit(Value),
    /// `geoDistance(lonA, latA, lonB, latB)` → km (haversine).
    Geo(Box<[Operand; 4]>),
    /// `@collection.NAME[:alias].FIELD` — a cross-collection join reference
    /// (resolved to a literal by the async resolver before eval; see
    /// records::resolve_collection_refs). Distinct aliases on the same
    /// collection are DIFFERENT join rows (PB semantics).
    Collection {
        collection: String,
        alias: Option<String>,
        field: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mod {
    Isset,
    Length,
    Each,
    Lower,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cmp {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    Like,
    NLike,
}

mod evaluation;
mod lexer;
mod parser;
#[cfg(test)]
mod tests;

use evaluation::{eval_cmp, eval_compare, operand_values};
pub(crate) use parser::parse;

impl Operand {
    fn const_value(&self) -> Option<Value> {
        match self {
            Operand::Lit(v) => Some(v.clone()),
            _ => None,
        }
    }
}

// ─── lower to engine Filter (fast SQL path) ──────────────────────────────────

impl PbExpr {
    /// `Some(Filter)` when the whole predicate is plain-SQL-expressible —
    /// no modifiers, no `?`-any, no geoDistance. The records layer uses this
    /// for the WHERE clause; `None` forces the in-memory path.
    pub(crate) fn to_engine_filter(&self) -> Option<Filter> {
        match self {
            PbExpr::Const(true) => Some(Filter::And(vec![])),
            PbExpr::Const(false) => Some(Filter::Or(vec![])),
            PbExpr::And(parts) => parts
                .iter()
                .map(PbExpr::to_engine_filter)
                .collect::<Option<Vec<_>>>()
                .map(Filter::And),
            PbExpr::Or(parts) => parts
                .iter()
                .map(PbExpr::to_engine_filter)
                .collect::<Option<Vec<_>>>()
                .map(Filter::Or),
            PbExpr::Cmp {
                left,
                op,
                right,
                any,
            } => {
                if *any {
                    return None;
                }
                let Operand::Field {
                    name,
                    modifier: None,
                } = left
                else {
                    return None;
                };
                let Operand::Lit(v) = right else {
                    return None;
                };
                Some(match op {
                    Cmp::Eq if v.is_null() => Filter::IsNull {
                        field: name.clone(),
                        negate: false,
                    },
                    Cmp::Ne if v.is_null() => Filter::IsNull {
                        field: name.clone(),
                        negate: true,
                    },
                    Cmp::Eq => cmp(name, CmpOp::Eq, v.clone()),
                    Cmp::Ne => cmp(name, CmpOp::Ne, v.clone()),
                    Cmp::Gt => cmp(name, CmpOp::Gt, v.clone()),
                    Cmp::Gte => cmp(name, CmpOp::Gte, v.clone()),
                    Cmp::Lt => cmp(name, CmpOp::Lt, v.clone()),
                    Cmp::Lte => cmp(name, CmpOp::Lte, v.clone()),
                    Cmp::Like => like(name, v),
                    Cmp::NLike => Filter::Not(Box::new(like(name, v))),
                })
            }
        }
    }

    /// True if the predicate needs in-memory evaluation (an advanced term).
    pub(crate) fn needs_memory(&self) -> bool {
        self.to_engine_filter().is_none()
    }

    /// A SAFE narrowing pre-filter: the top-level AND conjuncts that are each
    /// SQL-expressible, as one engine [`Filter`]. The in-memory eval is still
    /// authoritative; this only reduces how many rows are fetched. `None`
    /// when nothing is expressible (the fetch then scans, capped).
    pub(crate) fn sql_prefilter(&self) -> Option<Filter> {
        match self {
            PbExpr::And(parts) => {
                let fs: Vec<Filter> = parts.iter().filter_map(PbExpr::to_engine_filter).collect();
                (!fs.is_empty()).then_some(Filter::And(fs))
            }
            other => other.to_engine_filter(),
        }
    }

    /// Does the predicate reference any `@collection.*` join?
    pub(crate) fn has_collection_refs(&self) -> bool {
        match self {
            PbExpr::Const(_) => false,
            PbExpr::And(parts) | PbExpr::Or(parts) => parts.iter().any(PbExpr::has_collection_refs),
            PbExpr::Cmp { left, right, .. } => {
                matches!(left, Operand::Collection { .. })
                    || matches!(right, Operand::Collection { .. })
            }
        }
    }

    /// Evaluate the predicate against one record, in memory.
    pub(crate) fn eval(&self, record: &Value) -> bool {
        match self {
            PbExpr::Const(b) => *b,
            PbExpr::And(parts) => parts.iter().all(|p| p.eval(record)),
            PbExpr::Or(parts) => parts.iter().any(|p| p.eval(record)),
            PbExpr::Cmp {
                left,
                op,
                right,
                any,
            } => eval_compare(left, *op, right, *any, record),
        }
    }
}

/// Resolve a NON-collection operand to its single literal value against a
/// record (used to build a `@collection` EXISTS sub-filter). A Collection
/// operand returns Null (the resolver supplies the other side).
pub(crate) fn operand_literal(op: &Operand, record: &Value) -> Value {
    operand_values(op, record)
        .into_iter()
        .next()
        .unwrap_or(Value::Null)
}

fn cmp(field: &str, op: CmpOp, value: Value) -> Filter {
    Filter::Cmp {
        field: field.to_string(),
        op,
        value,
    }
}

fn like(field: &str, value: &Value) -> Filter {
    let raw = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let pattern = if raw.contains('%') {
        raw
    } else {
        format!("%{raw}%")
    };
    Filter::Like {
        field: field.to_string(),
        pattern: Value::String(pattern),
        ci: true,
    }
}
