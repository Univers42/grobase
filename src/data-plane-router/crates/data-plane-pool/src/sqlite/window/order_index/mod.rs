//! Order index: a snapshot-checked rowid vector for windows whose order no
//! SQLite index serves (ruling order-index.md, OI1-OI24). Default off: it
//! runs only when `DATA_PLANE_ORDER_INDEX=1` and `DATA_PLANE_WINDOW=1`.
#[cfg(test)]
mod bench_probe;
#[cfg(test)]
mod bench_tests;
mod build;
#[cfg(test)]
mod build_tag_tests;
#[cfg(test)]
mod deadline_tests;
#[cfg(test)]
mod deep_arms_tests;
#[cfg(test)]
mod deep_bench_tests;
#[cfg(test)]
mod deep_edge_tests;
#[cfg(test)]
mod deep_tests;
#[cfg(test)]
mod doomed_tests;
#[cfg(test)]
mod error_state_tests;
#[cfg(test)]
mod fallback_tests;
#[cfg(test)]
mod harness;
#[cfg(test)]
mod own_write_tests;
#[cfg(test)]
mod reach_tests;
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
use super::{limiter, Plan, Result};
use data_plane_core::DataPlaneError;
pub(in crate::sqlite) use registry::purge;
use registry::{Build, Found, Key};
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

/// The OI12 state of a window's vector, as the `order_index` response field,
/// and the build a slow-path timeout dooms; empty when the index does not apply.
#[derive(Default)]
pub(super) struct Served {
    state: Option<&'static str>,
    building: Option<Arc<Build>>,
    /// OI30: the ready vector a page came from.
    from: Option<u64>,
}

impl Served {
    fn state(state: &'static str) -> Self {
        Self {
            state: Some(state),
            ..Self::default()
        }
    }

    fn building(build: Arc<Build>) -> Self {
        Self {
            state: Some("building"),
            building: Some(build),
            from: None,
        }
    }
}

/// A page from a valid vector (`None` for the slow path) and its `Served`.
/// An absent vector starts a build when the router has a spare permit (OI10);
/// a doomed build answers its timeout at once instead of scanning again.
pub(super) fn serve(
    plan: &mut Plan,
    lookup: Option<&Lookup>,
    caller: (Option<&str>, &[u8; 32]),
) -> Result<(Option<Value>, Served)> {
    let (Some(lookup), Some(spec)) = (lookup, plan.index.take()) else {
        return Ok((None, Served::default()));
    };
    let key = key(lookup, &spec, caller, &plan.count_params);
    let answer = match registry::find(&key) {
        Found::Ready(entry) => hit(&entry, plan, &spec),
        // A deep plan has no scan to skip; it gets the cap's 422 instead.
        Found::Building(build) if build.is_doomed() && !plan.deep => {
            registry::note(&lookup.path, "skipped");
            return Err(failed(super::page_timeout(), &Served::state("building")));
        }
        Found::Building(build) => (None, Served::building(build)),
        Found::Absent => match start(lookup, key, &spec, plan) {
            Some(build) => (None, Served::building(build)),
            None => (None, Served::state("waiting")),
        },
        Found::Refused => (None, Served::state("refused")),
    };
    plan.index = Some(spec);
    Ok(answer)
}

fn hit(entry: &Arc<registry::Entry>, plan: &mut Plan, spec: &Spec) -> (Option<Value>, Served) {
    match slice::serve(entry, plan, spec) {
        Ok(Hit::Page(page)) => {
            registry::note(&entry.path, "hit");
            let served = Served {
                from: Some(entry.build),
                ..Served::state("ready")
            };
            return (Some(page), served);
        }
        // The writer will let go; the vector is checked again on the next hit.
        Ok(Hit::Locked) => registry::note(&entry.path, "locked"),
        Ok(Hit::Stale) => registry::drop_entry(entry),
        Err(err) => {
            tracing::warn!(%err, "sqlite order index hit failed; using the slow path");
            registry::drop_entry(entry);
        }
    }
    (None, Served::state("waiting"))
}

/// OI12 and OI30: additive fields, absent whenever the switch is off. The
/// build tag is a string because a JSON number loses bits past 2^53 in JS.
pub(super) fn tag(mut page: Value, served: &Served) -> Value {
    if let (Some(state), Some(fields)) = (served.state, page.as_object_mut()) {
        fields.insert("order_index".into(), state.into());
        if let Some(build) = served.from {
            fields.insert("order_index_build".into(), build.to_string().into());
        }
    }
    page
}

/// OI12 on the error side: the errors a caller retries — a page timeout, a
/// busy router, and a deep offset the vector may answer later (OI28) — say what
/// the vector is doing; every other error, and every error with the switch
/// off, passes through unchanged. Only a page timeout while the key builds
/// dooms that build's slow path (`Build::doom`): a deep offset never scanned.
pub(super) fn failed(err: DataPlaneError, served: &Served) -> DataPlaneError {
    let retried = match &err {
        DataPlaneError::WindowBusy => true,
        DataPlaneError::InvalidRequest { message } => {
            let timeout = message.contains("window_page_timeout");
            if let (true, Some(build)) = (timeout, &served.building) {
                build.doom();
            }
            timeout || message.contains("window_offset")
        }
        _ => false,
    };
    match served.state {
        Some(state) if retried => DataPlaneError::OrderIndex {
            inner: Box::new(err),
            state,
        },
        _ => err,
    }
}

/// The build that began for `key`, if one did.
fn start(lookup: &Lookup, key: Key, spec: &Spec, plan: &Plan) -> Option<Arc<Build>> {
    let permits = limiter::ROUTER.try_acquire_spare(&lookup.path)?;
    let build = registry::claim(key, &lookup.path)?;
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
    build::spawn(Arc::clone(&build), job, permits);
    Some(build)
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
