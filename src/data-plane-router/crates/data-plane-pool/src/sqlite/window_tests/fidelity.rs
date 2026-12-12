use super::*;
#[test]
fn window_sqlite_tags() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY,v TEXT,b BLOB,f REAL,k BIGINT);
INSERT INTO t VALUES(1,CAST(x'C328' AS TEXT),x'ff',1e999,9223372036854775807),
(2,CAST(x'FFFE41' AS TEXT),zeroblob(6),-1e999,1),(3,CAST(x'EDA080' AS TEXT),NULL,NULL,NULL),
(4,CAST(x'E282' AS TEXT),NULL,NULL,NULL),(5,'abcdef',NULL,NULL,NULL)",
    )
    .unwrap();
    let mut req = request();
    req["limit"] = json!(5);
    req["cell_cap"] = json!(4);
    let result = page(&conn, &req, None).unwrap();
    assert_eq!(
        result["tags"],
        json!([
            [0, 1, "badutf8"],
            [0, 2, "bytes"],
            [0, 3, "inf"],
            [1, 1, "badutf8"],
            [1, 2, "bytes"],
            [1, 2, "trunc:6"],
            [1, 3, "-inf"],
            [2, 1, "badutf8"],
            [3, 1, "badutf8"],
            [4, 1, "trunc:6"]
        ])
    );
    assert_eq!(
        result["rows"][0],
        json!([1, "�(", "ff", null, "9223372036854775807"])
    );
    assert_eq!(result["rows"][4][1], "abcd");
    assert_eq!(window::nonfinite(f64::NAN), "nan");
}

#[test]
fn window_sqlite_locator() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER, rowid TEXT); CREATE VIEW v AS SELECT * FROM t")
        .unwrap();
    let mut req = request();
    assert!(page(&conn, &req, None).is_err());
    req["resource"] = json!("v");
    assert!(page(&conn, &req, None).is_err());
    conn.execute_batch("CREATE TABLE u(id INTEGER UNIQUE NOT NULL, rowid TEXT)")
        .unwrap();
    req["resource"] = json!("u");
    let result = page(&conn, &req, None).unwrap();
    assert_eq!(
        result,
        json!({"cols":[{"name":"id","type":"INTEGER"},{"name":"rowid","type":"TEXT"}],"rows":[],"tags":[],"first_key":null,"last_key":null,"has_more":false})
    );
}

#[test]
fn window_sqlite_plan_and_cursor_sql() {
    let conn = fixture(",PRIMARY KEY(id)");
    let mut req = request();
    let mut previous = None;
    for _ in 0..1000 {
        let random: i64 = conn
            .query_row("SELECT random()", [], |row| row.get(0))
            .unwrap();
        conn.execute("INSERT OR REPLACE INTO t(id) VALUES(?)", [random])
            .unwrap();
        req["filter"] = json!({"id":random});
        let cursor = page(&conn, &req, None).unwrap()["last_key"].clone();
        let mut next = req.clone();
        next["after"] = cursor;
        let op = serde_json::from_value(next).unwrap();
        let plan = window::plan(&conn, &op, None, &[7; 32]).unwrap();
        if let Some(sql) = &previous {
            assert_eq!(sql, &plan.sql);
        }
        previous = Some(plan.sql);
    }
    req = request();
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
    assert!(!detail.contains("USE TEMP B-TREE FOR ORDER BY"), "{detail}");
    assert!(detail.contains("SEARCH"), "{detail}");
}

#[test]
#[cfg(target_os = "linux")]
fn window_sqlite_blob_rss() {
    fn rss() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        status
            .lines()
            .find(|line| line.starts_with("VmRSS:"))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap()
    }
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, payload BLOB AS (zeroblob(10000000)));
WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<256) INSERT INTO t(id) SELECT i FROM n").unwrap();
    let mut req = request();
    req["limit"] = json!(256);
    req["fields"] = json!(["payload"]);
    let start = rss();
    let result = page(&conn, &req, None).unwrap();
    let growth = rss().saturating_sub(start);
    assert_eq!(result["tags"][511], json!([255, 0, "trunc:10000000"]));
    assert!(growth < 32768, "growth {growth} KiB");
}

#[test]
fn window_sqlite_batch_and_locator_write() {
    let batch: DataOperation =
        serde_json::from_value(json!({"op":"batch","resource":"t","data":[request()]})).unwrap();
    assert!(batch.batch_items().is_err());
    let write: DataOperation = serde_json::from_value(
        json!({"op":"update","resource":"t","data":{"b":"new"},"filter":{"rowid":1}}),
    )
    .unwrap();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(b)").unwrap();
    assert!(window::guard_write(&conn, &window::write_guard(&write)).is_err());
    assert!(data_plane_core::DataOperationKind::ALL
        .contains(&data_plane_core::DataOperationKind::Window));
}

#[test]
fn window_sqlite_wire() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1),(2)")
        .unwrap();
    let req =
        json!({"op":"window","resource":"t","order":[["id","asc"]],"limit":1,"count":"exact"});
    let result = page(&conn, &req, None).unwrap();
    assert_eq!(result["rows"], json!([[1]]));
    assert_eq!(result["count"], json!({"n":2,"exact":true}));
    assert_eq!(result["has_more"], true);
    assert_eq!(result["first_key"], result["last_key"]);
    println!("{req}\n{result}");
}

#[test]
fn window_sqlite_utf8_boundary_and_zero() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT);INSERT INTO t VALUES(1,'é'),(2,'')",
    )
    .unwrap();
    for cap in [0, 1] {
        let mut req = request();
        req["cell_cap"] = json!(cap);
        let result = page(&conn, &req, None).unwrap();
        assert_eq!(result["rows"], json!([[1, ""], [2, ""]]));
        assert_eq!(result["tags"], json!([[0, 1, "trunc:2"]]));
    }
}

#[test]
fn window_sqlite_wide_order() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id BLOB PRIMARY KEY NOT NULL); INSERT INTO t VALUES(zeroblob(300000))",
    )
    .unwrap();
    assert!(page(&conn, &request(), None).is_err());
}

#[test]
fn window_sqlite_bad_utf8_cursor() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, val TEXT); INSERT INTO t VALUES(1,CAST(x'FF' AS TEXT)),(2,CAST(x'FF41' AS TEXT))").unwrap();
    let mut req = json!({"op":"window","resource":"t","order":[["val","asc"]],"limit":1});
    let first = page(&conn, &req, None).unwrap();
    req["after"] = first["last_key"].clone();
    assert_eq!(page(&conn, &req, None).unwrap()["rows"][0][0], 2);
}

#[test]
fn window_sqlite_collated_unique() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id TEXT NOT NULL COLLATE NOCASE,rowid TEXT);CREATE UNIQUE INDEX ux ON t(id COLLATE BINARY);INSERT INTO t(id) VALUES('a'),('A'),('b')").unwrap();
    let mut req = request();
    req["limit"] = json!(1);
    let first = page(&conn, &req, None).unwrap();
    req["after"] = first["last_key"].clone();
    let second = page(&conn, &req, None).unwrap();
    assert_ne!(first["rows"], second["rows"]);
    assert_eq!(second["has_more"], true);
}

#[test]
fn window_sqlite_count_interrupt() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT AS (hex(zeroblob(8192))));
WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000) INSERT INTO t(id) SELECT i FROM n").unwrap();
    let req = json!({"op":"window","resource":"t","limit":1,"fields":["id"],"order":[["id","asc"]],"count":"exact","count_budget_ms":1,"filter":{"label":{"$like":"0%"}}});
    let result = page(&conn, &req, None).unwrap();
    assert_eq!(result["rows"], json!([[1]]));
    assert!(result.get("count").is_none());
    assert!(page(&conn, &request(), None).is_ok());
}

#[test]
fn window_sqlite_native_numbers() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, exact NUMERIC, flag BOOLEAN, n BIGINT);
INSERT INTO t VALUES(1,1.25,1,1),(2,9223372036854775807,0,2)",
    )
    .unwrap();
    let page = page(&conn, &request(), None).unwrap();
    assert_eq!(
        page["rows"],
        json!([
            [1, "1.25", true, "1"],
            [2, "9223372036854775807", false, "2"]
        ])
    );
}
