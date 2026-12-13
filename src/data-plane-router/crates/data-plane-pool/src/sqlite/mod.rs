/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   mod.rs                                             :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:30:05 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:30:06 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! SQLite engine adapter (R-sqlite, Phase 3b).
//!
//! Embedded, file-per-mount engine on `rusqlite` (sync). Each read checkout
//! runs its closure on a blocking thread so the async runtime is never
//! stalled. DATA_PLANE_SQLITE_PRESERVE_JOURNAL=1 keeps non-empty files in
//! their existing mode with read-only readers and a lazy write connection.
//! Otherwise WAL is enabled at pool open
//! (1 writer + N concurrent readers) and `busy_timeout` smooths writer
//! contention. The DSN is a file path (`sqlite:///var/lib/mini-baas/<ref>.db`),
//! so a `db_per_tenant` mount is a distinct file; `shared_rls` mounts owner-scope
//! every read/write via an `owner_id` predicate exactly like the MySQL adapter
//! (SQLite has no RLS), and writes are owner-stamped so a forged body cannot
//! cross tenants.
//!
//! Honest descriptor (`EngineCapabilities::sqlite`): CRUD + upsert + ATOMIC
//! batch + aggregate + introspection. `transactions:false` — a connection-pinned
//! cross-request TxHandle is disproportionate under the `interact` model, so
//! `begin()` returns NotImplemented; a single batch is still atomic (one tx
//! inside one closure).
//!
//! Split into concern modules (facade pattern, mirrors `routes/`): the adapter +
//! pool wiring (`adapter`/`pool`), the pure plan/SQL builders (`query`), the
//! value conversion (`convert`), the blocking executors (`exec`), the
//! single-writer GROUP-COMMIT machinery (`writer`), the per-connection
//! hardening every connection gets (`harden`), the opt-in path confinement
//! (`root`), the structured-DDL builders (`schema`), and the error classifiers (`error`). Cross-module symbols stay
//! `pub(super)`/`pub(crate)`; the crate-facing surface is only the facade
//! re-exported below.

mod adapter;
mod columns;
mod contract;
#[cfg(test)]
mod contract_tests;
mod convert;
mod error;
mod exec;
mod harden;
mod journal;
mod pool;
mod query;
mod readers;
mod root;
mod schema;
mod window;
#[cfg(test)]
mod window_tests;
mod writer;

// ── crate-facing facade ──────────────────────────────────────────────────────
// `lib.rs` re-exports `SqliteEngineAdapter`; `capability_honesty.rs` reads
// `crate::sqlite::supported_ops()`. `sqlite_sql_type`/`build_sqlite_ddl` keep their
// pre-split `pub(crate)` visibility on the fns themselves (in `schema`); they are
// reached inside the module via `super::schema::…`, so no crate-level re-export
// is needed. Nothing wider than before is exposed.
pub use adapter::SqliteEngineAdapter;
pub use harden::harden;

use data_plane_core::DataOperationKind;

/// Server-controlled columns a client may never set/override.
pub(super) const RESERVED_COLUMNS: &[&str] = &["owner_id", "tenant_id"];

/// The op kinds this adapter dispatches — single source of truth for the
/// descriptor (via `capability_honesty`) and the per-request gate.
pub(crate) fn supported_ops() -> &'static [DataOperationKind] {
    if data_plane_core::EngineCapabilities::sqlite().window {
        &DataOperationKind::ALL
    } else {
        &DataOperationKind::ALL[..DataOperationKind::ALL.len() - 3]
    }
}
