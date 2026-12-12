use super::{json, page, request, window, Connection, Value};

fn unordered(limit: usize) -> Value {
    let mut req = request();
    req["order"] = json!([]);
    req["limit"] = json!(limit);
    req
}

fn text_key() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(k TEXT PRIMARY KEY, v);
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<3000)
         INSERT INTO t SELECT CASE WHEN i!=1500 THEN printf('%04d',3001-i) END,i FROM n;",
    )
    .unwrap();
    conn
}

#[test]
fn pages_in_both_directions() {
    let conn = text_key();
    check_direction(&conn, "after", "last_key");
    check_direction(&conn, "before", "first_key");
}

fn check_direction(conn: &Connection, side: &str, edge: &str) {
    let mut req = unordered(256);
    req[side] = Value::Null;
    let mut seen = 0;
    while seen < 3000 {
        let result = page(conn, &req, None).unwrap();
        assert_eq!(
            result["cols"],
            json!([{"name":"k","type":"TEXT"},{"name":"v","type":""}])
        );
        let mut rows = result["rows"].as_array().unwrap().clone();
        assert_eq!(rows.len(), 256.min(3000 - seen));
        if side == "before" {
            rows.reverse();
        }
        for row in rows {
            let id = if side == "before" {
                3000 - seen
            } else {
                seen + 1
            };
            let key = (id != 1500).then(|| format!("{:04}", 3001 - id));
            assert_eq!(row, json!([key, id]));
            seen += 1;
        }
        assert_eq!(result["has_more"], seen < 3000);
        req[side] = result[edge].clone();
    }
}

fn anchor(conn: &Connection) -> Value {
    let mut req = unordered(1);
    req["after"] = page(conn, &req, None).unwrap()["last_key"].clone();
    req["offset"] = json!(1023);
    req
}

#[test]
fn offset_after_anchor() {
    let conn = text_key();
    let result = page(&conn, &anchor(&conn), None).unwrap();
    assert_eq!(result["rows"], json!([["1976", 1025]]));
}

#[test]
fn anchor_uses_rowid_search() {
    let conn = text_key();
    let op = serde_json::from_value(anchor(&conn)).unwrap();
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
    assert!(
        detail.contains("rowid>") || detail.contains("INTEGER PRIMARY KEY"),
        "{detail}"
    );
    assert!(
        !detail.contains("SCAN") && !detail.contains("TEMP B-TREE"),
        "{detail}"
    );
}

#[test]
fn unavailable_rowid_keeps_identity() {
    for def in [
        "(k TEXT PRIMARY KEY,v) WITHOUT ROWID",
        "(k TEXT NOT NULL PRIMARY KEY,RoWiD)",
    ] {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE t{def}; INSERT INTO t VALUES('b',1),('a',2)"
        ))
        .unwrap();
        let result = page(&conn, &unordered(2), None).unwrap();
        assert_eq!(result["rows"], json!([["a", 2], ["b", 1]]));
    }
}

#[test]
fn explicit_order_keeps_primary_key_ties() {
    let conn = text_key();
    conn.execute_batch("UPDATE t SET v=0").unwrap();
    let mut req = unordered(2);
    req["order"] = json!([["v", "asc"]]);
    assert_eq!(
        page(&conn, &req, None).unwrap()["rows"],
        json!([[null, 0], ["0001", 0]])
    );
}
