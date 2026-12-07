use std::borrow::Cow;

use hololive_shared::rfc3339::Timestamp;

#[cfg(test)]
mod tests;

const NAMED: [(&str, &str); 21] = [
    ("MediumSpace;", "\u{205F}"),
    ("NewLine;", "\n"),
    ("NonBreakingSpace;", "\u{A0}"),
    ("QUOT;", "\""),
    ("Tab;", "\t"),
    ("ThickSpace;", "\u{205F}\u{200A}"),
    ("ThinSpace;", "\u{2009}"),
    ("VeryThinSpace;", "\u{200A}"),
    ("colon;", ":"),
    ("emsp;", "\u{2003}"),
    ("emsp13;", "\u{2004}"),
    ("emsp14;", "\u{2005}"),
    ("ensp;", "\u{2002}"),
    ("hairsp;", "\u{200A}"),
    ("nbsp;", "\u{A0}"),
    ("numsp;", "\u{2007}"),
    ("period;", "."),
    ("plus;", "+"),
    ("puncsp;", "\u{2008}"),
    ("quot;", "\""),
    ("thinsp;", "\u{2009}"),
];
const LEGACY: [(&str, &str); 3] = [("QUOT", "\""), ("nbsp", "\u{A0}"), ("quot", "\"")];
const LONGEST_LEGACY: usize = 6;
const WINDOWS_1252: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

enum Decoded {
    Text(&'static str),
    Char(char),
}

pub fn parse_published_at(value: &str) -> Option<Timestamp> {
    let unescaped = unescape(value);
    let cleaned = unescaped.trim().trim_matches('"');
    if cleaned.is_empty() {
        return None;
    }
    cleaned
        .parse::<Timestamp>()
        .ok()
        .or_else(|| Timestamp::parse_compact_zone(cleaned))
        .map(Timestamp::utc)
}

fn unescape(value: &str) -> Cow<'_, str> {
    if !value.contains('&') {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let reference = &rest[at..];
        let (decoded, used) = decode(reference);
        match decoded {
            Some(Decoded::Text(text)) => out.push_str(text),
            Some(Decoded::Char(character)) => out.push(character),
            None => out.push_str(&reference[..used]),
        }
        rest = &reference[used..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn decode(reference: &str) -> (Option<Decoded>, usize) {
    match reference.as_bytes().get(1) {
        None => (None, 1),
        Some(b'#') => numeric(reference.as_bytes()),
        Some(_) => named(reference),
    }
}

fn numeric(bytes: &[u8]) -> (Option<Decoded>, usize) {
    if bytes.len() <= 3 {
        return (None, 1);
    }
    let radix = if matches!(bytes[2], b'x' | b'X') {
        16
    } else {
        10
    };
    let mut index = if radix == 16 { 3 } else { 2 };
    let mut value = 0_i32;
    while index < bytes.len() {
        let byte = bytes[index];
        index += 1;
        if let Some(digit) = char::from(byte).to_digit(radix) {
            value = value
                .saturating_mul(radix.cast_signed())
                .saturating_add(digit.cast_signed());
            continue;
        }
        if byte != b';' {
            index -= 1;
        }
        break;
    }
    if index <= 3 {
        return (None, 1);
    }
    (Some(Decoded::Char(code_point(value))), index)
}

fn code_point(value: i32) -> char {
    if let Some(index) = value
        .checked_sub(0x80)
        .and_then(|offset| usize::try_from(offset).ok())
        && let Some(replacement) = WINDOWS_1252.get(index)
    {
        return *replacement;
    }
    u32::try_from(value)
        .ok()
        .filter(|value| *value != 0)
        .and_then(char::from_u32)
        .unwrap_or('\u{FFFD}')
}

fn named(reference: &str) -> (Option<Decoded>, usize) {
    let bytes = reference.as_bytes();
    let mut end = 1;
    while end < bytes.len() {
        let byte = bytes[end];
        end += 1;
        if byte.is_ascii_alphanumeric() {
            continue;
        }
        if byte != b';' {
            end -= 1;
        }
        break;
    }
    let name = &reference[1..end];
    if let Some(text) = lookup(NAMED.iter().chain(&LEGACY), name) {
        return (Some(Decoded::Text(text)), end);
    }
    let longest = name.len().saturating_sub(1).min(LONGEST_LEGACY);
    (2..=longest)
        .rev()
        .find_map(|length| {
            lookup(LEGACY.iter(), &name[..length])
                .map(|text| (Some(Decoded::Text(text)), 1 + length))
        })
        .unwrap_or((None, end))
}

fn lookup<'a>(
    mut table: impl Iterator<Item = &'a (&'static str, &'static str)>,
    name: &str,
) -> Option<&'static str> {
    table
        .find(|(entity, _)| *entity == name)
        .map(|(_, text)| *text)
}
