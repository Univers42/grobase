use super::*;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

const EDIT: &str = "UPDATE items SET id=id+1";

fn fixture(name: &str, wal: bool) -> std::path::PathBuf {
    let path = scratch(name).join("user.db");
    let conn = Connection::open(&path).unwrap();
    if wal {
        conn.execute_batch("PRAGMA journal_mode=WAL").unwrap();
    }
    conn.execute_batch("CREATE TABLE items(id); INSERT INTO items VALUES(1)")
        .unwrap();
    path
}

async fn attach(path: &Path) -> Box<dyn EnginePool> {
    adapter()
        .open_pool(mount(&format!("sqlite://{}", path.display())))
        .await
        .unwrap()
}

async fn browse(pool: &dyn EnginePool) {
    pool.describe_schema(identity()).await.unwrap();
    for sql in ["SELECT * FROM items", "SELECT * FROM items WHERE id = 1"] {
        let data = pool.execute_raw(raw(sql, true), identity()).await.unwrap();
        assert_eq!(data.rows.len(), 1);
    }
}

fn mode(path: &Path) -> String {
    Connection::open(path)
        .unwrap()
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap()
}

fn no_sidecars(path: &Path) {
    for suffix in ["wal", "shm", "journal"] {
        assert!(
            !path.with_extension(format!("db-{suffix}")).exists(),
            "{suffix}"
        );
    }
}

#[tokio::test]
async fn journal_policy() {
    if std::env::var_os("SQLITE_TEST_CHILD").is_some() {
        check_policy().await;
        return;
    }
    for flag in [None, Some("0"), Some("1")] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["::journal_policy", "--nocapture"])
            .env("SQLITE_TEST_CHILD", "yes")
            .env_remove("DATA_PLANE_SQLITE_PRESERVE_JOURNAL");
        if let Some(value) = flag {
            child.env("DATA_PLANE_SQLITE_PRESERVE_JOURNAL", value);
        }
        assert!(child.status().unwrap().success());
    }
}

async fn check_policy() {
    let path = fixture("policy", false);
    let digest = || Sha256::digest(fs::read(&path).unwrap());
    let before = digest();
    let pool = attach(&path).await;
    browse(pool.as_ref()).await;
    if std::env::var("DATA_PLANE_SQLITE_PRESERVE_JOURNAL").as_deref() != Ok("1") {
        assert_eq!(mode(&path), "wal");
        #[cfg(target_os = "linux")]
        {
            for _ in 0..100 {
                if writable_fd(&path) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no eager writer");
        }
        #[cfg(not(target_os = "linux"))]
        return;
    }
    #[cfg(target_os = "linux")]
    assert!(!writable_fd(&path));
    assert_eq!(before, digest());
    no_sidecars(&path);
    pool.execute_raw(raw(EDIT, false), identity())
        .await
        .unwrap();
    assert_eq!(mode(&path), "delete");
    no_sidecars(&path);
    fs::rename(&path, path.with_extension("moved")).unwrap();
    for (sql, read) in [("SELECT * FROM items", true), (EDIT, false)] {
        let err = pool
            .execute_raw(raw(sql, read), identity())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("file missing"), "{err}");
        assert!(!path.exists());
    }
}

#[cfg(target_os = "linux")]
fn writable_fd(path: &Path) -> bool {
    fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .any(|entry| {
            if fs::read_link(entry.path()).as_deref().ok() != Some(path) {
                return false;
            }
            let file = Path::new("/proc/self/fdinfo").join(entry.file_name());
            let info = fs::read_to_string(file).unwrap();
            let flags = info
                .lines()
                .find_map(|line| line.strip_prefix("flags:"))
                .unwrap();
            u32::from_str_radix(flags.trim(), 8).unwrap() & 3 != 0
        })
}

async fn preserved(path: &Path) -> Box<dyn EnginePool> {
    let mut engine = adapter();
    engine.preserve_journal = true;
    engine
        .open_pool(mount(&format!("sqlite://{}", path.display())))
        .await
        .unwrap()
}

#[tokio::test]
async fn existing_wal() {
    let path = fixture("wal", true);
    let pool = preserved(&path).await;
    browse(pool.as_ref()).await;
    pool.execute_raw(raw(EDIT, false), identity())
        .await
        .unwrap();
    assert_eq!(mode(&path), "wal");
}

#[cfg(unix)]
#[tokio::test]
async fn permissions() {
    use std::os::unix::fs::PermissionsExt;
    for (name, wal, dir) in [
        ("readonly", false, false),
        ("directory", false, true),
        ("ro-wal", true, true),
    ] {
        let path = fixture(name, wal);
        let target = if dir { path.parent().unwrap() } else { &path };
        no_sidecars(&path);
        let bits = if dir { 0o555 } else { 0o444 };
        fs::set_permissions(target, fs::Permissions::from_mode(bits)).unwrap();
        let pool = preserved(&path).await;
        if wal {
            let result = pool
                .execute_raw(raw("SELECT * FROM items", true), identity())
                .await;
            eprintln!("WAL read-only directory: {result:?}");
            match result {
                Ok(data) => assert_eq!(data.rows.len(), 1),
                Err(err) => assert!(err.to_string().contains("read-only"), "{err}"),
            }
        } else {
            browse(pool.as_ref()).await;
        }
        let err = pool
            .execute_raw(raw(EDIT, false), identity())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("read-only"), "{err}");
        fs::set_permissions(target, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn external(path: &Path, action: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .arg("::external_writer")
        .env("SQLITE_FIXTURE", path)
        .env("SQLITE_ACTION", action)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn external_writer() {
    let Some(path) = std::env::var_os("SQLITE_FIXTURE") else {
        return;
    };
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA cache_size = 3; BEGIN EXCLUSIVE")
        .unwrap();
    if std::env::var("SQLITE_ACTION").unwrap() == "crash" {
        conn.execute_batch("UPDATE items SET id=zeroblob(1048576)")
            .unwrap();
        std::process::exit(42);
    }
    fs::write(Path::new(&path).with_extension("ready"), []).unwrap();
    std::io::stdin().read_line(&mut String::new()).unwrap();
}

#[tokio::test]
async fn hot_journal() {
    let path = fixture("hot", false);
    assert_eq!(external(&path, "crash").wait().unwrap().code(), Some(42));
    let pool = preserved(&path).await;
    let err = pool.describe_schema(identity()).await.unwrap_err();
    assert!(err.to_string().contains("hot journal"), "{err}");
    assert!(path.with_extension("db-journal").exists());
}

fn busy(err: DataPlaneError) {
    assert!(matches!(err, DataPlaneError::Conflict { .. }), "{err}");
    assert!(
        err.to_string().contains("busy") && err.to_string().contains("retry"),
        "{err}"
    );
}

#[tokio::test]
async fn external_lock() {
    let path = fixture("exclusive", false);
    let pool = preserved(&path).await;
    let mut child = external(&path, "lock");
    let start = Instant::now();
    while !path.with_extension("ready").exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    busy(
        pool.execute_raw(raw(EDIT, false), identity())
            .await
            .unwrap_err(),
    );
    assert!(start.elapsed() < Duration::from_secs(6));
    assert!(child.wait().unwrap().success());
    pool.execute_raw(raw(EDIT, false), identity())
        .await
        .unwrap();
}

#[tokio::test]
async fn pinned_data_version() {
    let path = fixture("version", false);
    let pool = preserved(&path).await;
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let conn = Connection::open_with_flags(&path, flags).unwrap();
    let version = || {
        conn.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let initial = version();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        browse(pool.as_ref()).await;
        assert_eq!(version(), initial);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Connection::open(&path).unwrap().execute(EDIT, []).unwrap();
    let start = Instant::now();
    assert_eq!(version(), initial + 1);
    pool.describe_schema(identity()).await.unwrap();
    assert_eq!(version(), initial + 1);
    assert!(start.elapsed() < Duration::from_secs(2));
}
