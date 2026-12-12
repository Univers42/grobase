use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

struct Restore(PathBuf);

fn chmod(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

impl Drop for Restore {
    fn drop(&mut self) {
        let dir = self.0.parent().unwrap();
        chmod(dir, 0o755);
        chmod(&self.0, 0o644);
        fs::remove_dir_all(dir).unwrap();
    }
}

// Root ignores mode bits (grobase CI runs the tests as root), so no refusal can be seen there.
fn mode_bits_are_ignored() -> bool {
    let guard = Restore(fixture("mode-probe", false));
    chmod(&guard.0, 0o444);
    fs::OpenOptions::new().write(true).open(&guard.0).is_ok()
}

#[tokio::test]
async fn permissions() {
    if mode_bits_are_ignored() {
        eprintln!("SKIP permissions: this user ignores file mode bits");
        return;
    }
    for (name, wal, dir) in [
        ("readonly", false, false),
        ("directory", false, true),
        ("ro-wal", true, true),
        ("owner-readonly", false, false),
    ] {
        check_permissions(name, wal, dir).await;
    }
}

async fn check_permissions(name: &str, wal: bool, dir: bool) {
    let guard = Restore(fixture(name, wal));
    let path = &guard.0;
    no_sidecars(path);
    if dir {
        chmod(path.parent().unwrap(), 0o555);
    } else {
        // A group write bit lets the owner denial reach SQLite past the mode check.
        chmod(
            path,
            if name == "owner-readonly" {
                0o464
            } else {
                0o444
            },
        );
    }
    let pool = preserved(path).await;
    if wal {
        // 2026-12-12: without -shm SQLite refused the read in a 0555 directory.
        let err = pool
            .execute_raw(raw("SELECT * FROM items", true), identity())
            .await
            .unwrap_err();
        assert!(
            matches!(err, DataPlaneError::InvalidRequest { .. })
                && err.to_string().contains("file is read-only"),
            "{err}"
        );
    } else {
        browse(pool.as_ref()).await;
    }
    let err = pool
        .execute_raw(raw(EDIT, false), identity())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("read-only"), "{err}");
    chmod(path.parent().unwrap(), 0o755);
    chmod(path, 0o644);
    pool.execute_raw(raw(EDIT, false), identity())
        .await
        .unwrap();
}
