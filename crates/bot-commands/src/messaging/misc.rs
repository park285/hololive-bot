use crate::messaging::parsed::parsed;
use std::sync::LazyLock;

use hololive_model::contracts::alarm::GradeRegion;
use regex::Regex;

use super::{
    args::{join, normalize, parse_int},
    parsed::Parsed,
};
use crate::command::{Calendar, Command, EventGrade};

const EVENT_GRADE: &str = "이벤트등급";
const MAX_SCORE_BYTES: usize = 25;
const HELP: [&str; 5] = ["도움말", "도움", "help", "명령어", "commands"];
const MEMBER_INFO: [&str; 6] = ["멤버", "member", "프로필", "profile", "정보", "info"];
const CALENDAR: [&str; 3] = ["달력", "기념일", "calendar"];

static EVENT_SCORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([0-9]+|[0-9]{1,3}(,[0-9]{3})+)$").expect("event score pattern compiles")
});

pub(super) fn event_grade(command: &str, args: &[&str], _: &str) -> Option<Parsed> {
    (command == EVENT_GRADE).then(|| parsed(Command::EventGrade(grade(args)), ""))
}

fn grade(args: &[&str]) -> Option<EventGrade> {
    let (score, region) = match args {
        [score] => (*score, None),
        [score, region] => (*score, Some(*region)),
        _ => return None,
    };
    if score.len() > MAX_SCORE_BYTES || !EVENT_SCORE.is_match(score) {
        return None;
    }
    let score = parse_int(&score.replace(',', "")).filter(|score| *score > 0)?;
    let region = region.map_or(Some(GradeRegion::Jp), region_code)?;
    Some(EventGrade { score, region })
}

fn region_code(raw: &str) -> Option<GradeRegion> {
    match raw.to_lowercase().as_str() {
        "jp" | "일본" => Some(GradeRegion::Jp),
        "us" | "미국" => Some(GradeRegion::Us),
        "global" | "as" | "글로벌" | "아시아" => Some(GradeRegion::As),
        _ => None,
    }
}

pub(super) fn help(command: &str, _: &[&str], raw: &str) -> Option<Parsed> {
    HELP.contains(&command).then(|| parsed(Command::Help, raw))
}

pub(super) fn member_info(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    MEMBER_INFO
        .contains(&command)
        .then(|| parsed(Command::MemberInfo { query: join(args) }, raw))
}

pub(super) fn calendar(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    CALENDAR
        .contains(&command)
        .then(|| parsed(Command::Calendar(calendar_args(args)), raw))
}

fn calendar_args(args: &[&str]) -> Calendar {
    let Some(arg) = args.first().map(|arg| normalize(arg)) else {
        return Calendar::default();
    };
    Calendar {
        month: parse_int(&arg)
            .filter(|month| (1..=12).contains(month))
            .and_then(|month| u8::try_from(month).ok()),
        month_offset: match arg.as_str() {
            "다음달" => 1,
            "저번달" => -1,
            _ => 0,
        },
    }
}
