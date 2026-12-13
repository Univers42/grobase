use super::*;
use proptest::prelude::*;
use TypeArg::{Number, Text};

#[test]
fn declarations() {
    for (input, key, args, array_depth) in [
        ("", "", vec![], 0),
        ("   ", "", vec![], 0),
        ("INTEGER", "INTEGER", vec![], 0),
        ("integer", "INTEGER", vec![], 0),
        ("VARCHAR(255)", "VARCHAR", vec![Number(255)], 0),
        (
            "character varying(255)",
            "CHARACTER VARYING",
            vec![Number(255)],
            0,
        ),
        ("UNSIGNED BIG INT", "UNSIGNED BIG INT", vec![], 0),
        (
            "NATIVE CHARACTER(70)",
            "NATIVE CHARACTER",
            vec![Number(70)],
            0,
        ),
        ("DECIMAL(10,5)", "DECIMAL", vec![Number(10), Number(5)], 0),
        ("numeric(5,-2)", "NUMERIC", vec![Number(5), Number(-2)], 0),
        (
            "int(10) unsigned zerofill",
            "INT UNSIGNED ZEROFILL",
            vec![Number(10)],
            0,
        ),
        (
            "timestamp(3) with time zone",
            "TIMESTAMP WITH TIME ZONE",
            vec![Number(3)],
            0,
        ),
        ("double precision", "DOUBLE PRECISION", vec![], 0),
        (
            "enum('a','it''s','x,y')",
            "ENUM",
            vec![Text("a".into()), Text("it's".into()), Text("x,y".into())],
            0,
        ),
        ("nvarchar(max)", "NVARCHAR", vec![Text("max".into())], 0),
        ("numeric(10,2)[]", "NUMERIC", vec![Number(10), Number(2)], 1),
        ("integer[][]", "INTEGER", vec![], 2),
        ("integer[3]", "INTEGER", vec![], 1),
        (r#""char""#, r#""char""#, vec![], 0),
        (
            "geometry(Point,4326)",
            "GEOMETRY",
            vec![Text("Point".into()), Number(4326)],
            0,
        ),
        (
            "interval day to second(6)",
            "INTERVAL DAY TO SECOND",
            vec![Number(6)],
            0,
        ),
        ("bit varying(8)", "BIT VARYING", vec![Number(8)], 0),
        ("FLOATING POINT", "FLOATING POINT", vec![], 0),
        ("VARCHAR(", "VARCHAR", vec![], 0),
        (")))", "", vec![], 0),
        ("a'b", "A B", vec![], 0),
        ("naïve(1)", "NAïVE", vec![Number(1)], 0),
        ("a🐝b", "A🐝B", vec![], 0),
        (
            r#""a"" b"()( f(1,2) )(3)"#,
            r#""a"" b""#,
            vec![Text("f(1,2)".into()), Number(3)],
            0,
        ),
    ] {
        assert_eq!(
            tokenize(input),
            Declared {
                key: key.into(),
                args,
                array_depth,
                clipped: false
            },
            "{input}"
        );
    }
}

#[test]
fn clipping() {
    for (input, key, args, array_depth) in [
        ("x".repeat(10000), "X".repeat(32), vec![], 0),
        (
            format!("a({})", ["1"; 200].join(",")),
            "A".into(),
            vec![Number(1); 64],
            0,
        ),
        (["a"; 20].join(" "), ["A"; 8].join(" "), vec![], 0),
        ("[]".repeat(7), String::new(), vec![], 6),
        (format!("{}🐝", " ".repeat(4095)), String::new(), vec![], 0),
        (
            format!("('{}')", "🐝".repeat(129)),
            String::new(),
            vec![Text("🐝".repeat(128))],
            0,
        ),
    ] {
        assert_eq!(
            tokenize(&input),
            Declared {
                key,
                args,
                array_depth,
                clipped: true
            }
        );
    }
}

fn unicode() -> impl Strategy<Value = String> {
    prop::collection::vec(any::<char>(), 0..=6000).prop_map(|chars| chars.into_iter().collect())
}

proptest! {
    #[test]
    fn bounded(input in unicode()) {
        let result = tokenize(&input);
        // Spaces inside quoted identifiers belong to the word.
        let mut quoted = false;
        let mut words = 0;
        let mut length = 0;
        for c in result.key.chars() {
            // A clipped identifier can lose its closing quote.
            if c == ' ' && (!quoted || (result.clipped && length == MAX_WORD_CHARS)) {
                quoted = false;
                prop_assert!(length > 0);
                length = 0;
                continue;
            }
            if length == 0 { words += 1; }
            quoted ^= c == '"';
            length += 1;
            prop_assert!(length <= MAX_WORD_CHARS);
        }
        prop_assert!(words <= MAX_KEY_WORDS);
        prop_assert!(words == 0 || length > 0);
        prop_assert!(result.array_depth <= MAX_ARRAY_DEPTH);
        prop_assert!(result.args.len() <= MAX_ARGS);
        for arg in result.args {
            if let Text(s) = arg {
                prop_assert!(s.chars().count() <= MAX_ARG_CHARS);
            }
        }
    }

    #[test]
    fn case(input in "[a-zA-Z0-9 (),]{0,6000}") {
        let mut lower = tokenize(&input.to_ascii_lowercase());
        for arg in &mut lower.args {
            if let Text(s) = arg { s.make_ascii_uppercase(); }
        }
        prop_assert_eq!(lower, tokenize(&input.to_ascii_uppercase()));
    }

    #[test]
    fn stable(input in unicode()) {
        let key = tokenize(&input).key;
        if !key.contains('"') {
            prop_assert_eq!(tokenize(&key).key, key);
        }
    }
}
