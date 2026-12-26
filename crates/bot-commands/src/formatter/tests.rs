use std::collections::HashMap;

use hololive_db::postgres::Querier;
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_store::member::{CalendarEntry, Member};
use hololive_store::template::Format;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, OffsetDateTime};

use super::*;
use crate::broadcasttype::Type;
use crate::livequery::{Item, Snapshot, Status};
use crate::messaging::ErrorKey;

const ROLE: &str = "hololive_runtime";

#[derive(Deserialize)]
struct Fixture {
    now: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    call: String,
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    no_fold: bool,
    #[serde(default)]
    drop: Vec<String>,
    args: Value,
    plain: Value,
    richtext: Value,
}

#[derive(Deserialize)]
struct MemberArgs {
    id: i32,
    channel_id: String,
    name: String,
    name_ja: String,
    name_ko: String,
    short_korean_name: String,
    org: String,
    official_url: String,
    units: Vec<String>,
    is_graduated: bool,
    birthday: String,
    debut_date: String,
}

fn date(text: &str) -> Option<Date> {
    let format = time::macros::format_description!("[year]-[month]-[day]");
    (!text.is_empty()).then(|| Date::parse(text, format).expect("fixture date"))
}

impl MemberArgs {
    fn member(self) -> Member {
        Member {
            id: self.id,
            channel_id: self.channel_id,
            name: self.name,
            name_ja: self.name_ja,
            name_ko: self.name_ko,
            short_korean_name: self.short_korean_name,
            org: self.org,
            official_url: self.official_url,
            units: self.units,
            is_graduated: self.is_graduated,
            birthday: date(&self.birthday),
            debut_date: date(&self.debut_date),
            ..Member::default()
        }
    }
}

#[derive(Deserialize)]
struct StreamArgs {
    id: String,
    channel_id: String,
    channel_name: String,
    title: String,
    link: String,
    org: String,
    live: bool,
    scheduled_s: Option<i64>,
    actual_s: Option<i64>,
    collab: Vec<String>,
}

#[derive(Deserialize)]
struct EntryArgs {
    video_id: String,
    member_name: String,
    #[serde(rename = "type")]
    broadcast_type: String,
    type_label: String,
    topic_id: String,
    title: String,
    time_label: String,
    url: String,
    started_s: Option<i64>,
    ended_s: Option<i64>,
    time_s: Option<i64>,
    has_thumbnail: bool,
    archive_unavailable: bool,
}

#[derive(Clone, Copy)]
struct Clock(OffsetDateTime);

impl Clock {
    fn at(self, seconds: i64) -> OffsetDateTime {
        self.0 + Duration::seconds(seconds)
    }

    fn maybe(self, offset: Option<i64>) -> Option<OffsetDateTime> {
        Some(self.at(offset?))
    }

    fn stream(self, args: StreamArgs) -> Stream {
        Stream {
            id: args.id,
            channel_id: args.channel_id,
            channel_name: args.channel_name,
            title: args.title,
            link: args.link,
            is_live: args.live,
            start_scheduled: self.maybe(args.scheduled_s),
            start_actual: self.maybe(args.actual_s),
            org: args.org,
            collabo_talent_names: args.collab,
        }
    }

    fn streams(self, args: Vec<StreamArgs>) -> Vec<Stream> {
        args.into_iter().map(|args| self.stream(args)).collect()
    }

    fn entries(self, args: Vec<EntryArgs>) -> Vec<BroadcastHistoryEntry> {
        args.into_iter()
            .map(|args| BroadcastHistoryEntry {
                video_id: args.video_id,
                member_name: args.member_name,
                broadcast_type: Type::from_code(&args.broadcast_type),
                type_label: args.type_label,
                topic_id: args.topic_id,
                title: args.title,
                started_at: self.maybe(args.started_s),
                ended_at: self.maybe(args.ended_s),
                time: self.maybe(args.time_s),
                time_label: args.time_label,
                url: args.url,
                has_thumbnail: args.has_thumbnail,
                archive_unavailable: args.archive_unavailable,
            })
            .collect()
    }
}

fn args<T: DeserializeOwned>(case: &Case) -> T {
    serde_json::from_value(case.args.clone())
        .unwrap_or_else(|error| panic!("{}: {error}", case.name))
}

#[derive(Deserialize)]
struct Flagged {
    member_name: String,
    #[serde(default)]
    flag: bool,
    #[serde(default)]
    hours: i64,
}

#[derive(Deserialize)]
struct AlarmArgs {
    member_name: String,
    kinds: Vec<String>,
}

#[derive(Deserialize)]
struct CalendarEntryArgs {
    member: MemberArgs,
    day: i32,
    kind: String,
    ordinal: i32,
}

#[derive(Deserialize)]
struct CalendarArgs {
    month: u8,
    year: i32,
    entries: Vec<CalendarEntryArgs>,
}

#[derive(Deserialize)]
struct DirectoryMemberArgs {
    primary: String,
    secondary: String,
}

#[derive(Deserialize)]
struct DirectoryGroupArgs {
    group_name: String,
    members: Vec<DirectoryMemberArgs>,
}

async fn alarm_toggle(reply: Reply<'_>, case: &Case) -> String {
    let flagged: Flagged = args(case);
    if case.call == "alarm_added" {
        reply.alarm_added(&flagged.member_name, flagged.flag).await
    } else {
        reply
            .alarm_removed(&flagged.member_name, flagged.flag)
            .await
    }
}

async fn lists(reply: Reply<'_>, case: &Case) -> Option<Value> {
    Some(Value::from(match case.call.as_str() {
        "alarm_added" | "alarm_removed" => alarm_toggle(reply, case).await,
        "alarm_list" => {
            let alarms: Vec<AlarmListEntry> = args::<HashMap<String, Vec<AlarmArgs>>>(case)
                .remove("alarms")
                .unwrap_or_default()
                .into_iter()
                .map(|alarm| AlarmListEntry {
                    member_name: alarm.member_name,
                    kinds: alarm
                        .kinds
                        .iter()
                        .filter_map(|kind| kind.parse().ok())
                        .collect(),
                })
                .collect();
            reply.alarm_list(&alarms).await
        }
        "alarm_cleared" => {
            reply
                .alarm_cleared(args::<HashMap<String, usize>>(case)["count"])
                .await
        }
        "calendar" => calendar(reply, args(case)).await,
        "directory" => directory(reply, case).await,
        _ => return None,
    }))
}

async fn calendar(reply: Reply<'_>, calendar: CalendarArgs) -> String {
    let entries: Vec<CalendarEntry> = calendar
        .entries
        .into_iter()
        .map(|entry| CalendarEntry {
            kind: if entry.kind == "birthday" {
                CelebrationKind::Birthday
            } else {
                CelebrationKind::Anniversary
            },
            member: entry.member.member(),
            day: entry.day,
            ordinal: entry.ordinal,
        })
        .collect();
    reply
        .calendar(calendar.month, calendar.year, &entries)
        .await
}

async fn directory(reply: Reply<'_>, case: &Case) -> String {
    #[derive(Deserialize)]
    struct DirectoryArgs {
        total: i64,
        groups: Vec<DirectoryGroupArgs>,
    }
    let parsed: DirectoryArgs = args(case);
    let groups: Vec<DirectoryGroup> = parsed
        .groups
        .into_iter()
        .map(|group| DirectoryGroup {
            group_name: group.group_name,
            members: group
                .members
                .into_iter()
                .map(|member| DirectoryEntry {
                    primary_name: member.primary,
                    secondary_name: member.secondary,
                })
                .collect(),
        })
        .collect();
    reply.member_directory(&groups, parsed.total).await
}

#[derive(Deserialize)]
struct MembersArgs {
    #[serde(default)]
    example: String,
    #[serde(default)]
    members: Vec<MemberArgs>,
    member: Option<MemberArgs>,
}

async fn members(reply: Reply<'_>, case: &Case) -> Option<Value> {
    Some(Value::from(match case.call.as_str() {
        "ambiguous" => {
            let parsed: MembersArgs = args(case);
            let members: Vec<Member> = parsed.members.into_iter().map(MemberArgs::member).collect();
            reply.ambiguous_members(&members, &parsed.example).await
        }
        "profile" => {
            let parsed: MembersArgs = args(case);
            reply
                .member_info(&parsed.member.expect("profile member").member())
                .await
        }
        "help" => reply.help().await,
        "member_not_found" => {
            reply
                .member_not_found(&args::<Flagged>(case).member_name)
                .await
        }
        "member_not_live" => {
            reply
                .member_not_live(&args::<Flagged>(case).member_name)
                .await
        }
        "member_no_upcoming" => {
            let flagged: Flagged = args(case);
            reply
                .member_no_upcoming(&flagged.member_name, flagged.hours)
                .await
        }
        "graduated_warning" => reply.graduated_member_warning(),
        _ => return None,
    }))
}

#[derive(Deserialize)]
struct StreamsArgs {
    #[serde(default)]
    hours: i64,
    #[serde(default)]
    days: i64,
    #[serde(default)]
    channel_name: String,
    streams: Vec<StreamArgs>,
}

#[derive(Deserialize)]
struct LiveItemArgs {
    video_id: String,
    channel_id: String,
    channel_name: String,
    org: String,
    title: String,
    started_s: Option<i64>,
}

#[derive(Deserialize)]
struct LiveArgs {
    status: String,
    truncated: bool,
    as_of_s: i64,
    member_name: String,
    collab: HashMap<String, Vec<String>>,
    items: Vec<LiveItemArgs>,
}

async fn live_query(reply: Reply<'_>, clock: Clock, parsed: LiveArgs) -> String {
    let status = match parsed.status.as_str() {
        "complete" => Status::Complete,
        "partial" => Status::Partial,
        _ => Status::Unavailable,
    };
    let snapshot = Snapshot {
        items: parsed
            .items
            .into_iter()
            .map(|item| Item {
                video_id: item.video_id,
                channel_id: item.channel_id,
                channel_name: item.channel_name,
                org: item.org,
                title: item.title,
                started_at: clock.maybe(item.started_s),
                observed_at: clock.0,
            })
            .collect(),
        as_of: clock.at(parsed.as_of_s),
        status,
        channels: Vec::new(),
        truncated: parsed.truncated,
    };
    reply
        .live_query(&snapshot, &parsed.member_name, &parsed.collab)
        .await
}

async fn streams(reply: Reply<'_>, clock: Clock, case: &Case) -> Option<Value> {
    Some(Value::from(match case.call.as_str() {
        "upcoming" => {
            let parsed: StreamsArgs = args(case);
            reply
                .upcoming_streams(&clock.streams(parsed.streams), parsed.hours)
                .await
        }
        "channel_schedule" => {
            let parsed: StreamsArgs = args(case);
            let streams = clock.streams(parsed.streams);
            reply
                .channel_schedule(&parsed.channel_name, &streams, parsed.days)
                .await
        }
        "live_query" => live_query(reply, clock, args(case)).await,
        _ => return None,
    }))
}

#[derive(Deserialize)]
struct FilterArgs {
    member_name: String,
    type_label: String,
    topic_id: String,
    days: i64,
    limit: i64,
    truncated: bool,
}

#[derive(Deserialize)]
struct HistoryArgs {
    filter: FilterArgs,
    entries: Vec<EntryArgs>,
}

#[derive(Deserialize)]
struct TimeArgs {
    member_name: String,
    show_members: bool,
    days: i64,
    partial: bool,
    entries: Vec<EntryArgs>,
}

#[derive(Deserialize)]
struct GroupMemberArgs {
    name: String,
    streams: Vec<StreamArgs>,
}

#[derive(Deserialize)]
struct ScheduleArgs {
    name: String,
    days: i64,
    idle: Vec<String>,
    members: Vec<GroupMemberArgs>,
}

#[derive(Deserialize)]
struct GroupArgs {
    max_chars: usize,
    schedule: ScheduleArgs,
}

fn history(reply: Reply<'_>, clock: Clock, case: &Case) -> Option<Value> {
    Some(match case.call.as_str() {
        "broadcast_history" => {
            let parsed: HistoryArgs = args(case);
            let filter = BroadcastHistoryFilter {
                member_name: parsed.filter.member_name,
                type_label: parsed.filter.type_label,
                topic_id: parsed.filter.topic_id,
                days: parsed.filter.days,
                limit: parsed.filter.limit,
                truncated: parsed.filter.truncated,
            };
            Value::from(reply.broadcast_history(&filter, &clock.entries(parsed.entries)))
        }
        "broadcast_time" => {
            let parsed: TimeArgs = args(case);
            let summary = BroadcastTimeSummary {
                member_name: parsed.member_name,
                show_members: parsed.show_members,
                days: parsed.days,
                entries: clock.entries(parsed.entries),
                partial: parsed.partial,
            };
            Value::from(reply.broadcast_time(&summary))
        }
        "group_schedule" => {
            let parsed: GroupArgs = args(case);
            let schedule = GroupSchedule {
                name: parsed.schedule.name,
                days: parsed.schedule.days,
                members: parsed
                    .schedule
                    .members
                    .into_iter()
                    .map(|member| MemberStreams {
                        name: member.name,
                        streams: clock.streams(member.streams),
                    })
                    .collect(),
                idle: parsed.schedule.idle,
            };
            Value::from(reply.group_schedule(&schedule, parsed.max_chars))
        }
        _ => return None,
    })
}

fn plain_calls(formatter: &Formatter, case: &Case) -> Option<Value> {
    let strings = |key: &str| -> Vec<String> {
        args::<HashMap<String, Vec<String>>>(case)
            .remove(key)
            .unwrap_or_default()
    };
    Some(match case.call.as_str() {
        "broadcast_time_usage" => Value::from(formatter.broadcast_time_usage()),
        "schedule_poster_not_found" => Value::from(formatter.schedule_poster_not_found()),
        "resolve_errors" => Value::from(
            strings("keys")
                .iter()
                .map(|key| {
                    ErrorKey::ALL
                        .into_iter()
                        .find(|known| known.as_str() == key)
                        .map_or("", |known| formatter.resolve_error(known))
                })
                .collect::<Vec<_>>(),
        ),
        "profile_links" => Value::from(
            strings("urls")
                .iter()
                .map(|raw| profile::profile_link(raw))
                .collect::<Vec<_>>(),
        ),
        _ => return None,
    })
}

async fn run(formatter: &Formatter, clock: Clock, format: Format, case: &Case) -> Value {
    let reply = formatter.reply(format, clock.0);
    if let Some(value) = plain_calls(formatter, case).or_else(|| history(reply, clock, case)) {
        return value;
    }
    if let Some(value) = lists(reply, case).await {
        return value;
    }
    if let Some(value) = members(reply, case).await {
        return value;
    }
    streams(reply, clock, case)
        .await
        .unwrap_or_else(|| panic!("unknown call {}", case.call))
}

async fn drop_templates(db: &TestDatabase, keys: &[String]) {
    if keys.is_empty() {
        return;
    }
    let keys: Vec<String> = keys.iter().map(|key| format!("'{key}'")).collect();
    let lease = db.pool().acquire().await.expect("admin lease");
    lease
        .batch_execute(&format!(
            "DELETE FROM notification_templates WHERE template_key IN ({})",
            keys.join(",")
        ))
        .await
        .expect("drop templates");
}

#[tokio::test]
async fn formatter_matches_reference_outputs() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("testdata/formatter.json")).expect("fixture");
    let clock = Clock(OffsetDateTime::parse(&fixture.now, &Rfc3339).expect("fixture now"));
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(ROLE).await;
    let templates = hololive_dbtest::messages::renderer(&pool).await;
    let strings = templates.strings().expect("message strings");
    strings
        .validate(&REQUIRED_MESSAGE_STRINGS)
        .expect("required message strings");
    for case in &fixture.cases {
        drop_templates(&db, &case.drop).await;
        let formatter = Formatter::new(
            &case.prefix,
            if case.drop.is_empty() {
                templates.clone()
            } else {
                hololive_dbtest::messages::incomplete(&pool).await
            },
            strings.clone(),
            !case.no_fold,
        );
        for (format, expected) in [
            (Format::Plain, &case.plain),
            (Format::RichText, &case.richtext),
        ] {
            let got = run(&formatter, clock, format, case).await;
            assert_eq!(&got, expected, "{} {format}", case.name);
        }
    }
}

#[tokio::test]
async fn group_split_counts_unicode_and_padding_at_the_exact_boundary() {
    let (_db, formatter) = crate::handlers::tests::test_formatter().await;
    let schedule = GroupSchedule {
        name: "그룹".to_owned(),
        days: 3,
        members: ["첫째", "둘째"]
            .map(|name| MemberStreams {
                name: name.to_owned(),
                streams: vec![Stream {
                    title: format!("{name} 방송"),
                    ..Stream::default()
                }],
            })
            .into(),
        idle: Vec::new(),
    };
    for format in [Format::Plain, Format::RichText] {
        let reply = formatter.reply(format, OffsetDateTime::UNIX_EPOCH);
        let whole = reply.group_schedule(&schedule, usize::MAX);
        let limit = whole[0].chars().count();
        assert!(whole[0].contains("\u{200b}\u{200b}"));
        assert_eq!(reply.group_schedule(&schedule, limit), whole);
        let split = reply.group_schedule(&schedule, limit - 1);
        let [first, second] = split.as_slice() else {
            panic!("expected separate members: {split:?}");
        };
        assert!(first.contains("첫째 방송") && !first.contains("둘째 방송"));
        assert!(second.contains("둘째 방송") && !second.contains("첫째 방송"));
        assert!(!first.contains("\u{200b}\u{200b}"));
        assert!(!second.contains("\u{200b}\u{200b}"));
    }
}

#[test]
fn live_list_counts_all_distinct_channels_even_when_only_one_entry_fits() {
    let mut snapshot = Snapshot {
        items: Vec::new(),
        channels: Vec::new(),
        as_of: OffsetDateTime::UNIX_EPOCH,
        status: Status::Complete,
        truncated: true,
    };
    for (index, channel) in ["a", "a", "b"].into_iter().enumerate() {
        snapshot.items.push(Item {
            video_id: format!("video{index}"),
            channel_id: channel.to_owned(),
            channel_name: channel.to_owned(),
            title: format!("방송 {index}"),
            org: String::new(),
            started_at: None,
            observed_at: snapshot.as_of,
        });
    }
    let list = live_list(&snapshot, &HashMap::new(), 1).expect("live list");
    assert_eq!(list.title, "방송 중 2+명");
    assert_eq!(list.more_path.as_deref(), Some("/live"));
    assert_eq!(list.entries.len(), 1);
    assert_eq!(list.entries[0].description, "방송 0");
}

#[test]
fn stream_time_templates_substitute_time_and_counters_in_order() {
    assert_eq!(
        text::format_stream_time("%s (%d일 후)", "04/10 20:00", &[2]),
        "04/10 20:00 (2일 후)"
    );
    assert_eq!(
        text::format_stream_time("%s (%d시간 %d분 후)", "04/10 20:00", &[1, 30]),
        "04/10 20:00 (1시간 30분 후)"
    );
    assert_eq!(text::format_stream_time("%d%%", "x", &[]), "%d%");
    assert_eq!(text::format_stream_time("%s %x", "x", &[1]), "x %x");
}

#[test]
fn truncate_counts_characters() {
    assert_eq!(text::truncate("가나다라".to_owned(), 3), "가나다...");
    assert_eq!(text::truncate("가나".to_owned(), 3), "가나");
    assert_eq!(text::truncate("abc".to_owned(), 3), "abc");
}

#[tokio::test]
async fn negative_directory_total_and_inverted_history_duration_are_clamped() {
    let (_db, formatter) = crate::handlers::tests::test_formatter().await;
    let reply = formatter.reply(Format::Plain, OffsetDateTime::UNIX_EPOCH);
    let groups = [DirectoryGroup {
        group_name: "JP".to_owned(),
        members: vec![
            DirectoryEntry {
                primary_name: "페코라".to_owned(),
                secondary_name: String::new(),
            },
            DirectoryEntry {
                primary_name: "마린".to_owned(),
                secondary_name: String::new(),
            },
        ],
    }];
    let rendered = reply.member_directory(&groups, -5).await;
    assert!(rendered.contains('2'), "{rendered}");
    assert!(!rendered.contains("-3"), "{rendered}");

    let started = OffsetDateTime::from_unix_timestamp(2000).expect("ts");
    let ended = OffsetDateTime::from_unix_timestamp(1000).expect("ts");
    let summary = BroadcastTimeSummary {
        member_name: "페코라".to_owned(),
        show_members: false,
        days: 7,
        entries: vec![BroadcastHistoryEntry {
            member_name: "페코라".to_owned(),
            type_label: "방송".to_owned(),
            started_at: Some(started),
            ended_at: Some(ended),
            ..BroadcastHistoryEntry::default()
        }],
        partial: false,
    };
    let time_reply = reply.broadcast_time(&summary);
    assert!(time_reply.contains("합계 0분 · 1회"), "{time_reply}");
    assert!(!time_reply.contains('-'), "{time_reply}");
}
