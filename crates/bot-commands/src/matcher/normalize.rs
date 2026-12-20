use std::sync::LazyLock;

use hololive_store::member::normalize;
use regex::Regex;

const SUFFIXES: [&str; 2] = ["짱", "쨩"];
const KEY_IGNORED: [char; 12] = [
    ' ', '-', '_', '.', '!', '☆', '・', '\u{2018}', '\u{2019}', '\'', 'ー', '—',
];

static NAME_WITH_ORG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?)[\t\n\x0C\r ]*\(([^)]+)\)[\t\n\x0C\r ]*$")
        .expect("name with org pattern compiles")
});

pub fn normalize_suffix(value: &str) -> String {
    let mut normalized = normalize(value);
    if let Some(suffix) = SUFFIXES
        .iter()
        .find(|suffix| normalized.ends_with(**suffix))
    {
        normalized.truncate(normalized.len() - suffix.len());
    }
    normalized
}

pub fn normalize_key(value: &str) -> String {
    let mut normalized = normalize(value);
    normalized.retain(|ch| !KEY_IGNORED.contains(&ch));
    normalized
}

pub fn parse_name_with_org(input: &str) -> (&str, Option<String>) {
    let Some(captures) = NAME_WITH_ORG.captures(input) else {
        return (input, None);
    };
    let name = captures.get(1).map_or("", |name| name.as_str().trim());
    let org = captures.get(2).map_or("", |org| org.as_str().trim());
    let org = if org.eq_ignore_ascii_case("Indie") {
        "Independents"
    } else {
        org
    };
    (name, (!org.is_empty()).then(|| org.to_owned()))
}
