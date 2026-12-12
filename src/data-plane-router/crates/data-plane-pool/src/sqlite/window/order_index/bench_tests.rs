//! OI20: what one build costs on a real 1.9 GB file, in WAL and rollback mode,
//! alone and against an outside writer. Ignored: it needs the copies the
//! wrapper mounts (`OI_BENCH_WAL`, `OI_BENCH_DELETE`) and appends to `OI_BENCH_OUT`.
//! Caveat: one run per row on a shared host; the first request also runs its
//! slow-path read beside the build, so wall time and RSS include that read.
use super::super::super::readers::ReaderPool;
use super::bench_probe::{self, Refusals};
use super::harness::window;
use super::registry;
use rusqlite::OpenFlags;
use serde_json::{json, Value};
use std::io::Write;
use std::time::{Duration, Instant};

const TERMINAL: [&str; 4] = ["ready", "refused", "discarded", "cancelled"];
// The value must change: SQLite skips rewriting a cell whose bytes are equal,
// so `SET x = x` commits nothing (first run: 0 BUSY, data_version unmoved).
const BUMP: &str = "UPDATE geoname SET elevation = coalesce(elevation, 0) + 1 \
                    WHERE geonameid = (SELECT min(geonameid) FROM geoname)";

struct Run {
    outcome: &'static str,
    wall: Duration,
    rss_base: u64,
    rss_peak: u64,
    temp_peak: u64,
    writer: Option<Refusals>,
    hit: String,
}

fn request(direction: &str) -> Value {
    json!({"op":"window","resource":"geoname","order":[["name",direction]],
           "fields":["geonameid"],"limit":97,"after":null})
}

fn terminals(path: &str) -> Vec<&'static str> {
    let mut seen = registry::outcomes(path);
    seen.retain(|what| TERMINAL.contains(what));
    seen
}

/// Starts one build and waits for its outcome, keeping it wanted meanwhile.
/// Caveat: fails after 180 s, three times the longest build limit.
async fn build(path: &str, flags: OpenFlags, direction: &str, writer: bool) -> Run {
    let reader = ReaderPool::open(path, flags);
    let before = terminals(path).len();
    let rss_base = bench_probe::rss_kib();
    let sampler = bench_probe::sample(std::env::var("SQLITE_TMPDIR").unwrap());
    let outside = writer.then(|| bench_probe::write(path.to_owned(), BUMP));
    let start = Instant::now();
    let req = request(direction);
    let _ = window(&reader, &req, (None, true)).await;
    let outcome = loop {
        if let Some(what) = terminals(path).get(before) {
            break *what;
        }
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "no outcome for {path}"
        );
        registry::want(path);
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let wall = start.elapsed();
    let writer = outside.map(bench_probe::Probe::finish);
    let peaks = sampler.finish();
    let hit = if outcome == "ready" {
        let hits = registry::hits(path);
        let at = Instant::now();
        window(&reader, &req, (None, true)).await.unwrap();
        let took = at.elapsed().as_millis().to_string();
        // A rollback-mode writer blocked by the build commits right after it,
        // so the vector is stale on first use and the request falls back.
        let served = registry::hits(path) == hits + 1;
        assert!(writer.is_some() || served, "a ready vector must answer");
        if served {
            took
        } else {
            "stale".into()
        }
    } else {
        "-".into()
    };
    Run {
        outcome,
        wall,
        rss_base,
        rss_peak: peaks.rss_kib,
        temp_peak: peaks.temp_bytes,
        writer,
        hit,
    }
}

pub(super) fn host() -> String {
    let cpu = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let model = cpu
        .lines()
        .find_map(|line| line.strip_prefix("model name"))
        .map_or("unknown", |rest| rest.trim_start_matches([' ', '\t', ':']));
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    format!(
        "Linux {} ({})\t{model}",
        kernel.trim(),
        std::env::consts::ARCH
    )
}

fn row(mode: &str, phase: &str, run: &Run) -> String {
    let ms = |d: Duration| d.as_millis().to_string();
    let writer =
        run.writer
            .as_ref()
            .map_or(["-".to_owned(), "-".into(), "-".into(), "-".into()], |w| {
                [
                    w.attempts.to_string(),
                    w.busy.to_string(),
                    w.commits.to_string(),
                    ms(w.longest),
                ]
            });
    let cmd = std::env::var("OI_BENCH_CMD").unwrap_or_default();
    [
        "2026-12-12".to_owned(),
        host(),
        mode.into(),
        phase.into(),
        run.outcome.into(),
        ms(run.wall),
        run.rss_base.to_string(),
        run.rss_peak.to_string(),
        run.rss_peak.saturating_sub(run.rss_base).to_string(),
        run.temp_peak.to_string(),
        writer.join("\t"),
        run.hit.clone(),
        cmd,
    ]
    .join("\t")
}

const HEADER: &str = "date\tos\tcpu\tjournal\tphase\toutcome\twall_ms\trss_base_kib\t\
rss_peak_kib\trss_delta_kib\ttemp_peak_bytes\twriter_attempts\twriter_busy\t\
writer_commits\twriter_longest_busy_ms\thit_ms\tcommand";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "OI20 bench: needs the geonames copies the bench wrapper mounts"]
async fn order_index_build_bench() {
    let out = std::env::var("OI_BENCH_OUT").unwrap();
    let fresh = std::fs::metadata(&out).map_or(true, |meta| meta.len() == 0);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&out)
        .unwrap();
    if fresh {
        writeln!(file, "{HEADER}").unwrap();
    }
    // Without CREATE the readers keep the file's journal, as the adapter does
    // under DATA_PLANE_SQLITE_PRESERVE_JOURNAL=1; with it they switch to WAL.
    let preserved = OpenFlags::default() - OpenFlags::SQLITE_OPEN_CREATE;
    let modes = [
        ("wal", "OI_BENCH_WAL", OpenFlags::default()),
        ("delete", "OI_BENCH_DELETE", preserved),
    ];
    for (mode, var, flags) in modes {
        let path = std::env::var(var).unwrap();
        for (phase, direction, writer) in [("alone", "asc", false), ("writer", "desc", true)] {
            let run = build(&path, flags, direction, writer).await;
            let line = row(mode, phase, &run);
            println!("{line}");
            writeln!(file, "{line}").unwrap();
        }
    }
}
