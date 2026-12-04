use std::collections::BTreeMap;

const JSON: &str = "application/json";

fn tspecial(character: char) -> bool {
    "()<>@,;:\\\"/[]?=".contains(character)
}

fn token_char(character: char) -> bool {
    ('\u{21}'..'\u{7f}').contains(&character) && !tspecial(character)
}

fn token(text: &str) -> (&str, &str) {
    let end = text
        .find(|character| !token_char(character))
        .unwrap_or(text.len());
    text.split_at(end)
}

fn media_type(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    let (kind, rest) = token(&lower);
    if kind.is_empty() {
        return None;
    }
    if rest.is_empty() {
        return Some(lower.clone());
    }
    let (subtype, rest) = token(rest.strip_prefix('/')?);
    (!subtype.is_empty() && rest.is_empty()).then(|| lower.clone())
}

fn quoted(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut characters = text.char_indices().skip(1);
    while let Some((index, character)) = characters.next() {
        match character {
            '"' => return Some((value, &text[index + 1..])),
            '\\' if text[index + 1..].starts_with(tspecial) => {
                value.extend(characters.next().map(|(_, escaped)| escaped));
            }
            '\r' | '\n' => return None,
            other => value.push(other),
        }
    }
    None
}

fn value(text: &str) -> Option<(String, &str)> {
    if text.starts_with('"') {
        return quoted(text);
    }
    let (value, rest) = token(text);
    (!value.is_empty()).then(|| (value.to_owned(), rest))
}

struct Parameter<'a> {
    key: String,
    value: String,
    rest: &'a str,
}

fn parameter(text: &str) -> Option<Parameter<'_>> {
    let rest = text.trim_start().strip_prefix(';')?.trim_start();
    let (key, rest) = token(rest);
    if key.is_empty() {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let (value, rest) = value(rest)?;
    Some(Parameter {
        key: key.to_lowercase(),
        value,
        rest,
    })
}

fn parameters_valid(mut text: &str) -> bool {
    let mut seen = BTreeMap::new();
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return true;
        }
        let Some(Parameter { key, value, rest }) = parameter(text) else {
            return text.trim() == ";";
        };
        if seen.get(&key).is_some_and(|previous| *previous != value) {
            return false;
        }
        seen.insert(key, value);
        text = rest;
    }
}

pub(super) fn allowed_json(header: &str) -> bool {
    let (base, parameters) = header
        .find(';')
        .map_or((header, ""), |at| header.split_at(at));
    media_type(base).is_some_and(|media| media == JSON) && parameters_valid(parameters)
}
