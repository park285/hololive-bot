use std::sync::Arc;

use hololive_dbtest::TestDatabase;
use hololive_shared::member::{Member, Roster};
use hololive_shared::postgres::Querier;
use time::macros::{date, datetime};
use time::{Duration, OffsetDateTime};

use super::dedup::{BuildContext, build_schedule_rows};
use super::filter::is_noise;
use super::query::{RawStream, StreamStatus};
use super::reverse::collect_reverse_collabs;
use super::title::{auto_tags, clean_title};
use super::{CollectedRequest, Reader, week_bounds};
mod matching;

use crate::officialidentity::Directory;
use crate::scheduleposter::{
    Candidate, Change, ChangeKind, PublishedSchedule, Row, RowStatus, Store, WEEKLY_POST_MIN, Week,
};

const ROLE: &str = "hololive_runtime";
const TARGET_CH: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const FRIEND_CH: &str = "UCy9mgxB8pn2C4aNK_MPthDQ";
const THIRD_CH: &str = "UCSjQDxud2HkAO2DVD3lwxmw";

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

fn base_stream(video_id: &str, host: &str, title: &str, starts_at: OffsetDateTime) -> RawStream {
    RawStream {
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

fn sample_own_streams() -> Vec<RawStream> {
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

fn sample_guest_streams() -> Vec<RawStream> {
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

fn sample_dedup_streams() -> Vec<RawStream> {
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

    let friend = PublishedSchedule {
        poster_id: 101,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![matched, future],
        changes: vec![synthetic],
    };
    let third = PublishedSchedule {
        poster_id: 102,
        week,
        extracted_at: datetime!(2026-12-15 02:00 UTC),
        posted_at: datetime!(2026-12-15 01:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![third_dup],
        changes: Vec::new(),
    };
    vec![(FRIEND_CH.to_owned(), friend), (THIRD_CH.to_owned(), third)]
}

async fn seed_pg_streams(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,short_korean_name,org,sync_source) VALUES
             (980101,'sopia','{TARGET_CH}','Sorashina Sopia','空科そぴあ','소피아','Hololive','manual'),
             (980102,'tsuzuri','{FRIEND_CH}','Tsuzuri','綴理','츠즈리','Hololive','manual');
             INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('ownlive0001','{TARGET_CH}','UPCOMING','【雑談】実験メモ【空科そぴあ/ホロライブ】 #そぴあ','2026-12-16 12:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:05:30+00'),
             ('freechat001','{TARGET_CH}','UPCOMING','Free Chat','2026-12-16 14:00:00+00',NULL,NULL,'FreeChat',false,'observed','2026-12-16 01:05:30+00'),
             ('premvid0001','{TARGET_CH}','UPCOMING','MV Premiere','2026-12-16 15:00:00+00',NULL,NULL,'',true,'observed','2026-12-16 01:05:30+00'),
             ('guestlv0001','{FRIEND_CH}','ENDED','Collab Stream','2026-12-15 11:00:00+00','2026-12-15 11:00:00+00','2026-12-15 12:30:00+00','',false,'observed','2026-12-15 12:30:00+00');
             INSERT INTO youtube_video_availability(video_id,channel_id,provider,identity_confirmed,availability,method,evidence_sha256,scheduled_for,effective_at,observed_at,received_at) VALUES
             ('ownlive0001','{TARGET_CH}','youtubejs',true,'MEMBERS_ONLY','player_members_only',repeat('a',64),'2026-12-16 12:00:00+00','2026-12-16 12:00:00+00','2026-12-16 01:00:00+00','2026-12-16 01:00:00+00');
             INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,ended_at,is_live,collabo_talent_names,updated_at) VALUES
             ('g','hololive_official','ext-guest','guestlv0001','{FRIEND_CH}','Collab Stream','2026-12-15 11:00:00+00','2026-12-15 12:30:00+00',false,ARRAY['空科そぴあ'],'2026-12-15 12:35:00+00');"
        ))
        .await
        .expect("seed streams");
}

async fn seed_friend_poster(store: &Store, week: Week) {
    let candidate = Candidate {
        id: 7001,
        channel_id: FRIEND_CH.to_owned(),
        x_user_id: "7001".to_owned(),
        post_url: "https://x.com/i/status/7001".to_owned(),
        image_url: "https://pbs.twimg.com/media/p.jpg".to_owned(),
        text_excerpt: "weekly".to_owned(),
        posted_at: datetime!(2026-12-14 01:00 UTC),
    };
    store
        .insert_candidates(&[candidate], false)
        .await
        .expect("insert poster");
    let rev = store.get(7001).await.expect("get").revision;
    store.confirm(7001, rev, week).await.expect("confirm");
    let pending = store
        .pending_rows(week.end(), 10)
        .await
        .expect("pending")
        .into_iter()
        .find(|item| item.id == 7001)
        .expect("pending 7001");
    let rev_row = planned_row(
        date!(2026 - 12 - 19),
        "22:00",
        "주말 보드게임 합방",
        &["소피아"],
    );
    store
        .record_rows(&pending, &[rev_row], 0)
        .await
        .expect("record rows");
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
        member(
            10,
            "UC6eWCld0KwmyHFbAqK3V-Rw",
            ("Hakui Koyori", "博衣こより", "코요리"),
        ),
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
    clean_title(raw, roster.find("UC6eWCld0KwmyHFbAqK3V-Rw"), &roster)
}

#[test]
fn title_cleanup_strips_trailing_signatures_and_hashtags_only() {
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
fn auto_tags_maps_membership_and_selected_genres_without_duplicates() {
    assert_eq!(
        auto_tags(Some("MEMBERS_ONLY"), Some("membership")),
        ["멤버십"]
    );
    assert_eq!(
        auto_tags(Some("MEMBERS_ONLY"), Some("asmr")),
        ["멤버십", "ASMR"]
    );
    assert_eq!(auto_tags(Some("PUBLIC"), Some("singing")), ["노래"]);
    assert_eq!(auto_tags(Some("PUBLIC"), Some("watchalong")), ["동시시청"]);
    assert_eq!(auto_tags(Some("PUBLIC"), Some("event")), ["이벤트"]);
    assert_eq!(auto_tags(Some("PUBLIC"), Some("game")), [] as [&str; 0]);
    assert_eq!(auto_tags(Some("PUBLIC"), Some("talk")), [] as [&str; 0]);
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
    let flags = [
        is_noise(&free_topic, now),
        is_noise(&free_title, now),
        is_noise(&short, now),
        is_noise(&premiere, now),
        is_noise(&normal_talk, now),
    ];
    assert_eq!(flags, [true, true, true, true, false]);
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
    let flags = [
        is_noise(&unavail, now),
        is_noise(&ghost, now),
        is_noise(&short_ended, now),
        is_noise(&unarchived, now),
    ];
    assert_eq!(flags, [true, true, true, false]);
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

    let flags = [
        is_noise(&cancelled, now),
        is_noise(&absent, now),
        is_noise(&unresolvable, now),
        is_noise(&started_absent, now),
        is_noise(&null_premiere, now),
    ];
    assert_eq!(flags, [true, true, true, false, false]);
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
    (
        FRIEND_CH.to_owned(),
        PublishedSchedule {
            poster_id: 200,
            week: prev_week,
            extracted_at: datetime!(2026-12-08 01:00 UTC),
            posted_at: datetime!(2026-12-08 00:00 UTC),
            rows_pending: false,
            rows_day_shift: 0,
            rows: vec![prev_sun, leaked_out_of_week],
            changes: Vec::new(),
        },
    )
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
    let curr_poster = PublishedSchedule {
        poster_id: 201,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![next_mon, night, morning, overflow, ext_over],
        changes: Vec::new(),
    };
    vec![
        prev_week_friend_poster(),
        (FRIEND_CH.to_owned(), curr_poster),
    ]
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
    let (rows, _) = build_schedule_rows(&ctx, Vec::new(), reverse);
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
    let make_poster = |id, day, start, title| PublishedSchedule {
        poster_id: id,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![planned_row(day, start, title, &["소피아"])],
        changes: Vec::new(),
    };
    vec![
        (
            FRIEND_CH.to_owned(),
            make_poster(301, date!(2026 - 12 - 17), "21:00", "츠즈리 합방"),
        ),
        (
            THIRD_CH.to_owned(),
            make_poster(302, date!(2026 - 12 - 17), "21:15", "쿄코 합방"),
        ),
    ]
}

fn isolation_streams() -> Vec<RawStream> {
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
    let (rows, _) = build_schedule_rows(&ctx, isolation_streams(), reverse);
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

#[test]
fn dedup_merges_sources_caps_guests_and_upgrades_matched_reverse_collabs() {
    let roster = sample_roster();
    let now = datetime!(2026-12-16 09:00 UTC);
    let week = week_bounds(date!(2026 - 12 - 16));
    let others = sample_other_posters(week);
    let reverse = collect_reverse_collabs(TARGET_CH, week, &roster, &others);
    assert_eq!(reverse.len(), 2);

    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now,
        roster: &roster,
    };
    let (rows, watermark) = build_schedule_rows(&ctx, sample_dedup_streams(), reverse);
    let summary: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.day,
                r.start.as_str(),
                r.title_ko.as_str(),
                r.place_ko.as_str(),
                r.with_ko.len(),
                r.tags_ko.as_slice(),
            )
        })
        .collect();
    let expected_tags: &[String] = &["합방".to_owned()];
    assert!(watermark.is_some());
    assert_eq!(
        summary,
        [
            (
                date!(2026 - 12 - 16),
                "21:00",
                "【雑談】実験ログ",
                "",
                0,
                &[][..]
            ),
            (
                date!(2026 - 12 - 17),
                "21:00",
                "슈퍼 버니맨",
                "츠즈리 채널",
                1,
                expected_tags
            ),
            (date!(2026 - 12 - 19), "20:00", "3인 마크", "", 2, &[][..]),
        ]
    );
}

#[tokio::test]
async fn reader_queries_postgres_streams_guests_and_other_confirmed_posters() {
    let db = TestDatabase::new().await;
    seed_pg_streams(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let store = Store::new(pool.clone());
    let week = week_bounds(date!(2026 - 12 - 16));
    seed_friend_poster(&store, week).await;

    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)), store);
    let schedule = reader
        .collected_member_week(&CollectedRequest {
            channel_id: TARGET_CH.to_owned(),
            on: date!(2026 - 12 - 16),
            now: datetime!(2026-12-16 09:00 UTC),
        })
        .await
        .expect("collected query")
        .expect("non-empty collected schedule");

    assert_eq!(schedule.week, week);
    assert_eq!(schedule.rows.len(), 3, "{:?}", schedule.rows);
    assert_eq!(schedule.rows[0].day, date!(2026 - 12 - 15));
    assert_eq!(schedule.rows[0].place_ko, "츠즈리 채널");
    assert_eq!(schedule.rows[0].with_ko, ["츠즈리"]);
    assert_eq!(schedule.rows[1].day, date!(2026 - 12 - 16));
    assert_eq!(schedule.rows[1].title_ko, "【雑談】実験メモ");
    assert_eq!(schedule.rows[1].tags_ko, ["멤버십"]);
    assert_eq!(schedule.rows[2].day, date!(2026 - 12 - 19));
    assert_eq!(schedule.rows[2].title_ko, "주말 보드게임 합방");
    assert_eq!(schedule.rows[2].with_ko, ["츠즈리"]);

    let empty = reader
        .collected_member_week(&CollectedRequest {
            channel_id: TARGET_CH.to_owned(),
            on: date!(2026 - 11 - 04),
            now: datetime!(2026-11-04 09:00 UTC),
        })
        .await
        .expect("empty week query");
    assert!(empty.is_none());
}

async fn seed_pg_edge_streams(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,short_korean_name,org,sync_source) VALUES
             (980201,'sopia','{TARGET_CH}','Sorashina Sopia','空科そぴあ','소피아','Hololive','manual'),
             (980202,'tsuzuri','{FRIEND_CH}','Tsuzuri','綴理','츠즈리','Hololive','manual');
             INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('nullprem001','{TARGET_CH}','UPCOMING','Null Premiere Live','2026-12-16 12:00:00+00',NULL,NULL,'',NULL,'observed','2026-12-16 01:00:00+00'),
             ('cancelsess1','{TARGET_CH}','ENDED','Cancelled Live','2026-12-16 13:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('nulltime001','{TARGET_CH}','UPCOMING','Null Time Live',NULL,NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('movedout001','{TARGET_CH}','UPCOMING','Rescheduled Out','2026-12-25 10:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00');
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

async fn seed_split_friend_posters(store: &Store) {
    confirm_friend_poster_row(
        store,
        (
            7101,
            datetime!(2026-12-10 01:00 UTC),
            Week::new(date!(2026 - 12 - 10), date!(2026 - 12 - 16)).expect("w1"),
        ),
        planned_row(
            date!(2026 - 12 - 15),
            "20:00",
            "앞쪽 분할 포스터 합방",
            &["소피아"],
        ),
    )
    .await;
    confirm_friend_poster_row(
        store,
        (
            7102,
            datetime!(2026-12-16 01:00 UTC),
            Week::new(date!(2026 - 12 - 17), date!(2026 - 12 - 23)).expect("w2"),
        ),
        planned_row(
            date!(2026 - 12 - 19),
            "20:00",
            "뒤쪽 분할 포스터 합방",
            &["소피아"],
        ),
    )
    .await;
}

#[tokio::test]
async fn reader_handles_null_premiere_cancelled_null_session_times_and_split_posters() {
    let db = TestDatabase::new().await;
    seed_pg_edge_streams(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let store = Store::new(pool.clone());
    seed_split_friend_posters(&store).await;

    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)), store);
    let schedule = reader
        .collected_member_week(&CollectedRequest {
            channel_id: TARGET_CH.to_owned(),
            on: date!(2026 - 12 - 16),
            now: datetime!(2026-12-16 09:00 UTC),
        })
        .await
        .expect("collected query")
        .expect("non-empty collected schedule");
    let titles: Vec<_> = schedule
        .rows
        .iter()
        .map(|row| (row.day, row.title_ko.as_str()))
        .collect();
    assert_eq!(
        titles,
        [
            (date!(2026 - 12 - 15), "앞쪽 분할 포스터 합방"),
            (date!(2026 - 12 - 16), "Null Premiere Live"),
            (date!(2026 - 12 - 17), "Null Time Live"),
            (date!(2026 - 12 - 18), "Official Guest Collab"),
            (date!(2026 - 12 - 19), "뒤쪽 분할 포스터 합방"),
        ]
    );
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
    let make = |poster_id, row| PublishedSchedule {
        poster_id,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![row],
        changes: Vec::new(),
    };
    vec![
        (THIRD_CH.to_owned(), make(401, third_rev)),
        (FRIEND_CH.to_owned(), make(402, friend_rev)),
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
    let (rows, _) = build_schedule_rows(&ctx, vec![target_collab, friend_hosted], reverse);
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
    let old_poster = PublishedSchedule {
        poster_id: 501,
        week,
        extracted_at: datetime!(2026-12-14 01:00 UTC),
        posted_at: datetime!(2026-12-14 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![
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
        changes: vec![synthetic],
    };
    let revised = PublishedSchedule {
        poster_id: 502,
        week: Week::new(date!(2026 - 12 - 16), date!(2026 - 12 - 20)).expect("rev"),
        extracted_at: datetime!(2026-12-16 02:00 UTC),
        posted_at: datetime!(2026-12-16 01:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![planned_row(
            date!(2026 - 12 - 18),
            "20:00",
            "금요일 새 합방",
            &["소피아"],
        )],
        changes: Vec::new(),
    };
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

async fn seed_pg_round2_streams(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,short_korean_name,org,sync_source) VALUES
             (980301,'sopia','{TARGET_CH}','Sorashina Sopia','空科そぴあ','소피아','Hololive','manual'),
             (980302,'tsuzuri','{FRIEND_CH}','Tsuzuri','綴理','츠즈리','Hololive','manual');
             INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('lowconf0001','{TARGET_CH}','ENDED','Low Confidence Sing','2026-12-15 11:00:00+00','2026-12-15 11:00:00+00','2026-12-15 12:00:00+00','',false,'observed','2026-12-15 12:00:00+00'),
             ('okconf00001','{TARGET_CH}','UPCOMING','High Confidence Sing','2026-12-16 11:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('offnull0001','{TARGET_CH}','UPCOMING','Official Null Start',NULL,NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('absent00001','{TARGET_CH}','ENDED','Absent Never Live','2026-12-16 12:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00'),
             ('unres000001','{TARGET_CH}','ENDED','Deleted Never Live','2026-12-16 13:00:00+00',NULL,NULL,'',false,'observed','2026-12-16 01:00:00+00');
             INSERT INTO youtube_broadcast_type_decisions(video_id,title,outcome,broadcast_type,confidence,model) VALUES
             ('lowconf0001','Low Confidence Sing','decided','singing',0.29,'gemini-decision-2'),
             ('okconf00001','High Confidence Sing','decided','singing',0.30,'gemini-decision-2');
             INSERT INTO youtube_live_reconciliation_heads(video_id,status,end_reason) VALUES
             ('absent00001','ENDED','SCOPED_ABSENCE'),
             ('unres000001','ENDED','UNRESOLVABLE_VIDEO');
             INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,ended_at,is_live,collabo_talent_names,updated_at) VALUES
             ('g','hololive_official','ext-offnull','offnull0001','','Official Null Start','2026-12-17 11:00:00+00',NULL,false,ARRAY[]::text[],'2026-12-16 02:00:00+00');"
        ))
        .await
        .expect("seed round2 streams");
}

async fn seed_prev_week_late_night_poster(store: &Store) {
    confirm_friend_poster_row(
        store,
        (
            7201,
            datetime!(2026-12-07 01:00 UTC),
            Week::new(date!(2026 - 12 - 07), date!(2026 - 12 - 13)).expect("prev"),
        ),
        planned_row(
            date!(2026 - 12 - 13),
            "25:00",
            "전주 일요일 심야 합방",
            &["소피아"],
        ),
    )
    .await;
}

#[tokio::test]
async fn reader_enforces_confidence_official_null_start_reconciliation_and_carryover() {
    let db = TestDatabase::new().await;
    seed_pg_round2_streams(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let store = Store::new(pool.clone());
    seed_prev_week_late_night_poster(&store).await;

    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)), store);
    let schedule = reader
        .collected_member_week(&CollectedRequest {
            channel_id: TARGET_CH.to_owned(),
            on: date!(2026 - 12 - 16),
            now: datetime!(2026-12-16 09:00 UTC),
        })
        .await
        .expect("collected query")
        .expect("non-empty");
    let rows: Vec<_> = schedule
        .rows
        .iter()
        .map(|row| (row.day, row.start.as_str(), row.title_ko.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (date!(2026 - 12 - 14), "01:00", "전주 일요일 심야 합방"),
            (date!(2026 - 12 - 15), "20:00", "Low Confidence Sing"),
            (date!(2026 - 12 - 16), "20:00", "High Confidence Sing"),
            (date!(2026 - 12 - 17), "20:00", "Official Null Start"),
        ]
    );
    let tags: Vec<_> = schedule.rows.iter().map(|r| r.tags_ko.as_slice()).collect();
    assert_eq!(tags[1], [] as [&str; 0]);
    assert_eq!(tags[2], ["노래"]);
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
    let friend = PublishedSchedule {
        poster_id: 601,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![cancelled_row, kept_row],
        changes: vec![added_change, cancel_change],
    };
    let reverse =
        collect_reverse_collabs(TARGET_CH, week, &roster, &[(FRIEND_CH.to_owned(), friend)]);
    let titles: Vec<_> = reverse.iter().map(|c| c.korean.title_ko.as_str()).collect();
    assert_eq!(titles, ["유지된 원본 합방"]);
}

fn multi_pov_target_streams() -> Vec<RawStream> {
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
    let friend_poster = PublishedSchedule {
        poster_id: 611,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![planned_row(
            date!(2026 - 12 - 17),
            "21:00",
            "아소비대 마리오카트",
            &["소피아", "쿄코"],
        )],
        changes: Vec::new(),
    };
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
    let (rows, _) = build_schedule_rows(&ctx, multi_pov_target_streams(), reverse);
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

fn guest_only_multi_pov_streams() -> Vec<RawStream> {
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
    let (rows, _) = build_schedule_rows(&ctx, guest_only_multi_pov_streams(), Vec::new());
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
}

fn cap_and_non_roster_streams() -> Vec<RawStream> {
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
    PublishedSchedule {
        poster_id: 601,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![
            planned_row(
                date!(2026 - 12 - 17),
                "21:00",
                "대형 역참조 합방",
                &["소피아", "ExtE", "ExtF", "ExtG"],
            ),
            ext_row,
        ],
        changes: Vec::new(),
    }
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
    let (rows, _) = build_schedule_rows(&ctx, cap_and_non_roster_streams(), reverse);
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
    let poster_a = PublishedSchedule {
        poster_id: 701,
        week,
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![planned_row(
            date!(2026 - 12 - 17),
            "20:00",
            "3인 합방",
            &["소피아"],
        )],
        changes: Vec::new(),
    };
    let mut row_b = planned_row(
        date!(2026 - 12 - 17),
        "20:05",
        "3인 합방 상세",
        &["소피아", "츠즈리"],
    );
    "츠즈리 채널".clone_into(&mut row_b.place_ko);
    let poster_b = PublishedSchedule {
        poster_id: 702,
        week,
        extracted_at: datetime!(2026-12-16 03:00 UTC),
        posted_at: datetime!(2026-12-16 02:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![row_b],
        changes: Vec::new(),
    };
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
