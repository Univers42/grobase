//! Order index: a snapshot-checked rowid vector for windows whose order no
//! SQLite index serves (ruling order-index.md, OI1-OI24). Default off: it
//! runs only when `DATA_PLANE_ORDER_INDEX=1` and `DATA_PLANE_WINDOW=1`.
#[cfg(test)]
mod bench_probe;
#[cfg(test)]
mod bench_tests;
mod build;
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
mod tests;

use super::super::readers::{Lease, Reader};
use super::{limiter, Plan};
pub(in crate::sqlite) use registry::purge;
use registry::{Found, Key};
use rusqlite::types::Value as SqlValue;
use serde_json::Value;
use slice::Hit;
use std::sync::Arc;

/// What a heavy plan needs to be answered from a vector; `None` for tables
/// without a usable rowid (WITHOUT ROWID, or a column named rowid).
pub(super) struct Spec {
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

/// A page from a valid vector, or `None` for the slow path. An absent vector
/// starts a build when the router has a spare permit (OI10).
pub(super) fn serve(
    plan: &mut Plan,
    lookup: Option<&Lookup>,
    caller: (Option<&str>, &[u8; 32]),
) -> Option<Value> {
    let lookup = lookup?;
    let spec = plan.index.take()?;
    let key = key(lookup, &spec, caller, &plan.count_params);
    let page = match registry::find(&key) {
        Found::Ready(entry) => match slice::serve(&entry, plan, &spec) {
            Ok(Hit::Page(page)) => {
                registry::note(&entry.path, "hit");
                Some(page)
            }
            // The writer will let go; the vector is checked again on the next hit.
            Ok(Hit::Locked) => {
                registry::note(&entry.path, "locked");
                None
            }
            Ok(Hit::Stale) => {
                registry::drop_entry(&entry);
                None
            }
            Err(err) => {
                tracing::warn!(%err, "sqlite order index hit failed; using the slow path");
                registry::drop_entry(&entry);
                None
            }
        },
        Found::Absent => {
            start(lookup, key, &spec, plan);
            None
        }
        Found::Busy => None,
    };
    plan.index = Some(spec);
    page
}

fn start(lookup: &Lookup, key: Key, spec: &Spec, plan: &Plan) {
    let Some(permits) = limiter::ROUTER.try_acquire_spare(&lookup.path) else {
        return;
    };
    let Some(build) = registry::claim(key, &lookup.path) else {
        return;
    };
    let job = Job {
        key,
        path: Arc::clone(&lookup.path),
        lease: lookup.lease.clone(),
        rows: spec.rows.clone(),
        span: spec.span.clone(),
        params: plan.count_params.clone(),
        cap: lookup.cap,
    };
    build::spawn(build, job, permits);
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
