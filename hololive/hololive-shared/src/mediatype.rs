#[cfg(test)]
mod tests;

const TOKEN_PUNCTUATION: &[u8] = b"!#$%&'*+-.^_`|~";

fn token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || TOKEN_PUNCTUATION.contains(&byte))
}

fn base_type(header: &str) -> &str {
    header
        .split_once(';')
        .map_or(header, |(base, _)| base)
        .trim()
}

#[must_use]
pub fn is_json(header: &str) -> bool {
    base_type(header).eq_ignore_ascii_case("application/json")
}

#[must_use]
pub fn essence(header: &str) -> Option<String> {
    let base = base_type(header);
    let (kind, subtype) = base.split_once('/')?;
    (token(kind) && token(subtype)).then(|| base.to_ascii_lowercase())
}
