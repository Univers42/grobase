//! OI20 probes: peak RSS and temp-file bytes of this process, and how long an
//! outside writer is refused while a build reads. Linux only (`/proc/self`).
//! Caveat: both samplers poll (10 ms, 5 ms); a peak or a refusal shorter than
//! one period can be missed, and the writer's window is rounded up by one period.
use rusqlite::{Connection, ErrorCode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Default, Debug)]
pub(super) struct Peaks {
    pub(super) rss_kib: u64,
    pub(super) temp_bytes: u64,
}

#[derive(Default, Debug)]
pub(super) struct Refusals {
    pub(super) attempts: u32,
    pub(super) busy: u32,
    pub(super) commits: u32,
    pub(super) longest: Duration,
}

/// A background loop that stops when the returned guard is finished.
pub(super) struct Probe<T> {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<T>,
}

impl<T> Probe<T> {
    pub(super) fn finish(self) -> T {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.join().unwrap()
    }
}

fn spawn<T: Send + 'static>(work: impl FnOnce(&AtomicBool) -> T + Send + 'static) -> Probe<T> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || work(&flag));
    Probe { stop, handle }
}

pub(super) fn rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// SQLite unlinks its temp files at once, so they are found through open fds.
fn temp_bytes(dir: &str) -> u64 {
    let Ok(fds) = std::fs::read_dir("/proc/self/fd") else {
        return 0;
    };
    fds.flatten()
        .filter(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target.starts_with(dir)))
        .filter_map(|fd| std::fs::metadata(fd.path()).ok())
        .map(|meta| meta.len())
        .sum()
}

pub(super) fn sample(temp_dir: String) -> Probe<Peaks> {
    spawn(move |stop| {
        let mut peaks = Peaks::default();
        while !stop.load(Ordering::Relaxed) {
            peaks.rss_kib = peaks.rss_kib.max(rss_kib());
            peaks.temp_bytes = peaks.temp_bytes.max(temp_bytes(&temp_dir));
            std::thread::sleep(Duration::from_millis(10));
        }
        peaks
    })
}

/// Commits `sql` every 5 ms with no busy timeout; the longest refusal is the
/// time from the first BUSY to the next commit.
pub(super) fn write(path: String, sql: &'static str) -> Probe<Refusals> {
    spawn(move |stop| {
        let conn = Connection::open(&path).unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
        let mut seen = Refusals::default();
        let mut since: Option<Instant> = None;
        while !stop.load(Ordering::Relaxed) {
            let at = Instant::now();
            seen.attempts += 1;
            match conn.execute(sql, []) {
                Ok(_) => {
                    seen.commits += 1;
                    if let Some(start) = since.take() {
                        seen.longest = seen.longest.max(at - start);
                    }
                }
                Err(err) if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
                    seen.busy += 1;
                    since.get_or_insert(at);
                    if !conn.is_autocommit() {
                        conn.execute_batch("ROLLBACK").unwrap();
                    }
                }
                Err(err) => panic!("outside writer: {err}"),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(start) = since {
            seen.longest = seen.longest.max(start.elapsed());
        }
        seen
    })
}
