#[cfg(test)]
mod tests;

pub const PATH: &str = "/streams";
pub const VIDEO_PARAM: &str = "v";
pub const MAX_VIDEOS: usize = 10;
const VIDEO_ID_LEN: usize = 11;

pub fn is_video_id(id: &str) -> bool {
    id.len() == VIDEO_ID_LEN
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub fn path<'a>(video_ids: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut path = PATH.to_owned();
    let mut count = 0;
    for id in video_ids {
        if count == MAX_VIDEOS || !is_video_id(id) {
            return None;
        }
        path.push(if count == 0 { '?' } else { '&' });
        path.push_str(VIDEO_PARAM);
        path.push('=');
        path.push_str(id);
        count += 1;
    }
    (count > 0).then_some(path)
}

pub fn video_ids(query: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let values = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| *key == VIDEO_PARAM);
    for (_, id) in values {
        if !is_video_id(id) {
            return None;
        }
        if out.iter().any(|seen| seen == id) {
            continue;
        }
        if out.len() == MAX_VIDEOS {
            return None;
        }
        out.push(id.to_owned());
    }
    (!out.is_empty()).then_some(out)
}
