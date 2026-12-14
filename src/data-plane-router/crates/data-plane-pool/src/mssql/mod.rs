/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   mod.rs                                             :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:27:33 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:27:34 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Microsoft SQL Server engine adapter (R-mssql, Phase 3d).
//!
//! Pure-Rust TDS via `tiberius` + a `bb8` pool (async, no spawn_blocking). The
//! dialect diverges from the other SQL engines in four ways handled here:
//!   * parameters are `@P1, @P2, …` (1-indexed), not `?`;
//!   * identifiers quote with `[brackets]`, escaping `]` as `]]`;
//!   * pagination is `OFFSET n ROWS FETCH NEXT m ROWS ONLY` (requires an
//!     ORDER BY — we synthesize `ORDER BY (SELECT NULL)` when none is given);
//!   * upsert is a `MERGE` arbitrated on `(owner_id, key…)`.
//!
//! Owner scoping is server-side (`owner_id` predicate + owner-stamped writes),
//! exactly like MySQL/SQLite — SQL Server's row-level security is not assumed.
//! Honest descriptor (`EngineCapabilities::mssql`): CRUD + upsert + ATOMIC batch
//! (BEGIN TRAN on one pooled connection) + aggregate + introspection.
//! `transactions:false` — no cross-request pinned TxHandle (same call as SQLite).
//!
//! Split into concern-scoped submodules: [`adapter`] (EngineAdapter + pool/TLS
//! config), [`pool`] (EnginePool + run_plan/run_batch), [`schema`] (catalog
//! introspection), [`contract`] (pure column type contract), [`query`] (plan
//! builders + owner scoping), [`convert`] (json↔native + type normalize),
//! [`error`] (conflict classify).

// Shared imports re-exported to the submodules (and the test module) via
// `use super::*;` — kept `pub(super)` so nothing widens the crate surface.
pub(super) use crate::resolver::MountResolver;
pub(super) use async_trait::async_trait;
pub(super) use bb8::Pool;
pub(super) use data_plane_core::{
    AggFunc, Aggregate, BatchItemOutcome, BatchItemStatus, BatchSummary, ColumnSchema,
    DataOperation, DataOperationKind, DataPlaneError, DataPlaneResult, DataResult, DatabaseMount,
    EngineAdapter, EngineCapabilities, EngineHealth, EnginePool, Filter, ForeignKeyRef,
    NormalizedType, RawStatement, RequestIdentity, SchemaDescriptor, TableSchema, TxBeginRequest,
    TxHandle,
};
pub(super) use serde_json::{Map as JsonMap, Value};
pub(super) use std::borrow::Cow;
pub(super) use std::collections::BTreeMap;
pub(super) use std::sync::Arc;
pub(super) use tiberius::{AuthMethod, ColumnData, Config, ToSql};

#[cfg(panic = "unwind")]
#[macro_use]
mod panic_guard;

#[cfg(panic = "abort")]
macro_rules! guarded {
    ($conn:expr, $catalog:expr, $table:expr, $query:expr $(,)?) => {
        $query.await
    };
}

mod adapter;
mod contract;
#[cfg(test)]
mod contract_tests;
mod convert;
mod dial;
#[cfg(test)]
mod dial_tests;
mod error;
mod mutations;
#[cfg(all(test, panic = "unwind"))]
mod panic_guard_tests;
mod pool;
mod prepared;
mod query;
mod schema;
mod temporal;
#[cfg(test)]
mod temporal_tests;
mod temporal_write;
#[cfg(test)]
mod temporal_write_tests;

const RESERVED_COLUMNS: &[&str] = &["owner_id", "tenant_id"];

pub(crate) const SUPPORTED_OPS: &[DataOperationKind] = &[
    DataOperationKind::List,
    DataOperationKind::Get,
    DataOperationKind::Insert,
    DataOperationKind::Update,
    DataOperationKind::Delete,
    DataOperationKind::Upsert,
    DataOperationKind::Aggregate,
    DataOperationKind::Batch,
];

// ── crate-facing facade ──────────────────────────────────────────────────────
// `MssqlEngineAdapter` is the only item `lib.rs` re-exports — reached as
// `crate::mssql::MssqlEngineAdapter` exactly as before the split.
pub use adapter::MssqlEngineAdapter;

// The test module below reaches the helpers it exercises through `super::*`;
// bring them into this (parent) scope for that purpose. They stay `pub(super)`
// in their defining submodule (never wider than the original file-private
// `fn`), and the re-imports are gated to the test build so a non-test compile
// never sees them as unused.
#[cfg(test)]
use convert::{f64_to_json, json_to_param, normalize_mssql_type};
#[cfg(test)]
use error::backend;
#[cfg(test)]
use query::{build_list, quote_ident, Binder, P};

mod catalog;
#[cfg(test)]
mod tests;
mod type_class;
mod udt_projection;
mod udt_refusal;
#[cfg(test)]
mod udt_tests;
