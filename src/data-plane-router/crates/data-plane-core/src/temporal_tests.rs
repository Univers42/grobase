/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   temporal_tests.rs                                  :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/13 21:15:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/13 21:15:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};

use crate::temporal::{
    civil_text, date_text, duration_time_text, fits_precision, instant_text, parse_write_text,
    time_text, WriteText,
};

#[test]
fn c1_wire_shape_examples() {
    assert_eq!(
        date_text(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap()),
        "2024-02-29"
    );
    assert_eq!(
        date_text(NaiveDate::from_ymd_opt(1, 1, 1).unwrap()),
        "0001-01-01"
    );
    assert_eq!(
        date_text(NaiveDate::from_ymd_opt(9999, 12, 31).unwrap()),
        "9999-12-31"
    );

    assert_eq!(
        time_text(NaiveTime::from_hms_opt(13, 45, 10).unwrap()),
        "13:45:10"
    );
    assert_eq!(
        time_text(NaiveTime::from_hms_micro_opt(13, 45, 10, 123_456).unwrap()),
        "13:45:10.123456"
    );
    assert_eq!(
        time_text(NaiveTime::from_hms_milli_opt(13, 45, 10, 250).unwrap()),
        "13:45:10.25"
    );
    assert_eq!(
        time_text(NaiveTime::from_hms_nano_opt(23, 59, 59, 999_999_900).unwrap()),
        "23:59:59.9999999"
    );

    assert_eq!(duration_time_text(true, 838, 59, 59, 0), "-838:59:59");
    assert_eq!(duration_time_text(false, 838, 59, 59, 0), "838:59:59");
    assert_eq!(duration_time_text(false, 0, 0, 1, 500_000), "00:00:01.5");

    let civil = NaiveDateTime::new(
        NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(),
        NaiveTime::from_hms_micro_opt(13, 45, 10, 123_456).unwrap(),
    );
    assert_eq!(civil_text(civil), "2024-02-29T13:45:10.123456");

    let instant = DateTime::<Utc>::from_naive_utc_and_offset(
        NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(),
            NaiveTime::from_hms_micro_opt(11, 45, 10, 123_456).unwrap(),
        ),
        Utc,
    );
    assert_eq!(instant_text(instant), "2024-02-29T11:45:10.123456+00:00");
}

#[test]
fn c2_fraction_trimming() {
    let base = |ns| time_text(NaiveTime::from_hms_nano_opt(1, 2, 3, ns).unwrap());
    assert_eq!(base(0), "01:02:03");
    assert_eq!(base(250_000_000), "01:02:03.25");
    assert_eq!(base(123_456_000), "01:02:03.123456");
    assert_eq!(base(100), "01:02:03.0000001");
}

#[test]
fn c3_duration_time_text() {
    assert_eq!(duration_time_text(true, 838, 59, 59, 0), "-838:59:59");
    assert_eq!(duration_time_text(false, 838, 59, 59, 0), "838:59:59");
    assert_eq!(duration_time_text(false, 0, 0, 0, 0), "00:00:00");
    assert_eq!(duration_time_text(false, 1, 2, 3, 500_000), "01:02:03.5");
}

#[test]
fn c4_instant_text_ends_with_plus_zero_offset() {
    let instant = DateTime::<Utc>::from_naive_utc_and_offset(
        NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2025, 1, 2).unwrap(),
            NaiveTime::from_hms_opt(3, 4, 5).unwrap(),
        ),
        Utc,
    );
    let formatted = instant_text(instant);
    assert!(formatted.ends_with("+00:00"), "{formatted}");
    assert!(!formatted.ends_with('Z'), "{formatted}");
}

#[test]
fn c5_round_trip_all_formatters() {
    let d = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
    let ds = date_text(d);
    assert_eq!(parse_write_text(&ds).unwrap(), WriteText::Date(d));
    assert_eq!(
        match parse_write_text(&ds).unwrap() {
            WriteText::Date(v) => date_text(v),
            other => panic!("unexpected {other:?}"),
        },
        ds
    );

    let t = NaiveTime::from_hms_nano_opt(13, 45, 10, 123_456_700).unwrap();
    let ts = time_text(t);
    assert_eq!(parse_write_text(&ts).unwrap(), WriteText::Time(t));
    assert_eq!(
        match parse_write_text(&ts).unwrap() {
            WriteText::Time(v) => time_text(v),
            other => panic!("unexpected {other:?}"),
        },
        ts
    );

    let c = NaiveDateTime::new(d, t);
    let cs = civil_text(c);
    assert_eq!(parse_write_text(&cs).unwrap(), WriteText::Civil(c));
    assert_eq!(
        match parse_write_text(&cs).unwrap() {
            WriteText::Civil(v) => civil_text(v),
            other => panic!("unexpected {other:?}"),
        },
        cs
    );

    let i = DateTime::<Utc>::from_naive_utc_and_offset(c, Utc);
    let is = instant_text(i);
    match parse_write_text(&is).unwrap() {
        WriteText::Instant(v) => {
            let utc = v.with_timezone(&Utc);
            assert_eq!(utc, i);
            assert_eq!(instant_text(utc), is);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn c6_instant_offsets_and_civil_space_separator() {
    let parsed = parse_write_text("2024-02-29T13:45:10+02:00").unwrap();
    let WriteText::Instant(dt) = parsed else {
        panic!("expected Instant, got {parsed:?}");
    };
    assert_eq!(
        dt.with_timezone(&Utc).time(),
        NaiveTime::from_hms_opt(11, 45, 10).unwrap()
    );

    let z = parse_write_text("2024-02-29T13:45:10Z").unwrap();
    let plus0 = parse_write_text("2024-02-29T13:45:10+00:00").unwrap();
    assert_eq!(z, plus0);

    let space_instant = parse_write_text("2024-02-29 13:45:10Z").unwrap();
    assert_eq!(space_instant, z);

    let space_civil = parse_write_text("2024-02-29 13:45:10").unwrap();
    let t_civil = parse_write_text("2024-02-29T13:45:10").unwrap();
    assert_eq!(space_civil, t_civil);

    assert_eq!(
        parse_write_text("13:45").unwrap(),
        WriteText::Time(NaiveTime::from_hms_opt(13, 45, 0).unwrap())
    );
}

#[test]
fn c7_refused_inputs_and_error_names_input() {
    let invalid = [
        "",
        " 2025-03-09",
        "2025-03-09 ",
        "2025-03-09t13:45:10",
        "2025-03-09T13:45:10z",
        "13:45.5",
        "2025-03-09T13:45.5",
        "2025-02-30",
        "2025-13-01",
        "2025-00-15",
        "0000-00-00",
        "0000-01-01",
        "25-03-09",
        "12025-03-09",
        "24:00:00",
        "13:60:00",
        "13:45:60",
        "13:45:10.",
        "13:45:10.1234567890",
        "2025-03-09T13:45:10+0200",
        "+02:00",
        "UTC",
        "Europe/Paris",
        "2025-03-09Z",
        "now",
        "2025-03-09T",
        "2025/03/09",
        "12345",
        "2025-03-09  13:45:10",
        "2025-03-09T13:45:10+15:00",
    ];
    for input in invalid {
        let err = parse_write_text(input).expect_err(&format!("expected Err for {input:?}"));
        let msg = err.to_string();
        assert!(
            msg.contains(input),
            "error message for {input:?} should name the input, got: {msg}"
        );
    }
}

#[test]
fn c8_fits_precision() {
    assert!(fits_precision(0, 0));
    assert!(!fits_precision(500_000_000, 0));
    assert!(fits_precision(123_456_000, 6));
    assert!(!fits_precision(123_456_700, 6));
    assert!(fits_precision(123_456_700, 7));
    assert!(fits_precision(123_456_789, 9));
    assert!(fits_precision(123_456_789, 12));
}
