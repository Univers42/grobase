use serde_json::Value;
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Tok {
    Ident(String),
    Str(String),
    Num(Value),
    Op(&'static str),
    AndAnd,
    OrOr,
    LParen,
    RParen,
    Comma,
}

const OPS: &[&str] = &[
    "?!~", "?!=", "?>=", "?<=", "?~", "?=", "?>", "?<", "!~", "!=", ">=", "<=", "~", "=", ">", "<",
];

pub(super) fn lex(input: &str) -> Result<Vec<Tok>, String> {
    let b = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    'outer: while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                out.push(Tok::LParen);
                i += 1;
                continue;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
                continue;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
                continue;
            }
            '&' if b.get(i + 1) == Some(&b'&') => {
                out.push(Tok::AndAnd);
                i += 2;
                continue;
            }
            '|' if b.get(i + 1) == Some(&b'|') => {
                out.push(Tok::OrOr);
                i += 2;
                continue;
            }
            '\'' | '"' => {
                let quote = c;
                let mut s = String::new();
                i += 1;
                while i < b.len() {
                    let ch = b[i] as char;
                    if ch == '\\' && i + 1 < b.len() {
                        s.push(b[i + 1] as char);
                        i += 2;
                        continue;
                    }
                    if ch == quote {
                        i += 1;
                        out.push(Tok::Str(s));
                        continue 'outer;
                    }
                    s.push(ch);
                    i += 1;
                }
                return Err(format!("unterminated {quote}-quoted string"));
            }
            _ => {}
        }
        for op in OPS {
            if input[i..].starts_with(op) {
                out.push(Tok::Op(op));
                i += op.len();
                continue 'outer;
            }
        }
        if c.is_ascii_digit() || (c == '-' && b.get(i + 1).is_some_and(|n| n.is_ascii_digit())) {
            let start = i;
            i += 1;
            while i < b.len() && ((b[i] as char).is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            let raw = &input[start..i];
            let number = if let Ok(n) = raw.parse::<serde_json::Number>() {
                n
            } else {
                let n: f64 = raw.parse().map_err(|_| format!("bad number '{raw}'"))?;
                serde_json::Number::from_f64(n).ok_or_else(|| format!("bad number '{raw}'"))?
            };
            out.push(Tok::Num(Value::Number(number)));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' || c == '@' {
            let start = i;
            i += 1;
            while i < b.len() {
                let ch = b[i] as char;
                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':') {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(Tok::Ident(input[start..i].to_string()));
            continue;
        }
        return Err(format!("unexpected character '{c}' at byte {i}"));
    }
    Ok(out)
}
