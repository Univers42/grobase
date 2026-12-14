/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   adapter.rs                                         :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:27:24 by dlesieur          #+#    #+#             */
/*   Updated: 2026/10/30 09:10:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! EngineAdapter for SQL Server: pool construction + the tiberius `Config`/TLS
//! posture that backs it.

use super::dial::DialManager;
use super::pool::MssqlPool;
use super::*;
use crate::dial_guard::scope::DialScope;
use crate::dial_guard::DialGuardMode;
use data_plane_core::TlsPosture;

pub struct MssqlEngineAdapter {
    resolver: Arc<dyn MountResolver>,
    dial_guard: DialGuardMode,
}

impl MssqlEngineAdapter {
    #[must_use]
    pub fn new(resolver: Arc<dyn MountResolver>) -> Self {
        Self {
            resolver,
            dial_guard: DialGuardMode::Off,
        }
    }

    /// G2 (ADR 0019): guard every Tenant dial; `Off` (the default) changes nothing.
    #[must_use]
    pub fn with_dial_guard(mut self, mode: DialGuardMode) -> Self {
        self.dial_guard = mode;
        self
    }
}

#[async_trait]
impl EngineAdapter for MssqlEngineAdapter {
    fn engine(&self) -> &str {
        "mssql"
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::mssql()
    }

    fn supported_ops(&self) -> &'static [DataOperationKind] {
        SUPPORTED_OPS
    }

    // ponytail: linear pool-construction sequence (DSN → config → guard → bb8
    //   build) — one straight-line setup, nothing to factor.
    async fn open_pool(&self, mount: DatabaseMount) -> DataPlaneResult<Box<dyn EnginePool>> {
        let resolved = self.resolver.resolve(&mount).await?;
        let (config, tls) = mssql_config(&resolved.dsn)?;
        let scope = DialScope::for_mount(self.dial_guard, "mssql", &mount, resolved.provenance);
        let manager = DialManager::new(config, scope);
        #[cfg(panic = "unwind")]
        let manager = {
            let mut manager = manager;
            manager.mount = mount.id.as_str().into();
            manager
        };
        manager.precheck().await?;
        let pool = Pool::builder()
            .max_size(mount.pool_policy.max.max(1))
            .connection_timeout(CHECKOUT_TIMEOUT)
            .build(manager)
            .await
            .map_err(|e| DataPlaneError::Backend {
                message: format!("mssql pool build failed: {e}"),
            })?;
        Ok(Box::new(MssqlPool {
            catalog: Default::default(),
            mount_id: mount.id.clone(),
            tenant_id: mount.tenant_id.clone(),
            owner_scoped: mount.isolation().owner_scoped(),
            shared_pool: crate::pools_shared(&mount),
            pool,
            tls,
        }))
    }

    async fn health_check(&self, pool: &dyn EnginePool) -> DataPlaneResult<EngineHealth> {
        Ok(EngineHealth::unknown("mssql", pool.mount_id()))
    }
}

/// bb8's 30 s default held every request on a dead server, the dial included.
///
/// Caveat: it also bounds checkout under saturation — a burst above `pool_policy.max`
/// now fails after 5 s instead of queueing 30 s; raise `max` for such a mount.
const CHECKOUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Build a tiberius `Config` from a `mssql://user:pass@host:port/db` DSN. The
/// TLS posture is decided by [`apply_mssql_tls`] — tiberius verifies the server
/// cert by default; we only relax that deliberately (never silently).
fn mssql_config(dsn: &str) -> DataPlaneResult<(Config, TlsPosture)> {
    let rest = dsn
        .strip_prefix("mssql://")
        .or_else(|| dsn.strip_prefix("sqlserver://"))
        .ok_or_else(|| DataPlaneError::Backend {
            message: "mssql DSN must start with mssql:// or sqlserver://".to_string(),
        })?;
    // user:pass@host:port/db
    let (creds, hostpart) = rest
        .split_once('@')
        .ok_or_else(|| DataPlaneError::Backend {
            message: "mssql DSN missing '@' (user:pass@host:port/db)".to_string(),
        })?;
    let (user, pass) = creds.split_once(':').unwrap_or((creds, ""));
    let (host_port, db) = hostpart.split_once('/').unwrap_or((hostpart, "master"));
    let (host, port) = host_port.split_once(':').unwrap_or((host_port, "1433"));
    let port: u16 = port.parse().unwrap_or(1433);

    let mut config = Config::new();
    config.host(host);
    config.port(port);
    config.database(if db.is_empty() { "master" } else { db });
    config.authentication(AuthMethod::sql_server(user, pass));
    let tls = apply_mssql_tls(&mut config);
    Ok((config, tls))
}

/// Phase B — the MSSQL TLS posture (closes the unconditional `trust_cert()`
/// hole, which accepted ANY server certificate even under `SECURITY_MODE=max`).
/// tiberius encrypts the connection and, by DEFAULT, verifies the certificate
/// against the native root store. We only override that explicitly:
///
///   * `SECURITY_MODE=max` → never blind-trust. Pin a custom CA when
///     `DATA_PLANE_TLS_CA_FILE` is set, otherwise verify against the native
///     roots. The insecure dev escape is ignored (a self-signed mount fails).
///   * baseline/dev        → a self-signed local SQL Server is accepted ONLY via
///     the explicit `DATA_PLANE_TLS_INSECURE=1` escape (or a pinned CA); without
///     it the chain is still verified.
///
/// Returns the TLS posture selected by those settings for the engine probe.
fn apply_mssql_tls(config: &mut Config) -> TlsPosture {
    // The label below is only true if encryption is never negotiated down (devil G4 P4).
    config.encryption(tiberius::EncryptionLevel::Required);
    let max_security = std::env::var("SECURITY_MODE")
        .map(|v| v.eq_ignore_ascii_case("max"))
        .unwrap_or(false);
    let ca_file = std::env::var("DATA_PLANE_TLS_CA_FILE").unwrap_or_default();
    let insecure =
        !max_security && std::env::var("DATA_PLANE_TLS_INSECURE").ok().as_deref() == Some("1");
    if insecure {
        config.trust_cert();
        TlsPosture::Encrypted
    } else if !ca_file.is_empty() {
        config.trust_cert_ca(&ca_file);
        TlsPosture::Verified
    } else {
        // Default tiberius behaviour — verify against the native root store.
        TlsPosture::Verified
    }
}
