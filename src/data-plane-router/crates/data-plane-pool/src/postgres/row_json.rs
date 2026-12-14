//! Decode PostgreSQL row JSON without rounding inexact NUMERIC fields or turning
//! plain-digit float8 spellings into strings.

use serde_json::Value;

enum Rewrite {
    Quote,
    Truncate,
}

/// Caveat: a jsonb scalar number or flat number array looks like NUMERIC and
/// can be quoted. Composite numeric fields still round inside nested objects.
/// One CockroachDB DECIMAL 1E+400 fails the entire row.
pub(super) fn parse_row_json(text: &str) -> Result<Value, String> {
    parse_json(text, text.trim_start().starts_with('{'))
}

/// Validate the original JSON before accepting a rewrite so quotes cannot hide malformed numbers.
pub(super) fn parse_json(text: &str, record: bool) -> Result<Value, String> {
    let error = |err| {
        format!(
            "cannot decode PostgreSQL row JSON ({err}), check the returned JSON and numeric ranges"
        )
    };
    if !record || !may_need_rewrite(text.as_bytes()) {
        match serde_json::from_str(text) {
            Ok(value) => return Ok(value),
            Err(err) if text.len() <= 300 => return Err(error(err)),
            Err(_) => {}
        }
    }
    if let Some(value) = record.then(|| flat_record(text)).flatten() {
        return Ok(value);
    }
    let Some(rewritten) = rewrite(text, record) else {
        return serde_json::from_str(text).map_err(error);
    };
    serde_json::from_str::<serde::de::IgnoredAny>(text).map_err(error)?;
    serde_json::from_str(&rewritten).map_err(error)
}

/// Any run of 19 digits contains an aligned block of eight digits.
/// Caveat: false positives in keys or strings only trigger the full scanner.
fn may_need_rewrite(bytes: &[u8]) -> bool {
    let (blocks, remainder) = bytes.as_chunks::<8>();
    for block in blocks {
        let word = u64::from_ne_bytes(*block);
        let folded = word | 0x2020202020202020;
        if has_zero(folded ^ 0x6565656565656565)
            || has_zero(folded ^ 0x2e2e2e2e2e2e2e2e)
            || word & 0xf0f0f0f0f0f0f0f0 == 0x3030303030303030
        {
            return true;
        }
    }
    remainder
        .iter()
        .any(|byte| matches!(byte, b'.' | b'e' | b'E'))
}

fn has_zero(word: u64) -> bool {
    word.wrapping_sub(0x0101010101010101) & !word & 0x8080808080808080 != 0
}

fn rewrite(text: &str, record: bool) -> Option<String> {
    let mut output = String::new();
    let mut copied = 0;
    let mut objects = 0usize;
    let mut pos = 0;
    let bytes = text.as_bytes();
    while let Some(&byte) = bytes.get(pos) {
        match byte {
            b'{' => objects += 1,
            b'}' => objects = objects.saturating_sub(1),
            b'"' => {
                pos = string_end(bytes, pos + 1);
                continue;
            }
            b'-' | b'0'..=b'9' => {
                let end = number_end(bytes, pos);
                let token = &text[pos..end];
                let field = record && objects == 1;
                if let Some(action) = classify_rewrite(token, field) {
                    output.reserve(text.len() - copied + 2);
                    output.push_str(&text[copied..pos]);
                    write_number(&mut output, token, action);
                    copied = end;
                }
                pos = end;
                continue;
            }
            _ => {}
        }
        pos += 1;
    }
    if copied == 0 {
        return None;
    }
    output.push_str(&text[copied..]);
    Some(output)
}

fn classify_rewrite(token: &str, field: bool) -> Option<Rewrite> {
    if field {
        return classify_field(token);
    }
    let digits = token.strip_prefix('-').unwrap_or(token);
    (digits.len() > 300 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some(Rewrite::Truncate)
}

/// Simple scalar records can be decoded without allocating and reparsing a rewritten row.
/// Escapes, nested values and unsupported syntax fall back to the full JSON decoder.
fn flat_record(text: &str) -> Option<Value> {
    let mut rest = text.strip_prefix('{')?;
    let mut fields = serde_json::Map::new();
    loop {
        let (key, tail) = simple_string(rest.trim_start_matches(' '))?;
        let input = tail.strip_prefix(':')?.trim_start_matches(' ');
        let (value, tail) = match input.as_bytes().first()? {
            b'"' => {
                let (string, tail) = simple_string(input)?;
                (Value::String(string.into()), tail)
            }
            b't' => (Value::Bool(true), input.strip_prefix("true")?),
            b'f' => (Value::Bool(false), input.strip_prefix("false")?),
            b'n' => (Value::Null, input.strip_prefix("null")?),
            b'0'..=b'9' | b'-' => scalar_number(input)?,
            _ => return None,
        };
        fields.insert(key.into(), value);
        if tail == "}" {
            return Some(Value::Object(fields));
        }
        rest = tail.strip_prefix(',')?;
    }
}

fn simple_string(text: &str) -> Option<(&str, &str)> {
    let input = text.strip_prefix('"')?;
    let end = input
        .bytes()
        .position(|byte| byte < 32 || matches!(byte, b'"' | b'\\'))?;
    Some((&input[..end], input[end..].strip_prefix('"')?))
}

/// Caveat: a row whose numeric tokens all exceed f64 decodes ~1.44x slower than plain serde (1000x12, 6 of 12 fields 20-digit, 2026-12-14); each such token allocates a String.
fn scalar_number(input: &str) -> Option<(Value, &str)> {
    let unsigned = input.strip_prefix('-').unwrap_or(input);
    let whole = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if whole == 0 || (whole > 1 && unsigned.starts_with('0')) {
        return None;
    }
    let mut tail = &unsigned[whole..];
    // perf: shortest double output has at most 17 significant digits.
    let mut wide = false;
    if let Some(fraction) = tail.strip_prefix('.') {
        let len = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if len == 0 {
            return None;
        }
        tail = &fraction[len..];
        wide =
            whole + len > 17 && !unsigned.starts_with('0') && fraction.as_bytes()[len - 1] != b'0';
    }
    let token = &input[..input.len() - tail.len()];
    let value = if wide {
        Value::String(token.into())
    } else if token.len() > 15 {
        crate::decimal::exact_decimal_value(token)
    } else {
        Value::Number(token.parse().ok()?)
    };
    Some((value, tail))
}

/// Caveat: retaining 17 digits for long document integers can yield a neighbouring double.
fn write_number(output: &mut String, token: &str, action: Rewrite) {
    match action {
        Rewrite::Quote => {
            output.push('"');
            output.push_str(token);
            output.push('"');
        }
        Rewrite::Truncate => {
            let keep = 17 + usize::from(token.starts_with('-'));
            output.push_str(&token[..keep]);
            output.push('e');
            output.push_str(&(token.len() - keep).to_string());
        }
    }
}

fn string_end(bytes: &[u8], mut pos: usize) -> usize {
    while let Some(&byte) = bytes.get(pos) {
        match byte {
            b'"' => return pos + 1,
            b'\\' => pos += 2,
            _ => pos += 1,
        }
    }
    pos
}

fn number_end(bytes: &[u8], start: usize) -> usize {
    start
        + bytes[start..]
            .iter()
            .take_while(|byte| matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
            .count()
}

/// Leave numbers in place so arrays and duplicate keys retain JSON semantics.
fn classify_field(token: &str) -> Option<Rewrite> {
    let unsigned = token.strip_prefix('-').unwrap_or(token);
    if unsigned.bytes().any(|byte| matches!(byte, b'e' | b'E')) {
        let is_text = token.parse::<serde_json::Number>().is_ok()
            && crate::decimal::exact_decimal_value(token).is_string();
        return is_text.then_some(Rewrite::Quote);
    }
    if let Some((whole, fraction)) = unsigned.split_once('.') {
        let significant =
            whole.trim_start_matches('0').len() + fraction.trim_end_matches('0').len();
        if significant <= 15 && fraction.len() <= 15 {
            return None;
        }
    } else if unsigned.len() <= 18 {
        return None;
    }
    crate::decimal::exact_decimal_value(token)
        .is_string()
        .then_some(Rewrite::Quote)
}
