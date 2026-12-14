use super::query::{build_plan, SqlPlan};
use super::type_class::{classify, Class::*, Column};
use super::*;
use serde_json::json;

#[test]
fn measured_types() {
    for id in [
        34, 35, 36, 40, 41, 42, 43, 48, 52, 56, 58, 59, 60, 61, 62, 99, 104, 106, 108, 122, 127,
        165, 167, 173, 175, 189, 231, 239, 241,
    ] {
        assert_eq!(classify(id.into(), id, false), Plain);
    }
    for (user, system, assembly, want) in [
        (256, 231, false, Plain),
        (257, 56, false, Plain),
        (128, 240, true, HierarchyPath),
        (129, 240, true, SpatialText),
        (130, 240, true, SpatialText),
        (258, 240, true, Excluded),
        (98, 98, false, Excluded),
        (255, 255, false, Excluded),
    ] {
        assert_eq!(classify(user, system, assembly), want);
    }
}

fn columns() -> Vec<Column> {
    [
        ("id", "int", Plain),
        ("node", "hierarchyid", HierarchyPath),
        ("shape", "geography", SpatialText),
        ("v", "sql_variant", Excluded),
        ("name", "nvarchar", Plain),
        ("pt", "Point", Excluded),
    ]
    .into_iter()
    .map(|(name, native, class)| Column {
        name: name.into(),
        native: native.into(),
        class,
    })
    .collect()
}

fn plan(mut request: Value, cols: &[Column]) -> DataPlaneResult<SqlPlan> {
    request["resource"] = json!("t");
    build_plan(&serde_json::from_value(request).unwrap(), None, cols)
}

#[test]
fn list_get_snapshots() {
    let cols = columns();
    let mixed = "[id] AS [id], CASE WHEN [node] IS NULL THEN NULL ELSE [node].ToString() END AS [node], CASE WHEN [shape] IS NULL THEN NULL ELSE CONCAT('SRID=', [shape].STSrid, ';', [shape].AsTextZM()) END AS [shape], [name] AS [name]";
    for (schema, projection) in [(&cols[..1], "*"), (&cols[..5], mixed)] {
        let list = plan(json!({"op":"list"}), schema).unwrap();
        assert_eq!(list.sql, format!(
            "SELECT {projection} FROM [t] ORDER BY (SELECT NULL) OFFSET 0 ROWS FETCH NEXT 100 ROWS ONLY"
        ));
        assert_eq!(
            plan(json!({"op":"get","filter":{"id":1}}), schema)
                .unwrap()
                .sql,
            format!("SELECT TOP 1 {projection} FROM [t] WHERE ([id] = @P1)")
        );
    }
}

async fn refused(mut request: Value, cols: &[Column]) -> String {
    let pool = pool::MssqlPool {
        catalog: catalog::Catalog::seeded(cols),
        mount_id: "test".into(),
        tenant_id: "tenant".into(),
        owner_scoped: false,
        shared_pool: false,
        pool: Pool::builder()
            .connection_timeout(std::time::Duration::from_millis(50))
            .build_unchecked(dial::DialManager::new(Config::new(), None)),
        tls: data_plane_core::TlsPosture::Verified,
    };
    request["resource"] = json!("t");
    let identity = serde_json::from_value(json!({"tenant_id":"tenant","source":"test"})).unwrap();
    let err = pool
        .execute(serde_json::from_value(request).unwrap(), identity)
        .await
        .unwrap_err();
    let stats = pool.pool.state().statistics;
    assert_eq!(stats.get_direct + stats.get_waited + stats.get_timed_out, 0);
    assert!(matches!(err, DataPlaneError::UnsupportedCapability { .. }));
    err.to_string()
}

#[tokio::test]
async fn read_refusals() {
    let cols = columns();
    for field in ["shape", "V", "pt"] {
        for request in [
            json!({"op":"list","filter":{"$or":[{(field):1}]}}),
            json!({"op":"list","sort":{(field):"desc"}}),
            json!({"op":"list","search":{"query":"x","columns":[field]}}),
        ] {
            refused(request, &cols).await;
        }
        for func in ["sum", "avg", "min", "max"] {
            refused(aggregate(func, field), &cols).await;
        }
    }
    for field in ["node", "shape", "v", "pt"] {
        let mut request = aggregate("count", "id");
        request["aggregate"]["group_by"] = json!([field]);
        refused(request, &cols).await;
        plan(aggregate("count", field), &cols).unwrap();
    }
    for func in ["min", "max"] {
        refused(aggregate(func, "node"), &cols).await;
    }
    for op in ["list", "get"] {
        assert!(refused(json!({"op":op,"filter":{"v":1}}), &cols[3..4])
            .await
            .contains("table t"));
    }
}

fn aggregate(func: &str, field: &str) -> Value {
    json!({"op":"aggregate","aggregate":{"aggregates":[{"func":func,"field":field,"alias":"a"}]}})
}

#[tokio::test]
async fn write_refusals() {
    let cols = columns();
    for col in cols.iter().filter(|col| col.class != Plain) {
        for op in ["insert", "update", "upsert"] {
            let message = refused(
                json!({"op":op,"filter":{"id":1},"data":{(&col.name):1}}),
                &cols,
            )
            .await;
            assert!(
                message.contains(&col.name)
                    && message.contains(&col.native)
                    && message.contains("read-only here")
            );
        }
    }
}

#[test]
fn allowed_paths() {
    let cols = columns();
    let request = json!({
        "op":"list",
        "filter":{"node":"/1/2/"},
        "sort":{"node":"asc"},
        "search":{"query":"x","columns":[]}
    });
    let list = plan(request, &cols).unwrap();
    assert!(list
        .sql
        .contains("WHERE ([node] = @P1) ORDER BY [node] ASC"));
    assert!(matches!(&list.params[0],query::P::Text(path) if path=="/1/2/"));
    for op in ["update", "delete"] {
        let write = plan(
            json!({"op":op,"filter":{"node":"/1/2/"},"data":{"name":"new"}}),
            &cols,
        )
        .unwrap();
        assert!(!write.returns_rows);
    }
}

#[test]
fn non_plain_schema() {
    use data_plane_core::type_family::Family;
    for col in columns().iter().filter(|col| col.class != Plain) {
        let facts = contract::MssqlColumnFacts {
            data_type: &col.native,
            octets: None,
            num_precision: None,
            num_scale: None,
            is_identity: false,
            ansi_warnings: true,
        };
        let (normalized, contract) = contract::describe(&facts, col.class);
        let expected = if col.class == SpatialText {
            (NormalizedType::Geometry, Family::Geometry)
        } else {
            (NormalizedType::Unknown, Family::Unknown)
        };
        assert_eq!((normalized, contract.family), expected);
        assert_eq!(contract.unreadable, col.class == Excluded);
        assert!(contract.affinity.is_none() && !contract.text_input);
    }
}

#[test]
fn excluded_keys_and_tables_are_read_only() {
    let mut columns = vec![ColumnSchema {
        name: "v".into(),
        native_type: "sql_variant".into(),
        normalized_type: NormalizedType::Unknown,
        nullable: true,
        default: None,
        enum_values: None,
        references: None,
        inferred: false,
        contract: Some(data_plane_core::type_contract::ColumnContract {
            unreadable: true,
            ..Default::default()
        }),
    }];
    assert!(schema::read_only(&columns, &[]));
    columns.push(ColumnSchema {
        name: "id".into(),
        contract: None,
        ..columns[0].clone()
    });
    assert!(!schema::read_only(&columns, &["id".into()]));
    assert!(schema::read_only(&columns, &["id".into(), "v".into()]));
}

#[tokio::test]
async fn batch_preflights_every_item() {
    refused(json!({"op":"batch","data":[{"op":"list","resource":"t"},{"op":"insert","resource":"t","data":{"v":1}}]}),&columns()).await;
}

#[tokio::test]
async fn schema_reload_clears_catalog() {
    let cache = catalog::Catalog::seeded(&columns()[..1]);
    assert!(cache.get("t").await.is_some());
    cache.clear().await;
    assert!(cache.get("t").await.is_none());
}

#[tokio::test]
async fn catalog_missing_object_uses_uncached_star() {
    let cache = catalog::Catalog::default();
    let cols = cache.finish("t", None, vec![]).await.unwrap();
    for request in [json!({"op":"list"}), json!({"op":"get","filter":{"id":1}})] {
        assert_eq!(
            plan(request.clone(), &cols).unwrap().sql,
            plan(request, &columns()[..1]).unwrap().sql
        );
    }
    assert!(cache.get("t").await.is_none());
}

#[tokio::test]
async fn catalog_hidden_columns_refuse_without_caching() {
    let cache = catalog::Catalog::default();
    assert!(matches!(
        cache.finish("udt_syn_mix", Some(42), vec![]).await,
        Err(DataPlaneError::UnsupportedCapability { capability, .. })
            if capability.contains("udt_syn_mix") && capability.contains("cannot be read")
    ));
    assert!(cache.get("udt_syn_mix").await.is_none());
}

#[tokio::test]
async fn catalog_synonym_keeps_requested_name_and_base_classes() {
    let cache = catalog::Catalog::default();
    for size in [1, 3] {
        let base = columns()[..size].to_vec();
        let cols = cache.finish("syn", Some(42), base.clone()).await.unwrap();
        let op = serde_json::from_value(json!({"op":"list","resource":"syn"})).unwrap();
        let expected = plan(json!({"op":"list"}), &base).unwrap().sql;
        assert_eq!(
            build_plan(&op, None, &cols).unwrap().sql,
            expected.replace("FROM [t]", "FROM [syn]")
        );
        assert_eq!(cache.get("syn").await.unwrap().len(), size);
    }
    refused(
        json!({"op":"list","filter":{"shape":1}}),
        &cache.get("syn").await.unwrap(),
    )
    .await;
}

#[tokio::test]
async fn catalog_eviction_is_local() {
    let cache = catalog::Catalog::seeded(&columns());
    let other = catalog::Catalog::seeded(&columns());
    assert!(cache.get("other").await.is_none());
    assert_eq!(cache.get("t").await.unwrap()[1].class, HierarchyPath);
    cache.remove("t").await;
    assert!(cache.get("t").await.is_none());
    assert!(other.get("t").await.is_some());
}

#[test]
fn update_returns_only_count() {
    let write = plan(
        json!({"op":"update","data":{"name":"new"},"filter":{"id":1},"returning":"full"}),
        &columns()[..5],
    )
    .unwrap();
    assert_eq!(write.sql, "UPDATE [t] SET [name] = @P1 WHERE ([id] = @P2)");
    assert!(!write.returns_rows);
}
