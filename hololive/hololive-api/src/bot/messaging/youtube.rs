use percent_encoding::percent_decode_str;
use reqwest::Url;

const VIDEO_ID_LEN: usize = 11;
const PATH_KINDS: [&str; 4] = ["shorts", "live", "embed", "v"];
const YOUTUBE_HOSTS: [&str; 3] = ["youtube.com", "m.youtube.com", "music.youtube.com"];
const SHORT_HOST: &str = "youtu.be";

pub(super) fn video_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let mut segments = url.path_segments()?.filter(|segment| !segment.is_empty());
    if host == SHORT_HOST {
        return segment(segments.next()?);
    }
    if !YOUTUBE_HOSTS.contains(&host) {
        return None;
    }
    match segments.next()? {
        "watch" => url
            .query_pairs()
            .find(|(name, _)| name == "v")
            .and_then(|(_, id)| clean(&id)),
        kind if PATH_KINDS.contains(&kind) => segment(segments.next()?),
        _ => None,
    }
}

fn segment(raw: &str) -> Option<String> {
    clean(&percent_decode_str(raw).decode_utf8().ok()?)
}

fn clean(raw: &str) -> Option<String> {
    let id = raw.trim();
    (id.len() == VIDEO_ID_LEN
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
    .then(|| id.to_owned())
}
