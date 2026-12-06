use std::collections::HashSet;

const fn token_byte(byte: u8) -> bool {
    byte > 0x20
        && byte < 0x7f
        && !matches!(
            byte,
            b'(' | b')'
                | b'<'
                | b'>'
                | b'@'
                | b','
                | b';'
                | b':'
                | b'\\'
                | b'"'
                | b'/'
                | b'['
                | b']'
                | b'?'
                | b'='
        )
}

fn token(text: &str) -> (&str, &str) {
    let end = text
        .bytes()
        .position(|byte| !token_byte(byte))
        .unwrap_or(text.len());
    text.split_at(end)
}

fn quoted(text: &str) -> Option<&str> {
    let mut escaped = false;
    for (index, byte) in text.bytes().enumerate().skip(1) {
        match (escaped, byte) {
            (true, _) => escaped = false,
            (false, b'\\') => escaped = true,
            (false, b'"') => return Some(&text[index + 1..]),
            _ => {}
        }
    }
    None
}

fn parameter(text: &str) -> Option<(String, &str)> {
    let rest = text.trim_start().strip_prefix(';')?.trim_start();
    let (name, rest) = token(rest);
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let rest = if rest.starts_with('"') {
        quoted(rest)?
    } else {
        let (value, rest) = token(rest);
        if value.is_empty() {
            return None;
        }
        rest
    };
    Some((name.to_ascii_lowercase(), rest))
}

fn media_type(text: &str) -> Result<String, &'static str> {
    let (first, rest) = token(text);
    if first.is_empty() {
        return Err("mime: no media type");
    }
    if rest.is_empty() {
        return Ok(first.to_ascii_lowercase());
    }
    let Some(rest) = rest.strip_prefix('/') else {
        return Err("mime: expected slash after first token");
    };
    let (subtype, rest) = token(rest);
    if subtype.is_empty() {
        return Err("mime: expected token after slash");
    }
    if !rest.is_empty() {
        return Err("mime: unexpected content after media subtype");
    }
    Ok(format!("{first}/{subtype}").to_ascii_lowercase())
}

pub(super) fn parse(header: &str) -> Result<String, &'static str> {
    let (base, mut rest) = header
        .split_once(';')
        .map_or((header, ""), |(base, _)| (base, &header[base.len()..]));
    let media = media_type(base.trim())?;
    let mut names = HashSet::new();
    while !rest.trim().is_empty() {
        let Some((name, after)) = parameter(rest) else {
            if rest.trim() == ";" {
                break;
            }
            return Err("mime: invalid media parameter");
        };
        if !names.insert(name) {
            return Err("mime: duplicate parameter name");
        }
        rest = after;
    }
    Ok(media)
}
