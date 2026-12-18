use minijinja::{Environment, Error, ErrorKind};

#[cfg(test)]
mod tests;

use hololive_shared::kakaotext::ZERO_WIDTH_SPACE;
const ELLIPSIS: &str = "...";
const ELLIPSIS_MIN: usize = 3;
const TRUSTED_LINK_PREFIXES: [&str; 10] = [
    "https://short.holoshi.com/l/",
    "https://www.youtube.com/watch?",
    "https://youtube.com/watch?",
    "https://m.youtube.com/watch?",
    "https://www.youtube.com/live/",
    "https://youtube.com/live/",
    "https://youtu.be/",
    "https://www.twitch.tv/",
    "https://twitch.tv/",
    "https://chzzk.naver.com/live/",
];

pub(super) fn register(env: &mut Environment<'_>) {
    env.add_filter("displayline", displayline);
    env.add_filter("mdsafe", hololive_shared::kakaotext::markdown_literal);
    env.add_filter("mdescape", mdescape);
    env.add_filter("truncate", truncate);
    env.add_filter("trustedlink", trustedlink);
}

pub(super) fn displayline(value: &str) -> String {
    value
        .replace(ZERO_WIDTH_SPACE, "")
        .replace("\r\n", " ")
        .replace(['\r', '\n', '\t'], " ")
        .trim()
        .to_owned()
}

pub(super) fn mdescape(value: &str) -> String {
    kakaoformat::escape_markdown(value)
}

pub(super) fn truncate(value: &str, limit: i64) -> Result<String, Error> {
    let limit = usize::try_from(limit).map_err(|_| {
        Error::new(
            ErrorKind::InvalidOperation,
            "truncate length must not be negative",
        )
    })?;
    if value.len() <= limit || value.chars().nth(limit).is_none() {
        return Ok(value.to_owned());
    }
    let keep = if limit > ELLIPSIS_MIN {
        limit - ELLIPSIS_MIN
    } else {
        limit
    };
    let end = value
        .char_indices()
        .nth(keep)
        .map_or(value.len(), |(index, _)| index);
    let suffix = if limit > ELLIPSIS_MIN { ELLIPSIS } else { "" };
    Ok(format!("{}{suffix}", &value[..end]))
}

pub(super) fn trustedlink(value: &str) -> String {
    let unsafe_char = |ch: char| "\t\n\r()[]<>\\ |".contains(ch);
    let trusted = !value.is_empty()
        && !value.contains(unsafe_char)
        && TRUSTED_LINK_PREFIXES
            .iter()
            .any(|prefix| value.starts_with(prefix));
    if trusted {
        value.to_owned()
    } else {
        String::new()
    }
}
