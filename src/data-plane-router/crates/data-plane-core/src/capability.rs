/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   capability.rs                                      :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:34:16 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:34:18 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

use crate::DataOperationKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
    Serializable,
    Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LatencyClass {
    Native,
    Adapter,
    Fdw,
    Remote,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PatternSearchCapability {
    Native,
    Indexed,
    Limited,
    Scan,
    Remote,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JoinCapability {
    Native,
    Limited,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CostCapabilities {
    pub latency_class: LatencyClass,
    pub pattern_search: PatternSearchCapability,
    pub joins: JoinCapability,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineCapabilities {
    pub read: bool,
    pub write: bool,
    pub upsert: bool,
    /// Whether the adapter implements the multi-row `Batch` operation. Distinct
    /// from `max_batch_size` (which only bounds the size *once* batch is
    /// supported). `#[serde(default)]` lets a partial descriptor payload omit
    /// this field and deserialise to `false` — the honest value for every
    /// adapter today — so adding the field is backward-compatible on the wire.
    #[serde(default)]
    pub batch: bool,
    /// Whether the adapter implements grouped `Aggregate` (count/sum/avg/min/max
    /// + group_by). `#[serde(default)]` for wire back-compat.
    #[serde(default)]
    pub aggregate: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub window: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seek_index: bool,
    /// Whether the adapter implements `describe_schema` (engine-agnostic schema
    /// introspection, M22). A *route* capability like `ddl` — gated at
    /// `POST /v1/schema`, never consulted by `supports_op`. `#[serde(default)]`
    /// lets a descriptor payload without the field deserialise to `false` (the
    /// honest value for redis/http), so adding it is wire backward-compatible.
    #[serde(default)]
    pub introspect: bool,
    /// Whether the adapter implements `apply_schema_ddl` (engine-agnostic,
    /// single-operation schema DDL: add/drop/retype column, create/drop
    /// table — M22 step 2). A *route* capability gated at
    /// `POST /v1/schema/ddl`, never consulted by `supports_op`.
    ///
    /// Deliberately DISTINCT from `ddl` (which gates the admin migration
    /// batch at `/v1/admin/migrate`): mongodb implements the
    /// `$jsonSchema`-validator DDL surface but NOT `apply_migration`, so
    /// flipping its `ddl` flag instead would break capability honesty.
    /// `#[serde(default)]` for wire back-compat (same precedent as
    /// `batch`/`aggregate`/`introspect`).
    #[serde(default)]
    pub schema_ddl: bool,
    pub stream: bool,
    pub ddl: bool,
    pub transactions: bool,
    pub savepoints: bool,
    pub isolation_levels: Vec<IsolationLevel>,
    pub two_phase_commit: bool,
    pub native_idempotency: bool,
    pub max_batch_size: u32,
    pub cost: CostCapabilities,
}

impl EngineCapabilities {
    /// Whether this engine serves the given operation kind, derived from the
    /// capability flags. This is the **single source of truth** the planner
    /// gates on, so a flag and the operation it governs can never disagree. Each
    /// adapter's `dispatch_op` must implement exactly the set for which this
    /// returns `true` — pinned by the capability-honesty test in
    /// `data-plane-pool`.
    ///
    /// ```
    /// use data_plane_core::{DataOperationKind, EngineCapabilities};
    ///
    /// // Postgres serves the full CRUD + aggregate surface.
    /// let pg = EngineCapabilities::postgresql();
    /// assert!(pg.supports_op(&DataOperationKind::Get));
    /// assert!(pg.supports_op(&DataOperationKind::Aggregate));
    ///
    /// // Redis is a KV engine: CRUD yes, but no server-side grouped aggregate —
    /// // and the descriptor must say so honestly.
    /// let redis = EngineCapabilities::redis();
    /// assert!(redis.supports_op(&DataOperationKind::Insert));
    /// assert!(!redis.supports_op(&DataOperationKind::Aggregate));
    ///
    /// // `introspect` is a route capability, not an operation kind: flipping it
    /// // never changes a supports_op answer.
    /// let mut probe = EngineCapabilities::redis();
    /// probe.introspect = true;
    /// assert!(!probe.supports_op(&DataOperationKind::Aggregate));
    /// ```
    #[must_use]
    pub fn supports_op(&self, kind: &DataOperationKind) -> bool {
        match kind {
            DataOperationKind::List | DataOperationKind::Get => self.read,
            DataOperationKind::Insert | DataOperationKind::Update | DataOperationKind::Delete => {
                self.write
            }
            DataOperationKind::Upsert => self.upsert,
            DataOperationKind::Batch => self.batch,
            DataOperationKind::Aggregate => self.aggregate,
            DataOperationKind::Window => self.read && self.window,
            DataOperationKind::Changes => self.read && self.window && self.changes,
            DataOperationKind::SeekIndex => self.read && self.window && self.seek_index,
        }
    }

    #[must_use]
    pub fn postgresql() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: true,
            aggregate: true,
            window: false,
            changes: false,
            seek_index: false,
            introspect: true,
            schema_ddl: true,
            stream: true,
            ddl: true,
            transactions: true,
            savepoints: false, // TxHandle has no savepoint operation
            isolation_levels: vec![
                IsolationLevel::ReadCommitted,
                IsolationLevel::RepeatableRead,
                IsolationLevel::Serializable,
            ],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 1000,
            cost: CostCapabilities {
                latency_class: LatencyClass::Native,
                pattern_search: PatternSearchCapability::Native,
                joins: JoinCapability::Native,
            },
        }
    }

    /// CockroachDB — served by the Postgres adapter over pgwire (same CRUD /
    /// upsert / batch / aggregate / introspection surface), so the op flags
    /// match Postgres. It diverges honestly in two ways: it offers only
    /// SERIALIZABLE isolation (its sole transaction level), and it does not
    /// expose the LISTEN/NOTIFY streaming Postgres does (`stream: false`).
    #[must_use]
    pub fn cockroachdb() -> Self {
        Self {
            stream: false,
            isolation_levels: vec![IsolationLevel::Serializable],
            ..Self::postgresql()
        }
    }

    #[must_use]
    pub fn mongodb() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: true,
            aggregate: true,
            window: false,
            changes: false,
            seek_index: false,
            introspect: true,
            // The validator-based DDL surface (collMod / createCollection) IS
            // implemented — distinct from `ddl: false` below, which honestly
            // reports that `apply_migration` is NotImplemented on mongo.
            schema_ddl: true,
            stream: true,
            ddl: false,
            // mongo's `begin()` returns NotImplemented (session-threading
            // refactor pending), so advertising transactions would be a lie.
            transactions: false,
            savepoints: false,
            isolation_levels: vec![IsolationLevel::Snapshot],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 1000,
            cost: CostCapabilities {
                latency_class: LatencyClass::Native,
                pattern_search: PatternSearchCapability::Indexed,
                joins: JoinCapability::Limited,
            },
        }
    }
}
mod engines;
pub use engines::{order_index_enabled, window_enabled};
#[cfg(feature = "window-test")]
pub use engines::{test_order_index, test_window};
#[cfg(test)]
mod tests;
