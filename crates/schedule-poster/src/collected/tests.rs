use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hololive_db::postgres::Querier;
use hololive_dbtest::TestDatabase;
use hololive_store::member::{Member, Roster};
use time::macros::{date, datetime};
use time::{Duration, OffsetDateTime};

use super::dedup::{BuildContext, PreparedEntry, build_collected_entries};
use super::filter::is_noise;
use super::reverse::{ReverseCollab, collect_reverse_collabs};
use super::title::{MEMBERS_ONLY_BADGE, MEMBERS_ONLY_TAG_KO, clean_title, is_members_only};
use super::{plan_rows, week_bounds};
mod matching;

use hololive_api_shared::scheduleposter::{
    COLLECTED_POST_URL, Candidate, CardRequest, Change, ChangeKind, CollectedRawStream, Korean,
    PublishedSchedule, ReviewStatus, Row, RowStatus, RowsStatus, SlotEdit, SlotKey, Store,
    StreamStatus, Term, WEEKLY_POST_MIN, Week, collected_poster_id,
};

use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, model_reply};
use crate::tests::server::{Reply, Seen};

const ROLE: &str = "hololive_runtime";
const TARGET_CH: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const FRIEND_CH: &str = "UCy9mgxB8pn2C4aNK_MPthDQ";
const THIRD_CH: &str = "UCSjQDxud2HkAO2DVD3lwxmw";
const KOYORI_CH: &str = "UC6eWCld0KwmyHFbAqK3V-Rw";
const OUTSIDE_CH: &str = "UCp-5t9SrOQwXMU7iIjQfARg";

fn member(id: i32, channel: &str, names: (&str, &str, &str)) -> Member {
    Member {
        id,
        channel_id: channel.to_owned(),
        name: names.0.to_owned(),
        name_ja: names.1.to_owned(),
        short_korean_name: names.2.to_owned(),
        ..Member::default()
    }
}

fn sample_roster() -> Roster {
    let mut members = vec![
        member(1, TARGET_CH, ("Sorashina Sopia", "空科そぴあ", "소피아")),
        member(2, FRIEND_CH, ("Tsuzuri", "綴理", "츠즈리")),
        member(3, THIRD_CH, ("Kyoko", "京子", "쿄코")),
    ];
    for idx in 4..=12 {
        members.push(member(
            idx,
            &format!("UC_EXTRA_{idx:015}"),
            (
                &format!("Extra {idx}"),
                &format!("エクストラ{idx}"),
                &format!("엑스트라{idx}"),
            ),
        ));
    }
    Roster::new(members)
}

fn base_stream(
    video_id: &str,
    host: &str,
    title: &str,
    starts_at: OffsetDateTime,
) -> CollectedRawStream {
    CollectedRawStream {
        video_id: video_id.to_owned(),
        host_channel_id: host.to_owned(),
        provider: String::new(),
        from_session: true,
        status: StreamStatus::Upcoming,
        title: title.to_owned(),
        starts_at,
        started_at: None,
        ended_at: None,
        topic_id: String::new(),
        is_premiere: Some(false),
        availability: Some("PUBLIC".to_owned()),
        is_short: false,
        broadcast_type: None,
        collabo_talent_names: Vec::new(),
        observed_at: Some(datetime!(2026-12-16 01:23:45 UTC)),
        end_reason: None,
        scheduled_at: Some(starts_at),
    }
}

fn planned_row(day: time::Date, start: &str, title: &str, with: &[&str]) -> Row {
    let mut row = Row::new(day, RowStatus::Planned, "src");
    start.clone_into(&mut row.start);
    title.clone_into(&mut row.title_ko);
    row.with_ko = with.iter().map(|name| (*name).to_owned()).collect();
    row
}

fn official_schedule(
    poster_id: i64,
    week: Week,
    rows: Vec<Row>,
    changes: Vec<Change>,
) -> PublishedSchedule {
    PublishedSchedule {
        poster_id,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        provisional: false,
        rows,
        changes,
    }
}

fn built_rows(
    ctx: &BuildContext<'_>,
    streams: Vec<CollectedRawStream>,
    reverse: Vec<ReverseCollab>,
) -> Vec<Row> {
    build_collected_entries(ctx, streams, &[], reverse)
        .into_iter()
        .map(|entry| entry.row)
        .collect()
}

fn sample_own_streams() -> Vec<CollectedRawStream> {
    let mut premiere_session = base_stream(
        "prem0000001",
        TARGET_CH,
        "Cover MV",
        datetime!(2026-12-16 11:00 UTC),
    );
    premiere_session.is_premiere = Some(true);
    let mut premiere_holodex = base_stream(
        "prem0000001",
        TARGET_CH,
        "Cover MV",
        datetime!(2026-12-16 11:00 UTC),
    );
    premiere_holodex.from_session = false;
    "holodex".clone_into(&mut premiere_holodex.provider);
    premiere_holodex.is_premiere = None;

    let own_vid = base_stream(
        "own00000001",
        TARGET_CH,
        "【雑談】実験ログ / 空科そぴあ",
        datetime!(2026-12-16 12:00 UTC),
    );
    let mut own_blank_dup =
        base_stream("", TARGET_CH, "公式重複枠", datetime!(2026-12-16 12:15 UTC));
    own_blank_dup.from_session = false;
    "hololive_official".clone_into(&mut own_blank_dup.provider);
    vec![premiere_session, premiere_holodex, own_vid, own_blank_dup]
}

fn sample_guest_streams() -> Vec<CollectedRawStream> {
    let mut small_guest = base_stream(
        "guest000001",
        FRIEND_CH,
        "Super Bunny Man 【綴理】",
        datetime!(2026-12-17 12:00 UTC),
    );
    small_guest.collabo_talent_names = vec!["空科そぴあ".to_owned()];

    let mut huge_event = base_stream(
        "event000001",
        FRIEND_CH,
        "ホロライブ大型公式配信",
        datetime!(2026-12-18 12:00 UTC),
    );
    huge_event.collabo_talent_names = [
        "空科そぴあ",
        "京子",
        "エクストラ4",
        "エクストラ5",
        "エクストラ6",
        "エクストラ7",
        "エクストラ8",
        "エクストラ9",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    vec![small_guest, huge_event]
}

fn sample_dedup_streams() -> Vec<CollectedRawStream> {
    let mut streams = sample_own_streams();
    streams.extend(sample_guest_streams());
    streams
}

fn sample_other_posters(week: Week) -> Vec<(String, PublishedSchedule)> {
    let mut matched = planned_row(date!(2026 - 12 - 17), "21:10", "슈퍼 버니맨", &["소피아"]);
    matched.tags_ko = vec!["합방".to_owned()];
    let future = planned_row(
        date!(2026 - 12 - 19),
        "20:00",
        "3인 마인크래프트",
        &["소피아", "쿄코"],
    );
    let third_dup = planned_row(
        date!(2026 - 12 - 19),
        "20:00",
        "3인 마크",
        &["소피아", "츠즈리"],
    );
    let mut synthetic = Change::new(WEEKLY_POST_MIN + 5, 1, ChangeKind::Added);
    synthetic.day = Some(date!(2026 - 12 - 20));
    synthetic.start = Some("19:00".to_owned());
    synthetic.status = Some(RowStatus::Planned);
    synthetic.title_ko = "순환 테스트".to_owned();
    synthetic.with_ko = vec!["소피아".to_owned()];

    let friend = official_schedule(101, week, vec![matched, future], vec![synthetic]);
    let mut third = official_schedule(102, week, vec![third_dup], Vec::new());
    third.extracted_at = datetime!(2026-12-15 02:00 UTC);
    third.posted_at = datetime!(2026-12-15 01:00 UTC);
    vec![(FRIEND_CH.to_owned(), friend), (THIRD_CH.to_owned(), third)]
}

#[test]
fn week_bounds_aligns_every_day_to_monday_through_sunday() {
    let want = Week::new(date!(2026 - 12 - 14), date!(2026 - 12 - 20)).expect("week");
    for day in [
        date!(2026 - 12 - 14),
        date!(2026 - 12 - 16),
        date!(2026 - 12 - 20),
    ] {
        assert_eq!(week_bounds(day), want);
    }
}

fn title_roster() -> Roster {
    Roster::new(vec![
        member(10, KOYORI_CH, ("Hakui Koyori", "博衣こより", "코요리")),
        member(
            11,
            "UC_LAPLUS",
            ("La+ Darknesss", "ラプラス・ダークネス", "라플라스"),
        ),
        member(12, "UC_LUI", ("Takane Lui", "鷹嶺ルイ", "루이")),
    ])
}

fn koyori_title(raw: &str) -> String {
    let roster = title_roster();
    clean_title(raw, roster.find(KOYORI_CH), &roster)
}

#[test]
fn title_cleanup_strips_signatures_hashtags_and_control_chars() {
    let cases = [
        (
            "【Minecraft】ダイヤ探しの旅！【博衣こより/ホロライブ】 #こより実験中 #hololive",
            "【Minecraft】ダイヤ探しの旅!",
        ),
        (
            "【朝こよ】最新ニュース！ #朝こよ #博衣こより",
            "【朝こよ】最新ニュース!",
        ),
        (
            "歌枠 / Singing Stream !! 【Hakui Koyori / hololive】",
            "歌枠 / Singing Stream !!",
        ),
        (
            "【雑談】今週の振り返り / 博衣こより",
            "【雑談】今週の振り返り",
        ),
        (
            "歌枠 / Singing Stream | 博衣こより",
            "歌枠 / Singing Stream",
        ),
        ("Minecraft #1 #こより実験中", "Minecraft #1"),
        ("Minecraft #12", "Minecraft #12"),
        ("【ホロライブ】", "【ホロライブ】"),
        (
            "【雑談】\t改行\u{2028}テスト\u{2029}\n完了",
            "【雑談】 改行 テスト 完了",
        ),
    ];
    for (raw, want) in cases {
        assert_eq!(koyori_title(raw), want);
    }
}

#[test]
fn title_signatures_hold_nothing_but_names_and_affiliations() {
    let signed = [
        (
            "【歌枠】アニソン / 博衣こより【ホロライブ6期生/秘密結社holoX】",
            "【歌枠】アニソン",
        ),
        ("Singing | Hakui Koyori Ch. hololive-ID", "Singing"),
        (
            "同時視聴【ラプラス・ダークネス・鷹嶺ルイ・博衣こより/ホロライブ】",
            "同時視聴",
        ),
        (
            "日本語講座【ホロライブ/アソビ★まわり隊!/博衣こより】",
            "日本語講座",
        ),
    ];
    for (raw, want) in signed {
        assert_eq!(koyori_title(raw), want);
    }
    for kept in [
        "ASMR | 博衣こよりの寝かしつけ",
        "【Minecraft】準備【ホロライブ運動会】",
        "雑談 / ホロライブ甲子園の話",
        "歌枠 | hololive ERROR を遊ぶ",
        "【コラボ】雑談 / 鷹嶺ルイ",
    ] {
        assert_eq!(koyori_title(kept), kept);
    }
}

#[test]
fn members_only_detection_matches_availability_or_broadcast_type() {
    assert!(is_members_only(Some("MEMBERS_ONLY"), None));
    assert!(is_members_only(Some("PUBLIC"), Some("membership")));
    assert!(!is_members_only(Some("PUBLIC"), Some("singing")));
    assert!(!is_members_only(None, None));
}

#[test]
fn noise_filter_drops_free_chat_shorts_and_premieres() {
    let now = datetime!(2026-12-16 12:00 UTC);
    let future = now + Duration::hours(2);

    let mut free_topic = base_stream("vid00000001", TARGET_CH, "雑談", future);
    "FreeChat".clone_into(&mut free_topic.topic_id);
    let mut short = base_stream("vid00000004", TARGET_CH, "ショート", future);
    short.is_short = true;
    let mut premiere = base_stream("vid00000005", TARGET_CH, "新曲MV", future);
    premiere.is_premiere = Some(true);

    let free_title = base_stream("vid00000002", TARGET_CH, "【フリチャ】常設待機所", future);
    let normal_talk = base_stream("vid00000003", TARGET_CH, "【雑談】今週の振り返り", future);
    assert_eq!(
        [
            is_noise(&free_topic, now),
            is_noise(&free_title, now),
            is_noise(&short, now),
            is_noise(&premiere, now),
            is_noise(&normal_talk, now),
        ],
        [true, true, true, true, false]
    );
}

#[test]
fn noise_filter_drops_unavailable_ghosts_and_short_ended() {
    let now = datetime!(2026-12-16 12:00 UTC);
    let future = now + Duration::hours(2);

    let mut unavail = base_stream("vid00000006", TARGET_CH, "非公開枠", future);
    unavail.availability = Some("PUBLIC_UNAVAILABLE".to_owned());
    let ghost = base_stream("vid00000007", TARGET_CH, "延期枠", now - Duration::hours(3));
    let mut short_ended = base_stream(
        "vid00000008",
        TARGET_CH,
        "テスト配信",
        now - Duration::hours(1),
    );
    short_ended.status = StreamStatus::Ended;
    short_ended.started_at = Some(now - Duration::hours(1));
    short_ended.ended_at = Some(now - Duration::hours(1) + Duration::seconds(90));
    let mut unarchived = base_stream(
        "vid00000009",
        TARGET_CH,
        "アーカイブなし歌枠",
        now - Duration::hours(5),
    );
    unarchived.status = StreamStatus::Ended;
    unarchived.started_at = Some(now - Duration::hours(5));
    unarchived.ended_at = Some(now - Duration::hours(3));
    unarchived.availability = Some("PUBLIC_UNAVAILABLE".to_owned());
    assert_eq!(
        [
            is_noise(&unavail, now),
            is_noise(&ghost, now),
            is_noise(&short_ended, now),
            is_noise(&unarchived, now),
        ],
        [true, true, true, false]
    );
}

#[test]
fn noise_filter_drops_cancelled_and_vanished_never_live_streams() {
    let now = datetime!(2026-12-16 12:00 UTC);
    let past = now - Duration::hours(1);

    let mut cancelled = base_stream("vid00000009", TARGET_CH, "中止枠", past);
    cancelled.status = StreamStatus::Ended;
    cancelled.end_reason = Some("CANCELLED_BEFORE_LIVE".to_owned());

    let mut absent = base_stream("vid00000010", TARGET_CH, "消滅枠", past);
    absent.status = StreamStatus::Ended;
    absent.end_reason = Some("SCOPED_ABSENCE".to_owned());

    let mut unresolvable = base_stream("vid00000011", TARGET_CH, "削除枠", past);
    unresolvable.status = StreamStatus::Ended;
    unresolvable.end_reason = Some("UNRESOLVABLE_VIDEO".to_owned());

    let mut started_absent = base_stream("vid00000012", TARGET_CH, "通常終了枠", past);
    started_absent.status = StreamStatus::Ended;
    started_absent.started_at = Some(past);
    started_absent.end_reason = Some("SCOPED_ABSENCE".to_owned());

    let mut null_premiere =
        base_stream("vid00000013", TARGET_CH, "予定枠", now + Duration::hours(2));
    null_premiere.is_premiere = None;

    assert_eq!(
        [
            is_noise(&cancelled, now),
            is_noise(&absent, now),
            is_noise(&unresolvable, now),
            is_noise(&started_absent, now),
            is_noise(&null_premiere, now),
        ],
        [true, true, true, false, false]
    );
}

fn prev_week_friend_poster() -> (String, PublishedSchedule) {
    let prev_week = Week::new(date!(2026 - 12 - 07), date!(2026 - 12 - 13)).expect("prev week");
    let mut prev_sun = planned_row(
        date!(2026 - 12 - 13),
        "25:00",
        "심야 넘어온 합방",
        &["소피아"],
    );
    "27:00".clone_into(&mut prev_sun.end);
    let leaked_out_of_week = planned_row(
        date!(2026 - 12 - 15),
        "14:00",
        "범위 밖 누출 합방",
        &["소피아"],
    );
    let mut schedule = official_schedule(
        200,
        prev_week,
        vec![prev_sun, leaked_out_of_week],
        Vec::new(),
    );
    schedule.extracted_at = datetime!(2026-12-08 01:00 UTC);
    schedule.posted_at = datetime!(2026-12-08 00:00 UTC);
    (FRIEND_CH.to_owned(), schedule)
}

fn late_night_friend_posters(week: Week) -> Vec<(String, PublishedSchedule)> {
    let next_mon = planned_row(
        date!(2026 - 12 - 20),
        "25:00",
        "다음주 심야 합방",
        &["소피아"],
    );
    let morning = planned_row(date!(2026 - 12 - 15), "9:00", "아침 합방", &["소피아"]);
    let night = planned_row(date!(2026 - 12 - 15), "20:00", "저녁 합방", &["소피아"]);
    let overflow = planned_row(
        date!(2026 - 12 - 16),
        "21:00",
        "대규모 합방",
        &["소피아", "그 외 참가자"],
    );
    let ext_over = planned_row(
        date!(2026 - 12 - 16),
        "22:00",
        "외부 대규모 합방",
        &[
            "소피아",
            "외부1",
            "외부2",
            "외부3",
            "외부4",
            "외부5",
            "외부6",
            "외부7",
        ],
    );
    let curr = official_schedule(
        201,
        week,
        vec![next_mon, night, morning, overflow, ext_over],
        Vec::new(),
    );
    vec![prev_week_friend_poster(), (FRIEND_CH.to_owned(), curr)]
}

#[test]
fn reverse_collabs_normalize_late_night_boundaries_and_reject_overflow() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let others = late_night_friend_posters(week);
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, Vec::new(), reverse);
    let summary: Vec<_> = rows
        .iter()
        .map(|r| (r.day, r.start.as_str(), r.end.as_str(), r.title_ko.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (date!(2026 - 12 - 14), "01:00", "03:00", "심야 넘어온 합방"),
            (date!(2026 - 12 - 15), "09:00", "", "아침 합방"),
            (date!(2026 - 12 - 15), "20:00", "", "저녁 합방"),
        ]
    );
}

fn isolation_posters(week: Week) -> Vec<(String, PublishedSchedule)> {
    vec![
        (
            FRIEND_CH.to_owned(),
            official_schedule(
                301,
                week,
                vec![planned_row(
                    date!(2026 - 12 - 17),
                    "21:00",
                    "츠즈리 합방",
                    &["소피아"],
                )],
                Vec::new(),
            ),
        ),
        (
            THIRD_CH.to_owned(),
            official_schedule(
                302,
                week,
                vec![planned_row(
                    date!(2026 - 12 - 17),
                    "21:15",
                    "쿄코 합방",
                    &["소피아"],
                )],
                Vec::new(),
            ),
        ),
    ]
}

fn isolation_streams() -> Vec<CollectedRawStream> {
    let solo = base_stream(
        "solo0000001",
        TARGET_CH,
        "단독 잡담",
        datetime!(2026-12-17 11:45 UTC),
    );
    let mut blank_match = base_stream(
        "blank000001",
        "",
        "公式コラボ枠",
        datetime!(2026-12-17 12:15 UTC),
    );
    blank_match.from_session = false;
    blank_match.collabo_talent_names = vec!["空科そぴあ".to_owned(), "京子".to_owned()];
    let mut blank_over = base_stream(
        "blank000002",
        "",
        "公式大型枠",
        datetime!(2026-12-18 12:00 UTC),
    );
    blank_over.from_session = false;
    blank_over.collabo_talent_names = [
        "空科そぴあ",
        "綴理",
        "京子",
        "エクストラ4",
        "エクストラ5",
        "エクストラ6",
        "エクストラ7",
        "エクストラ8",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    vec![solo, blank_match, blank_over]
}

#[test]
fn dedup_isolates_reverse_collabs_and_protects_solo_and_blank_host_streams() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let others = isolation_posters(week);
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, isolation_streams(), reverse);
    let titles: Vec<_> = rows
        .iter()
        .map(|r| (r.start.as_str(), r.title_ko.as_str()))
        .collect();
    assert_eq!(
        titles,
        [
            ("20:45", "단독 잡담"),
            ("21:00", "츠즈리 합방"),
            ("21:15", "쿄코 합방"),
        ]
    );
}

type EntrySummary<'a> = (bool, time::Date, &'a str, &'a str, &'a str, usize);

fn summarize_entries(entries: &[PreparedEntry]) -> Vec<EntrySummary<'_>> {
    entries
        .iter()
        .map(|e| {
            (
                e.upgraded,
                e.row.day,
                e.row.start.as_str(),
                e.row.title_ko.as_str(),
                e.row.place_ko.as_str(),
                e.row.with_ko.len(),
            )
        })
        .collect()
}

#[test]
fn dedup_merges_sources_caps_guests_and_prepares_translation_source_text() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &sample_other_posters(week));
    assert_eq!(reverse.len(), 2);

    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let entries = build_collected_entries(&ctx, sample_dedup_streams(), &[], reverse);
    assert_eq!(
        summarize_entries(&entries),
        [
            (
                false,
                date!(2026 - 12 - 16),
                "21:00",
                "【雑談】実験ログ",
                "",
                0
            ),
            (
                true,
                date!(2026 - 12 - 17),
                "21:00",
                "슈퍼 버니맨",
                "츠즈리 채널",
                1
            ),
            (true, date!(2026 - 12 - 19), "20:00", "3인 마크", "", 2),
        ]
    );
    assert_eq!(entries[0].row.source_text, "【雑談】実験ログ");
    assert_eq!(entries[1].row.tags_ko, ["합방"]);
}

#[test]
fn finalize_source_appends_participants_host_and_members_only_badge() {
    let roster = sample_roster();
    let mut guest = base_stream(
        "gsrc0000001",
        FRIEND_CH,
        "Super Bunny Man 【綴理】",
        datetime!(2026-12-17 12:00 UTC),
    );
    guest.collabo_talent_names = vec!["空科そぴあ".to_owned(), "SHAKA".to_owned()];
    guest.availability = Some("MEMBERS_ONLY".to_owned());
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let entries = build_collected_entries(&ctx, vec![guest], &[], Vec::new());
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].upgraded);
    assert_eq!(
        entries[0].row.source_text,
        "Super Bunny Man / with 綴理、SHAKA / ＠綴理ch."
    );
    assert_eq!(entries[0].row.badges, [MEMBERS_ONLY_BADGE]);
}

#[test]
fn upgraded_members_only_stream_merges_membership_tag() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let mut guest = base_stream(
        "gmem0000001",
        FRIEND_CH,
        "メン限コラボ",
        datetime!(2026-12-17 12:00 UTC),
    );
    guest.collabo_talent_names = vec!["空科そぴあ".to_owned()];
    guest.availability = Some("MEMBERS_ONLY".to_owned());
    let mut rev_row = planned_row(date!(2026 - 12 - 17), "21:00", "비밀 합방", &["소피아"]);
    rev_row.tags_ko = vec!["합방".to_owned()];
    let others = [(
        FRIEND_CH.to_owned(),
        official_schedule(901, week, vec![rev_row], Vec::new()),
    )];
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let entries = build_collected_entries(&ctx, vec![guest], &[], reverse);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].upgraded);
    assert_eq!(entries[0].row.badges, [MEMBERS_ONLY_BADGE]);
    assert_eq!(entries[0].row.tags_ko, ["합방", MEMBERS_ONLY_TAG_KO]);
}

fn target_collab_posters(week: Week) -> Vec<(String, PublishedSchedule)> {
    let mut third_rev = planned_row(
        date!(2026 - 12 - 17),
        "21:15",
        "쿄코 별개 합방",
        &["소피아"],
    );
    "쿄코 채널".clone_into(&mut third_rev.place_ko);
    let mut friend_rev = planned_row(date!(2026 - 12 - 18), "21:00", "츠즈리 합방", &["소피아"]);
    "다른 장소".clone_into(&mut friend_rev.place_ko);
    vec![
        (
            THIRD_CH.to_owned(),
            official_schedule(401, week, vec![third_rev], Vec::new()),
        ),
        (
            FRIEND_CH.to_owned(),
            official_schedule(402, week, vec![friend_rev], Vec::new()),
        ),
    ]
}

#[test]
fn target_collab_does_not_merge_unrelated_reverse_and_keeps_verified_host_place() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let mut target_collab = base_stream(
        "tcol0000001",
        TARGET_CH,
        "소피아-츠즈리 합방",
        datetime!(2026-12-17 12:00 UTC),
    );
    target_collab.collabo_talent_names = vec!["綴理".to_owned()];
    let mut friend_hosted = base_stream(
        "fcol0000001",
        FRIEND_CH,
        "Tsuzuri Stream",
        datetime!(2026-12-18 12:00 UTC),
    );
    friend_hosted.collabo_talent_names = vec!["空科そぴあ".to_owned()];
    let others = target_collab_posters(week);
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, vec![target_collab, friend_hosted], reverse);
    let summary: Vec<_> = rows
        .iter()
        .map(|r| (r.start.as_str(), r.title_ko.as_str(), r.place_ko.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("21:00", "소피아-츠즈리 합방", ""),
            ("21:15", "쿄코 별개 합방", "쿄코 채널"),
            ("21:00", "츠즈리 합방", "츠즈리 채널"),
        ]
    );
}

fn superseded_posters(week: Week) -> Vec<(String, PublishedSchedule)> {
    let mut synthetic = Change::new(WEEKLY_POST_MIN + 1, 1, ChangeKind::Added);
    synthetic.recorded_at = Some(datetime!(2026-12-16 05:00 UTC));
    synthetic.day = Some(date!(2026 - 12 - 20));
    synthetic.start = Some("19:00".to_owned());
    synthetic.status = Some(RowStatus::Planned);
    synthetic.title_ko = "합성".to_owned();
    synthetic.with_ko = vec!["소피아".to_owned()];
    let mut old_poster = official_schedule(
        501,
        week,
        vec![
            planned_row(
                date!(2026 - 12 - 15),
                "20:00",
                "화요일 유지 합방",
                &["소피아"],
            ),
            planned_row(
                date!(2026 - 12 - 17),
                "20:00",
                "목요일 삭제된 합방",
                &["소피아"],
            ),
        ],
        vec![synthetic],
    );
    old_poster.extracted_at = datetime!(2026-12-14 01:00 UTC);
    old_poster.posted_at = datetime!(2026-12-14 00:00 UTC);
    let mut revised = official_schedule(
        502,
        Week::new(date!(2026 - 12 - 16), date!(2026 - 12 - 20)).expect("rev"),
        vec![planned_row(
            date!(2026 - 12 - 18),
            "20:00",
            "금요일 새 합방",
            &["소피아"],
        )],
        Vec::new(),
    );
    revised.extracted_at = datetime!(2026-12-16 02:00 UTC);
    revised.posted_at = datetime!(2026-12-16 01:00 UTC);
    vec![
        (FRIEND_CH.to_owned(), old_poster),
        (FRIEND_CH.to_owned(), revised),
    ]
}

#[test]
fn reverse_collabs_ignore_synthetic_watermark_and_superseded_days() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let others = superseded_posters(week);
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    let summary: Vec<_> = reverse
        .iter()
        .map(|c| (c.day, c.korean.title_ko.as_str(), c.updated_at))
        .collect();
    assert_eq!(
        summary,
        [
            (
                date!(2026 - 12 - 15),
                "화요일 유지 합방",
                datetime!(2026-12-14 01:00 UTC),
            ),
            (
                date!(2026 - 12 - 18),
                "금요일 새 합방",
                datetime!(2026-12-16 02:00 UTC),
            ),
        ]
    );
}

#[test]
fn reverse_collabs_exclude_added_change_slots_and_apply_owner_cancellations() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let mut added_change = Change::new(9001, 1, ChangeKind::Added);
    added_change.day = Some(date!(2026 - 12 - 17));
    added_change.start = Some("21:00".to_owned());
    added_change.status = Some(RowStatus::Planned);
    added_change.title_ko = "게시물 추가 합방".to_owned();
    added_change.with_ko = vec!["소피아".to_owned()];

    let mut cancel_change = Change::new(9002, 1, ChangeKind::Cancelled);
    cancel_change.slot = 1;
    cancel_change.status = Some(RowStatus::Cancelled);

    let mut cancelled_row = planned_row(
        date!(2026 - 12 - 16),
        "20:00",
        "취소된 원본 합방",
        &["소피아"],
    );
    cancelled_row.ordinal = 1;
    let mut kept_row = planned_row(
        date!(2026 - 12 - 18),
        "20:00",
        "유지된 원본 합방",
        &["소피아"],
    );
    kept_row.ordinal = 2;
    let friend = official_schedule(
        601,
        week,
        vec![cancelled_row, kept_row],
        vec![added_change, cancel_change],
    );
    let reverse =
        collect_reverse_collabs(TARGET_CH, week, &roster, &[(FRIEND_CH.to_owned(), friend)]);
    let titles: Vec<_> = reverse.iter().map(|c| c.korean.title_ko.as_str()).collect();
    assert_eq!(titles, ["유지된 원본 합방"]);
}

fn multi_pov_target_streams() -> Vec<CollectedRawStream> {
    let own_untagged = base_stream(
        "pov_own_001",
        TARGET_CH,
        "마리오카트 합방",
        datetime!(2026-12-17 12:00 UTC),
    );
    let mut friend_pov = base_stream(
        "pov_frd_001",
        FRIEND_CH,
        "Tsuzuri Mario Kart",
        datetime!(2026-12-17 12:00 UTC),
    );
    friend_pov.collabo_talent_names = vec!["空科そぴあ".to_owned(), "京子".to_owned()];
    let mut third_pov = base_stream(
        "pov_thd_001",
        THIRD_CH,
        "Kyoko Mario Kart",
        datetime!(2026-12-17 12:02 UTC),
    );
    third_pov.collabo_talent_names = vec!["空科そぴあ".to_owned(), "綴理".to_owned()];
    let mut solo_before = base_stream(
        "solo_pre_01",
        TARGET_CH,
        "사전 잡담",
        datetime!(2026-12-17 11:30 UTC),
    );
    solo_before.ended_at = Some(datetime!(2026-12-17 12:00 UTC));
    vec![own_untagged, friend_pov, third_pov, solo_before]
}

#[test]
fn multi_pov_collapses_into_target_pov_without_merging_prior_solo_stream() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let friend_poster = official_schedule(
        611,
        week,
        vec![planned_row(
            date!(2026 - 12 - 17),
            "21:00",
            "아소비대 마리오카트",
            &["소피아", "쿄코"],
        )],
        Vec::new(),
    );
    let reverse = collect_reverse_collabs(
        TARGET_CH,
        week,
        &roster,
        &[(FRIEND_CH.to_owned(), friend_poster)],
    );
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, multi_pov_target_streams(), reverse);
    let summary: Vec<_> = rows
        .iter()
        .map(|r| (r.start.as_str(), r.title_ko.as_str(), r.place_ko.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("20:30", "사전 잡담", ""),
            ("21:00", "아소비대 마리오카트", ""),
        ]
    );
    assert_eq!(rows[1].with_ko, ["츠즈리", "쿄코"]);
}

#[test]
fn reverse_collabs_merge_across_posters_but_not_within_one_poster() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let day = date!(2026 - 12 - 18);
    let friend_poster = official_schedule(
        612,
        week,
        vec![
            planned_row(day, "19:00", "노래 합방", &["소피아"]),
            planned_row(day, "19:30", "잡담 합방", &["소피아"]),
            planned_row(day, "22:00", "셋이서 합방", &["소피아", "쿄코"]),
        ],
        Vec::new(),
    );
    let third_poster = official_schedule(
        613,
        week,
        vec![planned_row(day, "22:10", "3인 합방", &["소피아", "츠즈리"])],
        Vec::new(),
    );
    let reverse = collect_reverse_collabs(
        TARGET_CH,
        week,
        &roster,
        &[
            (FRIEND_CH.to_owned(), friend_poster),
            (THIRD_CH.to_owned(), third_poster),
        ],
    );
    let starts: Vec<_> = reverse.iter().map(|c| c.start.as_str()).collect();
    assert_eq!(starts, ["19:00", "19:30", "22:00"]);
    assert_eq!(reverse[2].cast_channels, [TARGET_CH, THIRD_CH, FRIEND_CH]);
}

fn ended_stream(
    (video_id, host, title): (&str, &str, &str),
    (starts_at, ended_at): (OffsetDateTime, OffsetDateTime),
    cast: &[&str],
) -> CollectedRawStream {
    let mut stream = base_stream(video_id, host, title, starts_at);
    stream.status = StreamStatus::Ended;
    stream.started_at = Some(starts_at);
    stream.ended_at = Some(ended_at);
    stream.collabo_talent_names = cast.iter().map(|name| (*name).to_owned()).collect();
    stream
}

fn row_starts(rows: &[Row]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|r| (r.start.as_str(), r.title_ko.as_str()))
        .collect()
}

#[test]
fn ended_relay_streams_sharing_a_member_stay_separate_rows() {
    let roster = sample_roster();
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-17 14:00 UTC),
        roster: &roster,
    };
    let streams = vec![
        ended_stream(
            ("relay_own01", TARGET_CH, "릴레이 1부"),
            (
                datetime!(2026-12-17 11:00 UTC),
                datetime!(2026-12-17 11:30 UTC),
            ),
            &["綴理"],
        ),
        ended_stream(
            ("relay_frd01", FRIEND_CH, "릴레이 2부"),
            (
                datetime!(2026-12-17 11:30 UTC),
                datetime!(2026-12-17 12:00 UTC),
            ),
            &["空科そぴあ"],
        ),
    ];
    let rows = built_rows(&ctx, streams, Vec::new());
    assert_eq!(
        row_starts(&rows),
        [("20:00", "릴레이 1부"), ("20:30", "릴레이 2부")]
    );
}

#[test]
fn ended_guest_streams_sharing_a_third_member_stay_separate_rows() {
    let roster = sample_roster();
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-17 15:00 UTC),
        roster: &roster,
    };
    let streams = vec![
        ended_stream(
            ("share_frd01", FRIEND_CH, "츠즈리 합방"),
            (
                datetime!(2026-12-17 13:00 UTC),
                datetime!(2026-12-17 13:20 UTC),
            ),
            &["空科そぴあ", "京子"],
        ),
        ended_stream(
            ("share_thd01", THIRD_CH, "쿄코 합방"),
            (
                datetime!(2026-12-17 13:25 UTC),
                datetime!(2026-12-17 14:00 UTC),
            ),
            &["空科そぴあ", "エクストラ4"],
        ),
    ];
    let rows = built_rows(&ctx, streams, Vec::new());
    assert_eq!(
        row_starts(&rows),
        [("22:00", "츠즈리 합방"), ("22:25", "쿄코 합방")]
    );
}

fn evening_ctx(roster: &Roster) -> BuildContext<'_> {
    BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-18 03:00 UTC),
        roster,
    }
}

fn same_slot_topic_pair(own_topic: &str, guest_topic: &str) -> Vec<CollectedRawStream> {
    let mut own = ended_stream(
        ("topic_own01", TARGET_CH, "マリカ練習"),
        (
            datetime!(2026-12-17 09:59:50 UTC),
            datetime!(2026-12-17 13:55 UTC),
        ),
        &["京子"],
    );
    own.scheduled_at = Some(datetime!(2026-12-17 10:00 UTC));
    own_topic.clone_into(&mut own.topic_id);
    let mut guest = ended_stream(
        ("topic_frd01", FRIEND_CH, "凸待ち"),
        (
            datetime!(2026-12-17 10:00:19 UTC),
            datetime!(2026-12-17 11:00 UTC),
        ),
        &["空科そぴあ", "京子", "エクストラ4"],
    );
    guest_topic.clone_into(&mut guest.topic_id);
    vec![own, guest]
}

fn row_casts(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|row| format!("{} {} [{}]", row.start, row.title_ko, row.with_ko.join("·")))
        .collect()
}

#[test]
fn same_slot_streams_on_different_topics_stay_separate_rows() {
    let roster = sample_roster();
    let streams = same_slot_topic_pair("Mario_Kart", "totsu");
    let rows = built_rows(&evening_ctx(&roster), streams, Vec::new());
    assert_eq!(
        row_casts(&rows),
        [
            "19:00 マリカ練習 [쿄코]",
            "19:00 凸待ち [츠즈리·쿄코·엑스트라4]"
        ]
    );
}

#[test]
fn same_slot_streams_on_one_topic_merge_into_one_row() {
    let roster = sample_roster();
    let streams = same_slot_topic_pair("Spelunky", "spelunky");
    let rows = built_rows(&evening_ctx(&roster), streams, Vec::new());
    assert_eq!(
        row_casts(&rows),
        ["19:00 マリカ練習 [쿄코·츠즈리·엑스트라4]"]
    );
}

fn started_stream(
    (id, title): (&str, &str),
    scheduled: OffsetDateTime,
    actual: OffsetDateTime,
) -> CollectedRawStream {
    let mut stream = ended_stream(
        (id, TARGET_CH, title),
        (actual, actual + Duration::hours(1)),
        &[],
    );
    stream.scheduled_at = Some(scheduled);
    stream
}

#[test]
fn rows_show_the_planned_minute_only_for_on_time_starts() {
    let roster = sample_roster();
    let streams = vec![
        started_stream(
            ("early000001", "早め"),
            datetime!(2026-12-16 10:00 UTC),
            datetime!(2026-12-16 09:59:50 UTC),
        ),
        started_stream(
            ("late0000001", "遅め"),
            datetime!(2026-12-16 12:30 UTC),
            datetime!(2026-12-16 12:34:30 UTC),
        ),
        started_stream(
            ("moved000001", "大遅刻"),
            datetime!(2026-12-16 13:30 UTC),
            datetime!(2026-12-16 13:40 UTC),
        ),
        started_stream(
            ("midnight001", "日付跨ぎ"),
            datetime!(2026-12-16 14:58 UTC),
            datetime!(2026-12-16 15:02 UTC),
        ),
    ];
    let rows = built_rows(&evening_ctx(&roster), streams, Vec::new());
    let summary: Vec<_> = rows
        .iter()
        .map(|row| (row.day, row.start.as_str(), row.title_ko.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (date!(2026 - 12 - 16), "19:00", "早め"),
            (date!(2026 - 12 - 16), "21:30", "遅め"),
            (date!(2026 - 12 - 16), "22:40", "大遅刻"),
            (date!(2026 - 12 - 17), "00:02", "日付跨ぎ"),
        ]
    );
}

fn topical_stream(id: &str, title: &str, topic: &str, at: OffsetDateTime) -> CollectedRawStream {
    let mut stream = base_stream(id, TARGET_CH, title, at);
    topic.clone_into(&mut stream.topic_id);
    stream
}

fn topic_badge_streams() -> Vec<CollectedRawStream> {
    let mut members_only = topical_stream(
        "badge000005",
        "【Minecraft】建築",
        "minecraft",
        datetime!(2026-12-17 14:00 UTC),
    );
    members_only.availability = Some("MEMBERS_ONLY".to_owned());
    vec![
        topical_stream(
            "badge000001",
            "【 ハイシン -Haishin- 】今日は配信部屋を紹介します!!!!!",
            "Haishin",
            datetime!(2026-12-17 10:00 UTC),
        ),
        topical_stream(
            "badge000002",
            "マリカ練習",
            "Mario_Kart",
            datetime!(2026-12-17 11:00 UTC),
        ),
        topical_stream(
            "badge000003",
            "【Mario Kart 8 DX】練習",
            "Mario_Kart",
            datetime!(2026-12-17 12:00 UTC),
        ),
        topical_stream(
            "badge000004",
            "Dark Souls III",
            "ark",
            datetime!(2026-12-17 13:00 UTC),
        ),
        members_only,
    ]
}

#[test]
fn topic_spelled_in_the_title_reaches_translation_as_a_badge() {
    let roster = sample_roster();
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, topic_badge_streams(), Vec::new());
    let badges: Vec<_> = rows.iter().map(|row| row.badges.as_slice()).collect();
    let expected: [&[&str]; 5] = [
        &["Haishin"],
        &[],
        &["Mario Kart"],
        &[],
        &[MEMBERS_ONLY_BADGE, "Minecraft"],
    ];
    assert_eq!(badges, expected);
}

#[test]
fn poster_collab_does_not_upgrade_own_stream_that_ended_before_it_starts() {
    let roster = sample_roster();
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-17 14:00 UTC),
        roster: &roster,
    };
    let solo = ended_stream(
        ("solo_end_01", TARGET_CH, "솔로 잡담"),
        (
            datetime!(2026-12-17 11:00 UTC),
            datetime!(2026-12-17 11:28 UTC),
        ),
        &[],
    );
    let collab = ReverseCollab {
        starts_at: datetime!(2026-12-17 11:30 UTC),
        day: date!(2026 - 12 - 17),
        start: "20:30".to_owned(),
        end: String::new(),
        owner: FRIEND_CH.to_owned(),
        host: Some(TARGET_CH.to_owned()),
        cast_channels: vec![TARGET_CH.to_owned(), FRIEND_CH.to_owned()],
        external_guests: std::collections::HashSet::new(),
        source_text: "そぴあ枠コラボ".to_owned(),
        korean: Korean {
            title_ko: "츠즈리 합방".to_owned(),
            with_ko: vec!["츠즈리".to_owned()],
            ..Korean::default()
        },
        updated_at: datetime!(2026-12-15 01:00 UTC),
    };
    let rows = built_rows(&ctx, vec![solo], vec![collab]);
    assert_eq!(
        row_starts(&rows),
        [("20:00", "솔로 잡담"), ("20:30", "츠즈리 합방")]
    );
}

fn guest_only_multi_pov_streams() -> Vec<CollectedRawStream> {
    let mut g1 = base_stream(
        "gpov_000001",
        FRIEND_CH,
        "Friend POV",
        datetime!(2026-12-18 12:00 UTC),
    );
    g1.collabo_talent_names = vec!["空科そぴあ".to_owned(), "京子".to_owned()];
    let mut g2 = base_stream(
        "gpov_000002",
        THIRD_CH,
        "Third POV",
        datetime!(2026-12-18 12:10 UTC),
    );
    g2.collabo_talent_names = vec!["空科そぴあ".to_owned(), "綴理".to_owned()];
    let mut big1 = base_stream(
        "bigp_000001",
        FRIEND_CH,
        "Big Event POV 1",
        datetime!(2026-12-19 12:00 UTC),
    );
    big1.collabo_talent_names = [
        "空科そぴあ",
        "京子",
        "エクストラ4",
        "エクストラ5",
        "エクストラ6",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let mut big2 = base_stream(
        "bigp_000002",
        THIRD_CH,
        "Big Event POV 2",
        datetime!(2026-12-19 12:05 UTC),
    );
    big2.collabo_talent_names = [
        "空科そぴあ",
        "綴理",
        "エクストラ7",
        "エクストラ8",
        "エクストラ9",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    vec![g1, g2, big1, big2]
}

#[test]
fn multi_pov_guest_streams_collapse_clear_single_place_and_enforce_combined_cast_cap() {
    let roster = sample_roster();
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, guest_only_multi_pov_streams(), Vec::new());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            rows[0].day,
            rows[0].start.as_str(),
            rows[0].place_ko.as_str(),
            rows[0].with_ko.as_slice(),
        ),
        (
            date!(2026 - 12 - 18),
            "21:00",
            "",
            &["츠즈리".to_owned(), "쿄코".to_owned()][..],
        )
    );
    assert_eq!(rows[0].source_text, "Friend POV / with 綴理、京子");
}

fn cap_and_non_roster_streams() -> Vec<CollectedRawStream> {
    let guest_stream = |id, host, title, at, cast: &[&str]| {
        let mut s = base_stream(id, host, title, at);
        s.collabo_talent_names = cast.iter().map(|n| (*n).to_owned()).collect();
        s
    };
    vec![
        guest_stream(
            "cap_rev_001",
            FRIEND_CH,
            "Friend Big Collab",
            datetime!(2026-12-17 12:00 UTC),
            &["空科そぴあ", "ExtA", "ExtB", "ExtC", "ExtD"],
        ),
        guest_stream(
            "ext_host_01",
            "UCExternalHostChannel000",
            "External Host Show",
            datetime!(2026-12-18 12:00 UTC),
            &["空科そぴあ", "綴理", "SHAKA"],
        ),
        guest_stream(
            "ext_over_01",
            "UCExternalHostChannel001",
            "External Host Over 8",
            datetime!(2026-12-19 12:00 UTC),
            &["空科そぴあ", "綴理", "E1", "E2", "E3", "E4", "E5"],
        ),
        guest_stream(
            "ext_over_02",
            "UCExternalHostChannel002",
            "External Host Over 8 POV2",
            datetime!(2026-12-19 12:05 UTC),
            &["空科そぴあ", "綴理", "E5"],
        ),
        guest_stream(
            "case_pov_01",
            FRIEND_CH,
            "Case Dedup POV 1",
            datetime!(2026-12-20 12:00 UTC),
            &["空科そぴあ", "SHAKA"],
        ),
        guest_stream(
            "case_pov_02",
            THIRD_CH,
            "Case Dedup POV 2",
            datetime!(2026-12-20 12:05 UTC),
            &["空科そぴあ", "Shaka"],
        ),
    ]
}

fn cap_and_non_roster_poster(week: Week) -> PublishedSchedule {
    let mut ext_row = planned_row(
        date!(2026 - 12 - 18),
        "21:00",
        "외부 방송국 합방",
        &["소피아", "Shaka"],
    );
    "외부 방송국 채널".clone_into(&mut ext_row.place_ko);
    official_schedule(
        601,
        week,
        vec![
            planned_row(
                date!(2026 - 12 - 17),
                "21:00",
                "대형 역참조 합방",
                &["소피아", "ExtE", "ExtF", "ExtG"],
            ),
            ext_row,
        ],
        Vec::new(),
    )
}

#[test]
fn reverse_upgrade_enforces_guest_cap_and_matches_non_roster_hosts_without_case_dupes() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let reverse = collect_reverse_collabs(
        TARGET_CH,
        week,
        &roster,
        &[(FRIEND_CH.to_owned(), cap_and_non_roster_poster(week))],
    );
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, cap_and_non_roster_streams(), reverse);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        (
            rows[0].day,
            rows[0].title_ko.as_str(),
            rows[0].place_ko.as_str(),
            rows[0].with_ko.as_slice(),
        ),
        (
            date!(2026 - 12 - 18),
            "외부 방송국 합방",
            "외부 방송국 채널",
            &["츠즈리".to_owned(), "SHAKA".to_owned()][..],
        )
    );
    assert_eq!(
        (rows[1].day, rows[1].with_ko.as_slice()),
        (
            date!(2026 - 12 - 20),
            &["츠즈리".to_owned(), "SHAKA".to_owned(), "쿄코".to_owned()][..],
        )
    );
}

#[test]
fn reverse_dedup_merges_secondary_poster_cast_place_and_watermark() {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let poster_a = official_schedule(
        701,
        week,
        vec![planned_row(
            date!(2026 - 12 - 17),
            "20:00",
            "3인 합방",
            &["소피아"],
        )],
        Vec::new(),
    );
    let mut row_b = planned_row(
        date!(2026 - 12 - 17),
        "20:05",
        "3인 합방 상세",
        &["소피아", "츠즈리"],
    );
    "츠즈리 채널".clone_into(&mut row_b.place_ko);
    let mut poster_b = official_schedule(702, week, vec![row_b], Vec::new());
    poster_b.extracted_at = datetime!(2026-12-16 03:00 UTC);
    poster_b.posted_at = datetime!(2026-12-16 02:00 UTC);
    let reverse = collect_reverse_collabs(
        TARGET_CH,
        week,
        &roster,
        &[
            (FRIEND_CH.to_owned(), poster_a),
            (THIRD_CH.to_owned(), poster_b),
        ],
    );
    assert_eq!(reverse.len(), 1);
    assert_eq!(reverse[0].korean.place_ko, "츠즈리 채널");
    assert_eq!(reverse[0].korean.with_ko, ["츠즈리", "쿄코"]);
    assert_eq!(reverse[0].updated_at, datetime!(2026-12-16 03:00 UTC));
}

fn sample_plan_entries() -> Vec<PreparedEntry> {
    let roster = sample_roster();
    let week = week_bounds(date!(2026 - 12 - 16));
    let shifted = base_stream(
        "shift000001",
        TARGET_CH,
        "【雑談】実験ログ",
        datetime!(2026-12-16 12:10 UTC),
    );
    let added = base_stream(
        "newst000001",
        TARGET_CH,
        "【歌枠】夜 노래",
        datetime!(2026-12-17 12:00 UTC),
    );
    let rev_row = planned_row(
        date!(2026 - 12 - 18),
        "20:00",
        "파트너 새 제목",
        &["소피아"],
    );
    let others = [(
        FRIEND_CH.to_owned(),
        official_schedule(905, week, vec![rev_row], Vec::new()),
    )];
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    build_collected_entries(&ctx, vec![shifted, added], &[], reverse)
}

#[test]
fn plan_rows_reuses_unchanged_and_shifted_rows_and_preserves_edited_kind_a() {
    let entries = sample_plan_entries();
    let mut stored_b = Row::new(
        date!(2026 - 12 - 16),
        RowStatus::Planned,
        "【雑談】実験ログ",
    );
    "21:00".clone_into(&mut stored_b.start);
    "실험 로그 잡담".clone_into(&mut stored_b.title_ko);
    let mut stored_a = Row::new(date!(2026 - 12 - 18), RowStatus::Planned, "src");
    "20:00".clone_into(&mut stored_a.start);
    "관리자 다듬은 합방".clone_into(&mut stored_a.title_ko);
    stored_a.edited_at = Some(datetime!(2026-12-16 05:00 UTC));

    let plan = plan_rows(&entries, &[stored_b, stored_a], false);
    assert_eq!(plan.pending, [1]);
    let reused_b = plan.resolved[0].as_ref().expect("reused shifted kind B");
    assert_eq!(
        (reused_b.start.as_str(), reused_b.title_ko.as_str()),
        ("21:10", "실험 로그 잡담")
    );
    let reused_a = plan.resolved[2].as_ref().expect("reused edited kind A");
    assert_eq!(reused_a.title_ko, "관리자 다듬은 합방");
    assert!(reused_a.edited_at.is_some());

    let forced = plan_rows(&entries, &[], true);
    assert_eq!(forced.pending, [0, 1]);
    assert_eq!(
        forced.resolved[2].as_ref().expect("kind A").title_ko,
        "파트너 새 제목"
    );
}

async fn confirm_friend_poster_row(store: &Store, meta: (i64, OffsetDateTime, Week), row: Row) {
    let (id, posted_at, week) = meta;
    let candidate = Candidate {
        id,
        channel_id: FRIEND_CH.to_owned(),
        x_user_id: id.to_string(),
        post_url: format!("https://x.com/i/status/{id}"),
        image_url: format!("https://pbs.twimg.com/media/{id}.jpg"),
        text_excerpt: "weekly".to_owned(),
        posted_at,
    };
    store
        .insert_candidates(&[candidate], false)
        .await
        .expect("insert poster");
    let rev = store.get(id).await.expect("get").revision;
    store.confirm(id, rev, week).await.expect("confirm");
    let pending = store
        .pending_rows(week.end(), 10)
        .await
        .expect("pending")
        .into_iter()
        .find(|item| item.id == id)
        .expect("pending poster");
    store
        .record_rows(&pending, &[row], 0)
        .await
        .expect("record rows");
}

async fn seed_pg_edge_streams(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('nullprem001','{TARGET_CH}','UPCOMING','Null Premiere Live','2026-12-16 12:00:00+00',NULL,NULL,'',NULL,'observed','2026-12-16 01:00:00+00'),
             ('cancelsess1','{TARGET_CH}','ENDED','Cancelled Live','2026-12-16 13:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('nulltime001','{TARGET_CH}','UPCOMING','Null Time Live',NULL,NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('movedout001','{TARGET_CH}','UPCOMING','Rescheduled Out','2026-12-25 10:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('lowconf0001','{TARGET_CH}','ENDED','Low Confidence Mem','2026-12-15 11:00:00+00','2026-12-15 11:00:00+00','2026-12-15 12:00:00+00','',false,'observed','2026-12-15 12:00:00+00'),
             ('okconf00001','{TARGET_CH}','UPCOMING','High Confidence Mem','2026-12-16 11:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00');
             INSERT INTO youtube_broadcast_type_decisions(video_id,title,outcome,broadcast_type,confidence,model) VALUES
             ('lowconf0001','Low Confidence Mem','decided','membership',0.29,'gemini-decision-2'),
             ('okconf00001','High Confidence Mem','decided','membership',0.30,'gemini-decision-2');
             INSERT INTO youtube_live_reconciliation_heads(video_id,status,end_reason) VALUES
             ('cancelsess1','ENDED','CANCELLED_BEFORE_LIVE');
             INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,ended_at,is_live,collabo_talent_names,updated_at) VALUES
             ('g','holodex','ext-nt','nulltime001','{TARGET_CH}','Null Time Live','2026-12-17 10:00:00+00',NULL,false,ARRAY[]::text[],'2026-12-16 02:00:00+00'),
             ('g','holodex','ext-mv','movedout001','{TARGET_CH}','Rescheduled Out','2026-12-17 11:00:00+00',NULL,false,ARRAY[]::text[],'2026-12-16 02:00:00+00'),
             ('g','hololive_official','ext-og','offguest001','','Official Guest Collab','2026-12-18 10:00:00+00',NULL,false,ARRAY['空科そぴあ'],'2026-12-16 02:00:00+00');"
        ))
        .await
        .expect("seed edge streams");
}

#[tokio::test]
async fn store_collected_streams_enforces_confidence_reconciliation_and_guest_lookup() {
    let db = TestDatabase::new().await;
    seed_pg_edge_streams(&db).await;
    let store = Store::new(db.open_role_pool(ROLE).await);
    let week = week_bounds(date!(2026 - 12 - 16));
    let window = super::jst_week_window(week);
    let batch = store
        .collected_streams_for_channels(&[TARGET_CH], window)
        .await
        .expect("batch");
    let mut raw = batch
        .member_streams
        .get(TARGET_CH)
        .cloned()
        .unwrap_or_default();
    raw.extend(batch.guest_streams);

    let roster = sample_roster();
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-16 09:00 UTC),
        roster: &roster,
    };
    let rows = built_rows(&ctx, raw, Vec::new());
    let summary: Vec<_> = rows
        .iter()
        .map(|row| (row.day, row.source_text.as_str(), row.badges.as_slice()))
        .collect();
    let mem_badge: &[String] = &[MEMBERS_ONLY_BADGE.to_owned()];
    assert_eq!(
        summary,
        [
            (date!(2026 - 12 - 15), "Low Confidence Mem", &[][..]),
            (date!(2026 - 12 - 16), "High Confidence Mem", mem_badge),
            (date!(2026 - 12 - 16), "Null Premiere Live", &[][..]),
            (date!(2026 - 12 - 17), "Null Time Live", &[][..]),
            (date!(2026 - 12 - 18), "Official Guest Collab", &[][..]),
        ]
    );
}

fn vertex_translation_reply(seen: &Seen, response: &str) -> Reply {
    if seen.path().ends_with(":streamGenerateContent") {
        model_reply(response)
    } else {
        Reply::json(404, "")
    }
}

async fn seed_sync_context_streams(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('sync0000001','{SOPHIA_CHANNEL}','UPCOMING','【雑談】実験ログ【空科そぴあ/ホロライブ】 #そぴあ','2026-11-11 12:00:00+00','',false,'observed','2026-11-11 01:00:00+00'),
             ('syncmem0001','{SOPHIA_CHANNEL}','UPCOMING','【メン限】秘密の実験','2026-11-12 13:00:00+00','',false,'observed','2026-11-11 01:00:00+00'),
             ('syncfc00001','{SOPHIA_CHANNEL}','UPCOMING','Free Chat','2026-11-12 14:00:00+00','FreeChat',false,'observed','2026-11-11 01:00:00+00'),
             ('syncout0001','{OUTSIDE_CH}','UPCOMING','Other Member Solo','2026-11-11 10:00:00+00','',false,'observed','2026-11-11 01:00:00+00');
             INSERT INTO youtube_video_availability(video_id,channel_id,provider,identity_confirmed,availability,method,evidence_sha256,scheduled_for,effective_at,observed_at,received_at) VALUES
             ('syncmem0001','{SOPHIA_CHANNEL}','youtubejs',true,'MEMBERS_ONLY','player_members_only',repeat('b',64),'2026-11-12 13:00:00+00','2026-11-12 13:00:00+00','2026-11-11 01:00:00+00','2026-11-11 01:00:00+00');"
        ))
        .await
        .expect("seed sync streams");
}

fn sync_context_reply() -> String {
    serde_json::json!({
        "rows": [
            {
                "index": 1,
                "title_ko": "실험 로그 잡담",
                "with_ko": [],
                "place_ko": "",
                "tags_ko": [],
                "note_ko": "",
                "terms": [{"source": "実験ログ", "ko": "실험 로그", "basis": "translated"}],
                "doubt_ko": ""
            },
            {
                "index": 2,
                "title_ko": "비밀 실험",
                "with_ko": [],
                "place_ko": "",
                "tags_ko": ["멤버십 한정"],
                "note_ko": "",
                "terms": [],
                "doubt_ko": ""
            }
        ]
    })
    .to_string()
}

async fn seed_memo_and_friend_terms(pipeline: &Pipeline, week: Week) {
    let memo = pipeline
        .shared
        .store
        .translation_memo()
        .await
        .expect("memo");
    pipeline
        .shared
        .store
        .save_translation_memo(memo.revision, "実験ログ는 실험 로그로 표기")
        .await
        .expect("save memo");
    let mut friend_row = planned_row(date!(2026 - 11 - 13), "20:00", "보드게임 합방", &["소피아"]);
    friend_row.terms = vec![Term {
        source: "実験室".to_owned(),
        ko: "연구실".to_owned(),
        basis: "memo".to_owned(),
    }];
    confirm_friend_poster_row(
        &pipeline.shared.store,
        (7401, datetime!(2026-11-09 01:00 UTC), week),
        friend_row,
    )
    .await;
}

fn assert_sync_prompt_contents(pipeline: &Pipeline) {
    let requests = pipeline.server.requests(":streamGenerateContent");
    assert_eq!(requests.len(), 1);
    let body = std::str::from_utf8(&requests[0].body).expect("utf8 prompt");
    for expected in [
        "Name table",
        "Glossary",
        "実験室",
        "実験ログ는 실험 로그로 표기",
        "メン限",
    ] {
        assert!(body.contains(expected), "missing {expected}");
    }
    for excluded in ["Free Chat", "보드게임 합방", "Other Member Solo"] {
        assert!(!body.contains(excluded), "unexpected {excluded}");
    }
}

async fn run_collected_sync(pipeline: &Pipeline) {
    pipeline
        .shared
        .sync_collected_schedules()
        .await
        .expect("sync collected");
}

async fn get_poster(pipeline: &Pipeline, id: i64) -> hololive_api_shared::scheduleposter::Poster {
    pipeline.shared.store.get(id).await.expect("poster")
}

async fn poster_rows_at(
    pipeline: &Pipeline,
    id: i64,
    on: time::Date,
) -> hololive_api_shared::scheduleposter::PosterSchedule {
    pipeline
        .shared
        .store
        .poster_rows(id, on)
        .await
        .expect("poster rows")
}

async fn request_retranslate(pipeline: &Pipeline, id: i64) {
    let rev = get_poster(pipeline, id).await.revision;
    pipeline
        .shared
        .store
        .request_rows(id, rev)
        .await
        .expect("request rows");
}

async fn assert_sync_card_and_isolation(pipeline: &Pipeline, poster_id: i64) {
    let store = &pipeline.shared.store;
    let card = store
        .published_member_rows(&CardRequest {
            channel_id: SOPHIA_CHANNEL.to_owned(),
            on: date!(2026 - 11 - 11),
        })
        .await
        .expect("card")
        .expect("found card");
    assert_eq!((card.provisional, card.poster_id), (true, poster_id));
    let summary: Vec<_> = card
        .rows
        .iter()
        .map(|r| {
            (
                r.day,
                r.start.as_str(),
                r.title_ko.as_str(),
                r.tags_ko.as_slice(),
            )
        })
        .collect();
    let mem: &[String] = &["멤버십 한정".to_owned()];
    assert_eq!(
        summary,
        [
            (date!(2026 - 11 - 11), "21:00", "실험 로그 잡담", &[][..]),
            (date!(2026 - 11 - 12), "22:00", "비밀 실험", mem),
            (date!(2026 - 11 - 13), "20:00", "보드게임 합방", &[][..]),
        ]
    );
    assert_eq!(
        store
            .published_rows(SOPHIA_CHANNEL, date!(2026 - 11 - 11))
            .await
            .expect("pub"),
        None
    );
    let notices = pipeline
        .texts("SELECT kind || ':' || poster_id FROM schedule_poster_notices")
        .await;
    assert_eq!(notices, ["published:7401"]);
}

#[tokio::test]
async fn collected_sync_translates_streams_with_prompt_context_and_isolates_official_paths() {
    let reply = sync_context_reply();
    let pipeline = Pipeline::new(false, move |seen| vertex_translation_reply(seen, &reply)).await;
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    seed_sync_context_streams(&pipeline.db).await;
    seed_memo_and_friend_terms(&pipeline, week).await;

    run_collected_sync(&pipeline).await;
    assert_sync_prompt_contents(&pipeline);

    let poster_id = collected_poster_id(SOPHIA_CHANNEL, week);
    let stored = get_poster(&pipeline, poster_id).await;
    assert_eq!(stored.candidate.post_url, COLLECTED_POST_URL);
    assert_eq!(
        (stored.review_status, stored.rows_status),
        (ReviewStatus::Confirmed, RowsStatus::Succeeded)
    );
    assert_sync_card_and_isolation(&pipeline, poster_id).await;
}

fn sequential_vertex_handler(
    calls: &Arc<AtomicUsize>,
    replies: &'static [&'static str],
) -> impl Fn(&Seen) -> Reply + Send + Sync + 'static {
    let calls = Arc::clone(calls);
    move |seen: &Seen| {
        if !seen.path().ends_with(":streamGenerateContent") {
            return Reply::json(404, "");
        }
        let idx = calls.fetch_add(1, Ordering::SeqCst);
        let body = replies
            .get(idx)
            .copied()
            .unwrap_or(replies[replies.len() - 1]);
        model_reply(body)
    }
}

async fn seed_session(
    db: &TestDatabase,
    (video_id, channel_id): (&str, &str),
    (title, scheduled_at): (&str, &str),
) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('{video_id}','{channel_id}','UPCOMING','{title}','{scheduled_at}','',false,'observed','{scheduled_at}');"
        ))
        .await
        .expect("seed session");
}

async fn polish_first_row(store: &Store, poster_id: i64, on: time::Date, title: &str) {
    let seen = store
        .poster_rows(poster_id, on)
        .await
        .expect("poster rows")
        .updated_at()
        .expect("updated_at")
        .replace_nanosecond(0)
        .expect("secs");
    store
        .polish_slot(
            poster_id,
            &SlotEdit {
                key: SlotKey::Row(1),
                seen,
                korean: Korean {
                    title_ko: title.to_owned(),
                    ..Korean::default()
                },
            },
        )
        .await
        .expect("polish");
}

async fn shift_session(db: &TestDatabase, video_id: &str, scheduled_at: &str) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "UPDATE youtube_live_sessions SET scheduled_start_time = '{scheduled_at}' WHERE video_id = '{video_id}';"
        ))
        .await
        .expect("shift");
}

#[tokio::test]
async fn collected_sync_reuses_unchanged_and_shifted_translations_and_preserves_polish() {
    let calls = Arc::new(AtomicUsize::new(0));
    let replies: &'static [&'static str] = &[
        r#"{"rows":[{"index":1,"title_ko":"첫 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        r#"{"rows":[{"index":1,"title_ko":"추가 노래방","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
    ];
    let pipeline = Pipeline::new(false, sequential_vertex_handler(&calls, replies)).await;
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    let on = date!(2026 - 11 - 11);
    let s1 = ("inc00000001", SOPHIA_CHANNEL);
    seed_session(&pipeline.db, s1, ("雑談1", "2026-11-11 12:00:00+00")).await;

    run_collected_sync(&pipeline).await;
    let first_at = get_poster(&pipeline, id).await.rows_extracted_at;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(get_poster(&pipeline, id).await.rows_extracted_at, first_at);

    shift_session(&pipeline.db, "inc00000001", "2026-11-11 12:05:00+00").await;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let shifted = poster_rows_at(&pipeline, id, on).await;
    assert_eq!(shifted.rows[0].start, "21:05");
    assert_eq!(shifted.rows[0].title_ko, "첫 잡담");

    polish_first_row(&pipeline.shared.store, id, on, "관리자 수정 잡담").await;
    let s2 = ("inc00000002", SOPHIA_CHANNEL);
    seed_session(&pipeline.db, s2, ("歌枠2", "2026-11-12 12:00:00+00")).await;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let after = poster_rows_at(&pipeline, id, on).await;
    assert_eq!(after.rows.len(), 2);
    assert_eq!(after.rows[0].title_ko, "관리자 수정 잡담");
    assert!(after.rows[0].edited_at.is_some());
    assert_eq!(after.rows[1].title_ko, "추가 노래방");
}

#[tokio::test]
async fn collected_sync_honors_request_rows_and_records_forced_failure() {
    let calls = Arc::new(AtomicUsize::new(0));
    let replies: &'static [&'static str] = &[
        r#"{"rows":[{"index":1,"title_ko":"초기 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        r#"{"rows":[{"index":1,"title_ko":"재번역 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        r#"{"rows":[{"index":1,"title_ko":""}]}"#,
    ];
    let mut pipeline = Pipeline::new(false, sequential_vertex_handler(&calls, replies)).await;
    pipeline.shared.clock = Arc::new(|| datetime!(2099-11-11 12:00 UTC));
    let week = Week::new(date!(2099 - 11 - 09), date!(2099 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    let on = date!(2099 - 11 - 11);
    seed_session(
        &pipeline.db,
        ("req00000001", SOPHIA_CHANNEL),
        ("雑談1", "2099-11-11 12:00:00+00"),
    )
    .await;

    run_collected_sync(&pipeline).await;
    polish_first_row(&pipeline.shared.store, id, on, "관리자 수정").await;

    request_retranslate(&pipeline, id).await;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let refreshed = poster_rows_at(&pipeline, id, on).await;
    assert_eq!(refreshed.rows[0].title_ko, "재번역 잡담");
    assert!(refreshed.rows[0].edited_at.is_none());

    request_retranslate(&pipeline, id).await;
    run_collected_sync(&pipeline).await;
    let failed = get_poster(&pipeline, id).await;
    assert_eq!(failed.rows_status, RowsStatus::Failed);
    let calls_after_fail = calls.load(Ordering::SeqCst);

    run_collected_sync(&pipeline).await;
    let still_failed = get_poster(&pipeline, id).await;
    assert_eq!(still_failed.rows_status, RowsStatus::Failed);
    assert_eq!(still_failed.rows_error, failed.rows_error);
    assert_eq!(calls.load(Ordering::SeqCst), calls_after_fail);
}

fn poison_vertex_handler(
    calls: &Arc<AtomicUsize>,
    poison_healed: &Arc<std::sync::atomic::AtomicBool>,
) -> impl Fn(&Seen) -> Reply + Send + Sync + 'static {
    let calls = Arc::clone(calls);
    let poison_healed = Arc::clone(poison_healed);
    move |seen: &Seen| {
        if !seen.path().ends_with(":streamGenerateContent") {
            return Reply::json(404, "");
        }
        calls.fetch_add(1, Ordering::SeqCst);
        let body = std::str::from_utf8(&seen.body).unwrap_or_default();
        if body.contains("POISON_TITLE") && !poison_healed.load(Ordering::SeqCst) {
            return Reply::json(400, r#"{"error":{"code":400,"message":"blocked"}}"#);
        }
        if body.contains("POISON_TITLE") {
            return model_reply(
                r#"{"rows":[{"index":1,"title_ko":"복구된 방송","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
            );
        }
        model_reply(
            r#"{"rows":[{"index":1,"title_ko":"정상 방송","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        )
    }
}

fn row_counting_poison_handler(
    calls: &Arc<AtomicUsize>,
) -> impl Fn(&Seen) -> Reply + Send + Sync + 'static {
    let calls = Arc::clone(calls);
    move |seen: &Seen| {
        if !seen.path().ends_with(":streamGenerateContent") {
            return Reply::json(404, "");
        }
        calls.fetch_add(1, Ordering::SeqCst);
        let body = std::str::from_utf8(&seen.body).unwrap_or_default();
        if body.contains("POISON_TITLE") {
            return Reply::json(400, r#"{"error":{"code":400,"message":"blocked"}}"#);
        }
        let rows = body.rsplit_once("Rows:").map_or("", |(_, rest)| rest);
        let translated: Vec<String> = (1..=rows.matches("\\n").count())
            .take_while(|k| rows.contains(&format!("\\n{k}. ")))
            .map(|k| {
                format!(
                    r#"{{"index":{k},"title_ko":"정상 방송","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}}"#
                )
            })
            .collect();
        model_reply(&format!(r#"{{"rows":[{}]}}"#, translated.join(",")))
    }
}

#[tokio::test]
async fn collected_sync_isolates_a_failing_row_from_a_batch_above_eight_rows() {
    let calls = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(std::sync::Mutex::new(datetime!(2026-11-11 12:00 UTC)));
    let clock_ref = Arc::clone(&clock);
    let mut pipeline = Pipeline::new(false, row_counting_poison_handler(&calls)).await;
    pipeline.shared.clock = Arc::new(move || *clock_ref.lock().expect("clock"));
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    let on = date!(2026 - 11 - 11);

    for n in 1..=9 {
        seed_session(
            &pipeline.db,
            (&format!("ok{n:09}"), SOPHIA_CHANNEL),
            (
                &format!("通常雑談{n}"),
                &format!("2026-11-12 {n:02}:00:00+00"),
            ),
        )
        .await;
    }
    seed_session(
        &pipeline.db,
        ("bad00000001", SOPHIA_CHANNEL),
        ("POISON_TITLE", "2026-11-13 12:00:00+00"),
    )
    .await;
    run_collected_sync(&pipeline).await;
    let rows = poster_rows_at(&pipeline, id, on).await.rows;
    assert_eq!(rows.len(), 9);
    assert!(rows.iter().all(|row| row.title_ko == "정상 방송"));

    let after_isolate = calls.load(Ordering::SeqCst);
    *clock.lock().expect("clock") = datetime!(2026-11-11 12:01 UTC);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), after_isolate);
    assert_eq!(poster_rows_at(&pipeline, id, on).await.rows.len(), 9);
}

#[tokio::test]
async fn collected_sync_isolates_failing_row_and_backs_off_until_cooldown_expires() {
    let calls = Arc::new(AtomicUsize::new(0));
    let healed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let clock = Arc::new(std::sync::Mutex::new(datetime!(2026-11-11 12:00 UTC)));
    let clock_ref = Arc::clone(&clock);
    let mut pipeline = Pipeline::new(false, poison_vertex_handler(&calls, &healed)).await;
    pipeline.shared.clock = Arc::new(move || *clock_ref.lock().expect("clock"));
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    let on = date!(2026 - 11 - 11);

    seed_session(
        &pipeline.db,
        ("ok000000001", SOPHIA_CHANNEL),
        ("通常雑談", "2026-11-11 12:00:00+00"),
    )
    .await;
    seed_session(
        &pipeline.db,
        ("bad00000001", SOPHIA_CHANNEL),
        ("POISON_TITLE", "2026-11-12 12:00:00+00"),
    )
    .await;
    run_collected_sync(&pipeline).await;
    assert_eq!(poster_rows_at(&pipeline, id, on).await.rows.len(), 1);
    assert_eq!(
        poster_rows_at(&pipeline, id, on).await.rows[0].title_ko,
        "정상 방송"
    );

    let after_isolate = calls.load(Ordering::SeqCst);
    *clock.lock().expect("clock") = datetime!(2026-11-11 12:01 UTC);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), after_isolate);

    healed.store(true, Ordering::SeqCst);
    *clock.lock().expect("clock") = datetime!(2026-11-11 12:11 UTC);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), after_isolate + 1);
    let rows = poster_rows_at(&pipeline, id, on).await.rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].title_ko, "복구된 방송");
}

async fn refuse_row_inserts(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(
            "CREATE FUNCTION refuse_schedule_rows() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'injected save failure'; END $$;
             CREATE TRIGGER refuse_schedule_rows BEFORE INSERT ON schedule_poster_rows
             FOR EACH ROW EXECUTE FUNCTION refuse_schedule_rows();",
        )
        .await
        .expect("refuse row inserts");
}

async fn allow_row_inserts(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute("DROP TRIGGER refuse_schedule_rows ON schedule_poster_rows;")
        .await
        .expect("allow row inserts");
}

async fn sync_twice_with_refused_saves(pipeline: &Pipeline) {
    for _ in 0..2 {
        pipeline
            .shared
            .sync_collected_schedules()
            .await
            .expect_err("the save is refused");
    }
}

async fn stored_titles(pipeline: &Pipeline, id: i64, on: time::Date) -> Vec<String> {
    let rows = poster_rows_at(pipeline, id, on).await.rows;
    rows.into_iter().map(|row| row.title_ko).collect()
}

#[tokio::test]
async fn collected_sync_retries_a_refused_save_without_translating_again() {
    let calls = Arc::new(AtomicUsize::new(0));
    let replies: &'static [&'static str] = &[
        r#"{"rows":[{"index":1,"title_ko":"첫 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""},{"index":2,"title_ko":"둘째 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
    ];
    let pipeline = Pipeline::new(false, sequential_vertex_handler(&calls, replies)).await;
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    for (video, at) in [
        ("sav00000001", "2026-11-11 12:00:00+00"),
        ("sav00000002", "2026-11-12 12:00:00+00"),
    ] {
        seed_session(&pipeline.db, (video, SOPHIA_CHANNEL), ("雑談", at)).await;
    }

    refuse_row_inserts(&pipeline.db).await;
    sync_twice_with_refused_saves(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    allow_row_inserts(&pipeline.db).await;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        stored_titles(&pipeline, id, date!(2026 - 11 - 11)).await,
        ["첫 잡담", "둘째 잡담"]
    );
}

#[tokio::test]
async fn each_requested_retranslation_calls_the_model_once_despite_refused_saves() {
    let calls = Arc::new(AtomicUsize::new(0));
    let replies: &'static [&'static str] = &[
        r#"{"rows":[{"index":1,"title_ko":"초기 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        r#"{"rows":[{"index":1,"title_ko":"신규 노래방","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        r#"{"rows":[{"index":1,"title_ko":"재번역 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""},{"index":2,"title_ko":"재번역 노래방","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        r#"{"rows":[{"index":1,"title_ko":"최종 잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""},{"index":2,"title_ko":"최종 노래방","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
    ];
    let mut pipeline = Pipeline::new(false, sequential_vertex_handler(&calls, replies)).await;
    pipeline.shared.clock = Arc::new(|| datetime!(2099-11-11 12:00 UTC));
    let week = Week::new(date!(2099 - 11 - 09), date!(2099 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    let on = date!(2099 - 11 - 11);
    let first = ("req00000001", SOPHIA_CHANNEL);
    seed_session(&pipeline.db, first, ("雑談1", "2099-11-11 12:00:00+00")).await;
    run_collected_sync(&pipeline).await;

    let second = ("req00000002", SOPHIA_CHANNEL);
    seed_session(&pipeline.db, second, ("歌枠2", "2099-11-12 12:00:00+00")).await;
    refuse_row_inserts(&pipeline.db).await;
    sync_twice_with_refused_saves(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    request_retranslate(&pipeline, id).await;
    sync_twice_with_refused_saves(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    allow_row_inserts(&pipeline.db).await;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        stored_titles(&pipeline, id, on).await,
        ["재번역 잡담", "재번역 노래방"]
    );

    request_retranslate(&pipeline, id).await;
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(
        stored_titles(&pipeline, id, on).await,
        ["최종 잡담", "최종 노래방"]
    );
}

#[tokio::test]
async fn collected_sync_keeps_isolated_translations_when_the_model_pauses() {
    let available = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answers = Arc::clone(&available);
    let pipeline = Pipeline::new(false, move |seen| {
        if !seen.path().ends_with(":streamGenerateContent") {
            return Reply::json(404, "");
        }
        let body = seen.text();
        match (body.contains("通常雑談"), body.contains("POISON_TITLE")) {
            (true, true) => Reply::json(400, r#"{"error":{"code":400,"message":"blocked"}}"#),
            (true, false) => model_reply(
                r#"{"rows":[{"index":1,"title_ko":"정상 방송","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
            ),
            (false, _) if answers.load(Ordering::SeqCst) => model_reply(
                r#"{"rows":[{"index":1,"title_ko":"복구된 방송","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
            ),
            (false, _) => {
                Reply::json(503, r#"{"error":{"code":503,"message":"unavailable"}}"#)
            }
        }
    })
    .await;
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);
    for (video, title, at) in [
        ("ok000000001", "通常雑談", "2026-11-11 12:00:00+00"),
        ("bad00000001", "POISON_TITLE", "2026-11-12 12:00:00+00"),
    ] {
        seed_session(&pipeline.db, (video, SOPHIA_CHANNEL), (title, at)).await;
    }

    run_collected_sync(&pipeline).await;
    assert!(pipeline.shared.store.get(id).await.is_err());
    available.store(true, Ordering::SeqCst);
    run_collected_sync(&pipeline).await;
    let normal_calls = pipeline
        .server
        .requests(":streamGenerateContent")
        .iter()
        .filter(|seen| seen.text().contains("通常雑談"))
        .count();
    assert_eq!(normal_calls, 2);
    assert_eq!(
        stored_titles(&pipeline, id, date!(2026 - 11 - 11)).await,
        ["정상 방송", "복구된 방송"]
    );
}

fn pausable_vertex_handler(
    calls: &Arc<AtomicUsize>,
    pause: &Arc<std::sync::atomic::AtomicBool>,
) -> impl Fn(&Seen) -> Reply + Send + Sync + 'static {
    let calls = Arc::clone(calls);
    let pause = Arc::clone(pause);
    move |seen: &Seen| {
        if !seen.path().ends_with(":streamGenerateContent") {
            return Reply::json(404, "");
        }
        calls.fetch_add(1, Ordering::SeqCst);
        if pause.load(Ordering::SeqCst) {
            return Reply::json(503, r#"{"error":{"code":503,"message":"unavailable"}}"#);
        }
        model_reply(
            r#"{"rows":[{"index":1,"title_ko":"수집 일정","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#,
        )
    }
}

#[tokio::test]
async fn collected_sync_expires_on_empty_revives_and_yields_to_official() {
    let calls = Arc::new(AtomicUsize::new(0));
    let pause = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pipeline = Pipeline::new(false, pausable_vertex_handler(&calls, &pause)).await;
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let id = collected_poster_id(SOPHIA_CHANNEL, week);

    seed_session(
        &pipeline.db,
        ("exp00000001", SOPHIA_CHANNEL),
        ("雑談", "2026-11-11 12:00:00+00"),
    )
    .await;
    run_collected_sync(&pipeline).await;
    assert_eq!(
        get_poster(&pipeline, id).await.review_status,
        ReviewStatus::Confirmed
    );

    let admin = pipeline.db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(
            "UPDATE youtube_live_sessions SET status = 'ENDED' WHERE video_id = 'exp00000001';
             INSERT INTO youtube_live_reconciliation_heads(video_id,status,end_reason) VALUES ('exp00000001','ENDED','CANCELLED_BEFORE_LIVE');",
        )
        .await
        .expect("cancel");
    run_collected_sync(&pipeline).await;
    assert_eq!(
        get_poster(&pipeline, id).await.review_status,
        ReviewStatus::Expired
    );

    seed_session(
        &pipeline.db,
        ("rev00000001", SOPHIA_CHANNEL),
        ("復活配信", "2026-11-12 12:00:00+00"),
    )
    .await;
    run_collected_sync(&pipeline).await;
    assert_eq!(
        get_poster(&pipeline, id).await.review_status,
        ReviewStatus::Confirmed
    );

    pipeline.publish_rows().await;
    assert_eq!(
        get_poster(&pipeline, id).await.review_status,
        ReviewStatus::Expired
    );
    let before = calls.load(Ordering::SeqCst);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn collected_sync_honors_admin_reject_and_pauses_on_unavailable() {
    let calls = Arc::new(AtomicUsize::new(0));
    let pause = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pipeline = Pipeline::new(false, pausable_vertex_handler(&calls, &pause)).await;
    let week = Week::new(date!(2026 - 11 - 09), date!(2026 - 11 - 15)).expect("week");
    let koyori_id = collected_poster_id(KOYORI_CH, week);

    seed_session(
        &pipeline.db,
        ("koy00000001", KOYORI_CH),
        ("朝こよ", "2026-11-12 00:00:00+00"),
    )
    .await;
    run_collected_sync(&pipeline).await;
    let rev = get_poster(&pipeline, koyori_id).await.revision;
    pipeline
        .shared
        .store
        .reject(koyori_id, rev)
        .await
        .expect("reject");
    let after_reject = calls.load(Ordering::SeqCst);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), after_reject);
    assert_eq!(
        get_poster(&pipeline, koyori_id).await.review_status,
        ReviewStatus::Rejected
    );

    seed_session(
        &pipeline.db,
        ("pau00000001", FRIEND_CH),
        ("休止1", "2026-11-12 12:00:00+00"),
    )
    .await;
    seed_session(
        &pipeline.db,
        ("pau00000002", THIRD_CH),
        ("休止2", "2026-11-12 13:00:00+00"),
    )
    .await;
    pause.store(true, Ordering::SeqCst);
    let before_pause = calls.load(Ordering::SeqCst);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), before_pause + 3);
    let third = collected_poster_id(THIRD_CH, week);
    assert!(pipeline.shared.store.get(third).await.is_err());
}
