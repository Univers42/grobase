/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   external_router_tests.rs                           :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/06 12:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/06 12:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! H6 RM2 (ADR 0089) against the real `router()` with `role = external`: only
//! the read query, the probe, health and capabilities exist; writes and
//! internal-only engines are refused before any dial.

use super::caller_keys::CallerPolicyMode;
use super::caller_policy::ROUTE_POLICY;
use super::caller_policy_router_tests::{
    config_for, connects_after, inline_body, post, recording_listener, serve_config, QR,
    QUERY_TAIL, RAW_TAIL, TC,
};
use super::InboundAuthMode;
use crate::role::Role;

async fn external(mssql: bool) -> String {
    let mut config = config_for(CallerPolicyMode::Enforce, InboundAuthMode::Enforce, "");
    config.role = Role::External;
    config.external_mssql = mssql;
    serve_config(config).await
}

fn with_engine(port: u16, engine: &str, tail: &str) -> String {
    inline_body(port, tail).replace(
        r#""engine":"postgresql""#,
        &format!(r#""engine":"{engine}""#),
    )
}

fn op_tail(op: &str) -> String {
    format!(r#""operation":{{"op":"{op}","resource":"items","data":{{"a":1}}}}"#)
}

async fn get(base: &str, path: &str) -> u16 {
    let url = format!("{base}{path}");
    reqwest::get(url).await.expect("get").status().as_u16()
}

#[tokio::test]
async fn rm2_only_query_and_probe_are_routed() {
    let base = external(false).await;
    for row in ROUTE_POLICY {
        let path = row.route.replace(":tx_id", "tx-h6");
        let status = post(&base, &path, QR, "{}").await;
        if ["/v1/query", "/v1/probe"].contains(&row.route) {
            assert!(![401, 403, 404].contains(&status), "{path}: {status}");
        } else {
            assert_eq!(status, 404, "{path} exists on plane 2");
        }
    }
    for path in ["/data/v1/query", "/data/v1/schema", "/data/v1/graph"] {
        assert_eq!(post(&base, path, QR, "{}").await, 404, "{path}");
    }
    assert_eq!(get(&base, "/metrics").await, 404);
    assert_eq!(get(&base, "/v1/health").await, 200);
    assert_eq!(get(&base, "/v1/capabilities").await, 200);
}

#[tokio::test]
async fn rm2_query_and_probe_stay_behind_service_auth() {
    let base = external(false).await;
    for path in ["/v1/query", "/v1/probe"] {
        assert_eq!(post(&base, path, "", "{}").await, 401, "{path} unsigned");
        assert_eq!(post(&base, path, TC, "{}").await, 403, "{path} wrong class");
    }
}

#[tokio::test]
async fn rm2_writes_are_refused_and_never_dialled() {
    let base = external(false).await;
    let (port, connects) = recording_listener().await;
    for op in ["insert", "update", "upsert", "delete", "batch"] {
        let body = inline_body(port, &op_tail(op));
        assert_eq!(post(&base, "/v1/query", QR, &body).await, 403, "{op}");
    }
    let raw = inline_body(port, RAW_TAIL);
    assert_eq!(post(&base, "/v1/admin/raw", QR, &raw).await, 404);
    assert_eq!(
        connects_after(&connects).await,
        0,
        "a refused write dialled"
    );
}

#[tokio::test]
async fn rm2_internal_only_engines_are_refused_and_never_dialled() {
    let base = external(false).await;
    let (port, connects) = recording_listener().await;
    for engine in ["mongodb", "sqlite", "http", "mssql", "PostgreSQL", ""] {
        let query = with_engine(port, engine, QUERY_TAIL);
        assert_eq!(post(&base, "/v1/query", QR, &query).await, 403, "{engine}");
        let probe = with_engine(port, engine, r#""x":0"#);
        assert_eq!(post(&base, "/v1/probe", QR, &probe).await, 403, "{engine}");
    }
    assert_eq!(
        connects_after(&connects).await,
        0,
        "a refused engine dialled"
    );
}

#[tokio::test]
async fn rm2_refusal_names_the_rule() {
    let base = external(false).await;
    let body = with_engine(1, "mongodb", QUERY_TAIL);
    let path = "/v1/query";
    let signature =
        data_plane_pool::service_auth::compute_service_auth(QR, "POST", path, body.as_bytes());
    let text = reqwest::Client::new()
        .post(format!("{base}{path}"))
        .header("x-service-auth", signature)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    assert!(text.contains("engine_not_allowed_external"), "{text}");
}

#[tokio::test]
async fn rm2_mssql_is_served_only_behind_its_flag() {
    let base = external(true).await;
    let query = with_engine(1, "mssql", QUERY_TAIL);
    assert_ne!(post(&base, "/v1/query", QR, &query).await, 403);
}

// Positive control: an allowed engine and read kind does reach the pool, so
// the zeros above are refusals and not a harness that cannot count.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn rm2_an_allowed_read_does_dial() {
    let base = external(false).await;
    let (port, connects) = recording_listener().await;
    let query = inline_body(port, QUERY_TAIL);
    assert!(![401, 403, 404].contains(&post(&base, "/v1/query", QR, &query).await));
    assert!(
        connects_after(&connects).await >= 1,
        "the read did not dial"
    );
}
