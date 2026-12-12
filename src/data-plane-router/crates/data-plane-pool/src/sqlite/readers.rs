/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   readers.rs                                         :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/11/09 12:20:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/11/09 12:20:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Reader connections for one SQLite file.
//!
//! Published `deadpool-sqlite` (0.14, and current master) pins `rusqlite` 0.40,
//! which bundles SQLite before 3.54.0 (RUSTSEC-2026-0459). This pool opens
//! `rusqlite` 0.41 directly so every reader links the patched bundled SQLite.
//! A checkout runs the closure on a blocking thread, the same shape `interact`
//! had, and idle connections are reused up to [`MAX_READERS`].
//!
//! Caveat: [`Connection::open`] takes no flags, so a reader follows a symlink
//! swapped in at the path after the root check. The writer passes
//! `SQLITE_OPEN_NOFOLLOW`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use data_plane_core::{DataPlaneError, DataPlaneResult};
use rusqlite::{Connection, OpenFlags};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::harden::{harden, tune};
use super::journal;

const MAX_READERS: usize = 16;

struct Inner {
    path: Arc<str>,
    flags: OpenFlags,
    free: Mutex<Vec<(Option<journal::Identity>, Connection)>>,
    permits: Arc<Semaphore>,
    created: AtomicUsize,
    closed: AtomicBool,
}

pub(super) struct ReaderPool {
    inner: Arc<Inner>,
    observer: tokio::sync::Mutex<Option<Observer>>,
}

mod changes;
use changes::Observer;

#[cfg(test)]
pub(super) struct PoolStatus {
    pub size: usize,
}

pub(super) struct Reader {
    slot: Arc<Mutex<Option<Connection>>>,
    identity: Option<journal::Identity>,
    home: Arc<Inner>,
    permit: Option<OwnedSemaphorePermit>,
}

impl ReaderPool {
    pub(super) fn open(path: &str, flags: OpenFlags) -> Self {
        Self {
            observer: tokio::sync::Mutex::default(),
            inner: Arc::new(Inner {
                path: Arc::from(path),
                flags,
                free: Mutex::new(Vec::new()),
                permits: Arc::new(Semaphore::new(MAX_READERS)),
                created: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
            }),
        }
    }

    pub(super) async fn get(&self) -> DataPlaneResult<Reader> {
        Self::checkout(&self.inner).await
    }

    async fn checkout(inner: &Arc<Inner>) -> DataPlaneResult<Reader> {
        if inner.closed.load(Ordering::Relaxed) {
            return Err(closed());
        }
        let permit = inner
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| closed())?;
        let identity = journal::preserved(inner.flags)
            .then(|| journal::check(&inner.path, false))
            .transpose()
            .map_err(|err| journal::access_error(&err))?;
        let recycled = {
            let mut free = inner
                .free
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A replaced file leaves every idle connection on the old inode, not only the top one.
            free.retain(|(cached, _)| *cached == identity);
            free.pop()
        };
        let fresh = recycled.is_none();
        let conn = match recycled {
            Some((_, conn)) => conn,
            None => open_fresh(&inner.path, inner.flags).await?,
        };
        if fresh {
            inner.created.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Reader {
            identity,
            slot: Arc::new(Mutex::new(Some(conn))),
            home: Arc::clone(inner),
            permit: Some(permit),
        })
    }

    #[cfg(test)]
    pub(super) fn status(&self) -> PoolStatus {
        PoolStatus {
            size: self.inner.created.load(Ordering::Relaxed),
        }
    }

    pub(super) fn close(&self) {
        self.inner.closed.store(true, Ordering::Relaxed);
        self.inner.permits.close();
        self.inner
            .free
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        super::window::purge(&self.inner.path);
    }
}

impl Reader {
    pub(super) fn path(&self) -> Arc<str> {
        self.home.path.clone()
    }

    /// Release the reader before queueing so a backlog cannot exhaust all slots.
    pub(super) fn release(self) -> impl std::future::Future<Output = DataPlaneResult<Self>> {
        let home = self.home.clone();
        drop(self);
        async move { ReaderPool::checkout(&home).await }
    }

    /// Read the window switch here, on the async side, like `open_fresh` does.
    pub(super) fn lease(&self) -> Lease {
        Lease {
            home: Arc::downgrade(&self.home),
            query_only: data_plane_core::capability::window_enabled(),
        }
    }

    pub(super) fn preserved(&self) -> bool {
        self.identity.is_some()
    }

    pub(super) async fn interact<T, F>(&self, f: F) -> Result<T, String>
    where
        F: FnOnce(&mut Connection) -> T + Send + 'static,
        T: Send + 'static,
    {
        let slot = Arc::clone(&self.slot);
        let ran = tokio::task::spawn_blocking(move || with_conn(&slot, f))
            .await
            .map_err(|e| e.to_string())?;
        ran
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let conn = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(conn) = conn {
            if !self.home.closed.load(Ordering::Relaxed) {
                self.home
                    .free
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((self.identity, conn));
            }
        }
        self.permit.take();
    }
}

fn with_conn<T, F>(slot: &Mutex<Option<Connection>>, f: F) -> Result<T, String>
where
    F: FnOnce(&mut Connection) -> T,
{
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let conn = guard
        .as_mut()
        .ok_or_else(|| "sqlite reader is closed".to_string())?;
    Ok(f(conn))
}

/// A pool's way to open one more reader later, without keeping the pool alive.
/// The order index builds on it and drops its vector once the pool closes.
#[derive(Clone)]
pub(super) struct Lease {
    home: Weak<Inner>,
    query_only: bool,
}

impl Lease {
    pub(super) fn is_closed(&self) -> bool {
        self.home
            .upgrade()
            .is_none_or(|home| home.closed.load(Ordering::Relaxed))
    }

    pub(super) fn open(&self) -> rusqlite::Result<Connection> {
        let home = self.home.upgrade().ok_or(rusqlite::Error::InvalidQuery)?;
        open_sync(&home.path, home.flags, self.query_only)
    }
}

fn open_sync(path: &str, mut flags: OpenFlags, query_only: bool) -> rusqlite::Result<Connection> {
    let preserve = journal::preserved(flags);
    let mut conn = if preserve {
        flags.remove(OpenFlags::SQLITE_OPEN_READ_WRITE);
        Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_READ_ONLY)?
    } else {
        Connection::open(path)?
    };
    tune(&conn, preserve)?;
    if query_only {
        conn.pragma_update(None, "query_only", 1)?;
    }
    if preserve {
        conn.query_row("PRAGMA schema_version", [], |_| Ok(()))?;
    }
    harden(&mut conn)?;
    Ok(conn)
}

async fn open_fresh(path: &Arc<str>, flags: OpenFlags) -> DataPlaneResult<Connection> {
    let path = Arc::clone(path);
    let preserve = journal::preserved(flags);
    let query_only = data_plane_core::capability::window_enabled();
    let opened = tokio::task::spawn_blocking(move || open_sync(&path, flags, query_only))
        .await
        .map_err(|e| backend(e.to_string()))?;
    opened.map_err(|e: rusqlite::Error| {
        if preserve {
            journal::failure("read", &e)
        } else {
            backend(e.to_string())
        }
    })
}

fn backend(detail: String) -> DataPlaneError {
    DataPlaneError::Backend {
        message: format!("sqlite pool create failed: {detail}"),
    }
}

fn closed() -> DataPlaneError {
    DataPlaneError::Backend {
        message: "sqlite pool is closed".into(),
    }
}
