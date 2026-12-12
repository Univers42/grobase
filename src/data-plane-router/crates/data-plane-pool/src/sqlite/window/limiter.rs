use super::{DataPlaneError, Result, PAGE_DEADLINE};
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// HT16 reserves capacity for scrolling even when several mounts are sorting.
const DATABASE_LIMIT: usize = 2;
const ROUTER_LIMIT: usize = 4;

pub(super) static ROUTER: LazyLock<Limiter> = LazyLock::new(Limiter::new);
pub(super) type Permits = (OwnedSemaphorePermit, OwnedSemaphorePermit);

/// Heavy permit pairs handed out, by every limiter in the process.
/// Caveat: global, so parallel tests add to it; read it only in a test run alone.
#[cfg(test)]
pub(super) static TAKEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(super) struct Limiter {
    databases: Mutex<BTreeMap<String, Weak<Semaphore>>>,
    router: Arc<Semaphore>,
}

impl Limiter {
    pub(super) fn new() -> Self {
        Self {
            databases: Mutex::default(),
            router: Arc::new(Semaphore::new(ROUTER_LIMIT)),
        }
    }

    /// Share capacity across pool replacements without retaining idle databases.
    fn database(&self, path: &str) -> Arc<Semaphore> {
        let mut databases = self
            .databases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = databases.get(path).and_then(Weak::upgrade) {
            return active;
        }
        databases.retain(|_, entry| entry.strong_count() > 0);
        let database = Arc::new(Semaphore::new(DATABASE_LIMIT));
        databases.insert(path.to_owned(), Arc::downgrade(&database));
        database
    }

    pub(super) fn try_acquire(&self, path: &str) -> Option<Permits> {
        let local = self.database(path).try_acquire_owned().ok()?;
        let permits = (local, self.router.clone().try_acquire_owned().ok()?);
        #[cfg(test)]
        TAKEN.fetch_add(1, Ordering::SeqCst);
        Some(permits)
    }

    /// OI10: an order-index build may not take the last heavy slot, so
    /// a sort that cannot use the index still runs while one is being built.
    pub(super) fn try_acquire_spare(&self, path: &str) -> Option<Permits> {
        let local = self.database(path);
        let permits = self.try_acquire(path)?;
        let spare = local.available_permits() > 0 && self.router.available_permits() > 0;
        spare.then_some(permits)
    }

    /// Database first so a single mount's queue cannot reserve router slots.
    /// Caveat: Tokio checks the deadline on polling, so stalled runtimes can reply late.
    pub(super) async fn acquire(&self, path: &str) -> Result<Permits> {
        tokio::time::timeout(PAGE_DEADLINE, async {
            let local = self
                .database(path)
                .acquire_owned()
                .await
                .map_err(|_| DataPlaneError::WindowBusy)?;
            let global = self
                .router
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| DataPlaneError::WindowBusy)?;
            #[cfg(test)]
            TAKEN.fetch_add(1, Ordering::SeqCst);
            Ok((local, global))
        })
        .await
        .map_err(|_| DataPlaneError::WindowBusy)?
    }
}
