use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hololive_api_shared::scheduleposter::{
    COLLECTED_POST_URL, CardRequest, Korean, ReviewStatus, RowsStatus, SlotEdit, SlotKey, Store,
    Term, Week, collected_poster_id,
};
use hololive_db::postgres::Querier;
use hololive_dbtest::TestDatabase;
use time::macros::{date, datetime};

use super::{FRIEND_CH, KOYORI_CH, OUTSIDE_CH, THIRD_CH, confirm_friend_poster_row, planned_row};
use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, model_reply};
use crate::tests::server::{Reply, Seen};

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
        7401,
        datetime!(2026-11-09 01:00 UTC),
        week,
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
    video_id: &str,
    channel_id: &str,
    title: &str,
    scheduled_at: &str,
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
    seed_session(
        &pipeline.db,
        "inc00000001",
        SOPHIA_CHANNEL,
        "雑談1",
        "2026-11-11 12:00:00+00",
    )
    .await;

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
    seed_session(
        &pipeline.db,
        "inc00000002",
        SOPHIA_CHANNEL,
        "歌枠2",
        "2026-11-12 12:00:00+00",
    )
    .await;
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
        "req00000001",
        SOPHIA_CHANNEL,
        "雑談1",
        "2099-11-11 12:00:00+00",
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
            &format!("ok{n:09}"),
            SOPHIA_CHANNEL,
            &format!("通常雑談{n}"),
            &format!("2026-11-12 {n:02}:00:00+00"),
        )
        .await;
    }
    seed_session(
        &pipeline.db,
        "bad00000001",
        SOPHIA_CHANNEL,
        "POISON_TITLE",
        "2026-11-13 12:00:00+00",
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
        "ok000000001",
        SOPHIA_CHANNEL,
        "通常雑談",
        "2026-11-11 12:00:00+00",
    )
    .await;
    seed_session(
        &pipeline.db,
        "bad00000001",
        SOPHIA_CHANNEL,
        "POISON_TITLE",
        "2026-11-12 12:00:00+00",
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
        seed_session(&pipeline.db, video, SOPHIA_CHANNEL, "雑談", at).await;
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
    seed_session(
        &pipeline.db,
        "req00000001",
        SOPHIA_CHANNEL,
        "雑談1",
        "2099-11-11 12:00:00+00",
    )
    .await;
    run_collected_sync(&pipeline).await;

    seed_session(
        &pipeline.db,
        "req00000002",
        SOPHIA_CHANNEL,
        "歌枠2",
        "2099-11-12 12:00:00+00",
    )
    .await;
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
        seed_session(&pipeline.db, video, SOPHIA_CHANNEL, title, at).await;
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
        "exp00000001",
        SOPHIA_CHANNEL,
        "雑談",
        "2026-11-11 12:00:00+00",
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
        "rev00000001",
        SOPHIA_CHANNEL,
        "復活配信",
        "2026-11-12 12:00:00+00",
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
        "koy00000001",
        KOYORI_CH,
        "朝こよ",
        "2026-11-12 00:00:00+00",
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
        "pau00000001",
        FRIEND_CH,
        "休止1",
        "2026-11-12 12:00:00+00",
    )
    .await;
    seed_session(
        &pipeline.db,
        "pau00000002",
        THIRD_CH,
        "休止2",
        "2026-11-12 13:00:00+00",
    )
    .await;
    pause.store(true, Ordering::SeqCst);
    let before_pause = calls.load(Ordering::SeqCst);
    run_collected_sync(&pipeline).await;
    assert_eq!(calls.load(Ordering::SeqCst), before_pause + 3);
    let third = collected_poster_id(THIRD_CH, week);
    assert!(pipeline.shared.store.get(third).await.is_err());
}
