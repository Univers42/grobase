use super::*;
// ─── in-memory evaluation ────────────────────────────────────────────────────

/// The set of values a modifier produces from a field. `:each` and a
/// multi-value column yield multiple values; everything else yields one.
pub(super) fn operand_values(op: &Operand, record: &Value) -> Vec<Value> {
    match op {
        Operand::Lit(v) => vec![v.clone()],
        // an unresolved Collection ref evaluates as the zero value (the async
        // resolver replaces these with Const before eval; this is the safe
        // fail-closed fallback)
        Operand::Collection { .. } => vec![Value::Null],
        Operand::Geo(args) => vec![geo_distance(args, record)],
        Operand::Field { name, modifier } => {
            let raw = field_value(record, name);
            match modifier {
                None => vec![raw],
                Some(Mod::Isset) => {
                    let set = !matches!(&raw, Value::Null)
                        && raw.as_str() != Some("")
                        && !matches!(&raw, Value::Array(a) if a.is_empty());
                    vec![Value::Bool(set)]
                }
                Some(Mod::Length) => {
                    let n = match &raw {
                        Value::Array(a) => a.len(),
                        Value::String(s) => {
                            // a stringified JSON array still counts its elements
                            serde_json::from_str::<Vec<Value>>(s)
                                .map(|a| a.len())
                                .unwrap_or(s.chars().count())
                        }
                        Value::Null => 0,
                        _ => 1,
                    };
                    vec![json!(n)]
                }
                Some(Mod::Lower) => vec![Value::String(value_to_string(&raw).to_lowercase())],
                Some(Mod::Each) => to_array(&raw),
            }
        }
    }
}

/// A field's value. Supports dotted paths for nested values (`place.lon` on a
/// geoPoint `{lon,lat}`) and parses a stringified JSON array/object back (the
/// engine stores multi-value + json columns as TEXT).
fn field_value(record: &Value, name: &str) -> Value {
    // PB field names are dot-free, so `a.b.c` is always a nested traversal.
    let mut cur = record.clone();
    for seg in name.split('.') {
        let mut next = cur.get(seg).cloned().unwrap_or(Value::Null);
        // a stringified JSON object/array mid-path is re-parsed so the next
        // segment can index into it
        if let Value::String(s) = &next {
            if s.starts_with('{') || s.starts_with('[') {
                if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                    next = parsed;
                }
            }
        }
        cur = next;
    }
    cur
}

fn to_array(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Null => vec![],
        other => vec![other.clone()],
    }
}

/// PB comparison semantics (verified against PB v0.39.3):
/// - `field:each <op> v`   → ALL elements of the field's array satisfy `op`;
/// - `field:each ?<op> v`  → ANY element satisfies `op`;
/// - `field <op> v` / `field ?<op> v` (NO `:each`) → compare the field's
///   SINGLE stored value (a multi-value column is its serialized array, so
///   `tags = 'c'` is false but `tags ~ 'c'` matches the substring) — `?` does
///   NOT decompose a stored array.
pub(super) fn eval_compare(
    left: &Operand,
    op: Cmp,
    right: &Operand,
    any: bool,
    record: &Value,
) -> bool {
    if let Operand::Field {
        name,
        modifier: Some(Mod::Each),
    } = left
    {
        let elems = to_array(&field_value(record, name));
        let rs = operand_values(right, record);
        let one = |l: &Value| rs.iter().any(|r| eval_cmp(l, op, r));
        return if any {
            elems.iter().any(one)
        } else {
            elems.iter().all(one)
        };
    }
    let l = operand_values(left, record)
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    let r = operand_values(right, record)
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    eval_cmp(&l, op, &r)
}

pub(super) fn eval_cmp(a: &Value, op: Cmp, b: &Value) -> bool {
    use std::cmp::Ordering::*;
    match op {
        Cmp::Eq => loose_eq(a, b),
        Cmp::Ne => !loose_eq(a, b),
        Cmp::Like => like_match(value_to_string(a).as_str(), &like_pattern(b)),
        Cmp::NLike => !like_match(value_to_string(a).as_str(), &like_pattern(b)),
        Cmp::Lt | Cmp::Lte | Cmp::Gt | Cmp::Gte => {
            let ord = compare_ord(a, b);
            matches!(
                (op, ord),
                (Cmp::Lt, Some(Less))
                    | (Cmp::Lte, Some(Less | Equal))
                    | (Cmp::Gt, Some(Greater))
                    | (Cmp::Gte, Some(Greater | Equal))
            )
        }
    }
}

fn like_pattern(b: &Value) -> String {
    let raw = value_to_string(b);
    if raw.contains('%') {
        raw
    } else {
        format!("%{raw}%")
    }
}

// Caveat: a literal written with a fraction or an exponent is a double, so a numeric string
// that rounds to the same double compares EQUAL to it in every operator (`=`, `<=`, `>=`),
// as it did before exact decimals: `amount >= -0.5` is true for "-0.50000000000000000001".
// An integer literal is exact at any length.
fn numeric_compare(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    if !a.is_number() && !b.is_number() {
        return None;
    }
    let order = data_plane_pool::decimal::compare(a, b)?;
    if order.is_ne() {
        let f64_eq = match (a, b) {
            (Value::Number(n), Value::String(s)) | (Value::String(s), Value::Number(n))
                if n.is_f64() =>
            {
                s.parse::<f64>().ok() == n.as_f64()
            }
            _ => false,
        };
        if f64_eq {
            return Some(std::cmp::Ordering::Equal);
        }
    }
    Some(order)
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    if let Some(order) = numeric_compare(a, b) {
        return order.is_eq();
    }
    (a.is_null() && b.as_str() == Some("")) || (b.is_null() && a.as_str() == Some(""))
}

// Caveat: two strings always compare as text, because a text column and an exact NUMERIC
// column both arrive as JSON strings and a rule must not read a text id as a number. A rule
// ordering two NUMERIC columns of more than 15 significant digits against each other
// (`a < b`, field to field) therefore orders them as text. Compare against a literal instead.
fn compare_ord(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    numeric_compare(a, b).or_else(|| Some(value_to_string(a).cmp(&value_to_string(b))))
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn like_match(text: &str, pattern: &str) -> bool {
    fn inner(t: &[char], p: &[char]) -> bool {
        match (t, p) {
            (_, []) => t.is_empty(),
            (_, ['%', rest @ ..]) => (0..=t.len()).any(|i| inner(&t[i..], rest)),
            ([], _) => false,
            ([tc, tr @ ..], [pc, pr @ ..]) => {
                (*pc == '_' || tc.eq_ignore_ascii_case(pc)) && inner(tr, pr)
            }
        }
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    inner(&t, &p)
}

/// Haversine distance in KILOMETRES between two lon/lat operands (PB's
/// geoDistance). Args: lonA, latA, lonB, latB.
fn geo_distance(args: &[Operand; 4], record: &Value) -> Value {
    let n = |o: &Operand| -> f64 {
        operand_values(o, record)
            .first()
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(f64::NAN)
    };
    let (lon1, lat1, lon2, lat2) = (n(&args[0]), n(&args[1]), n(&args[2]), n(&args[3]));
    const R: f64 = 6371.0; // mean earth radius, km
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dphi = (lat2 - lat1).to_radians();
    let dlam = (lon2 - lon1).to_radians();
    let a = (dphi / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dlam / 2.0).sin().powi(2);
    let d = 2.0 * R * a.sqrt().atan2((1.0 - a).sqrt());
    serde_json::Number::from_f64(d)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}
