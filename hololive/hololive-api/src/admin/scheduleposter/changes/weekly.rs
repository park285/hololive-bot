use std::collections::HashMap;

use hololive_render::schedulecard::same_text;
use hololive_shared::failure::Failure;
use hololive_shared::member::{Member, Roster};
use hololive_shared::sha256::sha256;

use super::super::config::Target;
use super::super::dates::jst_clock;
use super::super::extracted::MatchItem;
use super::super::service::Shared;
use super::super::text::{nfkc, rune_count};
use super::Case;
use super::items::{Judged, clock_stamp, judge_candidates};
use crate::scheduleposter::{
    Change, Korean, MAX_POST_CHARS, PublishedSchedule, Row, RowStatus, Slot, WEEKLY_POST_HEAD,
    WEEKLY_POST_MIN, Week, WeeklyPost, apply_changes, weekly_source_url,
};

pub(super) type Invitations = HashMap<String, Vec<WeeklyPost>>;

struct Participants<'a> {
    owner: &'a Member,
    roster: &'a Roster,
    channels: Vec<&'a str>,
    host: Option<&'a str>,
}

fn participant(name: &str) -> &str {
    let name = name.trim().trim_prefix('@');
    let name = [" (게스트)", " (호스트)", " (진행자)"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    name.trim_suffix(" 선배")
}

impl<'a> Participants<'a> {
    fn printed_mentions(roster: &'a Roster, row: &Row) -> Vec<&'a str> {
        if !row.with_ko.is_empty()
            || !row.place_ko.is_empty()
            || !row.note_ko.trim().is_empty()
            || !row.badges.iter().any(|badge| badge == "コラボ")
        {
            return Vec::new();
        }
        nfkc(&row.source_text)
            .split_whitespace()
            .rev()
            .map_while(|word| roster.resolve(word.strip_prefix('@')?))
            .collect()
    }

    fn read(owner: &'a Member, roster: &'a Roster, row: &Row) -> Self {
        let host = row
            .place_ko
            .trim()
            .strip_suffix(" 채널")
            .and_then(|name| roster.resolve(participant(name)));
        let mut channels = vec![owner.channel_id.as_str()];
        let mentions = row
            .with_ko
            .iter()
            .filter_map(|name| roster.resolve(participant(name)));
        for channel in mentions
            .chain(host)
            .chain(Self::printed_mentions(roster, row))
        {
            if !channels.contains(&channel) {
                channels.push(channel);
            }
        }
        Self {
            owner,
            roster,
            channels,
            host,
        }
    }

    fn for_channel(&self, channel: &str, row: &Row) -> Korean {
        let with_ko = self
            .channels
            .iter()
            .filter(|&&id| id != channel)
            .filter_map(|id| self.roster.find(id))
            .map(|member| member.display_name().to_owned())
            .collect();
        let place_ko = if self.host == Some(channel) {
            String::new()
        } else {
            row.place_ko.clone()
        };
        Korean {
            title_ko: row.title_ko.clone(),
            with_ko,
            place_ko,
            tags_ko: row.tags_ko.clone(),
            note_ko: String::new(),
        }
    }

    fn invitation(&self, channel: &str, source: &Source<'_>, row: &Row) -> Option<WeeklyPost> {
        let starts_at = row.jst_start()?;
        let korean = self.for_channel(channel, row);
        let time = jst_clock(starts_at);
        let mut channels = self.channels.clone();
        channels.sort_unstable();
        let key = format!("weekly_collab:{}:{time}", channels.join(","));
        let digest = sha256(key.as_bytes());
        let id =
            WEEKLY_POST_MIN + (u64::from_be_bytes(*digest.first_chunk::<8>()?) >> 4).cast_signed();
        let text = [
            korean.title_ko.clone(),
            format!("함께 {}", korean.with_ko.join(", ")),
            korean.place_ko.clone(),
            korean.tags_ko.join(", "),
        ]
        .into_iter()
        .filter(|field| !field.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
        let body = format!(
            "{WEEKLY_POST_HEAD}{}\n{} · {time} JST\n{text}",
            source.url,
            self.owner.display_name(),
        );
        if rune_count(&body) > MAX_POST_CHARS || korean.with_ko.len() > 40 {
            return None;
        }
        Some(WeeklyPost {
            id,
            body,
            text,
            starts_at,
            korean,
        })
    }
}

struct Source<'a> {
    url: &'a str,
    ready: bool,
}

impl Source<'_> {
    fn distribute(
        &self,
        (row, cast): (&Row, &Participants<'_>),
        channels: &HashMap<&str, Week>,
        invitations: &mut Invitations,
    ) {
        for &channel in cast.channels.iter().skip(1) {
            let Some(week) = channels.get(channel) else {
                continue;
            };
            let Some(post) = cast.invitation(channel, self, row) else {
                continue;
            };
            if !(week.start()..=week.end()).contains(&post.starts_at.date()) {
                continue;
            }
            if !self.ready {
                invitations.remove(channel);
            } else if let Some(posts) = invitations.get_mut(channel) {
                posts.push(post);
            }
        }
    }
}

fn source_rows(schedule: &PublishedSchedule) -> Vec<Row> {
    let changes: Vec<_> = schedule
        .changes
        .iter()
        .filter(|change| change.post_id < WEEKLY_POST_MIN)
        .cloned()
        .collect();
    apply_changes(&schedule.rows, &changes)
        .into_iter()
        .filter(|slot| slot.added_post_id == 0)
        .map(|slot| slot.row)
        .filter(|row| {
            row.status == RowStatus::Planned
                && !row.start.is_empty()
                && row.doubt_ko.is_empty()
                && row.source_zone.is_empty()
                && (schedule.week.start()..=schedule.week.end()).contains(&row.day)
        })
        .collect()
}

struct Collaboration<'a> {
    schedule: &'a PublishedSchedule,
    casts: Vec<(Row, Participants<'a>)>,
}

fn collaborations<'a>(
    roster: &'a Roster,
    schedules: &'a [(&Target, PublishedSchedule)],
) -> Vec<Collaboration<'a>> {
    let mut sources = Vec::new();
    for (target, schedule) in schedules {
        let Some(owner) = roster.find(&target.channel_id) else {
            continue;
        };
        let casts: Vec<_> = source_rows(schedule)
            .into_iter()
            .filter_map(|row| {
                let cast = Participants::read(owner, roster, &row);
                (cast.channels.len() > 1).then_some((row, cast))
            })
            .collect();
        if !casts.is_empty() {
            sources.push(Collaboration { schedule, casts });
        }
    }
    sources
}

impl Shared {
    pub(super) async fn weekly_invitations(
        &self,
        schedules: &[(&Target, PublishedSchedule)],
        ready: impl Fn(&PublishedSchedule) -> bool,
    ) -> Result<Invitations, Failure> {
        let mut invitations: Invitations = schedules
            .iter()
            .filter(|(_, schedule)| ready(schedule))
            .map(|(target, _)| (target.channel_id.clone(), Vec::new()))
            .collect();
        if schedules.len() < 2 || invitations.is_empty() {
            return Ok(invitations);
        }
        let roster = self
            .roster()
            .map_err(|error| Failure::wrap("load members for weekly collabs", error))?;
        let channels = published_weeks(schedules);
        let sources = collaborations(&roster, schedules);
        let ids: Vec<_> = sources
            .iter()
            .map(|source| source.schedule.poster_id)
            .collect();
        let posters = self
            .store
            .weekly_sources(&ids)
            .await
            .map_err(|error| Failure::wrap("load weekly collab sources", error))?;
        for Collaboration { schedule, casts } in sources {
            let (extracted_at, url) = posters.get(&schedule.poster_id).ok_or_else(|| {
                Failure::wrap(
                    "load weekly collab source",
                    crate::scheduleposter::Error::NotFound,
                )
            })?;
            if !weekly_source_url(url) {
                continue;
            }
            let source = Source {
                url,
                ready: *extracted_at == Some(schedule.extracted_at) && ready(schedule),
            };
            for (row, cast) in casts {
                source.distribute((&row, &cast), &channels, &mut invitations);
            }
        }
        for posts in invitations.values_mut() {
            reconcile(posts);
        }
        Ok(invitations)
    }
}

fn published_weeks<'a>(schedules: &[(&'a Target, PublishedSchedule)]) -> HashMap<&'a str, Week> {
    schedules
        .iter()
        .map(|(target, schedule)| (target.channel_id.as_str(), schedule.week))
        .collect()
}

fn reconcile(posts: &mut Vec<WeeklyPost>) {
    posts.sort_by(|a, b| {
        a.starts_at
            .cmp(&b.starts_at)
            .then_with(|| b.korean.with_ko.len().cmp(&a.korean.with_ko.len()))
            .then_with(|| {
                a.korean
                    .place_ko
                    .is_empty()
                    .cmp(&b.korean.place_ko.is_empty())
            })
            .then_with(|| a.body.cmp(&b.body))
    });
    let mut remaining = std::mem::take(posts).into_iter().peekable();
    while let Some(first) = remaining.next() {
        let mut conflict = false;
        while let Some(other) = remaining.next_if(|post| post.starts_at == first.starts_at) {
            conflict |= !same_text(&first.korean.title_ko, &other.korean.title_ko)
                || other
                    .korean
                    .with_ko
                    .iter()
                    .any(|name| !first.korean.with_ko.contains(name))
                || (!other.korean.place_ko.is_empty()
                    && other.korean.place_ko != first.korean.place_ko);
        }
        if !conflict {
            posts.push(first);
        }
    }
}

pub(super) fn is_invitation(post: &crate::scheduleposter::Post) -> bool {
    post.id >= WEEKLY_POST_MIN && post.body.starts_with(WEEKLY_POST_HEAD)
}

fn placeholder(row: &Row) -> bool {
    matches!(
        row.title_ko.trim(),
        "콜라보" | "콜라보 방송" | "방송" | "내용 미정" | "방송 여부 미정" | "미정"
    ) || row.title_ko.trim().chars().all(|c| matches!(c, '?' | '？'))
}

fn compatible(row: &Row, incoming: &Korean) -> bool {
    let title = placeholder(row) || same_text(&row.title_ko, &incoming.title_ko);
    let venue = row.place_ko.is_empty()
        || incoming.place_ko.is_empty()
        || same_text(&row.place_ko, &incoming.place_ko);
    title
        && venue
        && row
            .with_ko
            .iter()
            .all(|name| incoming.with_ko.contains(name))
}

fn recipient(slots: &[Slot], item: &WeeklyPost) -> Result<Option<i64>, ()> {
    let time = jst_clock(item.starts_at);
    let day = item.starts_at.date();
    let mut timed = None;
    let mut uncertain = Vec::new();
    for slot in slots {
        let row = &slot.row;
        let same = !row.start.is_empty() && clock_stamp(row.day, &row.start) == time;
        let former = slot
            .orig_day
            .is_some_and(|date| clock_stamp(date, &slot.orig_start) == time);
        if former && !same {
            return Err(());
        }
        if !same && row.day != day {
            continue;
        }
        if row.status == RowStatus::Off
            || (row.status == RowStatus::Cancelled && (same || row.start.is_empty()))
        {
            return Err(());
        }
        if same {
            if !compatible(row, &item.korean) || !slot.steps.is_empty() || row.edited_at.is_some() {
                return Err(());
            }
            if timed.replace(i64::from(slot.number)).is_some() {
                return Err(());
            }
            continue;
        }
        if !row.start.is_empty() && same_text(&row.title_ko, &item.korean.title_ko) {
            return Err(());
        }
        if row.start.is_empty() && compatible(row, &item.korean) {
            uncertain.push(slot);
        }
    }
    match (timed, uncertain.as_slice()) {
        (Some(number), _) => Ok(Some(number)),
        (None, []) => Ok(None),
        (None, [slot]) if slot.steps.is_empty() && slot.row.edited_at.is_none() => {
            Ok(Some(i64::from(slot.number)))
        }
        _ => Err(()),
    }
}

pub(super) fn match_changes(
    case: &Case<'_>,
    prior: &[Change],
    invitation: &WeeklyPost,
) -> Vec<Change> {
    let schedule = case.schedule;
    let slots = apply_changes(&schedule.rows, prior);
    let Ok(row) = recipient(&slots, invitation) else {
        return Vec::new();
    };
    let time = jst_clock(invitation.starts_at);
    let incoming = &invitation.korean;
    let item = MatchItem {
        row,
        date: invitation.starts_at.date().to_string(),
        start: Some(format!(
            "{:02}:{:02}",
            invitation.starts_at.hour(),
            invitation.starts_at.minute()
        )),
        status: RowStatus::Planned.as_str().to_owned(),
        text: invitation.text.clone(),
        evidence: time,
        ..MatchItem::default()
    };
    let input = Judged {
        post: case.post,
        week: (schedule.week.start(), schedule.week.end()),
        rows: &schedule.rows,
        prior,
    };
    let (mut changes, _) = judge_candidates(&input, &[item]);
    for change in changes.iter_mut().filter(|change| change.kind.applied()) {
        change.title_ko.clone_from(&incoming.title_ko);
        change.with_ko.clone_from(&incoming.with_ko);
        change.place_ko.clone_from(&incoming.place_ko);
        change.tags_ko.clone_from(&incoming.tags_ko);
        if let Some(slot) = slots.iter().find(|slot| change.targets(slot)) {
            change.note_ko.clone_from(&slot.row.note_ko);
            if change.place_ko.is_empty() {
                change.place_ko.clone_from(&slot.row.place_ko);
            }
            if !slot.row.tags_ko.is_empty() {
                change.tags_ko.clone_from(&slot.row.tags_ko);
            }
        }
    }
    changes
}
