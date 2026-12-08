#[cfg(test)]
mod tests;

const TOKEN_PUNCTUATION: &[u8] = b"!#$%&'*+-.^_`|~";

fn token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || TOKEN_PUNCTUATION.contains(&byte))
}

#[must_use]
pub fn essence(header: &str) -> Option<String> {
    let base = header.split(';').next().unwrap_or_default().trim();
    let (kind, subtype) = base.split_once('/')?;
    (token(kind) && token(subtype)).then(|| base.to_ascii_lowercase())
}
