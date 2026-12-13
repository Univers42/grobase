pub const MAX_DECLARED_BYTES: usize = 4096;
pub const MAX_KEY_WORDS: usize = 8;
pub const MAX_WORD_CHARS: usize = 32;
pub const MAX_ARGS: usize = 64;
pub const MAX_ARG_CHARS: usize = 128;
pub const MAX_ARRAY_DEPTH: u8 = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeArg {
    Number(i64),
    Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declared {
    pub key: String,
    pub args: Vec<TypeArg>,
    pub array_depth: u8,
    pub clipped: bool,
}

type Cursor<'a> = std::iter::Peekable<std::str::CharIndices<'a>>;

pub fn tokenize(declared: &str) -> Declared {
    let end = declared.floor_char_boundary(MAX_DECLARED_BYTES.min(declared.len()));
    let input = declared.get(..end).unwrap_or_default();
    let mut chars = input.char_indices().peekable();
    let mut result = Declared {
        clipped: input.len() < declared.len(),
        ..Declared::default()
    };
    let mut words = 0;
    while let Some((start, c)) = chars.next() {
        match c {
            '(' => group(input, &mut chars, start + 1, &mut result),
            '[' => array(&mut chars, &mut result),
            _ if c == '"' || is_word(c) => {
                let end = word_end(input, &mut chars, c);
                if let Some(word) = input.get(start..end) {
                    add_word(word, c == '"', &mut words, &mut result);
                }
            }
            _ => {}
        }
    }
    result
}

fn word_end(input: &str, chars: &mut Cursor<'_>, first: char) -> usize {
    if first == '"' {
        quoted(chars, first);
    } else {
        while chars.next_if(|&(_, ch)| is_word(ch)).is_some() {}
    }
    chars.peek().map_or(input.len(), |&(index, _)| index)
}

fn is_word(c: char) -> bool {
    !c.is_ascii_whitespace() && !matches!(c, '(' | ')' | ',' | '[' | ']' | '\'' | '"')
}

fn quoted(chars: &mut Cursor<'_>, quote: char) {
    while let Some((_, c)) = chars.next() {
        if c == quote && chars.next_if(|&(_, next)| next == quote).is_none() {
            break;
        }
    }
}

fn add_word(word: &str, quoted: bool, words: &mut usize, result: &mut Declared) {
    if *words == MAX_KEY_WORDS {
        result.clipped = true;
        return;
    }
    if *words > 0 {
        result.key.push(' ');
    }
    *words += 1;
    for (i, c) in word.chars().enumerate() {
        if i == MAX_WORD_CHARS {
            result.clipped = true;
            break;
        }
        result
            .key
            .push(if quoted { c } else { c.to_ascii_uppercase() });
    }
}

fn array(chars: &mut Cursor<'_>, result: &mut Declared) {
    if !chars.any(|(_, c)| c == ']') {
        return;
    }
    if result.array_depth == MAX_ARRAY_DEPTH {
        result.clipped = true;
    } else {
        result.array_depth += 1;
    }
}

fn group(input: &str, chars: &mut Cursor<'_>, mut start: usize, result: &mut Declared) {
    // The byte budget bounds nesting even for an unterminated group.
    let mut depth = 1usize;
    while let Some((i, c)) = chars.next() {
        match c {
            '\'' | '"' => quoted(chars, c),
            '(' => depth += 1,
            ')' if depth > 1 => depth -= 1,
            ',' | ')' if depth == 1 => {
                argument(input.get(start..i), result);
                if c == ')' {
                    return;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    argument(input.get(start..), result);
}

fn argument(raw: Option<&str>, result: &mut Declared) {
    let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if result.args.len() == MAX_ARGS {
        result.clipped = true;
        return;
    }
    if let Ok(number) = value.parse() {
        result.args.push(TypeArg::Number(number));
        return;
    }
    let inner = value.strip_prefix('\'').and_then(|s| s.strip_suffix('\''));
    let mut chars = inner.unwrap_or(value).chars().peekable();
    let mut text = String::new();
    for _ in 0..MAX_ARG_CHARS {
        let Some(c) = chars.next() else { break };
        if inner.is_some() && c == '\'' {
            chars.next_if_eq(&'\'');
        }
        text.push(c);
    }
    result.clipped |= chars.next().is_some();
    result.args.push(TypeArg::Text(text));
}

#[cfg(test)]
#[path = "type_token_tests.rs"]
mod tests;
