/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   admin_raw_tests.rs                                 :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/06 22:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/06 22:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! RN5 (ADR 0090) against the real `router()`: `/v1/admin/raw` is absent
//! unless `DATA_PLANE_ADMIN_RAW=1`, and when mounted only the tenant-control
//! key reaches the handler, whatever the inbound-auth and caller-policy modes.

use data_plane_pool::service_auth::compute_service_auth;

use super::caller_keys::{CallerPolicy, CallerPolicyMode};
use super::state::AppState;
use super::{router, InboundAuth, InboundAuthMode};
use crate::config::ServerConfig;

const LEGACY: &str = "legacy-shared-token-0123456789abcdef";
const QR: &str = "query-router-key-0123456789abcdef0123";
const TC: &str = "tenant-control-key-0123456789abcdef01";
const RAW: &str = "/v1/admin/raw";
const BODY: &str = r#"{"identity":{"tenant_id":"t1","roles":["service_role"]},"sql":"select 1"}"#;

const MODES: [(InboundAuthMode, CallerPolicyMode); 4] = [
    (InboundAuthMode::Off, CallerPolicyMode::Off),
    (InboundAuthMode::Shadow, CallerPolicyMode::Off),
    (InboundAuthMode::Off, CallerPolicyMode::Shadow),
    (InboundAuthMode::Enforce, CallerPolicyMode::Enforce),
];

async fn serve(admin_raw: bool, inbound: InboundAuthMode, policy: CallerPolicyMode) -> String {
    let mut config = ServerConfig::from_env();
    config.admin_raw_enabled = admin_raw;
    config.internal_service_token = LEGACY.into();
    config.inbound_auth = InboundAuth {
        mode: inbound,
        hmac: true,
        prev_token: String::new(),
        skew_secs: 120,
    };
    config.caller_policy = CallerPolicy {
        mode: policy,
        query_router: QR.into(),
        query_router_prev: String::new(),
        tenant_control: TC.into(),
        tenant_control_prev: String::new(),
    };
    let app = router(AppState::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{addr}")
}

/// `key` empty sends no signature.
async fn post_raw(base: &str, key: &str) -> u16 {
    let mut req = reqwest::Client::new().post(format!("{base}{RAW}"));
    if !key.is_empty() {
        req = req.header(
            "x-service-auth",
            compute_service_auth(key, "POST", RAW, BODY.as_bytes()),
        );
    }
    req.header("content-type", "application/json")
        .body(BODY)
        .send()
        .await
        .expect("send")
        .status()
        .as_u16()
}

#[test]
fn rn5_the_flag_is_off_unless_exactly_1() {
    assert!(super::admin_raw::enabled_by("1"));
    for value in ["", "0", "true", "on", " 1", "yes"] {
        assert!(!super::admin_raw::enabled_by(value), "{value:?} mounted it");
    }
}

#[tokio::test]
async fn rn5_admin_raw_is_404_by_default_for_every_caller_in_every_mode() {
    for (inbound, policy) in MODES {
        let base = serve(false, inbound, policy).await;
        for key in ["", LEGACY, QR, TC] {
            assert_eq!(post_raw(&base, key).await, 404, "{inbound:?}/{policy:?}");
        }
    }
}

#[tokio::test]
async fn rn5_mounted_admin_raw_serves_only_tenant_control_in_every_mode() {
    for (inbound, policy) in MODES {
        let base = serve(true, inbound, policy).await;
        let mode = format!("{inbound:?}/{policy:?}");
        assert_eq!(post_raw(&base, "").await, 401, "unsigned served, {mode}");
        assert_eq!(post_raw(&base, LEGACY).await, 403, "legacy served, {mode}");
        assert_eq!(
            post_raw(&base, QR).await,
            403,
            "query-router served, {mode}"
        );
        let tc = post_raw(&base, TC).await;
        assert!(
            ![401, 403, 404].contains(&tc),
            "tenant-control refused: {tc}, {mode}"
        );
    }
}
