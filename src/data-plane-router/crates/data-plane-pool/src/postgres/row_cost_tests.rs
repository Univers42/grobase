use super::row::parse_row_json;
use serde_json::Value;

fn sample_row(case: &str, id: usize) -> String {
    let fields = (0..12)
        .map(|index| {
            let value = match index % 3 {
                _ if case == "ruled-a" && index < 6 => ruled_fraction(id, index),
                _ if case == "all-exact" && index < 6 => format!("12345678901234.123{id:03}"),
                0 => id.to_string(),
                1 => r#""ok""#.into(),
                _ => "true".into(),
            };
            format!(r#""f{index}":{value}"#)
        })
        .collect::<Vec<_>>();
    format!("{{{}}}", fields.join(","))
}

fn ruled_fraction(id: usize, index: usize) -> String {
    if index.is_multiple_of(2) {
        return format!("{}.{:02}", 1_000_000 + id * 7919, id % 100);
    }
    serde_json::Number::from_f64((id as f64 + 1.0) / 7.0)
        .unwrap()
        .to_string()
}

fn timed_pass(rows: &[String], decode: impl Fn(&str) -> Value) -> std::time::Duration {
    let start = std::time::Instant::now();
    for row in rows {
        std::hint::black_box(decode(std::hint::black_box(row)));
    }
    start.elapsed()
}

fn medians(rows: &[String]) -> (std::time::Duration, std::time::Duration) {
    let mut baseline = [std::time::Duration::ZERO; 21];
    let mut exact = baseline;
    for (plain, row) in baseline.iter_mut().zip(&mut exact) {
        *plain = timed_pass(rows, |text| serde_json::from_str(text).unwrap());
        *row = timed_pass(rows, |text| parse_row_json(text).unwrap());
    }
    baseline.sort_unstable();
    exact.sort_unstable();
    (baseline[10], exact[10])
}

/// The .123000 suffix on row zero round-trips as a number, so check .123001 first.
fn sample_rows(case: &str) -> Vec<String> {
    let mut rows: Vec<_> = (0..1000).map(|id| sample_row(case, id)).collect();
    if case == "all-exact" {
        rows.swap(0, 1);
    }
    rows
}

/// Caveat: wall-clock on a shared machine, read the ratio, not the absolute time.
#[test]
#[ignore]
fn row_decode_cost() {
    for case in ["ruled-a", "light", "all-exact"] {
        let rows = sample_rows(case);
        let first = parse_row_json(&rows[0]).unwrap();
        if case == "all-exact" {
            assert!(first["f0"].is_string());
        } else {
            let plain: Value = serde_json::from_str(&rows[0]).unwrap();
            assert_eq!(first, plain, "{case}");
        }

        let (plain, exact) = medians(&rows);
        println!(
            "case={case} serde={plain:?} row={exact:?} ratio={:.3}",
            exact.as_secs_f64() / plain.as_secs_f64()
        );
    }
}
