use std::sync::Arc;

use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::Querier;
use time::OffsetDateTime;
use time::macros::{date, datetime};

use super::{
    FRIEND_CH, ROLE, TARGET_CH, THIRD_CH, base_stream, confirm_friend_poster_row, planned_row,
    sample_roster,
};
use crate::bot::collectedschedule::dedup::{BuildContext, build_schedule_rows};
use crate::bot::collectedschedule::query::{RawStream, StreamStatus};
use crate::bot::collectedschedule::reverse::collect_reverse_collabs;
use crate::bot::collectedschedule::{CollectedRequest, CollectedSchedule, Reader, week_bounds};
use crate::officialidentity::Directory;
use crate::scheduleposter::{OFFICIAL_POST_HEAD, PublishedSchedule, Row, Store, Week};

const EVENING: OffsetDateTime = datetime!(2026-12-17 12:00 UTC);

fn week() -> Week {
    week_bounds(date!(2026 - 12 - 16))
}

fn poster(owner: &str, poster_id: i64, row: Row) -> (String, PublishedSchedule) {
    let schedule = PublishedSchedule {
        poster_id,
        week: week(),
        extracted_at: datetime!(2026-12-15 01:00 UTC),
        posted_at: datetime!(2026-12-15 00:00 UTC),
        rows_pending: false,
        rows_day_shift: 0,
        rows: vec![row],
        changes: Vec::new(),
    };
    (owner.to_owned(), schedule)
}

fn evening_row(title: &str, with: &[&str], place: &str) -> Row {
    let mut row = planned_row(date!(2026 - 12 - 17), "21:00", title, with);
    place.clone_into(&mut row.place_ko);
    row
}

fn collab(id: &str, host: &str, cast: &[&str]) -> RawStream {
    let mut stream = base_stream(id, host, "コラボ配信", EVENING);
    stream.collabo_talent_names = cast.iter().map(|name| (*name).to_owned()).collect();
    stream
}

fn cancelled(mut stream: RawStream) -> RawStream {
    stream.status = StreamStatus::Ended;
    stream.end_reason = Some("CANCELLED_BEFORE_LIVE".to_owned());
    stream
}

fn summary(
    streams: Vec<RawStream>,
    others: &[(String, PublishedSchedule)],
) -> Vec<(String, String, String)> {
    let roster = sample_roster();
    let reverse = collect_reverse_collabs(TARGET_CH, week(), &roster, others);
    let ctx = BuildContext {
        target_channel: TARGET_CH,
        now: datetime!(2026-12-18 09:00 UTC),
        roster: &roster,
    };
    let live = streams
        .into_iter()
        .map(|mut stream| {
            if stream.end_reason.is_none() {
                stream.status = StreamStatus::Live;
                stream.started_at = Some(stream.starts_at);
            }
            stream
        })
        .collect();
    build_schedule_rows(&ctx, live, reverse)
        .0
        .into_iter()
        .map(|row| (row.start, row.title_ko, row.place_ko))
        .collect()
}

fn row(start: &str, title: &str, place: &str) -> (String, String, String) {
    (start.to_owned(), title.to_owned(), place.to_owned())
}

#[test]
fn posters_naming_only_part_of_the_cast_share_one_row() {
    let others = [
        poster(FRIEND_CH, 1, evening_row("츠즈리 제목", &["소피아"], "")),
        poster(THIRD_CH, 2, evening_row("쿄코 제목", &["소피아"], "")),
    ];
    assert_eq!(summary(Vec::new(), &others).len(), 1);

    let streams = vec![collab("partial0001", FRIEND_CH, &["空科そぴあ", "京子"])];
    let rows = summary(streams, &others);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].2, "츠즈리 채널");
}

#[test]
fn own_frame_absorbs_posters_naming_another_venue() {
    let others = [poster(
        THIRD_CH,
        3,
        evening_row("3인 합방", &["소피아", "츠즈리"], "츠즈리 채널"),
    )];
    let streams = vec![
        collab("ownframe001", TARGET_CH, &["綴理", "京子"]),
        collab("friendfrm01", FRIEND_CH, &["空科そぴあ", "京子"]),
    ];
    assert_eq!(summary(streams, &others), [row("21:00", "3인 합방", "")]);
}

#[test]
fn guest_frame_absorbs_posters_that_omit_its_host() {
    let others = [poster(
        FRIEND_CH,
        4,
        evening_row("츠즈리 제목", &["소피아"], ""),
    )];
    let streams = vec![collab("omithost001", THIRD_CH, &["空科そぴあ", "綴理"])];
    assert_eq!(
        summary(streams, &others),
        [row("21:00", "츠즈리 제목", "쿄코 채널")]
    );
}

#[test]
fn late_start_still_matches_the_planned_slot() {
    let others = [poster(
        FRIEND_CH,
        5,
        evening_row("예정된 합방", &["소피아"], ""),
    )];
    let mut late = collab("latestart01", FRIEND_CH, &["空科そぴあ"]);
    late.starts_at = datetime!(2026-12-17 12:35 UTC);
    let mut listing = collab("", FRIEND_CH, &["空科そぴあ"]);
    listing.from_session = false;
    assert_eq!(
        summary(vec![late, listing], &others),
        [row("21:35", "예정된 합방", "츠즈리 채널")]
    );
}

#[test]
fn cancelled_frame_drops_the_row_only_without_another_venue() {
    let pair = [poster(
        FRIEND_CH,
        6,
        evening_row("둘이 합방", &["소피아"], ""),
    )];
    let friend_frame = || cancelled(collab("cancelled01", FRIEND_CH, &["空科そぴあ"]));
    assert_eq!(summary(vec![friend_frame()], &pair), []);

    let mut before_poster = friend_frame();
    before_poster.observed_at = Some(datetime!(2026-12-14 00:00 UTC));
    assert_eq!(summary(vec![before_poster], &pair).len(), 1);

    let reopened = collab("reopened001", FRIEND_CH, &["空科そぴあ"]);
    assert_eq!(
        summary(vec![friend_frame(), reopened], &pair),
        [row("21:00", "둘이 합방", "츠즈리 채널")]
    );

    let own_frame = cancelled(collab("cancelown01", TARGET_CH, &["綴理"]));
    assert_eq!(summary(vec![own_frame], &pair).len(), 1);

    let trio = [poster(
        THIRD_CH,
        7,
        evening_row("셋이 합방", &["소피아", "츠즈리"], ""),
    )];
    assert_eq!(summary(vec![friend_frame()], &trio).len(), 1);
}

async fn seed_moved_collab(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(&format!(
            "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,short_korean_name,org,sync_source) VALUES
             (980901,'sopia','{TARGET_CH}','Sorashina Sopia','空科そぴあ','소피아','Hololive','manual'),
             (980902,'tsuzuri','{FRIEND_CH}','Tsuzuri','綴理','츠즈리','Hololive','manual'),
             (980903,'kyoko','{THIRD_CH}','Kyoko','京子','쿄코','Hololive','manual');
             INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) VALUES
             ('movedcollab','{THIRD_CH}','UPCOMING','Moved Collab','2026-12-17 13:00:00+00','',false,'observed','2026-12-16 01:00:00+00');
             INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,is_live,collabo_talent_names,updated_at) VALUES
             ('g','hololive_official','movedcollab','movedcollab','','Moved Collab','2026-12-17 13:00:00+00',false,ARRAY['空科そぴあ','綴理'],'2026-12-16 02:00:00+00');"
        ))
        .await
        .expect("seed moved collab");
}

async fn seed_official_correction(db: &TestDatabase, poster_id: i64) {
    let admin = db.pool().acquire().await.expect("admin");
    let body =
        format!("{OFFICIAL_POST_HEAD}https://www.youtube.com/watch?v=movedcollab\n\nOfficial");
    admin
        .batch_execute(&format!(
            "INSERT INTO schedule_poster_posts(post_id,channel_id,posted_at,body,status,reason,schedule_info,kind,matched_poster_id,matched_rows_at)
             SELECT 5001,'{FRIEND_CH}','2026-12-16 02:00:00+00','{body}','matched','',0.9,'announce',id,rows_extracted_at
             FROM schedule_posters WHERE id = {poster_id};
             INSERT INTO schedule_poster_changes(post_id,channel_id,item,kind,reason,slot,day,start_time,status,source_text) VALUES
             (5001,'{FRIEND_CH}',1,'time_changed','',1,'2026-12-17','22:00','planned','official');
             INSERT INTO schedule_poster_changes(post_id,channel_id,item,kind,reason,day,start_time,status,source_text,title_ko,with_ko) VALUES
             (5001,'{FRIEND_CH}',2,'added','','2026-12-19','21:00','planned','official','파생 추가 칸',ARRAY['소피아']);"
        ))
        .await
        .expect("seed official correction");
}

async fn collected(reader: &Reader) -> CollectedSchedule {
    reader
        .collected_member_week(&CollectedRequest {
            channel_id: TARGET_CH.to_owned(),
            on: date!(2026 - 12 - 16),
            now: datetime!(2026-12-16 09:00 UTC),
        })
        .await
        .expect("collected query")
        .expect("collected schedule")
}

#[tokio::test]
async fn reader_follows_corrections_on_friend_posters_without_their_added_slots() {
    let db = TestDatabase::new().await;
    seed_moved_collab(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let store = Store::new(pool.clone());
    let mut planned = planned_row(
        date!(2026 - 12 - 17),
        "20:00",
        "3인 합방",
        &["소피아", "쿄코"],
    );
    "쿄코 채널".clone_into(&mut planned.place_ko);
    let meta = (7901, datetime!(2026-12-14 01:00 UTC), week());
    confirm_friend_poster_row(&store, meta, planned).await;
    seed_official_correction(&db, 7901).await;

    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)), store);
    let schedule = collected(&reader).await;
    let rows: Vec<_> = schedule
        .rows
        .iter()
        .map(|row| (row.day, row.start.as_str(), row.title_ko.as_str()))
        .collect();
    assert_eq!(rows, [(date!(2026 - 12 - 17), "22:00", "3인 합방")]);
}

#[tokio::test]
async fn collected_at_stays_put_across_polls_within_ten_minutes() {
    let db = TestDatabase::new().await;
    seed_moved_collab(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let store = Store::new(pool.clone());
    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)), store);
    let poll_at = async |at: &str| {
        let admin = db.pool().acquire().await.expect("admin");
        admin
            .batch_execute(&format!(
                "UPDATE youtube_schedule_items SET updated_at = '{at}'"
            ))
            .await
            .expect("poll");
        collected(&reader).await
    };

    let first = poll_at("2026-12-16 02:01:00+00").await;
    assert_eq!(first.collected_at, datetime!(2026-12-16 02:00 UTC));
    assert_eq!(poll_at("2026-12-16 02:09:59+00").await, first);
    let next = poll_at("2026-12-16 02:10:00+00").await;
    assert_eq!(next.collected_at, datetime!(2026-12-16 02:10 UTC));
}
