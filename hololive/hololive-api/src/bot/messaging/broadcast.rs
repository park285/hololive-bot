use super::{Parsed, normalize, parse_positive, parsed, youtube};
use crate::bot::broadcasttype::Type;
use crate::bot::command::{BroadcastHistory, BroadcastTime, Command};

const MAX_DAYS: i64 = 365;
const HISTORY: [&str; 6] = [
    "방송이력",
    "방송기록",
    "종료방송",
    "이전방송",
    "history",
    "broadcast_history",
];
const TIME: [&str; 2] = ["방송시간", "broadcast_time"];
const THUMBNAIL: [&str; 8] = [
    "방송썸네일",
    "썸네일",
    "썸네일다운",
    "썸네일다운로드",
    "thumbnail",
    "thumbnail_download",
    "thumbnaildownload",
    "broadcast_thumbnail",
];
const THUMBNAIL_ACTIONS: [&str; 5] = ["썸네일", "thumbnail", "thumb", "다운로드", "download"];
const ALL_TOKENS: [&str; 4] = ["전체", "전부", "모두", "all"];
const RECENT: &str = "최근";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Type,
    Topic,
    Days,
    Limit,
    Member,
}

const FILTERS: [(&str, Filter); 19] = [
    ("type", Filter::Type),
    ("타입", Filter::Type),
    ("방송타입", Filter::Type),
    ("종류", Filter::Type),
    ("category", Filter::Type),
    ("카테고리", Filter::Type),
    ("분류", Filter::Type),
    ("topic", Filter::Topic),
    ("topic_id", Filter::Topic),
    ("토픽", Filter::Topic),
    ("days", Filter::Days),
    ("day", Filter::Days),
    ("일", Filter::Days),
    ("기간", Filter::Days),
    ("limit", Filter::Limit),
    ("개수", Filter::Limit),
    ("갯수", Filter::Limit),
    ("member", Filter::Member),
    ("멤버", Filter::Member),
];

pub(super) fn history(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    if THUMBNAIL.contains(&command) {
        return Some(thumbnail(args, raw));
    }
    if !HISTORY.contains(&command) {
        return None;
    }
    match args.split_first() {
        Some((action, rest)) if THUMBNAIL_ACTIONS.contains(&normalize(action).as_str()) => {
            Some(thumbnail(rest, raw))
        }
        _ => Some(parsed(Command::BroadcastHistory(history_args(args)), raw)),
    }
}

fn thumbnail(args: &[&str], raw: &str) -> Parsed {
    let video_id = args.first().map_or_else(String::new, |arg| {
        let value = arg.trim();
        youtube::video_id(value).unwrap_or_else(|| value.to_owned())
    });
    parsed(Command::BroadcastThumbnail { video_id }, raw)
}

pub(super) fn time(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    if !TIME.contains(&command) {
        return None;
    }
    let mut params = BroadcastTime::default();
    let mut member = Vec::with_capacity(args.len());
    for arg in args {
        match days_token(arg) {
            Some(days) => params.days = days,
            None => member.push(*arg),
        }
    }
    member.join(" ").trim().clone_into(&mut params.member);
    Some(parsed(Command::BroadcastTime(params), raw))
}

fn history_args(args: &[&str]) -> BroadcastHistory {
    let mut params = BroadcastHistory::default();
    let mut member = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        index += 1 + apply_arg(&mut params, &mut member, args, index);
    }
    if params.member.is_empty() {
        member.join(" ").trim().clone_into(&mut params.member);
    }
    params
}

fn apply_arg<'a>(
    params: &mut BroadcastHistory,
    member: &mut Vec<&'a str>,
    args: &[&'a str],
    index: usize,
) -> usize {
    let token = args[index].trim();
    if token.is_empty() {
        return 0;
    }
    let normalized = normalize(token);
    if normalized == RECENT {
        return 0;
    }
    if ALL_TOKENS.contains(&normalized.as_str()) {
        params.days = MAX_DAYS;
        return 0;
    }
    let rest = &args[index + 1..];
    if let Some((filter, value)) = split_filter(token) {
        return apply_filter_arg(params, filter, value, rest);
    }
    if !apply_value(params, token, &normalized, rest) {
        member.push(token);
    }
    0
}

fn apply_filter_arg(
    params: &mut BroadcastHistory,
    filter: Filter,
    value: &str,
    rest: &[&str],
) -> usize {
    let (value, consumed) = if value.is_empty() {
        if filter == Filter::Member {
            member_value(rest)
        } else {
            single_value(rest)
        }
    } else if filter == Filter::Member {
        let (tail, consumed) = member_value(rest);
        if tail.is_empty() {
            (value.to_owned(), consumed)
        } else {
            (format!("{value} {tail}"), consumed)
        }
    } else {
        (value.to_owned(), 0)
    };
    apply_filter(params, filter, value.trim());
    consumed
}

fn apply_value(
    params: &mut BroadcastHistory,
    token: &str,
    normalized: &str,
    rest: &[&str],
) -> bool {
    if let Some(days) = days_token(token) {
        params.days = days;
    } else if let Some(value) = parse_positive(token) {
        if params.days != 0 || contains_days(rest) {
            params.limit = value;
        } else {
            params.days = value;
        }
    } else if Type::is_alias(normalized) {
        token.clone_into(&mut params.broadcast_type);
    } else {
        return false;
    }
    true
}

fn contains_days(args: &[&str]) -> bool {
    args.iter().any(|arg| {
        days_token(arg).is_some() || matches!(split_filter(arg), Some((Filter::Days, _)))
    })
}

fn split_filter(token: &str) -> Option<(Filter, &str)> {
    let (key, value) = token.split_once(':').or_else(|| token.split_once('='))?;
    let key = normalize(key);
    FILTERS
        .iter()
        .find(|(alias, _)| *alias == key)
        .map(|&(_, filter)| (filter, value.trim()))
}

fn single_value(args: &[&str]) -> (String, usize) {
    args.iter()
        .enumerate()
        .find(|(_, arg)| !arg.trim().is_empty())
        .map_or((String::new(), args.len()), |(index, arg)| {
            (arg.trim().to_owned(), index + 1)
        })
}

fn member_value(args: &[&str]) -> (String, usize) {
    let mut values = Vec::with_capacity(args.len());
    let mut consumed = 0;
    for arg in args {
        let value = arg.trim();
        if !value.is_empty() {
            if is_option_boundary(value) {
                break;
            }
            values.push(value);
        }
        consumed += 1;
    }
    (values.join(" "), consumed)
}

fn is_option_boundary(token: &str) -> bool {
    let normalized = normalize(token);
    normalized == RECENT
        || ALL_TOKENS.contains(&normalized.as_str())
        || Type::is_alias(&normalized)
        || split_filter(token).is_some()
        || days_token(token).is_some()
        || parse_positive(token).is_some()
}

fn apply_filter(params: &mut BroadcastHistory, filter: Filter, value: &str) {
    if value.is_empty() {
        return;
    }
    match filter {
        Filter::Type => value.clone_into(&mut params.broadcast_type),
        Filter::Topic => value.clone_into(&mut params.topic),
        Filter::Member => value.clone_into(&mut params.member),
        Filter::Days => {
            if let Some(days) = days(value) {
                params.days = days;
            }
        }
        Filter::Limit => {
            if let Some(limit) = parse_positive(value) {
                params.limit = limit;
            }
        }
    }
}

fn days(token: &str) -> Option<i64> {
    let lowered = token.trim().to_lowercase();
    let stripped = lowered.strip_suffix("days").unwrap_or(&lowered);
    let stripped = stripped.strip_suffix("day").unwrap_or(stripped);
    let stripped = stripped.strip_suffix("일").unwrap_or(stripped);
    parse_positive(stripped)
}

fn days_token(token: &str) -> Option<i64> {
    let lowered = token.trim().to_lowercase();
    ["days", "day", "일"]
        .iter()
        .any(|suffix| lowered.ends_with(suffix))
        .then(|| days(&lowered))
        .flatten()
}
