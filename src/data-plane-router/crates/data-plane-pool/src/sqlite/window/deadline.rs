//! How long one window page may read before it answers `window_page_timeout`.
//! Tests shorten it per file, so a hit or a slow path can be timed out
//! without a table large enough to take ten seconds.
//! Caveat: one fixed deadline for every file and disk; a cold or slow disk
//! can time out a page that a warm one serves well inside it.
use std::time::Duration;

pub(super) const PAGE_DEADLINE: Duration = Duration::from_secs(10);

#[cfg(not(test))]
pub(super) fn page_deadline(_path: &str) -> Duration {
    PAGE_DEADLINE
}

#[cfg(test)]
static SHORT: std::sync::Mutex<std::collections::BTreeMap<String, Duration>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
pub(super) fn shorten(path: &str, deadline: Duration) {
    short().insert(path.to_owned(), deadline);
}

#[cfg(test)]
pub(super) fn page_deadline(path: &str) -> Duration {
    short().get(path).copied().unwrap_or(PAGE_DEADLINE)
}

#[cfg(test)]
fn short() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, Duration>> {
    SHORT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
