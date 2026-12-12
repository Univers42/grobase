use super::*;

#[test]
fn introspect_flag_matches_each_engine_introspection_surface() {
    // M22: engines with a describe_schema implementation advertise it;
    // engines without one (redis KV, http passthrough) honestly do not.
    assert!(EngineCapabilities::postgresql().introspect);
    assert!(EngineCapabilities::mysql().introspect);
    assert!(EngineCapabilities::mongodb().introspect);
    assert!(!EngineCapabilities::redis().introspect);
    assert!(!EngineCapabilities::http().introspect);
}

#[test]
fn capabilities_payload_without_introspect_still_deserializes() {
    // Wire back-compat (same precedent as `batch`/`aggregate`): a
    // descriptor serialized BEFORE the field existed must keep
    // deserializing, with `introspect` defaulting to false.
    let mut payload =
        serde_json::to_value(EngineCapabilities::postgresql()).expect("descriptor serializes");
    payload
        .as_object_mut()
        .expect("descriptor is a JSON object")
        .remove("introspect")
        .expect("introspect was present before removal");
    let parsed: EngineCapabilities =
        serde_json::from_value(payload).expect("old payload still deserializes");
    assert!(!parsed.introspect, "absent introspect defaults to false");
    // Everything else survives untouched.
    assert!(parsed.read && parsed.ddl && parsed.transactions);
}

#[test]
fn introspect_never_leaks_into_supports_op() {
    // `introspect` is a route capability (like `ddl`), not an operation
    // kind: flipping it must not change any supports_op answer.
    let mut caps = EngineCapabilities::redis();
    let before: Vec<bool> = DataOperationKind::ALL
        .iter()
        .map(|k| caps.supports_op(k))
        .collect();
    caps.introspect = true;
    let after: Vec<bool> = DataOperationKind::ALL
        .iter()
        .map(|k| caps.supports_op(k))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn schema_ddl_flag_matches_each_engine_ddl_surface() {
    // M22 step 2: engines with an apply_schema_ddl implementation
    // advertise it; engines without one (redis KV, http passthrough)
    // honestly do not. Mongo advertises schema_ddl (the jsonSchema
    // validator surface) while still NOT advertising `ddl`
    // (apply_migration is NotImplemented there) — the two flags are
    // deliberately independent.
    assert!(EngineCapabilities::postgresql().schema_ddl);
    assert!(EngineCapabilities::mysql().schema_ddl);
    assert!(EngineCapabilities::mongodb().schema_ddl);
    assert!(!EngineCapabilities::redis().schema_ddl);
    assert!(!EngineCapabilities::http().schema_ddl);
    // The capability-honesty invariant the plan pins: mongodb's migrate
    // gate stays false even though its schema_ddl gate is true.
    assert!(!EngineCapabilities::mongodb().ddl);
}

#[test]
fn capabilities_payload_without_schema_ddl_still_deserializes() {
    // Wire back-compat (same precedent as `batch`/`aggregate`/
    // `introspect`): a descriptor serialized BEFORE the field existed must
    // keep deserializing, with `schema_ddl` defaulting to false.
    let mut payload =
        serde_json::to_value(EngineCapabilities::postgresql()).expect("descriptor serializes");
    payload
        .as_object_mut()
        .expect("descriptor is a JSON object")
        .remove("schema_ddl")
        .expect("schema_ddl was present before removal");
    let parsed: EngineCapabilities =
        serde_json::from_value(payload).expect("old payload still deserializes");
    assert!(!parsed.schema_ddl, "absent schema_ddl defaults to false");
    // Everything else survives untouched.
    assert!(parsed.read && parsed.ddl && parsed.introspect && parsed.transactions);
}

#[test]
fn dynamodb_descriptor_is_internally_consistent() {
    // The 8th adapter (OFF by default). supports_op() must agree with the
    // flags exactly — the same invariant the capability-honesty gate pins —
    // and the honest call-outs from the design must hold.
    let caps = EngineCapabilities::dynamodb();
    // CRUD + upsert + batch served; aggregate is the ONLY excluded op (like
    // redis), because DynamoDB has no server-side grouped aggregation.
    assert!(caps.supports_op(&DataOperationKind::Get));
    assert!(caps.supports_op(&DataOperationKind::List));
    assert!(caps.supports_op(&DataOperationKind::Insert));
    assert!(caps.supports_op(&DataOperationKind::Update));
    assert!(caps.supports_op(&DataOperationKind::Delete));
    assert!(caps.supports_op(&DataOperationKind::Upsert));
    assert!(caps.supports_op(&DataOperationKind::Batch));
    assert!(
        !caps.supports_op(&DataOperationKind::Aggregate),
        "DynamoDB has no server-side aggregate — OLAP is the export bridge"
    );
    // The headline capabilities the design justifies.
    assert!(caps.transactions, "TransactWriteItems backs begin()");
    assert!(caps.two_phase_commit, "all-or-nothing across items");
    assert!(
        caps.native_idempotency,
        "ClientRequestToken — the only adapter that can honestly set this"
    );
    // introspect is TRUE — the adapter overrides describe_schema
    // (ListTables → per-owner Query-sample → inferred columns). schema_ddl
    // stays FALSE: apply_schema_ddl (CreateTable/DeleteTable) is deferred,
    // so advertising it would be a route-cap lie.
    assert!(caps.introspect && !caps.schema_ddl);
    assert!(!caps.ddl, "no apply_migration batch (mirrors mongo)");
    assert!(!caps.stream, "Streams CDC deferred in the MVP");
    assert!(!caps.aggregate);
    assert_eq!(caps.max_batch_size, 25, "BatchWriteItem hard limit");
    assert_eq!(caps.isolation_levels, vec![IsolationLevel::Serializable]);
    // Route capabilities never leak into supports_op (same precedent as the
    // introspect/schema_ddl leak tests above).
    let mut probe = caps.clone();
    let before: Vec<bool> = DataOperationKind::ALL
        .iter()
        .map(|k| probe.supports_op(k))
        .collect();
    probe.introspect = !probe.introspect;
    probe.schema_ddl = !probe.schema_ddl;
    let after: Vec<bool> = DataOperationKind::ALL
        .iter()
        .map(|k| probe.supports_op(k))
        .collect();
    assert_eq!(before, after, "route caps must not change supports_op");
}

#[test]
fn schema_ddl_never_leaks_into_supports_op() {
    // `schema_ddl` is a route capability: flipping it must not change any
    // supports_op answer.
    let mut caps = EngineCapabilities::redis();
    let before: Vec<bool> = DataOperationKind::ALL
        .iter()
        .map(|k| caps.supports_op(k))
        .collect();
    caps.schema_ddl = true;
    let after: Vec<bool> = DataOperationKind::ALL
        .iter()
        .map(|k| caps.supports_op(k))
        .collect();
    assert_eq!(before, after);
}
