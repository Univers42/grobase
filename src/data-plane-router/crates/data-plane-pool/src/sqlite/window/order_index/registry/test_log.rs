use super::{lock, Entry, STATE};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

type Hook = Box<dyn FnOnce() + Send>;
pub(super) static LOG: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());
static HOOKS: Mutex<BTreeMap<String, Hook>> = Mutex::new(BTreeMap::new());

pub(in super::super) fn outcomes(path: &str) -> Vec<&'static str> {
    let log = lock(&LOG);
    log.iter()
        .filter(|(at, _)| at == path)
        .map(|(_, what)| *what)
        .collect()
}

pub(in super::super) fn hits(path: &str) -> usize {
    outcomes(path).iter().filter(|what| **what == "hit").count()
}

/// Weak handles: a test holding one does not keep the vector alive.
pub(in super::super) fn held(path: &str) -> Vec<Weak<Entry>> {
    let state = lock(&STATE);
    state
        .ready
        .iter()
        .filter(|e| &*e.path == path)
        .map(Arc::downgrade)
        .collect()
}

pub(in super::super) fn count(path: &str) -> usize {
    let state = lock(&STATE);
    state.ready.iter().filter(|e| &*e.path == path).count()
}

/// Run `hook` inside the next build of `path` (after its rows are read,
/// before its transaction ends) or the next hit (before its snapshot opens).
pub(in super::super) fn on_next(path: &str, hook: impl FnOnce() + Send + 'static) {
    lock(&HOOKS).insert(path.to_owned(), Box::new(hook));
}

/// What a scrolling client's repeated requests do, without their slow-path
/// reads: the OI20 bench measures the build alone.
pub(in super::super) fn want(path: &str) {
    let state = lock(&STATE);
    if let Some(build) = state.building.as_ref().filter(|b| &*b.path == path) {
        *lock(&build.wanted) = std::time::Instant::now();
    }
}

pub(in super::super) fn run_hook(path: &str) {
    let hook = lock(&HOOKS).remove(path);
    if let Some(hook) = hook {
        hook();
    }
}
