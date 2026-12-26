#[cfg(test)]
mod tests;

pub const KAKAO_SEE_MORE_PADDING: usize = 500;
const SEE_MORE_HEAD_MAX_LINES: usize = 4;
const ZERO_WIDTH_SPACE: &str = "\u{200b}";

pub const fn should_fold_items(display_count: usize) -> bool {
    display_count >= 2
}

pub fn fold_for_see_more(text: &str) -> String {
    let Some((head, rest)) = fold_parts(text) else {
        return text.to_owned();
    };
    let mut folded =
        String::with_capacity(text.len() + KAKAO_SEE_MORE_PADDING * ZERO_WIDTH_SPACE.len());
    folded.push_str(head);
    folded.push_str(&ZERO_WIDTH_SPACE.repeat(KAKAO_SEE_MORE_PADDING));
    folded.push('\n');
    folded.push_str(rest);
    folded
}

pub(crate) fn fold_parts(text: &str) -> Option<(&str, &str)> {
    if text.contains("\u{200b}\u{200b}") {
        return None;
    }
    cut_see_more_head(text).filter(|(_, rest)| !rest.trim().is_empty())
}

fn cut_see_more_head(text: &str) -> Option<(&str, &str)> {
    let (first_line, after_first) = text.split_once('\n')?;
    let mut head_len = first_line.len();
    let mut next = after_first;
    for _ in 0..SEE_MORE_HEAD_MAX_LINES {
        let (line, remaining) = match next.split_once('\n') {
            Some((line, remaining)) => (line, Some(remaining)),
            None => (next, None),
        };
        if line.trim().is_empty() {
            return Some((&text[..head_len], next));
        }
        let Some(remaining) = remaining else {
            break;
        };
        head_len += 1 + line.len();
        next = remaining;
    }
    Some((first_line, after_first))
}
