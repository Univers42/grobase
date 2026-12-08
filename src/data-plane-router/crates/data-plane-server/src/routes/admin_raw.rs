/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   admin_raw.rs                                       :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/06 22:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/06 22:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! RN5 (ADR 0090): `/v1/admin/raw` runs any statement on a tenant DSN, and
//! the agency DSN is a postgres superuser, so the route is unmounted unless
//! `DATA_PLANE_ADMIN_RAW=1`.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;

use super::caller_keys::{caller_class, CallerClass};
use super::helpers::api_err;
use super::inbound_auth::MAX_SIGNED_BODY;
use super::state::AppState;

pub(crate) const ADMIN_RAW_KEY: &str = "DATA_PLANE_ADMIN_RAW";

/// Exactly `1` mounts the route; anything else, `true` included, does not.
pub(crate) fn enabled_by(raw: &str) -> bool {
    raw == "1"
}

/// Only the tenant-control key reaches the handler, in every inbound-auth and
/// caller-policy mode: shadow and off would otherwise log a forged or
/// query-router call and serve it.
pub(super) async fn require_tenant_control(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_SIGNED_BODY).await else {
        return api_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "request body exceeds 2 MiB",
        );
    };
    match caller_class(&state, &parts, &bytes) {
        Ok(CallerClass::TenantControl) => {
            next.run(Request::from_parts(parts, Body::from(bytes)))
                .await
        }
        Ok(class) => {
            tracing::warn!(target: "admin_raw", ?class, outcome = "deny", "wrong caller class");
            api_err(
                StatusCode::FORBIDDEN,
                "caller_not_allowed",
                "/v1/admin/raw is tenant-control only",
            )
        }
        Err(denial) => {
            tracing::warn!(target: "admin_raw", ?denial, outcome = "deny", "unsigned");
            api_err(
                StatusCode::UNAUTHORIZED,
                "service_auth_required",
                "/v1/admin/raw needs a tenant-control signature",
            )
        }
    }
}
