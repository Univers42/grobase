/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   external.rs                                        :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/06 12:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/06 12:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! H6 RM2 (ADR 0089): the whole HTTP surface of plane 2. An allowlist, not
//! plane 1 minus some routes, so a route added to plane 1 later never appears
//! here by accident. Reads only, allowed engines only, behind service auth.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use tower_http::trace::TraceLayer;

use super::helpers::{api_err, not_found};
use super::probe::{probe, ProbeRequest};
use super::query::{run_query, QueryRequest};
use super::state::AppState;
use super::{health, inbound_auth};
use crate::role::{external_engine_allowed, external_kind_allowed};

pub(super) fn external_router(state: AppState) -> Router {
    let served = Router::new()
        .route("/v1/query", post(external_query))
        .route("/v1/probe", post(external_probe))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            inbound_auth::require_service_auth,
        ));
    Router::new()
        .route("/v1/health", get(health::health))
        .route("/v1/capabilities", get(health::capabilities))
        .merge(served)
        .fallback(not_found)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn engine_refused(state: &AppState, engine: &str) -> Option<axum::response::Response> {
    (!external_engine_allowed(engine, state.config.external_mssql)).then(|| {
        api_err(
            StatusCode::FORBIDDEN,
            "engine_not_allowed_external",
            "this engine is not served by the external data plane",
        )
    })
}

async fn external_query(
    State(state): State<AppState>,
    Json(request): Json<QueryRequest>,
) -> axum::response::Response {
    if let Some(refused) = engine_refused(&state, &request.mount.engine) {
        return refused;
    }
    if !external_kind_allowed(&request.operation.op) {
        return api_err(
            StatusCode::FORBIDDEN,
            "write_not_allowed_external",
            "the external data plane serves list, get and aggregate only",
        );
    }
    run_query(state, request, false).await
}

async fn external_probe(
    State(state): State<AppState>,
    Json(request): Json<ProbeRequest>,
) -> axum::response::Response {
    if let Some(refused) = engine_refused(&state, &request.mount.engine) {
        return refused;
    }
    probe(State(state), Json(request)).await
}
