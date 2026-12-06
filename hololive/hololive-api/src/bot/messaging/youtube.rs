use crate::bot::weburl::{self, Url};

const VIDEO_ID_LEN: usize = 11;
const PATH_KINDS: [&str; 4] = ["shorts", "live", "embed", "v"];
const YOUTUBE_HOSTS: [&str; 3] = ["youtube.com", "m.youtube.com", "music.youtube.com"];
const SHORT_HOST: &str = "youtu.be";

pub(super) fn video_id(raw: &str) -> Option<String> {
    let url = weburl::parse(raw)?;
    let host = url.hostname().to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if YOUTUBE_HOSTS.contains(&host) {
        return youtube_path(&url);
    }
    if host == SHORT_HOST {
        return clean(url.path().trim_matches('/').split('/').next()?);
    }
    None
}

fn youtube_path(url: &Url<'_>) -> Option<String> {
    let path = url.path();
    let path = path.trim_matches('/');
    if path == "watch" {
        return clean(&weburl::query_value(url.query.unwrap_or_default(), "v").unwrap_or_default());
    }
    let mut parts = path.split('/');
    let kind = parts.next()?;
    let id = parts.next()?;
    PATH_KINDS.contains(&kind).then(|| clean(id)).flatten()
}

fn clean(raw: &str) -> Option<String> {
    let id = raw.trim();
    (id.len() == VIDEO_ID_LEN
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
    .then(|| id.to_owned())
}
