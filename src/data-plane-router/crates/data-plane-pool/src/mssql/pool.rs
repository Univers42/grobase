/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   pool.rs                                            :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:27:35 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:27:37 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! The pooled SQL Server connection set ([`MssqlPool`]) plus plan execution
//! (`run_plan`) and the atomic batch (`run_batch`) — the `EnginePool` surface.

use super::convert::json_to_param;
use super::dial::DialManager;
use super::error::backend;
use super::query::{owner_of, SqlPlan, P};
use super::*;
use data_plane_core::{normalise_version, EngineProbe, TlsPosture};

use super::prepared::Prepared;
pub struct MssqlPool {
    pub(super) catalog: super::catalog::Catalog,
    // Fields are `pub(super)` so the sibling `adapter` module can construct the
    // pool in `open_pool` (module-private would not cross the submodule split).
    pub(super) mount_id: String,
    pub(super) tenant_id: String,
    pub(super) owner_scoped: bool,
    /// True for a SHARE_POOLS shared_rls pool serving many tenants: the
    /// single-owner `check_tenant` assertion is skipped (the `owner_id`
    /// predicate from each request's identity carries isolation). See
    /// `crate::pools_shared`.
    pub(super) shared_pool: bool,
    pub(super) pool: Pool<DialManager>,
    /// TLS posture selected when this pool was opened.
    pub(super) tls: TlsPosture,
}

impl MssqlPool {
    fn check_tenant(&self, identity: &RequestIdentity) -> DataPlaneResult<()> {
        // SHARE_POOLS shared_rls pool: multi-tenant by design, no single owner
        // to assert; the per-request `owner_id` predicate carries isolation.
        if self.shared_pool {
            return Ok(());
        }
        if identity.tenant_id != self.tenant_id {
            return Err(DataPlaneError::Backend {
                message: "identity tenant does not match pool tenant".into(),
            });
        }
        Ok(())
    }

    fn owner(&self, identity: &RequestIdentity) -> Option<String> {
        self.owner_scoped.then(|| owner_of(identity))
    }

    pub(super) async fn conn(&self) -> DataPlaneResult<bb8::PooledConnection<'_, DialManager>> {
        self.pool.get().await.map_err(|e| DataPlaneError::Backend {
            message: format!("mssql checkout failed: {e}"),
        })
    }
}

#[async_trait]
impl EnginePool for MssqlPool {
    fn mount_id(&self) -> &str {
        &self.mount_id
    }

    async fn execute(
        &self,
        operation: DataOperation,
        identity: RequestIdentity,
    ) -> DataPlaneResult<DataResult> {
        self.check_tenant(&identity)?;
        if !SUPPORTED_OPS.contains(&operation.op) {
            return Err(DataPlaneError::NotImplemented {
                feature: format!("operation {:?} on mssql", operation.op),
            });
        }
        let owner = self.owner(&identity);

        if operation.op == DataOperationKind::Batch {
            let items = operation
                .batch_items()
                .map_err(|message| DataPlaneError::InvalidRequest { message })?;
            let mut plans: Vec<Prepared<'_>> = Vec::with_capacity(items.len());
            for sub in &items {
                plans.push(self.prepare(sub, owner.as_deref()).await?);
            }
            return self.run_batch(plans).await;
        }

        let plan = self.prepare(&operation, owner.as_deref()).await?;
        let mut conn = self.conn().await?;
        guarded!(
            conn,
            &self.catalog,
            Some(&operation.resource),
            self.run_prepared(&mut conn, &plan)
        )
    }

    async fn begin(&self, _request: TxBeginRequest) -> DataPlaneResult<Box<dyn TxHandle>> {
        Err(DataPlaneError::NotImplemented {
            feature: "multi-statement transactions on mssql".to_string(),
        })
    }

    async fn close(&self) -> DataPlaneResult<()> {
        Ok(())
    }

    async fn execute_raw(
        &self,
        statement: RawStatement,
        identity: RequestIdentity,
    ) -> DataPlaneResult<DataResult> {
        self.check_tenant(&identity)?;
        let RawStatement {
            statement: sql,
            params,
            expect_rows,
        } = statement;
        let bound: Vec<P> = params.iter().map(json_to_param).collect();
        let plan = SqlPlan {
            sql,
            params: bound,
            returns_rows: expect_rows,
            write_guard: None,
        };
        let mut conn = self.conn().await?;
        guarded!(conn, &self.catalog, None, run_plan(&mut conn, &plan))
    }

    async fn describe_schema(
        &self,
        identity: RequestIdentity,
    ) -> DataPlaneResult<SchemaDescriptor> {
        self.check_tenant(&identity)?;
        let mut conn = self.conn().await?;
        self.catalog.clear().await;
        guarded!(
            conn,
            &self.catalog,
            None,
            super::schema::describe_schema(&mut conn)
        )
    }

    async fn probe(&self) -> DataPlaneResult<EngineProbe> {
        let mut conn = self.pool.get().await.map_err(|_| DataPlaneError::Backend {
            message: "probe: pool checkout failed".into(),
        })?;
        guarded!(conn, &self.catalog, None, self.probe_version(&mut conn))
    }
}

impl MssqlPool {
    async fn probe_version(
        &self,
        conn: &mut super::catalog::Connection<'_>,
    ) -> DataPlaneResult<EngineProbe> {
        let server_version = match conn
            .simple_query("SELECT CAST(SERVERPROPERTY('ProductVersion') AS NVARCHAR(32))")
            .await
        {
            Ok(stream) => match stream.into_row().await {
                Ok(Some(row)) => row
                    .try_get::<&str, _>(0)
                    .ok()
                    .flatten()
                    .map_or_else(|| "unknown".into(), normalise_version),
                _ => "unknown".into(),
            },
            Err(_) => "unknown".into(),
        };
        Ok(EngineProbe {
            server_version,
            tls: self.tls,
            tls_version: None,
        })
    }
}

impl MssqlPool {
    /// Atomic batch: BEGIN TRAN on ONE pooled connection, run every item, COMMIT.
    /// A failure rolls back and surfaces an error so `execute` returns Err —
    /// nothing persisted (matches the BatchSummary `atomic:true` contract).
    async fn run_batch(&self, plans: Vec<Prepared<'_>>) -> DataPlaneResult<DataResult> {
        let mut conn = self.conn().await?;
        guarded!(
            conn,
            &self.catalog,
            None,
            self.transaction(&mut conn, plans)
        )
    }

    async fn transaction(
        &self,
        conn: &mut super::catalog::Connection<'_>,
        plans: Vec<Prepared<'_>>,
    ) -> DataPlaneResult<DataResult> {
        conn.simple_query("BEGIN TRAN").await.map_err(backend)?;
        let mut items: Vec<BatchItemOutcome> = Vec::with_capacity(plans.len());
        for (idx, plan) in plans.iter().enumerate() {
            match self.run_prepared(conn, plan).await {
                Ok(res) => items.push(BatchItemOutcome {
                    index: idx as u32,
                    status: BatchItemStatus::Ok,
                    affected_rows: res.affected_rows,
                    error: None,
                }),
                Err(e) => {
                    #[cfg(panic = "unwind")]
                    if conn.has_broken() {
                        return Err(e);
                    }
                    let _ = conn.simple_query("ROLLBACK").await;
                    return Err(DataPlaneError::prefix_message(
                        &format!("batch item {idx}: "),
                        e,
                    ));
                }
            }
        }
        conn.simple_query("COMMIT").await.map_err(backend)?;
        let affected = items
            .iter()
            .filter(|i| i.status == BatchItemStatus::Ok)
            .count() as u64;
        Ok(DataResult {
            rows: vec![],
            affected_rows: affected,
            next_cursor: None,
            batch: Some(BatchSummary {
                atomic: true,
                items,
            }),
        })
    }
}

pub(super) async fn run_plan(
    conn: &mut bb8::PooledConnection<'_, DialManager>,
    plan: &SqlPlan,
) -> DataPlaneResult<DataResult> {
    if let Some(guard) = &plan.write_guard {
        super::temporal_write::verify_write(conn, guard).await?;
    }
    if plan.returns_rows {
        super::prepared::read(conn, plan).await.map_err(backend)
    } else {
        let refs: Vec<&dyn ToSql> = plan.params.iter().map(|p| p as &dyn ToSql).collect();
        let result = conn.execute(&plan.sql, &refs).await.map_err(backend)?;
        let affected: u64 = result.rows_affected().iter().sum();
        Ok(DataResult::new(vec![], affected))
    }
}
