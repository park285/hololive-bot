use std::sync::LazyLock;

use icu_casemap::CaseMapperBorrowed;
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

const MAX_ERROR_VALUE_CHARS: usize = 120;

static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}]$").expect("word pattern compiles"));

pub fn is_word(c: char) -> bool {
    let mut buffer = [0; 4];
    WORD.is_match(c.encode_utf8(&mut buffer))
}

pub fn has_control(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

pub fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_ERROR_VALUE_CHARS) {
        Some((index, _)) => format!("{}…", &text[..index]),
        None => text.to_owned(),
    }
}

pub fn clip_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => text[..index].to_owned(),
        None => text.to_owned(),
    }
}

pub fn rune_count(text: &str) -> usize {
    text.chars().count()
}

pub fn nfkc(text: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(text)
        .into_owned()
}

pub fn fold(text: &str) -> String {
    CaseMapperBorrowed::new().fold_string(text).into_owned()
}

pub fn lower_char(c: char) -> char {
    if c == '\u{130}' {
        return 'i';
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

pub fn lower(text: &str) -> String {
    text.chars().map(lower_char).collect()
}

pub fn fields(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

pub fn drop_spaces(text: &str) -> String {
    fields(text).concat()
}

pub fn loose(text: &str) -> String {
    lower(
        &nfkc(text)
            .chars()
            .filter(|&c| is_word(c))
            .collect::<String>(),
    )
}
