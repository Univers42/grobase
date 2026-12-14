/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   lib.rs                                             :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:31:42 by dlesieur          #+#    #+#             */
/*   Updated: 2026/10/30 14:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Concrete pool registry + engine adapters for the Rust data plane.
//!
//! This crate replaces the legacy TypeScript query-router behaviour of
//! constructing a fresh `new Client()` / `new MongoClient()` per request with
//! long-lived, mount-keyed connection pools. Implemented engines:
//!
//! - PostgreSQL (R2): `tokio-postgres` + `deadpool-postgres`, RLS GUCs
//!   `app.current_user_id` + `app.current_tenant_id` re-applied per checkout.
//! - MongoDB (R3): `mongodb` 2.8 driver (built-in pool per `Client`), tenant
//!   filter intersected server-side, `owner_id`/`tenant_id` decoration on every
//!   write so a forged document body cannot leak cross-tenant rows.
//! - MySQL (R7): `mysql_async` driver with built-in pool; server-side
//!   `owner_id` predicate enforced on every read/write.
//! - Redis (R8): `redis` crate with auto-reconnecting `ConnectionManager`;
//!   keys namespaced under `{owner}:{resource}:{id}` for tenant isolation.
//! - HTTP (R8): `reqwest` passthrough adapter that treats arbitrary REST
//!   backends as a "database"; forwards `X-Owner-Id` for upstream authz.

// The boot-time honesty battery iterates every adapter, so it only compiles
// when every engine feature is on (the default — `cargo test` runs it).
#[cfg(all(
    test,
    feature = "postgres",
    feature = "mongodb",
    feature = "mysql",
    feature = "redis",
    feature = "mssql",
    feature = "http"
))]
mod canary;
#[cfg(all(
    test,
    feature = "postgres",
    feature = "mongodb",
    feature = "mysql",
    feature = "redis",
    feature = "sqlite",
    feature = "mssql",
    feature = "http"
))]
mod capability_honesty;
mod credential;
pub mod decimal;
mod dial_guard;
#[cfg(feature = "dynamodb")]
mod dynamodb;
#[cfg(feature = "dynamodb")]
mod dynamodb_dial;
#[cfg(all(test, feature = "dynamodb"))]
mod dynamodb_dial_tests;
#[cfg(feature = "dynamodb")]
mod dynamodb_endpoint;
#[cfg(feature = "http")]
mod http;
mod ident;
#[cfg(any(feature = "redis", feature = "dynamodb"))]
mod kv_scope;
#[cfg(feature = "mongodb")]
mod mongo;
#[cfg(feature = "mssql")]
mod mssql;
#[cfg(feature = "mysql")]
mod mysql;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "redis")]
mod redis;
#[cfg(feature = "redis-tls")]
mod redis_tls;
mod registry;
mod resolver;
pub mod service_auth;
#[cfg(any(feature = "sqlite", feature = "mysql", feature = "mssql"))]
mod sql_scope;
#[cfg(feature = "sqlite")]
mod sqlite;
mod tls;

/// Discard identifying database detail before the error reaches any response surface.
pub fn permission_denied(
    engine: &'static str,
    code: u32,
    detail: &str,
) -> data_plane_core::DataPlaneError {
    tracing::warn!(engine, code, error = %detail, "data-plane backend error (detail withheld from the response)");
    data_plane_core::DataPlaneError::PermissionDenied { engine, code }
}

pub use credential::{
    AdapterRegistryProvider, CredentialProvider, ProviderConfig, ProviderRegistry, VaultProvider,
};
pub use dial_guard::operator::{install_operator_deny, operator_denied, DIAL_DENY_CIDRS_KEY};
pub use dial_guard::{DialGuardMode, DIAL_GUARD_KEY};
#[cfg(feature = "dynamodb")]
pub use dynamodb::DynamoEngineAdapter;
#[cfg(feature = "http")]
pub use http::{guard_and_resolve, HttpEngineAdapter};
#[cfg(feature = "mongodb")]
pub use mongo::MongoEngineAdapter;
#[cfg(feature = "mssql")]
pub use mssql::MssqlEngineAdapter;
#[cfg(feature = "mysql")]
pub use mysql::MysqlEngineAdapter;
#[cfg(feature = "postgres")]
pub use postgres::{PgDialect, PostgresEngineAdapter};
#[cfg(feature = "redis")]
pub use redis::RedisEngineAdapter;
#[cfg(feature = "redis-tls")]
pub use redis_tls::redis_client;
pub use registry::DefaultPoolRegistry;
pub use resolver::{EnvMountResolver, MountResolver, Provenance, ResolvedDsn};
#[cfg(feature = "sqlite")]
pub use sqlite::{harden as harden_sqlite_connection, SqliteEngineAdapter};
pub use tls::ensure_crypto_provider;

/// B4-pools: whether this mount's connection pool is SHARED across tenants.
///
/// True only when `DATA_PLANE_SHARE_POOLS` is on AND the mount is `shared_rls`
/// — the one isolation strategy whose tenant scoping is re-applied per request
/// from the request identity (Postgres RLS GUCs; the `owner_id` predicate /
/// `x-owner-id` header / owner key-prefix on every other engine), so the pool
/// holds NO tenant state and can serve every tenant on one physical backend.
/// `schema_per_tenant` pins a namespace into the pool and `db_per_tenant` /
/// `tenant_owned` use distinct DSNs, so none of those ever share (and
/// [`data_plane_core::DatabaseMount::effective_pool_key`] keeps their per-tenant
/// pool key regardless).
///
/// This is the single source of truth every engine adapter calls to set its
/// `shared_pool` flag, so the env parse + isolation predicate live in ONE place
/// instead of drifting across seven files. Parsed identically to
/// `data-plane-server` config (`∈ {1, true, on}`); the env is fixed at process
/// start, so reading it at `open_pool` (per-pool, not per-request) is correct.
#[allow(dead_code)] // not every feature-set compiles every adapter caller
pub(crate) fn pools_shared(mount: &data_plane_core::DatabaseMount) -> bool {
    matches!(mount.isolation(), data_plane_core::Isolation::SharedRls)
        && matches!(
            std::env::var("DATA_PLANE_SHARE_POOLS")
                .unwrap_or_default()
                .to_lowercase()
                .as_str(),
            "1" | "true" | "on"
        )
}

// The `http` engine has no `window` or `batch` arm, so an http-only build would
// see these as dead code.
#[cfg(any(
    feature = "postgres",
    feature = "mysql",
    feature = "mssql",
    feature = "redis",
    feature = "sqlite",
    feature = "mongodb",
    feature = "dynamodb"
))]
fn unsupported_window(
    engine: &str,
    kind: &data_plane_core::DataOperationKind,
) -> data_plane_core::DataPlaneError {
    data_plane_core::DataPlaneError::UnsupportedCapability {
        engine: engine.into(),
        capability: format!("{} (use a standalone SQLite read)", kind.wire_name()),
    }
}

// The `http` engine has no `window` or `batch` arm, so an http-only build would
// see these as dead code.
#[cfg(any(
    feature = "postgres",
    feature = "mysql",
    feature = "mssql",
    feature = "redis",
    feature = "sqlite",
    feature = "mongodb",
    feature = "dynamodb"
))]
fn nested_batch(message: &str) -> data_plane_core::DataPlaneError {
    data_plane_core::DataPlaneError::InvalidRequest {
        message: message.into(),
    }
}
