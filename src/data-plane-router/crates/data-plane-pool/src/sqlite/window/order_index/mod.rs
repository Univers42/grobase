//! Order index: a snapshot-checked rowid vector for windows whose order no
//! SQLite index serves (ruling order-index.md, OI1-OI24). Default off: it
//! runs only when `DATA_PLANE_ORDER_INDEX=1` and `DATA_PLANE_WINDOW=1`.
#[cfg(test)]
mod bench_probe;
#[cfg(test)]
mod bench_tests;
mod build;
#[cfg(test)]
mod deadline_tests;
#[cfg(test)]
mod error_state_tests;
#[cfg(test)]
mod fallback_tests;
#[cfg(test)]
mod harness;
#[cfg(test)]
mod own_write_tests;
mod registry;
mod rowids;
mod slice;
#[cfg(test)]
mod snapshot_tests;
#[cfg(test)]
mod stale_tests;
#[cfg(test)]
mod state_tests;
#[cfg(test)]
mod tests;

use super::super::readers::{Lease, Reader};
use super::{limiter, Plan};
use data_plane_core::DataPlaneError;
pub(in crate::sqlite) use registry::purge;
use registry::{Found, Key};
use rusqlite::types::Value as SqlValue;
use serde_json::Value;
use slice::Hit;
use std::sync::Arc;

/// What a heavy plan needs to be answered from a vector; `None` for tables
/// without a usable rowid (WITHOUT ROWID, or a column named rowid).
pub(super) struct Spec {
    /// The quoted table name, for logs only.
    pub(super) table: String,
    /// Every rowid the scope matches, in the request's forward order.
    pub(super) rows: String,
    pub(super) span: String,
    /// Byte offset in the plan SQL where a `rowid IN (...)` term goes.
    pub(super) cut: usize,
    pub(super) joiner: &'static str,
    pub(super) seeking: bool,
}

/// Captured on the async side: the switch and test overrides are thread-local.
pub(super) struct Lookup {
    lease: Lease,
    path: Arc<str>,
    tenant: String,
    cap: usize,
}

struct Job {
    key: Key,
    table: String,
    path: Arc<str>,
    lease: Lease,
    rows: String,
    span: String,
    params: Vec<SqlValue>,
    cap: usize,
}

pub(super) fn lookup(reader: &Reader, tenant: String) -> Option<Lookup> {
    data_plane_core::capability::order_index_enabled().then(|| Lookup {
        lease: reader.lease(),
        path: reader.path(),
        tenant,
        cap: cap(),
    })
}

/// The OI12 state of a window's vector, as the `order_index` response field.
pub(super) type State = Option<&'static str>;

/// A page from a valid vector (`None` for the slow path) and the vector's
/// state; the state is `None` when the order index does not apply. An absent
/// vector starts a build when the router has a spare permit (OI10).
pub(super) fn serve(
    plan: &mut Plan,
    lookup: Option<&Lookup>,
    caller: (Option<&str>, &[u8; 32]),
) -> (Option<Value>, State) {
    let (Some(lookup), Some(spec)) = (lookup, plan.index.take()) else {
        return (None, None);
    };
    let key = key(lookup, &spec, caller, &plan.count_params);
    let answer = match registry::find(&key) {
        Found::Ready(entry) => hit(&entry, plan, &spec),
        Found::Absent if start(lookup, key, &spec, plan) => (None, "building"),
        Found::Absent => (None, "waiting"),
        Found::Building => (None, "building"),
        Found::Refused => (None, "refused"),
    };
    plan.index = Some(spec);
    (answer.0, Some(answer.1))
}

fn hit(
    entry: &Arc<registry::Entry>,
    plan: &mut Plan,
    spec: &Spec,
) -> (Option<Value>, &'static str) {
    match slice::serve(entry, plan, spec) {
        Ok(Hit::Page(page)) => {
            registry::note(&entry.path, "hit");
            return (Some(page), "ready");
        }
        // The writer will let go; the vector is checked again on the next hit.
        Ok(Hit::Locked) => registry::note(&entry.path, "locked"),
        Ok(Hit::Stale) => registry::drop_entry(entry),
        Err(err) => {
            tracing::warn!(%err, "sqlite order index hit failed; using the slow path");
            registry::drop_entry(entry);
        }
    }
    (None, "waiting")
}

/// OI12: an additive field, absent whenever the switch is off.
pub(super) fn tag(mut page: Value, state: State) -> Value {
    if let (Some(state), Some(fields)) = (state, page.as_object_mut()) {
        fields.insert("order_index".into(), state.into());
    }
    page
}

/// OI12 on the error side: the two errors a caller retries — a page timeout and
/// a busy router — say what the vector is doing; every other error, and every
/// error with the switch off, passes through unchanged.
pub(super) fn tag_error(err: DataPlaneError, state: State) -> DataPlaneError {
    let retried = match &err {
        DataPlaneError::WindowBusy => true,
        DataPlaneError::InvalidRequest { message } => message.contains("window_page_timeout"),
        _ => false,
    };
    match state {
        Some(state) if retried => DataPlaneError::OrderIndex {
            inner: Box::new(err),
            state,
        },
        _ => err,
    }
}

/// Whether a build began for `key`.
fn start(lookup: &Lookup, key: Key, spec: &Spec, plan: &Plan) -> bool {
    let Some(permits) = limiter::ROUTER.try_acquire_spare(&lookup.path) else {
        return false;
    };
    let Some(build) = registry::claim(key, &lookup.path) else {
        return false;
    };
    let job = Job {
        key,
        table: spec.table.clone(),
        path: Arc::clone(&lookup.path),
        lease: lookup.lease.clone(),
        rows: spec.rows.clone(),
        span: spec.span.clone(),
        params: plan.count_params.clone(),
        cap: lookup.cap,
    };
    build::spawn(build, job, permits);
    true
}

/// One vector per (cursor secret, tenant, owner, file, order + scope, filter
/// values): two callers share a vector only when their rows are the same.
fn key(
    lookup: &Lookup,
    spec: &Spec,
    (owner, secret): (Option<&str>, &[u8; 32]),
    values: &[SqlValue],
) -> Key {
    use sha2::{Digest, Sha256};
    let values = format!("{values:?}");
    let owned = [u8::from(owner.is_some())];
    let parts: [&[u8]; 7] = [
        secret,
        lookup.tenant.as_bytes(),
        &owned,
        owner.unwrap_or_default().as_bytes(),
        lookup.path.as_bytes(),
        spec.rows.as_bytes(),
        values.as_bytes(),
    ];
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part);
    }
    digest.finalize().into()
}

#[cfg(not(test))]
fn cap() -> usize {
    rowids::BUDGET
}

#[cfg(test)]
thread_local! {
    static CAP: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Lets a test refuse a build without a 256 MiB table.
#[cfg(test)]
pub(super) fn test_cap(cap: Option<usize>) {
    CAP.with(|cell| cell.set(cap));
}

#[cfg(test)]
fn cap() -> usize {
    CAP.with(std::cell::Cell::get).unwrap_or(rowids::BUDGET)
}
