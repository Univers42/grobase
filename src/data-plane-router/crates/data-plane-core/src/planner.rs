/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   planner.rs                                         :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:34:39 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:34:40 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Capability-aware pre-flight validation (wiki/04-data-plane.md §2, gap G6).
//!
//! The router advertises an [`EngineCapabilities`] descriptor per engine at
//! `/v1/capabilities`, and the SDK is typed against it at compile time. This
//! module makes the **runtime** agree: it rejects an impossible `(engine,
//! operation)` pair with a precise [`DataPlaneError::UnsupportedCapability`]
//! (→ HTTP 400) *before* a connection pool is opened, instead of letting the
//! request fail deep inside an adapter.
//!
//! It is intentionally conservative. Every engine mounted in the Rust router
//! today advertises `read = write = upsert = true`, so this rejects nothing
//! that previously succeeded — it only turns genuinely impossible combinations
//! (e.g. an `upsert` against an engine that advertises `upsert: false`, or a
//! `batch` larger than the engine's `max_batch_size`) into a clean contract
//! error. That keeps the change additive and parity-safe.

use crate::{
    DataOperation, DataOperationKind, DataPlaneError, DataPlaneResult, EngineCapabilities,
};
use serde_json::Value;

/// The name of the capability flag an operation requires — used only for the
/// error message; the actual gate is [`EngineCapabilities::supports_op`], which
/// is the single source of truth shared with the descriptor.
#[must_use]
pub fn required_capability(kind: &DataOperationKind) -> &'static str {
    match kind {
        DataOperationKind::List | DataOperationKind::Get => "read",
        DataOperationKind::Insert | DataOperationKind::Update | DataOperationKind::Delete => {
            "write"
        }
        DataOperationKind::Upsert => "upsert",
        DataOperationKind::Batch => "batch",
        DataOperationKind::Aggregate => "aggregate",
        DataOperationKind::Window => "window",
        DataOperationKind::Changes => "changes",
        DataOperationKind::SeekIndex => "seek_index",
    }
}

/// Validate an operation against an engine's advertised capabilities.
///
/// Returns `Ok(())` when the engine can serve the operation, or
/// [`DataPlaneError::UnsupportedCapability`] (mapped to HTTP 400 by the server)
/// when it cannot. Pure and side-effect free, so it is cheap to unit-test
/// exhaustively (op × engine) and safe to call on the hot path before dispatch.
pub fn validate_operation(
    op: &DataOperation,
    engine: &str,
    caps: &EngineCapabilities,
) -> DataPlaneResult<()> {
    if !caps.supports_op(&op.op) {
        return Err(DataPlaneError::UnsupportedCapability {
            engine: engine.to_string(),
            capability: required_capability(&op.op).to_string(),
        });
    }

    // A batch must fit the engine's advertised ceiling. We only inspect the
    // payload when it is a JSON array (the batch wire shape); anything else is
    // left for the adapter to interpret.
    if op.op == DataOperationKind::Batch {
        if let Some(Value::Array(items)) = op.data.as_ref() {
            if items.len() as u64 > u64::from(caps.max_batch_size) {
                return Err(DataPlaneError::UnsupportedCapability {
                    engine: engine.to_string(),
                    capability: format!("max_batch_size={}", caps.max_batch_size),
                });
            }
        }
    }

    Ok(())
}

/// Narrow an engine descriptor by a tenant's package capability mask
/// (`capability_overrides`, stamped on the mount from the key-verify response —
/// Phase 4 tiering).
///
/// **NARROWING ONLY**: a flag explicitly set to `false` in the mask removes a
/// capability the engine has; a missing flag, a `true`, or a non-bool value
/// leaves the descriptor untouched — a package can never WIDEN a capability past
/// what the engine actually serves (that would re-introduce capability
/// dishonesty). Unknown keys are ignored. A `None` / non-object override returns
/// the descriptor unchanged — the parity path for an untiered mount.
#[must_use]
pub fn apply_capability_overrides(
    caps: &EngineCapabilities,
    overrides: Option<&Value>,
) -> EngineCapabilities {
    let mut out = caps.clone();
    let Some(Value::Object(mask)) = overrides else {
        return out;
    };
    // Only an explicit `false` narrows; absent / `true` / non-bool keeps current.
    let narrow = |cur: bool, key: &str| {
        matches!(mask.get(key), Some(Value::Bool(false)))
            .then_some(false)
            .unwrap_or(cur)
    };
    out.read = narrow(out.read, "read");
    out.write = narrow(out.write, "write");
    out.upsert = narrow(out.upsert, "upsert");
    out.batch = narrow(out.batch, "batch");
    out.window = narrow(out.window, "window");
    out.changes = narrow(out.changes, "changes");
    out.seek_index = narrow(out.seek_index, "seek_index");
    out.aggregate = narrow(out.aggregate, "aggregate");
    out.transactions = narrow(out.transactions, "transactions");
    out.schema_ddl = narrow(out.schema_ddl, "schema_ddl");
    out.ddl = narrow(out.ddl, "ddl");
    out.introspect = narrow(out.introspect, "introspect");
    out
}

/// Tier gate (Phase 4): the engine descriptor says what the ENGINE can do; the
/// tenant's package mask may narrow it. Returns
/// [`DataPlaneError::CapabilityGated`] (→ 403) when the engine supports the op
/// but the package tier masks it off — DISTINCT from the planner's 422 for an
/// op the engine genuinely can't serve. A no-op when the engine doesn't support
/// the op (that's the planner's 422 to raise) or when there is no mask (parity).
pub fn tier_gate(
    op: &DataOperation,
    caps: &EngineCapabilities,
    overrides: Option<&Value>,
) -> DataPlaneResult<()> {
    let effective = apply_capability_overrides(caps, overrides);
    if caps.supports_op(&op.op) && !effective.supports_op(&op.op) {
        return Err(DataPlaneError::CapabilityGated {
            capability: required_capability(&op.op).to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
