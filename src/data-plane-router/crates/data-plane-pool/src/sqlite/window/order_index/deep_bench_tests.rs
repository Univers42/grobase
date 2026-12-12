//! OI38: what a deep offset costs on the real 13.5 M-row geonames file once
//! its vector is ready — the p95 of a hit at offset 13 M, and whether a 60 s
//! flood of past-the-end offsets takes any heavy permit. Ignored: it needs the
//! WAL copy the bench wrapper mounts (`OI_BENCH_WAL`) and appends to `OI_BENCH_OUT`
//! in the OI20 columns (phase names the measurement, `hit_ms` holds the p95).
//! Caveat: one run on a shared host with a warm page cache; the p95 is of
//! that run only, and the flood is 8 tasks in one process, not real clients.
use super::super::super::readers::ReaderPool;
use super::super::limiter::TAKEN;
use super::bench_probe;
use super::bench_tests::host;
use super::harness::window;
use super::registry;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const DEEP: usize = 13_000_000;
const HITS: usize = 200;
const FLOOD: Duration = Duration::from_secs(60);
const FLOODERS: usize = 8;

fn request(offset: usize) -> Value {
    json!({"op":"window","resource":"geoname","order":[["name","asc"]],
           "fields":["geonameid"],"limit":97,"after":null,"offset":offset,"count":"exact"})
}

/// OI37 on a real file: the deep request itself starts the build, and is
/// repeated until the vector answers it. Returns the vector's row count.
/// Caveat: fails after 180 s, three times the longest build limit.
async fn ready(pool: &ReaderPool, path: &str) -> usize {
    let start = Instant::now();
    loop {
        if let Ok(page) = window(pool, &request(DEEP), (None, true)).await {
            return usize::try_from(page["count"]["n"].as_u64().unwrap()).unwrap();
        }
        assert!(start.elapsed() < Duration::from_secs(180), "no vector");
        registry::want(path);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// One served page; it is empty exactly when `offset` is past the `n` rows.
async fn timed(pool: &ReaderPool, (offset, n): (usize, usize)) -> Duration {
    let at = Instant::now();
    let page = window(pool, &request(offset), (None, true)).await.unwrap();
    let took = at.elapsed();
    assert_eq!(page["order_index"], "ready", "{offset}");
    let rows = page["rows"].as_array().unwrap().len();
    assert_eq!(rows == 0, offset >= n, "{offset}: {rows} rows");
    took
}

fn p95_ms(mut took: Vec<Duration>) -> String {
    took.sort_unstable();
    let at = (took.len() * 95).div_ceil(100) - 1;
    format!("{:.2}", took[at].as_secs_f64() * 1000.0)
}

async fn flood(pool: &ReaderPool, n: usize) -> Vec<Duration> {
    let start = Instant::now();
    let mut took = Vec::new();
    while start.elapsed() < FLOOD {
        for offset in [n, u32::MAX as usize] {
            took.push(timed(pool, (offset, n)).await);
        }
    }
    took
}

fn row(phase: &str, outcome: &str, (wall, rss_base, p95): (Duration, u64, String)) -> String {
    let rss_peak = bench_probe::rss_kib();
    let cmd = std::env::var("OI_BENCH_CMD").unwrap_or_default();
    [
        "2026-12-12".to_owned(),
        host(),
        "wal".into(),
        phase.into(),
        outcome.into(),
        wall.as_millis().to_string(),
        rss_base.to_string(),
        rss_peak.to_string(),
        rss_peak.saturating_sub(rss_base).to_string(),
        "-\t-\t-\t-\t-".into(),
        p95,
        cmd,
    ]
    .join("\t")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "OI38 bench: needs the geonames copy the bench wrapper mounts"]
async fn order_index_deep_offset_bench() {
    let path = std::env::var("OI_BENCH_WAL").unwrap();
    let pool = ReaderPool::open(&path, rusqlite::OpenFlags::default());
    let n = ready(&pool, &path).await;
    let rss_base = bench_probe::rss_kib();
    let start = Instant::now();
    let mut took = Vec::with_capacity(HITS);
    for _ in 0..HITS {
        took.push(timed(&pool, (DEEP, n)).await);
    }
    let hits = row(
        "deep_hit_offset_13M_p95 (single run, 200 hits)",
        "ready",
        (start.elapsed(), rss_base, p95_ms(took)),
    );
    let taken = TAKEN.load(Ordering::SeqCst);
    let start = Instant::now();
    let floods = futures::future::join_all((0..FLOODERS).map(|_| flood(&pool, n))).await;
    let heavy = TAKEN.load(Ordering::SeqCst) - taken;
    let took: Vec<Duration> = floods.into_iter().flatten().collect();
    let outcome = format!("heavy_permits={heavy} requests={}", took.len());
    let flooded = row(
        "past_end_flood_60s_8_tasks_p95 (single run)",
        &outcome,
        (start.elapsed(), rss_base, p95_ms(took)),
    );
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(std::env::var("OI_BENCH_OUT").unwrap())
        .unwrap();
    for line in [hits, flooded] {
        println!("{line}");
        writeln!(file, "{line}").unwrap();
    }
    assert_eq!(heavy, 0, "a past-the-end offset took a heavy permit");
}
