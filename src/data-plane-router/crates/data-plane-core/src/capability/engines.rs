use super::*;
use std::sync::OnceLock;

#[cfg(feature = "window-test")]
thread_local! {
    static TEST_WINDOW: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_ORDER_INDEX: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "window-test")]
pub fn test_window(enabled: bool) {
    TEST_WINDOW.set(Some(enabled));
}

#[cfg(feature = "window-test")]
pub fn test_order_index(enabled: bool) {
    TEST_ORDER_INDEX.set(Some(enabled));
}

/// Caveat: environment changes after the first request require a process restart.
pub fn window_enabled() -> bool {
    #[cfg(feature = "window-test")]
    if let Some(enabled) = TEST_WINDOW.get() {
        return enabled;
    }
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("DATA_PLANE_WINDOW").as_deref() == Ok("1"))
}

/// The SQLite order index serves windows only, so it also needs the window switch.
/// Caveat: environment changes after the first request require a process restart.
pub fn order_index_enabled() -> bool {
    #[cfg(feature = "window-test")]
    if let Some(enabled) = TEST_ORDER_INDEX.get() {
        return enabled && window_enabled();
    }
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("DATA_PLANE_ORDER_INDEX").as_deref() == Ok("1"))
        && window_enabled()
}

impl EngineCapabilities {
    #[must_use]
    pub fn mysql() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: true,
            aggregate: true,
            window: false,
            changes: false,
            seek_index: false,
            introspect: true,
            schema_ddl: true,
            stream: false,
            ddl: true,
            transactions: true,
            savepoints: false, // TxHandle has no savepoint operation
            isolation_levels: vec![
                IsolationLevel::ReadCommitted,
                IsolationLevel::RepeatableRead,
                IsolationLevel::Serializable,
            ],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 1000,
            cost: CostCapabilities {
                latency_class: LatencyClass::Native,
                pattern_search: PatternSearchCapability::Indexed,
                joins: JoinCapability::Native,
            },
        }
    }

    /// MariaDB — wire-compatible with MySQL and served by the same adapter,
    /// so the capability surface is identical. Kept as a distinct constructor
    /// (not an alias) so a future MariaDB-only divergence has a home and the
    /// descriptor reads honestly at `/v1/capabilities`.
    #[must_use]
    pub fn mariadb() -> Self {
        Self::mysql()
    }

    /// SQLite — embedded engine (rusqlite, file-per-mount). Relational surface:
    /// CRUD, upsert (INSERT…ON CONFLICT), ATOMIC batch (one tx per request),
    /// aggregate (GROUP BY), introspection (pragma), structured single-op
    /// schema DDL (`build_sqlite_ddl`: create/drop table, add/drop column;
    /// `alter_column_type` is honestly rejected — SQLite has no ALTER COLUMN).
    /// No LISTEN/NOTIFY streaming. `transactions:false` — the blocking
    /// `interact` model makes a connection-pinned, cross-request multi-statement
    /// TxHandle disproportionate; `begin()` honestly returns NotImplemented (a
    /// single batch is still atomic). Honest descriptor: conformance skips
    /// exactly what's false here.
    #[must_use]
    pub fn sqlite() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: true,
            aggregate: true,
            window: window_enabled(),
            changes: window_enabled(),
            seek_index: window_enabled(),
            introspect: true,
            schema_ddl: true,
            stream: false,
            ddl: false,
            transactions: false,
            savepoints: false,
            isolation_levels: vec![],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 1000,
            cost: CostCapabilities {
                latency_class: LatencyClass::Native,
                pattern_search: PatternSearchCapability::Indexed,
                joins: JoinCapability::Native,
            },
        }
    }

    /// Microsoft SQL Server (TDS / tiberius). Relational surface: CRUD, upsert
    /// (MERGE), ATOMIC batch (BEGIN TRAN), aggregate, introspection
    /// (INFORMATION_SCHEMA). No streaming. Like SQLite, `transactions:false` —
    /// a cross-request pinned TxHandle is not exposed (a single batch is still
    /// atomic); `schema_ddl:false` (no apply_schema_ddl). Honest descriptor.
    #[must_use]
    pub fn mssql() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: true,
            aggregate: true,
            window: false,
            changes: false,
            seek_index: false,
            introspect: true,
            schema_ddl: false,
            stream: false,
            ddl: false,
            transactions: false,
            savepoints: false,
            isolation_levels: vec![],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 1000,
            cost: CostCapabilities {
                latency_class: LatencyClass::Native,
                pattern_search: PatternSearchCapability::Indexed,
                joins: JoinCapability::Native,
            },
        }
    }

    #[must_use]
    pub fn redis() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: true,
            aggregate: false,
            window: false,
            changes: false,
            seek_index: false,
            introspect: false,
            schema_ddl: false,
            stream: false,
            ddl: false,
            transactions: false,
            savepoints: false,
            isolation_levels: vec![],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 100,
            cost: CostCapabilities {
                latency_class: LatencyClass::Native,
                pattern_search: PatternSearchCapability::None, // lists a key prefix; no filter
                joins: JoinCapability::None,
            },
        }
    }

    /// DynamoDB-compatible engine (8th adapter, OFF by default) — AWS DynamoDB /
    /// DynamoDB-Local / ScyllaDB Alternator, all reached by the same
    /// `aws-sdk-dynamodb` client with only an endpoint override. Sibling to
    /// `redis()` (KV/document, owner-prefixed keys, no joins, no aggregate) with
    /// one genuine addition the Redis adapter never had: native transactions.
    ///
    /// Honesty call-outs (every flag is a claim the capability-honesty gate and
    /// the m88 live gate must survive — see `wiki/dynamodb-htap-engine.md` §4):
    /// * `aggregate: false` — DynamoDB has NO server-side grouped aggregation;
    ///   `op=aggregate` is served OUTSIDE this engine by the OLAP export bridge
    ///   (Trino federation), so claiming it here would be a lie. This is the
    ///   single CRUD-family op excluded, exactly like Redis.
    /// * `transactions: true` — `TransactWriteItems` is an all-or-nothing write
    ///   across up to 100 items; the adapter's `begin()` returns a real
    ///   buffer-then-commit `TxHandle`.
    /// * `two_phase_commit: true` — justified by ATOMIC MULTI-ITEM all-or-nothing
    ///   (`TransactWriteItems`), NOT a wire-level XA/2PC handshake. (Same care the
    ///   postgres/mongo comments take so a reader doesn't assume distributed-XA.)
    /// * `native_idempotency: true` — the ONLY adapter that can honestly set this:
    ///   `ClientRequestToken` makes the service de-duplicate a re-sent transact,
    ///   so exactly-once is engine-guaranteed, not app-emulated.
    /// * `introspect`/`schema_ddl: true` — `DescribeTable`/`ListTables` give a
    ///   real (key-only) `SchemaDescriptor`; `CreateTable`/`DeleteTable` are a
    ///   genuine single-op DDL surface. Both are ROUTE capabilities (like `ddl`)
    ///   and never leak into `supports_op`. `ddl: false` — there is no
    ///   transactional multi-statement `apply_migration` (mirrors mongo).
    /// * `stream: false` for the MVP — DynamoDB Streams CDC is designed but
    ///   DEFERRED until the producer exists (capability-honesty forbids
    ///   advertising it early).
    #[must_use]
    pub fn dynamodb() -> Self {
        Self {
            read: true,       // GetItem / Query / Scan
            write: true,      // PutItem / UpdateItem / DeleteItem
            upsert: true,     // PutItem (no condition) = last-writer-wins
            batch: true,      // BatchWriteItem (NON-atomic, max 25)
            aggregate: false, // no server-side GROUP BY/SUM — OLAP is the bridge
            window: false,
            changes: false,
            seek_index: false,
            introspect: true, // describe_schema implemented: ListTables → per-owner Query-sample → inferred columns (pk = sort key `id`, owner_pk envelope hidden); see dynamodb.rs::describe_schema
            schema_ddl: false, // apply_schema_ddl NOT implemented in the MVP (CreateTable/DeleteTable deferred); keep the descriptor honest vs the adapter
            stream: false,     // DynamoDB Streams CDC DESIGNED but DEFERRED (MVP)
            ddl: false,        // no apply_migration batch (mirrors mongo)
            transactions: true, // TransactWriteItems (buffer-then-commit TxHandle)
            savepoints: false, // no nested savepoint in a single transact call
            isolation_levels: vec![IsolationLevel::Serializable],
            two_phase_commit: true, // all-or-nothing across items (NOT wire 2PC)
            native_idempotency: true, // ClientRequestToken de-dupes a transact
            max_batch_size: 25,     // BatchWriteItem hard limit (NOT the 100-item transact limit)
            cost: CostCapabilities {
                latency_class: LatencyClass::Native, // first-class driver, not an FDW
                pattern_search: PatternSearchCapability::None, // lists a partition; no filter
                joins: JoinCapability::None,         // KV/document — no joins (like redis/http)
            },
        }
    }

    #[must_use]
    pub fn http() -> Self {
        Self {
            read: true,
            write: true,
            upsert: true,
            batch: false,
            aggregate: false,
            window: false,
            changes: false,
            seek_index: false,
            introspect: false,
            schema_ddl: false,
            stream: false,
            ddl: false,
            transactions: false,
            savepoints: false,
            isolation_levels: vec![],
            two_phase_commit: false,
            native_idempotency: false,
            max_batch_size: 50,
            cost: CostCapabilities {
                latency_class: LatencyClass::Remote,
                pattern_search: PatternSearchCapability::Remote,
                joins: JoinCapability::None,
            },
        }
    }
}
