use crate::messaging::parsed::parsed;
use hololive_model::contracts::alarm::AlarmKind;

use super::{args::normalize, parsed::Parsed};
use crate::command::{AlarmSelection, AlarmTarget, Command};

pub(super) const CANONICAL: &str = "알람";
const CLEAR: &str = "초기화";
const ALIASES: [&str; 5] = ["알람", "알림", "알림설정", "알람설정", "alarm"];
const ADD: [&str; 4] = ["추가", "설정", "set", "add"];
const REMOVE: [&str; 5] = ["제거", "삭제", "remove", "del", "delete"];
const LIST: [&str; 3] = ["목록", "list", "show"];
const CLEAR_ALIASES: [&str; 3] = [CLEAR, "clear", "reset"];

const COMPACT: [(&str, &str); 18] = [
    ("알람설정", "설정"),
    ("알림설정", "설정"),
    ("알람추가", "추가"),
    ("알림추가", "추가"),
    ("알람목록", "목록"),
    ("알림목록", "목록"),
    ("알람리스트", "목록"),
    ("알림리스트", "목록"),
    ("알람제거", "제거"),
    ("알림제거", "제거"),
    ("알람삭제", "삭제"),
    ("알림삭제", "삭제"),
    ("알람초기화", CLEAR),
    ("알림초기화", CLEAR),
    ("알람리셋", CLEAR),
    ("알림리셋", CLEAR),
    ("알람해제", "제거"),
    ("알림해제", "제거"),
];

const SELECTIONS: [(&str, AlarmSelection); 9] = [
    ("방송", AlarmSelection::Kind(AlarmKind::Live)),
    ("라이브", AlarmSelection::Kind(AlarmKind::Live)),
    ("live", AlarmSelection::Kind(AlarmKind::Live)),
    ("커뮤니티", AlarmSelection::Kind(AlarmKind::Community)),
    ("community", AlarmSelection::Kind(AlarmKind::Community)),
    ("쇼츠", AlarmSelection::Kind(AlarmKind::Shorts)),
    ("shorts", AlarmSelection::Kind(AlarmKind::Shorts)),
    ("전체", AlarmSelection::All),
    ("all", AlarmSelection::All),
];

pub(super) fn expand_compact(command: &str) -> Option<&'static str> {
    COMPACT
        .iter()
        .find(|(compact, _)| *compact == command)
        .map(|&(_, sub_command)| sub_command)
}

pub(super) fn parse(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    ALIASES
        .contains(&command)
        .then(|| parsed(alarm_command(args), raw))
}

fn alarm_command(args: &[&str]) -> Command {
    let Some((sub_command, rest)) = args.split_first() else {
        return Command::AlarmList;
    };
    let sub_command = normalize(sub_command);
    let sub_command = sub_command.as_str();
    if ADD.contains(&sub_command) {
        Command::AlarmAdd(target(rest))
    } else if REMOVE.contains(&sub_command) {
        Command::AlarmRemove(target(rest))
    } else if LIST.contains(&sub_command) {
        Command::AlarmList
    } else if CLEAR_ALIASES.contains(&sub_command) {
        Command::AlarmClear
    } else {
        Command::AlarmInvalid
    }
}

fn target(args: &[&str]) -> AlarmTarget {
    let selection = args
        .split_last()
        .filter(|(_, member)| !member.is_empty())
        .and_then(|(last, member)| selection(last).map(|selection| (selection, member)));
    match selection {
        Some((selection, member)) => AlarmTarget {
            member: member.join(" "),
            selection: Some(selection),
        },
        None => AlarmTarget {
            member: args.join(" "),
            selection: None,
        },
    }
}

fn selection(token: &str) -> Option<AlarmSelection> {
    let token = normalize(token);
    SELECTIONS
        .iter()
        .find(|(keyword, _)| *keyword == token)
        .map(|&(_, selection)| selection)
}
