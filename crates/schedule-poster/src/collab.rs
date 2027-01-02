use hololive_render_schedule::same_text;
use time::Duration;

use crate::check::starts_with_name;
use crate::text::nfkc;

pub const SAME_SLOT_WINDOW: Duration = Duration::minutes(5);
pub const CHANGE_POV_WINDOW: Duration = Duration::minutes(20);
pub const MAX_KOREAN_CAST: usize = 40;
pub const OTHERS_KO: &str = "그 외 참가자";

const FREE_CHAT_KEYWORDS: &[&str] = &[
    "free chat",
    "freechat",
    "free_chat",
    "フリーチャット",
    "フリチャ",
    "프리챗",
    "常設待機所",
    "雑談待機所",
    "フリースペース",
];

pub fn normalize_inline(text: &str) -> String {
    let normalized = nfkc(text);
    let cleaned: String = normalized
        .chars()
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn is_free_chat_text(topic_id: &str, title: &str) -> bool {
    if topic_id.eq_ignore_ascii_case("FreeChat") {
        return true;
    }
    let normalized = normalize_inline(title).to_lowercase();
    FREE_CHAT_KEYWORDS
        .iter()
        .any(|keyword| normalized.contains(keyword))
}

pub const fn topics_differ(left: &str, right: &str) -> bool {
    !left.is_empty() && !right.is_empty() && !left.eq_ignore_ascii_case(right)
}

pub fn shares_other_member(left: &[String], right: &[String], target_channel: &str) -> bool {
    left.iter()
        .any(|ch| ch != target_channel && right.contains(ch))
}

pub fn title_signals_multi_pov(title: &str) -> bool {
    let normalized = normalize_inline(title);
    if normalized.contains("視点") {
        return true;
    }
    let lower = normalized.to_ascii_lowercase();
    lower.match_indices("pov").any(|(start, _)| {
        let end = start + 3;
        let before_ok = !lower[..start].ends_with(|c: char| c.is_ascii_alphanumeric());
        let after_ok = !lower[end..].starts_with(|c: char| c.is_ascii_alphanumeric());
        before_ok && after_ok
    })
}

pub fn same_cast_name(left: &str, right: &str) -> bool {
    if same_text(left, right) {
        return true;
    }
    let left = normalize_inline(left).to_lowercase();
    let right = normalize_inline(right).to_lowercase();
    !left.is_empty()
        && !right.is_empty()
        && (left == right || starts_with_name(&left, &right) || starts_with_name(&right, &left))
}

pub fn cap_korean_cast(names: &mut Vec<String>) {
    if names.len() <= MAX_KOREAN_CAST {
        return;
    }
    names.retain(|item| item != OTHERS_KO);
    names.truncate(MAX_KOREAN_CAST - 1);
    names.push(OTHERS_KO.to_owned());
}

pub fn is_placeholder_title(title_ko: &str, source_text: &str) -> bool {
    let ko = title_ko.trim();
    if !ko.is_empty() {
        return matches!(
            ko,
            "콜라보"
                | "콜라보 방송"
                | "합방"
                | "방송"
                | "기획"
                | "기획 참가"
                | "기획 참여"
                | "내용 미정"
                | "방송 여부 미정"
                | "미정"
        ) || ko.chars().all(|c| matches!(c, '?' | '？'));
    }
    let src = normalize_inline(source_text).to_lowercase();
    !src.is_empty()
        && (matches!(
            src.as_str(),
            "コラボ"
                | "コラボ配信"
                | "コラボ参加"
                | "企画"
                | "企画参加"
                | "未定"
                | "内容未定"
                | "collab"
                | "tba"
                | "tbd"
        ) || src.chars().all(|c| matches!(c, '?' | '？')))
}
