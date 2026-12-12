use data_plane_core::{DataPlaneError, DataPlaneResult};
use rusqlite::{Connection, Error, ErrorCode, OpenFlags};
use std::{fs, io, path::Path};

/// The writer flags carry the mount decision so a later rename cannot enable CREATE.
pub(super) fn preserved(flags: OpenFlags) -> bool {
    !flags.contains(OpenFlags::SQLITE_OPEN_CREATE)
}

/// Caveat: even with preservation enabled, missing or mistyped paths and dangling
/// symlinks at attach are treated as new router databases and created in WAL.
/// Zero-byte user files also switch to WAL. Callers attaching user files must
/// first verify the file exists and is nonempty.
pub(super) fn existing(path: &str) -> DataPlaneResult<bool> {
    if path == ":memory:" {
        return Ok(false);
    }
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.len() > 0),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(access_error(&err)),
    }
}

pub(super) fn access_error(err: &io::Error) -> DataPlaneError {
    let reason = match err.kind() {
        io::ErrorKind::NotFound => "file missing",
        io::ErrorKind::ReadOnlyFilesystem => return read_only(),
        _ => "cannot inspect file",
    };
    DataPlaneError::Backend {
        message: format!("sqlite {reason}: {err}; check the path and permissions, then remount"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

/// Caveat: non-Unix retains path checks only. Length and mtime cannot identify
/// a replacement. A rename during an operation is detected on the next checkout.
/// Caveat: mode bits over-refuse root on 0444 and writable WAL with existing
/// sidecars in a 0555 directory. ACLs, ownership and read-only mounts can pass
/// this check and fail in SQLite instead.
/// An open descriptor remains usable after a rename. Check even recycled handles.
pub(super) fn check(path: &str, write: bool) -> io::Result<Identity> {
    let file = fs::metadata(path)?;
    if write {
        let parent = Path::new(path)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if file.permissions().readonly() || fs::metadata(parent)?.permissions().readonly() {
            return Err(io::ErrorKind::ReadOnlyFilesystem.into());
        }
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Identity {
        #[cfg(unix)]
        device: file.dev(),
        #[cfg(unix)]
        inode: file.ino(),
    })
}

pub(super) fn read_error(preserve: bool) -> fn(Error) -> DataPlaneError {
    if preserve {
        |err| match err.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => failure("read", &err),
            _ => super::error::backend(err),
        }
    } else {
        super::error::backend
    }
}

/// SQLite may silently downgrade READ_WRITE to read-only. Retaining that
/// handle after an access failure would defeat a subsequent permission fix.
pub(super) struct GroupErrors {
    pub preserve: bool,
    pub reopen: bool,
}

impl GroupErrors {
    pub fn record(&mut self, err: &Error) -> bool {
        let denied = self.preserve
            && matches!(
                err.sqlite_error_code(),
                Some(ErrorCode::ReadOnly | ErrorCode::CannotOpen)
            );
        self.reopen |= denied;
        denied
    }

    pub fn ddl(&mut self, err: Error) -> DataPlaneError {
        if self.record(&err) {
            failure("write", &err)
        } else {
            super::error::classify_sqlite_ddl_error(&err)
        }
    }

    pub fn statement(&mut self, err: Error) -> DataPlaneError {
        if self.record(&err) {
            failure("write", &err)
        } else {
            super::error::backend(err)
        }
    }
}

fn read_only() -> DataPlaneError {
    DataPlaneError::InvalidRequest {
        message:
            "sqlite file is read-only; make the file and directory writable or open a writable copy"
                .into(),
    }
}

pub(super) fn failure(stage: &str, err: &Error) -> DataPlaneError {
    if err
        .sqlite_error()
        .is_some_and(|code| code.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
    {
        return DataPlaneError::InvalidRequest {
            message: "sqlite hot journal requires recovery; reopen with write access in SQLite, then retry".into(),
        };
    }
    match err.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => DataPlaneError::Conflict {
            message: format!("sqlite {stage} failed: database is busy, file is in use; retry after releasing the lock ({err})"),
        },
        Some(ErrorCode::ReadOnly) => read_only(),
        Some(ErrorCode::CannotOpen) => DataPlaneError::Backend {
            message: format!("sqlite {stage} failed: {err}; check for a missing file, read-only directory or hot journal and reopen with write access"),
        },
        _ => DataPlaneError::Backend {
            message: format!("sqlite {stage} failed: {err}; check the file and retry"),
        },
    }
}

/// Switches a file to WAL once, before the writer thread and the first reader
/// exist. Left to them, both switch a fresh file at the same moment and SQLite
/// fails the loser with "database is locked" without calling the busy handler
/// (its read transaction is already open): 7/40 sqlite test runs, and a writer
/// that then fails every job until the pool is evicted. WAL persists in the
/// file, so their own `journal_mode=WAL` is a read-only no-op afterwards.
///
/// Caveat: two pools opened at once on one file still race here; that fails
/// the open, which the caller can retry, never the writer.
pub(super) async fn enable_wal(path: &str, flags: OpenFlags) -> DataPlaneResult<()> {
    if path == ":memory:" {
        return Ok(());
    }
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        Connection::open_with_flags(&path, flags)?.pragma_update(None, "journal_mode", "WAL")
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r.map_err(|e| e.to_string()))
    .map_err(|e| DataPlaneError::Backend {
        message: format!("sqlite wal setup failed: {e}"),
    })
}
