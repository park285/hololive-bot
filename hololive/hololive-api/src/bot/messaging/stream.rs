use super::{Parsed, join, normalize, parse_int, parsed};
use crate::bot::command::{Command, Schedule, Upcoming};

const LIVE: [&str; 4] = ["라이브", "live", "방송중", "생방송"];
const UPCOMING: [&str; 2] = ["예정", "upcoming"];
const ALL_TOKENS: [&str; 4] = ["전체", "전부", "모두", "all"];
const SCHEDULE: [&str; 4] = ["일정", "schedule", "멤버", "member"];
const SCHEDULE_MEMBER: [&str; 2] = ["멤버", "member"];
const SCHEDULE_POSTER: [&str; 1] = ["스케쥴"];
const DEFAULT_SCHEDULE_DAYS: i64 = 7;

pub(super) fn live(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    LIVE.contains(&command)
        .then(|| parsed(Command::Live { member: join(args) }, raw))
}

pub(super) fn upcoming(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    UPCOMING
        .contains(&command)
        .then(|| parsed(Command::Upcoming(upcoming_args(args)), raw))
}

fn upcoming_args(args: &[&str]) -> Upcoming {
    let mut params = Upcoming::default();
    let mut member = Vec::with_capacity(args.len());
    for token in args
        .iter()
        .map(|arg| arg.trim())
        .filter(|token| !token.is_empty())
    {
        if ALL_TOKENS.contains(&normalize(token).as_str()) {
            params.all = true;
            continue;
        }
        if params.limit == 0
            && let Some(limit) = parse_int(token).filter(|limit| *limit > 0)
        {
            params.limit = limit;
            continue;
        }
        member.push(token);
    }
    if params.all {
        params.limit = 0;
    }
    params.member = join(&member);
    params
}

pub(super) fn schedule(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    if !SCHEDULE.contains(&command) || (args.is_empty() && SCHEDULE_MEMBER.contains(&command)) {
        return None;
    }
    let mut params = if args.is_empty() {
        Schedule::default()
    } else {
        let (member, days) = match args.split_last() {
            Some((last, rest)) if !rest.is_empty() => {
                parse_int(last.strip_suffix('일').unwrap_or(last))
                    .map_or((args, DEFAULT_SCHEDULE_DAYS), |days| (rest, days))
            }
            _ => (args, DEFAULT_SCHEDULE_DAYS),
        };
        Schedule {
            member: join(member),
            days,
            raw_command: String::new(),
        }
    };
    command.clone_into(&mut params.raw_command);
    Some(parsed(Command::Schedule(params), raw))
}

pub(super) fn schedule_poster(command: &str, args: &[&str], raw: &str) -> Option<Parsed> {
    SCHEDULE_POSTER
        .contains(&command)
        .then(|| parsed(Command::SchedulePoster { member: join(args) }, raw))
}
