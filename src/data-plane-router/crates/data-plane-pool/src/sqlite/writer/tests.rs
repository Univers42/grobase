use super::*;

fn update() -> (
    WriteJob,
    tokio::sync::oneshot::Receiver<DataPlaneResult<DataResult>>,
) {
    let (reply, rx) = tokio::sync::oneshot::channel();
    let job = WriteJob::Raw {
        sql: "UPDATE items SET id=id+1".into(),
        params: vec![],
        reply,
    };
    (job, rx)
}

#[test]
fn commit_busy_reaches_every_job_and_rolls_back() {
    let path = std::env::temp_dir().join(format!("commit-{}.db", std::process::id()));
    let reader = Connection::open(&path).unwrap();
    reader
        .execute_batch(
            "CREATE TABLE items(id); INSERT INTO items VALUES(1); BEGIN; SELECT * FROM items",
        )
        .unwrap();
    let writer =
        open_writer_conn(path.to_str().unwrap(), OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    writer
        .busy_timeout(std::time::Duration::from_millis(50))
        .unwrap();
    let (first, one) = update();
    let (second, two) = update();
    run_group(&writer, vec![first, second], true);
    for receiver in [one, two] {
        let err = receiver.blocking_recv().unwrap().unwrap_err();
        assert!(matches!(err, DataPlaneError::Conflict { .. }), "{err}");
        for word in ["commit", "busy", "retry", "locked"] {
            assert!(err.to_string().contains(word), "{err}");
        }
    }
    reader.execute_batch("COMMIT").unwrap();
    let (third, reply) = update();
    run_group(&writer, vec![third], true);
    reply.blocking_recv().unwrap().unwrap();
    let id: i64 = reader
        .query_row("SELECT id FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(id, 2);
    drop((reader, writer));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn writer_synchronous() {
    let path = std::env::temp_dir().join(format!("sync-{}.db", std::process::id()));
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE items(id)")
        .unwrap();
    let rw = OpenFlags::SQLITE_OPEN_READ_WRITE;
    for (flags, expected) in [(rw, 2), (rw | OpenFlags::SQLITE_OPEN_CREATE, 1)] {
        let writer = open_writer_conn(path.to_str().unwrap(), flags).unwrap();
        let sync: i64 = writer
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sync, expected);
    }
    std::fs::remove_file(path).unwrap();
}
