/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   lib.rs                                             :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:34:29 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:34:30 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

pub mod binary;
pub mod capability;
pub mod coercion;
pub mod default_expr;
pub mod error;
pub mod filter;
pub mod identity;
pub mod isolation;
pub mod mount;
pub mod operation;
pub mod plan;
pub mod planner;
pub mod ports;
pub mod schema;
pub mod schema_ddl;
pub mod temporal;
pub mod temporal_fit;
#[cfg(test)]
mod temporal_fit_tests;
#[cfg(test)]
mod temporal_tests;
pub mod transaction;
pub mod type_contract;
#[cfg(test)]
mod type_contract_tests;
pub mod type_family;
pub mod type_lexicon;
pub mod type_token;

pub use capability::{CostCapabilities, EngineCapabilities, IsolationLevel};
pub use coercion::{coercion, Coercion};
pub use default_expr::validate_default_expr;
pub use error::{DataPlaneError, DataPlaneResult};
pub use filter::{CmpOp, Filter, Folded};
pub use identity::{IdentitySource, RequestIdentity};
pub use isolation::{safe_schema, Isolation, ScopeDirective};
pub use mount::{CredentialRef, DatabaseMount, PoolPolicy};
pub use operation::{
    AggFunc, Aggregate, AggregateSpec, BatchItemOutcome, BatchItemStatus, BatchSummary,
    DataOperation, DataOperationKind, DataResult, ReturningMode, SearchSpec, VectorSpec,
};
pub use plan::{plan, OpShape, Plan, PlanDecision, WorkloadContext};
pub use planner::{apply_capability_overrides, required_capability, tier_gate, validate_operation};
pub use ports::{
    normalise_tls_version, normalise_version, EngineAdapter, EngineHealth, EnginePool, EngineProbe,
    MigrationRequest, MigrationResult, MigrationStatus, PoolRegistry, PoolStats, RawStatement,
    TlsPosture, TxHandle,
};
pub use schema::{ColumnSchema, ForeignKeyRef, NormalizedType, SchemaDescriptor, TableSchema};
pub use schema_ddl::{
    auto_increment_pk, DdlColumnDef, SchemaDdlOp, SchemaDdlRequest, SchemaDdlResult,
    SchemaDdlStatus,
};
pub use transaction::{TxBeginRequest, TxSession, TxState};
pub use type_family::{class, modifier, Family, TypeBits};
pub use type_token::{tokenize, Declared, TypeArg};
