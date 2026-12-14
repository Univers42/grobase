use super::*;

impl AutomationEngine {
    pub(super) async fn fire_set_property(
        &self,
        pool: &dyn EnginePool,
        identity: &RequestIdentity,
        table: &str,
        op: &str,
        row: &Value,
        pk: Option<&Value>,
        action: &Action,
    ) {
        if op == "delete" {
            return;
        }
        let Some(column) = action.column.as_deref() else {
            return;
        };
        let pk_val = pk
            .cloned()
            .or_else(|| row.get("id").cloned())
            .or_else(|| row.get("_id").cloned());
        let Some(pk_val) = pk_val else {
            return; // no primary key to target — skip (matches the TS)
        };
        let value = action.value.clone().unwrap_or(Value::Null);
        let follow_up = DataOperation {
            op: DataOperationKind::Update,
            resource: table.to_string(),
            data: Some(json!({ column: value })),
            filter: Some(json!({ "id": pk_val })),
            sort: None,
            limit: None,
            offset: None,
            idempotency_key: None,
            expected_version: None,
            returning: None,
            aggregate: None,
            fields: None,
            search: None,
            vector: None,
        };
        // DIRECT pool execute (not run_query) → the follow-up never re-triggers
        // automations (loop safety). Owner-stamped with the SAME identity.
        match pool.execute(follow_up, identity.clone()).await {
            Ok(r) => tracing::info!(
                target: "audit",
                event = "automation_fired",
                tenant = %identity.tenant_id,
                table = %table,
                column = %column,
                affected = r.affected_rows,
                "set_property follow-up applied"
            ),
            Err(e) => tracing::warn!(
                target: "audit",
                event = "automation_failed",
                tenant = %identity.tenant_id,
                table = %table,
                column = %column,
                "set_property follow-up write failed: {e}"
            ),
        }
    }
}

impl AutomationEngine {
    /// `notify` → realtime publish, the same envelope the query-router's
    /// `publishAutomationFired` sends: topic `table:<dbId>:<table>`, event
    /// `automation_fired`, payload {dbId, table, ruleId, ruleName, message,
    /// pk, ts}. Best-effort: failure is logged, never surfaced.
    pub(super) async fn fire_notify(
        &self,
        identity: &RequestIdentity,
        db_id: &str,
        table: &str,
        rule: &Rule,
        action: &Action,
        row: &Value,
        pk: Option<&Value>,
    ) {
        let Some(url) = self.realtime_url.as_deref() else {
            return; // no realtime endpoint configured — notify is a no-op
        };
        let pk_val = pk
            .cloned()
            .or_else(|| row.get("id").cloned())
            .or_else(|| row.get("_id").cloned())
            .unwrap_or(Value::Null);
        let message = action
            .message
            .clone()
            .or_else(|| rule.name.clone())
            .unwrap_or_else(|| "automation fired".to_string());
        let body = json!({
            "topic": format!("table:{db_id}:{table}"),
            "event_type": "automation_fired",
            "payload": {
                "dbId": db_id,
                "table": table,
                "ruleId": rule.id,
                "ruleName": rule.name,
                "message": message,
                "pk": pk_val,
                "ts": chrono::Utc::now().to_rfc3339(),
            },
        });
        match self.http.post(url).json(&body).send().await {
            Ok(r) if r.status().is_success() => tracing::info!(
                target: "audit", event = "automation_notify",
                tenant = %identity.tenant_id, db = %db_id, table = %table,
                "notify published to realtime"
            ),
            Ok(r) => tracing::warn!(
                target: "audit", event = "automation_notify_failed",
                tenant = %identity.tenant_id, table = %table, status = %r.status(),
                "realtime publish rejected"
            ),
            Err(e) => tracing::warn!(
                target: "audit", event = "automation_notify_failed",
                tenant = %identity.tenant_id, table = %table,
                "realtime publish error: {e}"
            ),
        }
    }

    /// `webhook` → HTTPS-only POST to a PUBLIC address: the URL passes the same
    /// SSRF guard as the http engine adapter (private/link-local/metadata
    /// blocked, every resolved IP validated and PINNED — and the client never
    /// follows redirects, so a public 302 cannot bounce the call inward).
    /// Payload mirrors the query-router: {rule:{id,name}, dbId, table, op, pk, ts}.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn fire_webhook(
        &self,
        identity: &RequestIdentity,
        db_id: &str,
        table: &str,
        op: &str,
        rule: &Rule,
        action: &Action,
        row: &Value,
        pk: Option<&Value>,
    ) {
        let Some(url) = action.url.as_deref().filter(|u| !u.trim().is_empty()) else {
            return;
        };
        if !url.to_ascii_lowercase().starts_with("https://") {
            tracing::warn!(
                target: "audit", event = "automation_webhook_blocked",
                tenant = %identity.tenant_id, table = %table,
                "webhook rejected: https-only"
            );
            return;
        }
        let pinned = match data_plane_pool::guard_and_resolve(url).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    target: "audit", event = "automation_webhook_blocked",
                    tenant = %identity.tenant_id, table = %table,
                    "webhook rejected by SSRF guard: {e}"
                );
                return;
            }
        };
        let pk_val = pk
            .cloned()
            .or_else(|| row.get("id").cloned())
            .or_else(|| row.get("_id").cloned())
            .unwrap_or(Value::Null);
        let body = json!({
            "rule": { "id": rule.id, "name": rule.name },
            "dbId": db_id,
            "table": table,
            "op": op,
            "pk": pk_val,
            "ts": chrono::Utc::now().to_rfc3339(),
        });
        // Pin the request to the validated IPs (anti-DNS-rebind), mirroring the
        // http engine adapter. A fresh client per fire is fine at automation rates.
        let client = match &pinned {
            Some((host, addrs)) => {
                let mut b = reqwest::Client::builder()
                    .timeout(Duration::from_secs(5))
                    .redirect(reqwest::redirect::Policy::none());
                for addr in addrs {
                    b = b.resolve(host, *addr);
                }
                match b.build() {
                    Ok(c) => c,
                    Err(_) => return,
                }
            }
            None => self.http.clone(), // dev escape (DATA_PLANE_HTTP_ALLOW_INTERNAL=1)
        };
        match client.post(url).json(&body).send().await {
            Ok(r) if r.status().is_success() => tracing::info!(
                target: "audit", event = "automation_webhook",
                tenant = %identity.tenant_id, db = %db_id, table = %table,
                "webhook delivered"
            ),
            Ok(r) => tracing::warn!(
                target: "audit", event = "automation_webhook_failed",
                tenant = %identity.tenant_id, table = %table, status = %r.status(),
                "webhook target rejected the POST"
            ),
            Err(e) => tracing::warn!(
                target: "audit", event = "automation_webhook_failed",
                tenant = %identity.tenant_id, table = %table,
                "webhook delivery error: {e}"
            ),
        }
    }
}
