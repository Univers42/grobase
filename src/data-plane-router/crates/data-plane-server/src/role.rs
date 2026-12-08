/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   role.rs                                            :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/06 12:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/06 12:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! H6 (ADR 0089): which data plane this process is. `internal` (the default)
//! is plane 1, unchanged. `external` is plane 2, the read-only process that
//! dials customer databases from its own egress-fenced network: it refuses to
//! start unless every guard is `enforce` and nothing that reaches the platform
//! (mounts, Redis, Postgres, Kong, vault, control-plane URLs) is configured.

use std::collections::BTreeMap;

use data_plane_core::DataOperationKind;
use data_plane_pool::{DIAL_DENY_CIDRS_KEY, DIAL_GUARD_KEY};

use crate::routes::{CALLER_POLICY_KEY, INBOUND_AUTH_KEY};

pub const ROLE_KEY: &str = "DATA_PLANE_ROLE";
/// `1` lets plane 2 dial `mssql` (its TDS pre-login is the least-proven dial).
pub const EXTERNAL_MSSQL_KEY: &str = "DATA_PLANE_EXTERNAL_MSSQL";
const PROBE_KEY: &str = "DATA_PLANE_PROBE";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    #[default]
    Internal,
    External,
}

impl Role {
    /// `None` for a value outside `internal|external` (empty means `internal`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "internal" => Some(Self::Internal),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

const MUST_ENFORCE: [&str; 3] = [DIAL_GUARD_KEY, INBOUND_AUTH_KEY, CALLER_POLICY_KEY];

/// Every key that would hand plane 2 a platform address, credential or a
/// guard bypass. Set to a non-empty value, it refuses startup.
const MUST_BE_UNSET: &[&str] = &[
    "DATA_PLANE_MOUNTS",
    "INTERNAL_SERVICE_TOKEN",
    "INTERNAL_SERVICE_TOKEN_PREV",
    "DATA_PLANE_KEY_TENANT_CONTROL",
    "DATA_PLANE_KEY_TENANT_CONTROL_PREV",
    "DATA_PLANE_ADAPTER_REGISTRY_TOKEN",
    "DATA_PLANE_ADAPTER_REGISTRY_URL",
    "DATA_PLANE_VAULT_ADDR",
    "DATA_PLANE_VAULT_TOKEN",
    "DATA_PLANE_ADMIN_BYPASS",
    "DATA_PLANE_BYPASS_ENABLED",
    "DATA_PLANE_HTTP_ALLOW_INTERNAL",
    "DATA_PLANE_TLS_INSECURE",
    "DATA_PLANE_READ_REPLICA",
    "DATA_PLANE_FEDERATION_ENABLED",
    "DATA_PLANE_POOLER_URL",
    "DATA_PLANE_OUTBOX_DSN",
    "DATA_PLANE_PERMISSION_BUNDLE_URL",
    "DATA_PLANE_METERING",
    "DATA_PLANE_QUOTA_ENFORCEMENT",
    "DATA_PLANE_SPEND_CAPS",
    "DATA_PLANE_SUSPEND_READER",
    "DATA_PLANE_RATELIMIT_BACKEND",
    "METERING_ENABLED",
    "REALTIME_PUBLISH_URL",
    "TENANT_CONTROL_URL",
    "DATABASE_URL",
    "M260_CA_FILE",
];

/// Prefixes of the Postgres client, Postgres image and Kong families.
const FORBIDDEN_PREFIXES: &[&str] = &["PG", "POSTGRES", "KONG"];

fn forbidden(key: &str) -> bool {
    MUST_BE_UNSET.contains(&key)
        || key.contains("REDIS")
        || FORBIDDEN_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Why the external role must refuse to start, one line per key; empty means
/// the environment is acceptable. Lines name keys and the rule, never a value.
#[must_use]
pub fn external_violations<I>(vars: I) -> Vec<String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let env: BTreeMap<String, String> = vars
        .into_iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .collect();
    let value = |key: &str| env.get(key).map_or("", |v| v.trim());
    let mut found = Vec::new();
    for key in MUST_ENFORCE {
        if !value(key).eq_ignore_ascii_case("enforce") {
            found.push(format!("{key} must be enforce"));
        }
    }
    if value(PROBE_KEY) != "1" {
        found.push(format!("{PROBE_KEY} must be 1"));
    }
    if value(DIAL_DENY_CIDRS_KEY).is_empty() {
        found.push(format!("{DIAL_DENY_CIDRS_KEY} must list the WAN address"));
    }
    found.extend(
        env.keys()
            .filter(|key| forbidden(key))
            .map(|key| format!("{key} must be unset")),
    );
    found
}

/// Compose service names of plane 1. Plane 2 shares only dp2-ingress with
/// query-router (its one caller), so none of these may resolve there.
pub const INTERNAL_NAMES: &[&str] = &[
    "postgres",
    "redis",
    "kong",
    "mini-baas",
    "adapter-registry-go",
    "data-plane-router-rust",
    "permission-engine",
    "gotrue",
    "postgrest",
    "mongo",
    "mysql",
    "mariadb",
    "mssql",
    "minio",
    "vault",
    "tenant-control",
];

/// Caveat: proves only that Docker's embedded DNS does not answer these names
/// at startup; a network attached later, or an internal service reached by IP,
/// is caught by the dial guard and the H6-DP2 nft chain, not here.
#[must_use]
pub fn internal_names_resolving() -> Vec<String> {
    use std::net::ToSocketAddrs;
    INTERNAL_NAMES
        .iter()
        .filter(|name| {
            (**name, 0u16)
                .to_socket_addrs()
                .is_ok_and(|mut a| a.next().is_some())
        })
        .map(|name| format!("{name} must not resolve"))
        .collect()
}

/// Plane 2 serves reads only: `List`, `Get`, `Aggregate`.
#[must_use]
pub fn external_kind_allowed(kind: &DataOperationKind) -> bool {
    matches!(
        kind,
        DataOperationKind::List | DataOperationKind::Get | DataOperationKind::Aggregate
    )
}

/// Engines plane 2 may dial. mongodb (SRV lookups), sqlite (a local file) and
/// http (its own SSRF guard, not the pinned dial) stay internal-only.
#[must_use]
pub fn external_engine_allowed(engine: &str, mssql: bool) -> bool {
    match engine {
        "postgresql" | "cockroachdb" | "mysql" | "mariadb" | "redis" | "dynamodb" => true,
        "mssql" => mssql,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    const GOOD: &[(&str, &str)] = &[
        ("DATA_PLANE_ROLE", "external"),
        ("DATA_PLANE_DIAL_GUARD", "enforce"),
        ("DATA_PLANE_INBOUND_AUTH", "Enforce"),
        ("DATA_PLANE_CALLER_POLICY", "enforce"),
        ("DATA_PLANE_PROBE", "1"),
        ("DATA_PLANE_DIAL_DENY_CIDRS", "81.56.7.9/32"),
        ("DATA_PLANE_KEY_QUERY_ROUTER", "k"),
        ("GROBASE_ENV", "prod"),
        ("DATA_PLANE_MOUNTS", ""),
    ];

    fn with(extra: &[(&str, &str)]) -> Vec<String> {
        let mut all = vars(GOOD);
        all.extend(vars(extra));
        external_violations(all)
    }

    #[test]
    fn role_parses_two_values_and_refuses_the_rest() {
        assert_eq!(Role::parse(""), Some(Role::Internal));
        assert_eq!(Role::parse(" Internal "), Some(Role::Internal));
        assert_eq!(Role::parse("EXTERNAL"), Some(Role::External));
        assert_eq!(Role::parse("extern"), None);
        assert_eq!(Role::default(), Role::Internal);
    }

    #[test]
    fn rm1_a_fully_fenced_environment_passes() {
        assert_eq!(with(&[]), Vec::<String>::new());
    }

    #[test]
    fn rm1_each_guard_must_be_enforce() {
        for key in MUST_ENFORCE {
            for bad in ["shadow", "off", ""] {
                let mut all: Vec<_> = vars(GOOD).into_iter().filter(|(k, _)| k != key).collect();
                all.push((key.to_owned(), bad.to_owned()));
                assert_eq!(
                    external_violations(all),
                    vec![format!("{key} must be enforce")],
                    "{key}={bad}"
                );
            }
        }
    }

    #[test]
    fn rm1_probe_and_deny_list_are_required() {
        let all: Vec<_> = vars(GOOD)
            .into_iter()
            .filter(|(k, _)| k != PROBE_KEY && k != DIAL_DENY_CIDRS_KEY)
            .collect();
        assert_eq!(
            external_violations(all),
            vec![
                "DATA_PLANE_PROBE must be 1".to_owned(),
                "DATA_PLANE_DIAL_DENY_CIDRS must list the WAN address".to_owned(),
            ]
        );
    }

    #[test]
    fn rm1_platform_reaching_keys_refuse_and_name_no_value() {
        let secret = "postgres://admin:hunter2@postgres:5432/grobase";
        let found = with(&[
            ("DATA_PLANE_MOUNTS", "[{\"id\":\"m\"}]"),
            ("REDIS_URL", "redis://redis:6379"),
            ("DATA_PLANE_RATELIMIT_REDIS_URL", "redis://x"),
            ("M260_REDISS_URL", "rediss://x"),
            ("PGPASSWORD", "hunter2"),
            ("POSTGRES_PASSWORD", "hunter2"),
            ("KONG_ADMIN_URL", "http://kong:8001"),
            ("DATABASE_URL", secret),
            ("TENANT_CONTROL_URL", "http://tenant-control:3022"),
            ("DATA_PLANE_VAULT_TOKEN", "hunter2"),
        ]);
        assert_eq!(found.len(), 10, "{found:?}");
        assert!(found.iter().all(|line| line.ends_with("must be unset")));
        assert!(found.iter().all(|line| !line.contains("hunter2")));
    }

    #[test]
    fn rm1_keys_that_sign_to_plane_one_must_be_unset() {
        let found = with(&[
            ("INTERNAL_SERVICE_TOKEN", "hunter2"),
            ("INTERNAL_SERVICE_TOKEN_PREV", "hunter2"),
            ("DATA_PLANE_KEY_TENANT_CONTROL", "hunter2"),
            ("DATA_PLANE_KEY_TENANT_CONTROL_PREV", "hunter2"),
        ]);
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.iter().all(|line| line.ends_with("must be unset")));
    }

    #[test]
    fn rm1_the_ingress_peer_is_not_an_internal_name() {
        assert!(!INTERNAL_NAMES.contains(&"query-router"));
    }

    #[test]
    fn rm1_engine_side_keys_that_only_look_alike_pass() {
        assert!(with(&[("DATA_PLANE_PG_READ_PREDICATE", "x")]).is_empty());
    }

    #[test]
    fn rm2_only_reads_are_external_kinds() {
        use DataOperationKind::*;
        for kind in [List, Get, Aggregate] {
            assert!(external_kind_allowed(&kind), "{kind:?}");
        }
        for kind in [Insert, Update, Delete, Upsert, Batch] {
            assert!(!external_kind_allowed(&kind), "{kind:?}");
        }
    }

    #[test]
    fn external_engines_are_the_pinned_dials_and_mssql_is_opt_in() {
        for engine in [
            "postgresql",
            "cockroachdb",
            "mysql",
            "mariadb",
            "redis",
            "dynamodb",
        ] {
            assert!(external_engine_allowed(engine, false), "{engine}");
        }
        assert!(!external_engine_allowed("mssql", false));
        assert!(external_engine_allowed("mssql", true));
        for engine in ["mongodb", "sqlite", "http", "postgres", ""] {
            assert!(!external_engine_allowed(engine, true), "{engine}");
        }
    }
}
