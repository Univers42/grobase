use data_plane_core::{DataOperation, EngineCapabilities};
use rusqlite::Connection;
use serde_json::{json, Value};

fn request() -> Value {
    data_plane_core::capability::test_window(true);
    json!({"op":"window","resource":"t","order":[["id","asc"]],"limit":2})
}

#[test]
fn window_sqlite_switch() {
    let enabled = data_plane_core::capability::window_enabled();
    let op: DataOperation = serde_json::from_value(request()).unwrap();
    data_plane_core::capability::test_window(enabled);
    assert_eq!(
        EngineCapabilities::sqlite().supports_op(&op.op),
        std::env::var("DATA_PLANE_WINDOW").as_deref() == Ok("1")
    );
    assert!(!EngineCapabilities::postgresql().supports_op(&op.op));
    assert!(super::query::build_plan(&op, None).is_err());
}

#[test]
fn window_sqlite_list_golden() {
    for enabled in [false, true] {
        data_plane_core::capability::test_window(enabled);
        list_golden();
    }
}

fn list_golden() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT); INSERT INTO t VALUES(1,'hello'),(2,NULL)").unwrap();
    let op =
        serde_json::from_value(json!({"op":"list","resource":"t","sort":{"id":"asc"}})).unwrap();
    let plan = super::query::build_plan(&op, None).unwrap();
    let result = super::exec::run_plan(&conn, &plan).unwrap();
    assert_eq!(
        serde_json::to_string(&result.rows).unwrap(),
        r#"[{"id":1,"label":"hello"},{"id":2,"label":null}]"#
    );
    assert_eq!(
        serde_json::to_string(&result).unwrap(),
        r#"{"rows":[{"id":1,"label":"hello"},{"id":2,"label":null}],"affected_rows":2,"next_cursor":null}"#
    );
}

use super::window;
use data_plane_core::DataPlaneResult;

fn page(conn: &Connection, req: &Value, owner: Option<&str>) -> DataPlaneResult<Value> {
    data_plane_core::capability::test_window(true);
    let op = serde_json::from_value(req.clone()).unwrap();
    window::run(conn, &op, owner, &[7; 32])
}
fn fixture(def: &str) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    let (def, suffix) = def
        .strip_suffix(" WITHOUT ROWID")
        .map_or((def, ""), |keys| (keys, " WITHOUT ROWID"));
    conn.execute_batch(&format!("CREATE TABLE t(id INTEGER, a, b TEXT, owner_id TEXT {def}){suffix};
WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<10000)
INSERT INTO t SELECT i, CASE i%5 WHEN 1 THEN 1 WHEN 2 THEN 0.125 WHEN 3 THEN 'a' WHEN 4 THEN x'61' END,
CASE WHEN i%3>0 THEN 'dup' END,CASE WHEN i%2=0 THEN 'me' ELSE 'you' END FROM n")).unwrap();
    conn
}

fn traverse(conn: &Connection, order: &Value, back: bool) -> Vec<i64> {
    let mut req = request();
    req["fields"] = json!(["id"]);
    req["order"] = order.clone();
    req["limit"] = json!(256);
    let (side, edge) = if back {
        ("before", "first_key")
    } else {
        ("after", "last_key")
    };
    req[side] = Value::Null;
    let mut ids = Vec::new();
    loop {
        let result = page(conn, &req, None).unwrap();
        let mut block: Vec<_> = result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[0].as_i64().unwrap())
            .collect();
        if back {
            block.reverse();
        }
        ids.extend(block);
        assert!(ids.len() <= 10000);
        if result["has_more"] == false {
            break;
        }
        req[side] = result[edge].clone();
    }
    if back {
        ids.reverse();
    }
    ids
}

#[test]
fn window_sqlite_window_partition_sqlite() {
    for (def, order, truth) in [
        (",PRIMARY KEY(id)", json!([["id", "asc"]]), "id"),
        (",PRIMARY KEY(id)", json!([["id", "desc"]]), "id DESC"),
        (
            ",PRIMARY KEY(owner_id,id) WITHOUT ROWID",
            json!([["b", "asc"]]),
            "b,owner_id,id",
        ),
        ("", json!([["b", "desc"]]), "b DESC,rowid"),
        (
            ",PRIMARY KEY(id)",
            json!([["a", "asc"], ["b", "desc"]]),
            "a,b DESC,id",
        ),
        (
            ",PRIMARY KEY(id)",
            json!([["a", "desc"], ["b", "asc"]]),
            "a DESC,b,id",
        ),
    ] {
        let conn = fixture(def);
        let expected: Vec<i64> = conn
            .prepare(&format!("SELECT id FROM t ORDER BY {truth}"))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        if truth == "a,b DESC,id" {
            assert_eq!(expected, truth_ids());
        }
        for back in [false, true] {
            assert_eq!(traverse(&conn, &order, back), expected);
        }
    }
}

#[test]
fn window_sqlite_owner_count_filter_offset() {
    let conn = fixture(",PRIMARY KEY(id)");
    let mut req = json!({"op":"window","resource":"t","fields":["id"],"order":[["id","asc"]],"limit":2,"filter":{"id":{"$gt":2}},"count":"estimate","offset":1});
    let first = page(&conn, &req, Some("me")).unwrap();
    assert_eq!(first["rows"], json!([[6], [8]]));
    assert_eq!(first["count"], json!({"n":4999,"exact":true}));
    req["after"] = first["last_key"].clone();
    req["count"] = json!("exact");
    let second = page(&conn, &req, Some("me")).unwrap();
    assert_eq!(second["rows"], json!([[12], [14]]));
    assert_eq!(second["count"], first["count"]);
    req["count_budget_ms"] = json!(0);
    let timed = page(&conn, &req, Some("me")).unwrap();
    assert!(timed.get("count").is_none());
    assert_eq!(timed["rows"], second["rows"]);
    req["filter"] = json!({"id":4});
    assert!(page(&conn, &req, Some("me")).is_err());
    req["filter"] = json!({"id":{"$gt":2}});
    assert!(page(&conn, &req, Some("you")).is_err());
    req["after"][0] = json!("tampered");
    assert!(page(&conn, &req, Some("me")).is_err());
}

#[test]
fn window_sqlite_identifiers() {
    let conn = fixture(",PRIMARY KEY(id)");
    conn.execute_batch(
        r#"ALTER TABLE t ADD "First Name"; ALTER TABLE t ADD café; ALTER TABLE t ADD "a""b""#,
    )
    .unwrap();
    for name in [
        "First Name",
        "café",
        "a\"b",
        "missing",
        "ctid",
        "rowid",
        "x\"; DROP TABLE t;--",
    ] {
        let valid = ["First Name", "café", "a\"b"].contains(&name);
        for patch in [
            json!({"order":[[name,"desc"]]}),
            json!({"fields":[name]}),
            json!({"filter":{(name):null}}),
        ] {
            let mut req = request();
            req.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert_eq!(page(&conn, &req, None).is_ok(), valid, "{req}");
        }
    }
    assert!(page(&conn, &request(), None).is_ok());
}

#[test]
fn window_sqlite_limits() {
    let conn = fixture(",PRIMARY KEY(id)");
    for (key, max) in [("limit", 512), ("offset", 1023), ("cell_cap", 65536)] {
        let mut req = request();
        req[key] = json!(max);
        assert!(page(&conn, &req, None).is_ok());
        req[key] = json!(max + 1);
        assert!(page(&conn, &req, None).is_err());
    }
    let mut req = request();
    req["order"] = json!([["id", "ASC"]]);
    assert!(page(&conn, &req, None).is_err());
    for n in [8, 9] {
        req["order"] = json!(vec![json!(["id", "asc"]); n]);
        assert_eq!(page(&conn, &req, None).is_ok(), n == 8);
    }
    req["order"] = json!([]);
    for conn in [&conn, &fixture("")] {
        let rows = page(conn, &req, None).unwrap();
        assert_eq!(rows["rows"].as_array().unwrap().len(), 2);
    }
    req = request();
    for n in [64, 65] {
        req["filter"] = json!({"$or":vec![json!({"id":1});n-1]});
        assert_eq!(page(&conn, &req, None).is_ok(), n == 64);
    }
    req["filter"] = json!({"id":1});
    for depth in 2..=9 {
        req["filter"] = json!({"$not":req["filter"]});
        assert_eq!(page(&conn, &req, None).is_ok(), depth <= 8);
    }
}

mod app_plan;
mod fidelity;
mod filters;
mod rowid_order;

/// Each TSV record represents one tied group in SQLite storage-class
/// order. Expand it by ascending PK to check every ID independently of SQL.
pub(in crate::sqlite) fn truth_ids() -> Vec<i64> {
    include_str!("window_tests/truth.tsv")
        .lines()
        .skip(1)
        .flat_map(|line| {
            let (key, null) = line.split_once('\t').unwrap();
            let remainder = key.parse::<i64>().unwrap();
            (1..=10000).filter(move |id| id % 5 == remainder && (id % 3 == 0) == (null == "1"))
        })
        .collect()
}

#[test]
fn window_sqlite_tier_and_descriptor() {
    let mut caps = EngineCapabilities::sqlite();
    caps.window = true;
    let op = serde_json::from_value::<DataOperation>(request()).unwrap();
    assert!(caps.supports_op(&op.op));
    for mask in [json!({"window":false}), json!({"read":false})] {
        assert!(data_plane_core::tier_gate(&op, &caps, Some(&mask)).is_err());
    }
    let mut old = serde_json::to_value(caps).unwrap();
    old.as_object_mut().unwrap().remove("window");
    let old = serde_json::from_value::<EngineCapabilities>(old).unwrap();
    assert!(!old.window);
    assert_eq!(serde_json::to_value(old).unwrap().get("window"), None);
}

#[test]
fn window_sqlite_composite_index_seek() {
    let conn = fixture(",PRIMARY KEY(owner_id,id) WITHOUT ROWID");
    let mut req = request();
    req["order"] = json!([["owner_id", "asc"], ["id", "asc"]]);
    req["after"] = page(&conn, &req, None).unwrap()["last_key"].clone();
    let op = serde_json::from_value(req).unwrap();
    let plan = window::plan(&conn, &op, None, &[7; 32]).unwrap();
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {}", plan.sql))
        .unwrap();
    let detail: String = stmt
        .query_map(rusqlite::params_from_iter(plan.params), |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(detail.contains("SEARCH"), "{detail}");
    assert!(!detail.contains("TEMP B-TREE"), "{detail}");
}
