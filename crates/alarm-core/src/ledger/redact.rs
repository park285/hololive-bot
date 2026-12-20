const STORED_LIMIT: usize = 2048;
const REDACTED: &str = "[redacted]";
const SECRET_WORDS: [&str; 8] = [
    "authorization",
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
    "cookie",
    "signature",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredError {
    message: String,
    code: String,
}

impl StoredError {
    pub fn new(code: impl Into<String>, message: &str) -> Self {
        Self {
            message: sanitize(message),
            code: code.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn code(&self) -> &str {
        &self.code
    }
}

pub(super) fn sanitize(message: &str) -> String {
    let message = replace_all(message, bearer);
    let message = replace_all(&message, secret_pair);
    let message = replace_all(&message, query);
    let message = replace_all(&message, long_quoted);
    truncate(message)
}

fn truncate(mut message: String) -> String {
    if message.len() > STORED_LIMIT {
        let mut cut = STORED_LIMIT;
        while !message.is_char_boundary(cut) {
            cut -= 1;
        }
        message.truncate(cut);
    }
    message
}

type Matcher = fn(&str, usize) -> Option<(usize, String)>;

fn replace_all(text: &str, matcher: Matcher) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some((end, replacement)) = matcher(text, at) {
            out.push_str(&replacement);
            at = end;
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
    out
}

const fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

const fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

fn boundary(text: &str, at: usize) -> bool {
    let before = text[..at].chars().next_back().is_some_and(is_word);
    let after = text[at..].chars().next().is_some_and(is_word);
    before != after
}

const fn folds(c: char, lower: char) -> bool {
    c.to_ascii_lowercase() == lower
        || (lower == 'k' && c == '\u{212A}')
        || (lower == 's' && c == '\u{17F}')
}

fn word_at(text: &str, at: usize, word: &str) -> Option<usize> {
    let mut chars = text[at..].char_indices();
    for lower in word.chars() {
        chars.next().filter(|(_, c)| folds(*c, lower))?;
    }
    Some(chars.next().map_or(text.len(), |(offset, _)| at + offset))
}

fn run(text: &str, at: usize, accept: impl Fn(char) -> bool) -> usize {
    text[at..]
        .char_indices()
        .find(|(_, c)| !accept(*c))
        .map_or(text.len(), |(offset, _)| at + offset)
}

fn bearer(text: &str, at: usize) -> Option<(usize, String)> {
    if !boundary(text, at) {
        return None;
    }
    let word = word_at(text, at, "bearer")?;
    let spaces = run(text, word, is_space);
    let token = run(text, spaces, |c| {
        c.is_ascii_alphanumeric() || "._~+/=%!-".contains(c)
    });
    (spaces > word && token > spaces).then(|| (token, REDACTED.to_owned()))
}

fn secret_pair(text: &str, at: usize) -> Option<(usize, String)> {
    if !boundary(text, at) {
        return None;
    }
    let name_end = secret_name(text, at)?;
    let end = assignment(text, name_end)?;
    let matched = &text[at..end];
    if matched.to_ascii_lowercase().ends_with(REDACTED) {
        return Some((end, matched.to_owned()));
    }
    Some((end, format!("{}={REDACTED}", &text[at..name_end])))
}

fn secret_name(text: &str, at: usize) -> Option<usize> {
    let prefix_end = run(text, at, |c| is_word(c) || c == '.' || c == '-');
    let starts = text[at..prefix_end]
        .char_indices()
        .map(|(offset, _)| at + offset)
        .chain([prefix_end])
        .collect::<Vec<_>>();
    let ending = starts.iter().rev().find_map(|start| {
        SECRET_WORDS
            .iter()
            .filter_map(|word| word_at(text, *start, word))
            .find(|end| assignment(text, *end).is_some())
    });
    ending.or_else(|| api_key(text, at))
}

fn api_key(text: &str, at: usize) -> Option<usize> {
    let api = word_at(text, at, "api")?;
    let separated = text[api..]
        .chars()
        .next()
        .filter(|c| matches!(c, '-' | '_'))
        .and_then(|c| word_at(text, api + c.len_utf8(), "key"))
        .filter(|end| assignment(text, *end).is_some());
    separated.or_else(|| word_at(text, api, "key").filter(|end| assignment(text, *end).is_some()))
}

fn skip_quote(text: &str, at: usize) -> usize {
    text[at..]
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\''))
        .map_or(at, |c| at + c.len_utf8())
}

fn assignment(text: &str, at: usize) -> Option<usize> {
    let at = run(text, skip_quote(text, at), is_space);
    let sign = text[at..]
        .chars()
        .next()
        .filter(|c| matches!(c, ':' | '='))?;
    let at = skip_quote(text, run(text, at + sign.len_utf8(), is_space));
    secret_value(text, at)
}

fn secret_value(text: &str, at: usize) -> Option<usize> {
    let excluded = |c: char| is_space(c) || "\"',;)}".contains(c);
    if text[at..].starts_with('[') {
        let end = run(text, at + 1, |c| !excluded(c));
        if end > at + 1 {
            return Some(end);
        }
    }
    let end = run(text, at, |c| !excluded(c) && c != ']');
    (end > at).then_some(end)
}

fn query(text: &str, at: usize) -> Option<(usize, String)> {
    if !text[at..].starts_with('?') {
        return None;
    }
    let end = run(text, at + 1, |c| {
        !matches!(c, '?' | '"' | '\'') && !is_space(c)
    });
    text[at + 1..end]
        .contains('=')
        .then(|| (end, format!("?{REDACTED}")))
}

fn long_quoted(text: &str, at: usize) -> Option<(usize, String)> {
    let lead = if at == 0 && text.starts_with('"') {
        ""
    } else {
        let c = text[at..].chars().next()?;
        if !(is_space(c) || ":=,([".contains(c)) {
            return None;
        }
        &text[at..at + c.len_utf8()]
    };
    let open = at + lead.len();
    if !text[open..].starts_with('"') {
        return None;
    }
    let close = run(text, open + 1, |c| c != '"');
    let length = text[open + 1..close].chars().count();
    (close < text.len() && length >= 65).then(|| (close + 1, format!("{lead}\"{REDACTED}\"")))
}
