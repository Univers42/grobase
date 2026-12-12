use super::*;

fn labels() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        r"CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT);
          INSERT INTO t(label) VALUES ('x50%_off\y'),('50x1off'),('50%aoff\'),
          ('xABCx'),('abcZ'),('Zabc'),(NULL),(''),('50x1off\');",
    )
    .unwrap();
    conn
}

fn check(conn: &Connection, filter: Value, expected: &[i64]) {
    let mut req = request();
    req["fields"] = json!(["id"]);
    req["filter"] = filter;
    req["count"] = json!("exact");
    req["limit"] = json!(7);
    let result = page(conn, &req, None).unwrap();
    assert_eq!(
        result["rows"],
        json!(expected.iter().map(|id| [id]).collect::<Vec<_>>())
    );
    assert_eq!(result["count"], json!({"exact":true,"n":expected.len()}));
    assert_eq!(result["has_more"], false);
}

#[test]
fn ilike_contains_literal_wildcards_and_backslash() {
    check(
        &labels(),
        json!({"label":{"$ilike":r"%50\%\_off\\%"}}),
        &[1],
    );
}

#[test]
fn pattern_values_are_bound_with_explicit_escape() {
    let conn = labels();
    for operator in ["$like", "$ilike"] {
        let sql = |pattern: &str| {
            let mut req = request();
            req["filter"] = json!({"label":{(operator):pattern}});
            let op = serde_json::from_value(req).unwrap();
            window::plan(&conn, &op, None, &[7; 32]).unwrap().sql
        };
        let first = sql("%abc%");
        assert_eq!(first, sql("d'e%"));
        assert!(first.contains(r" ESCAPE '\'"), "{first}");
        check(&conn, json!({"label":{(operator):r"%50\%\_off\\%"}}), &[1]);
    }
}

#[test]
fn ascii_contains_prefix_and_suffix() {
    let conn = labels();
    check(&conn, json!({"label":{"$ilike":"%abc%"}}), &[4, 5, 6]);
    check(&conn, json!({"label":{"$like":"abc%"}}), &[5]);
    check(&conn, json!({"label":{"$like":"%abc"}}), &[6]);
}

#[test]
fn not_ilike_drops_null_cells() {
    check(
        &labels(),
        json!({"$not":{"label":{"$ilike":"%abc%"}}}),
        &[1, 2, 3, 8, 9],
    );
}

#[test]
fn empty_includes_null_and_empty_string() {
    let conn = labels();
    let empty = json!({"$or":[{"label":{"$null":true}},{"label":""}]});
    check(&conn, empty.clone(), &[7, 8]);
    check(&conn, json!({"$not":empty}), &[1, 2, 3, 4, 5, 6, 9]);
}

#[test]
fn integer_and_real_comparisons() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, qty INTEGER, price REAL);
        INSERT INTO t VALUES (1,-1,-0.5),(2,2,2.25),(3,3,2.5),(4,10,10.5),(5,NULL,NULL)",
    )
    .unwrap();
    for (column, low, mid, high) in [
        ("qty", json!(-1), json!(2), json!(3)),
        ("price", json!(-0.5), json!(2.25), json!(2.5)),
    ] {
        let verify = |ops: Value, ids: &[i64]| check(&conn, json!({(column):ops}), ids);
        verify(json!({"$gt":mid}), &[3, 4]);
        verify(json!({"$gte":mid}), &[2, 3, 4]);
        verify(json!({"$lt":mid}), &[1]);
        verify(json!({"$lte":mid}), &[1, 2]);
        verify(json!({"$between":[mid,high]}), &[2, 3]);
        verify(json!({"$in":[low,high]}), &[1, 3]);
    }
}

#[test]
fn filtered_nullable_text_order_in_both_directions() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<33)
        INSERT INTO t SELECT i, CASE i%3 WHEN 1 THEN 'b' WHEN 2 THEN 'a' END FROM n",
    )
    .unwrap();
    let nulls = [3, 6, 9, 12, 15, 18, 21, 24, 27, 30];
    let a_ids = [2, 5, 8, 11, 14, 17, 20, 23, 26, 29];
    let b_ids = [1, 4, 7, 10, 13, 16, 19, 22, 25, 28];
    for (direction, groups) in [
        ("asc", [nulls, a_ids, b_ids]),
        ("desc", [b_ids, a_ids, nulls]),
    ] {
        let expected = groups.concat();
        walk(&conn, direction, false, &expected);
        walk(&conn, direction, true, &expected);
    }
}

fn walk(conn: &Connection, direction: &str, back: bool, expected: &[i64]) {
    let (side, edge) = if back {
        ("before", "first_key")
    } else {
        ("after", "last_key")
    };
    let mut req = json!({"op":"window","resource":"t","fields":["id"],"limit":7,
        "order":[["label",direction]],"filter":{"id":{"$lte":30}},"count":"exact"});
    req[side] = Value::Null;
    let mut ids = Vec::new();
    loop {
        let result = page(conn, &req, None).unwrap();
        assert_eq!(result["count"], json!({"n":expected.len(),"exact":true}));
        let mut block: Vec<_> = result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[0].as_i64().unwrap())
            .collect();
        assert_eq!(block.len(), 7.min(expected.len() - ids.len()));
        if back {
            block.reverse();
        }
        ids.extend(block);
        assert_eq!(result["has_more"], ids.len() < expected.len());
        if result["has_more"] == false {
            break;
        }
        req[side] = result[edge].clone();
    }
    if back {
        ids.reverse();
    }
    assert_eq!(ids, expected);
}
