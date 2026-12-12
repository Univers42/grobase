use super::*;

fn check(conn: &Connection, filter: Value, expected: &[i64]) {
    let mut req = request();
    req["fields"] = json!(["id"]);
    req["filter"] = filter;
    req["limit"] = json!(7);
    let result = page(conn, &req, None).unwrap();
    assert_eq!(
        result["rows"],
        json!(expected.iter().map(|id| [id]).collect::<Vec<_>>())
    );
}

/// The filter shapes the desktop app's planner sends (`liveWindowQuery.ts`):
/// a search is one `$or` of `$ilike` over text, number and date columns alike.
#[test]
fn app_search_and_negations_over_mixed_columns() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, qty INTEGER, price REAL,
           born DATE, done BOOLEAN);
         INSERT INTO t VALUES (1,'Ada',1999,1.5,'1815-12-10',1),(2,'Bob',7,19.99,'1999-01-02',0),
           (3,NULL,NULL,NULL,NULL,NULL),(4,'x1999x',3,2.0,'2001-05-06',1);",
    )
    .unwrap();
    let search = |q: &str| {
        let terms: Vec<Value> = ["name", "qty", "price", "born"]
            .iter()
            .map(|column| json!({(*column):{"$ilike":format!("%{q}%")}}))
            .collect();
        json!({"$or":terms})
    };
    check(&conn, search("1999"), &[1, 2, 4]);
    check(&conn, search("19.99"), &[2]);
    check(&conn, search("ada"), &[1]);
    check(&conn, json!({"done":true}), &[1, 4]);
    check(&conn, json!({"done":false}), &[2]);
    let not_seven = json!({"$or":[{"qty":{"$null":true}},{"qty":{"$ne":7}}]});
    check(&conn, not_seven, &[1, 3, 4]);
    let not_ada = json!({"$or":[{"name":{"$null":true}},{"$not":{"name":{"$ilike":"ada"}}}]});
    check(&conn, not_ada, &[2, 3, 4]);
    let both =
        json!({"$and":[search("1999"),{"$not":{"$or":[{"name":{"$null":true}},{"name":""}]}}]});
    check(&conn, both, &[1, 2, 4]);
}
