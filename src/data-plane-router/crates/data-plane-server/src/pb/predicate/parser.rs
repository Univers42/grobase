use super::lexer::{lex, Tok};
use super::*;
/// Parse a PB filter/rule string. `resolver` maps `@request.*` references to
/// the caller's literal values (rules engine); a record filter passes a
/// resolver that returns `None`, so `@`-refs error.
pub(crate) fn parse(
    input: &str,
    resolver: &dyn Fn(&str) -> Option<Value>,
) -> Result<PbExpr, String> {
    let tokens = lex(input)?;
    if tokens.is_empty() {
        return Ok(PbExpr::And(vec![]));
    }
    let mut p = Parser {
        tokens,
        pos: 0,
        resolver,
    };
    let e = p.or_expr(0)?;
    match p.peek() {
        None => Ok(e),
        Some(t) => Err(format!("unexpected trailing token {t:?}")),
    }
}

struct Parser<'a> {
    tokens: Vec<Tok>,
    pos: usize,
    resolver: &'a dyn Fn(&str) -> Option<Value>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn or_expr(&mut self, depth: usize) -> Result<PbExpr, String> {
        let mut parts = vec![self.and_expr(depth)?];
        while self.peek() == Some(&Tok::OrOr) {
            self.next();
            parts.push(self.and_expr(depth)?);
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap()
        } else {
            PbExpr::Or(parts)
        })
    }

    fn and_expr(&mut self, depth: usize) -> Result<PbExpr, String> {
        let mut parts = vec![self.atom(depth)?];
        while self.peek() == Some(&Tok::AndAnd) {
            self.next();
            parts.push(self.atom(depth)?);
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap()
        } else {
            PbExpr::And(parts)
        })
    }

    fn atom(&mut self, depth: usize) -> Result<PbExpr, String> {
        if depth > MAX_DEPTH {
            return Err(format!(
                "filter nesting exceeds the {MAX_DEPTH}-level limit"
            ));
        }
        if self.peek() == Some(&Tok::LParen) {
            self.next();
            let e = self.or_expr(depth + 1)?;
            match self.next() {
                Some(Tok::RParen) => return Ok(e),
                _ => return Err("missing ')'".into()),
            }
        }
        // comparison: operand op operand
        let left = self.operand()?;
        let Some(Tok::Op(op)) = self.next() else {
            return Err("expected a comparison operator".into());
        };
        let any = op.starts_with('?');
        let plain = op.strip_prefix('?').unwrap_or(op);
        let cmp = match plain {
            "=" => Cmp::Eq,
            "!=" => Cmp::Ne,
            ">" => Cmp::Gt,
            ">=" => Cmp::Gte,
            "<" => Cmp::Lt,
            "<=" => Cmp::Lte,
            "~" => Cmp::Like,
            "!~" => Cmp::NLike,
            other => return Err(format!("unsupported operator '{other}'")),
        };
        let right = self.operand()?;

        // Fold a comparison whose operands are BOTH constant (e.g. an
        // `@request.auth.id != ''` rule term) at parse time.
        if let (Some(l), Some(r)) = (left.const_value(), right.const_value()) {
            return Ok(PbExpr::Const(eval_cmp(&l, cmp, &r)));
        }
        Ok(PbExpr::Cmp {
            left,
            op: cmp,
            right,
            any,
        })
    }

    fn operand(&mut self) -> Result<Operand, String> {
        match self.next() {
            Some(Tok::Str(s)) => Ok(Operand::Lit(Value::String(s))),
            Some(Tok::Num(value)) => Ok(Operand::Lit(value)),
            Some(Tok::Ident(w)) => self.ident_operand(w),
            t => Err(format!("expected an operand, got {t:?}")),
        }
    }

    fn ident_operand(&mut self, w: String) -> Result<Operand, String> {
        match w.as_str() {
            "true" => return Ok(Operand::Lit(Value::Bool(true))),
            "false" => return Ok(Operand::Lit(Value::Bool(false))),
            "null" => return Ok(Operand::Lit(Value::Null)),
            "geoDistance" => return self.geo_call(),
            _ => {}
        }
        if let Some(macro_name) = w.strip_prefix('@') {
            // @request.* → resolve to a literal; @now/@todayStart → datetime;
            // @collection.* → rejected here (handled by the records layer).
            if w.starts_with("@request") {
                return (self.resolver)(&w)
                    .map(Operand::Lit)
                    .ok_or_else(|| format!("'{w}' is not available in this context"));
            }
            if let Some(rest) = w.strip_prefix("@collection.") {
                // NAME[:alias].FIELD
                let (head, field) = rest
                    .split_once('.')
                    .ok_or_else(|| format!("malformed collection ref '{w}'"))?;
                let (name, alias) = match head.split_once(':') {
                    Some((n, a)) => (n.to_string(), Some(a.to_string())),
                    None => (head.to_string(), None),
                };
                return Ok(Operand::Collection {
                    collection: name,
                    alias,
                    field: field.to_string(),
                });
            }
            if w.starts_with("@collection") {
                return Err(format!("malformed collection ref '{w}'"));
            }
            let _ = macro_name;
            return datetime_macro(&w).map(Operand::Lit);
        }
        // a field, optionally with a `:modifier`
        let (name, modifier) = match w.split_once(':') {
            Some((n, m)) => (n.to_string(), Some(parse_modifier(m)?)),
            None => (w, None),
        };
        Ok(Operand::Field { name, modifier })
    }

    fn geo_call(&mut self) -> Result<Operand, String> {
        if self.next() != Some(Tok::LParen) {
            return Err("geoDistance expects '('".into());
        }
        let mut args = Vec::with_capacity(4);
        loop {
            args.push(self.operand()?);
            match self.next() {
                Some(Tok::Comma) => continue,
                Some(Tok::RParen) => break,
                _ => return Err("geoDistance: expected ',' or ')'".into()),
            }
        }
        let arr: [Operand; 4] = args
            .try_into()
            .map_err(|_| "geoDistance takes exactly 4 arguments".to_string())?;
        Ok(Operand::Geo(Box::new(arr)))
    }
}

fn parse_modifier(m: &str) -> Result<Mod, String> {
    Ok(match m {
        "isset" => Mod::Isset,
        "length" => Mod::Length,
        "each" => Mod::Each,
        "lower" => Mod::Lower,
        other => return Err(format!("unsupported field modifier ':{other}'")),
    })
}

fn datetime_macro(name: &str) -> Result<Value, String> {
    let now = chrono::Utc::now();
    let dt = |t: chrono::DateTime<chrono::Utc>| {
        Value::String(t.format("%Y-%m-%d %H:%M:%S%.3fZ").to_string())
    };
    let day_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap_or_default()
        .and_utc();
    Ok(match name {
        "@now" => dt(now),
        "@todayStart" => dt(day_start),
        "@todayEnd" => {
            dt(day_start + chrono::Duration::days(1) - chrono::Duration::milliseconds(1))
        }
        "@monthStart" => dt(now
            .date_naive()
            .with_day(1)
            .unwrap_or(now.date_naive())
            .and_hms_opt(0, 0, 0)
            .unwrap_or_default()
            .and_utc()),
        "@yearStart" => dt(chrono::NaiveDate::from_ymd_opt(now.year(), 1, 1)
            .unwrap_or(now.date_naive())
            .and_hms_opt(0, 0, 0)
            .unwrap_or_default()
            .and_utc()),
        "@second" => json!(now.second()),
        "@minute" => json!(now.minute()),
        "@hour" => json!(now.hour()),
        "@day" => json!(now.day()),
        "@month" => json!(now.month()),
        "@weekday" => json!(now.weekday().num_days_from_sunday()),
        "@year" => json!(now.year()),
        other => return Err(format!("unknown datetime macro '{other}'")),
    })
}
