use std::collections::HashMap;

use hololive_api_shared::scheduleposter::{Candidate, Store, Week, post_url};
use hololive_shared::postgres::{Querier, Statement, ToSql};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::macros::offset;
use time::{Date, Duration, OffsetDateTime};

use super::harness::{Harness, Setup};
use super::openapi::{self, Row, exchange, get, rows, run};

pub(super) const CHANNEL: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
pub(super) const POSTERS: &str = "/api/holo/schedule-posters";
const CHANGES: &str = "/api/holo/schedule-posters/{id}/changes";
const REVOKE: &str = "/api/holo/schedule-posters/{id}/changes/revoke";
const RESTORE: &str = "/api/holo/schedule-posters/{id}/changes/restore";
const REJECT: &str = "/api/holo/schedule-posters/{id}/reject";
pub(super) const INVALID_STATE: &str =
    r#"{"error":"schedule poster state does not allow this change","code":"invalid_state"}"#;
const DONE: &str = r#"{"id":"$poster_id","postId":"$matched"}"#;

const ROWS_FAILED: Statement = Statement::asset(
    "UPDATE schedule_posters SET rows_status = 'failed', rows_error = 'unsupported_zone', rows_extracted_at = $2 WHERE id = $1",
);
const SEED_ROWS: Statement = Statement::asset(
    "INSERT INTO schedule_poster_rows (poster_id, ordinal, day, start_time, status, source_text, title_ko) VALUES ($1, 1, $2::text::date, '20:00', 'planned', 'Minecraft', '마인크래프트'), ($1, 2, $2::text::date, '23:00', 'planned', 'Talk', '잡담')",
);
const SEED_POSTS: Statement = Statement::asset(
    "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at) VALUES ($1, $6, $7, repeat('あ', 300), 'matched', '', 0.9, 'change', $11, $12), ($2, $6, $8, '昨日の配信ありがとう', 'matched', '', 0.9, 'change', $11, $13), ($3, $6, $9, 'Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=VCUUUBdtlG4', 'not_relevant', '', 0.1, 'other', NULL, NULL), ($4, $6, $10, '今日は20時から', 'unjudged', '', NULL, NULL, NULL, NULL), ($5, $6, $14, '前の週の話', 'relevant', '', 0.9, 'change', NULL, NULL)",
);
const SEED_CHANGES: Statement = Statement::asset(
    "INSERT INTO schedule_poster_changes (post_id, channel_id, item, kind, reason, slot, day, start_time, status, source_text, title_ko) VALUES ($1, $5, 1, 'time_changed', '', 1, $3::text::date, '21:00', NULL, '21時から', NULL), ($1, $5, 2, 'rejected', 'past_time', 2, NULL, NULL, NULL, '', NULL), ($1, $5, 3, 'same', '', NULL, $3::text::date, '25:00', 'planned', '25時もいつも通り', NULL), ($1, $5, 4, 'added', '', NULL, $4::text::date, '', 'off', '明日は休み', '휴방'), ($2, $5, 1, 'cancelled', '', 2, NULL, NULL, 'cancelled', '雑談はなし', NULL)",
);
const SEED_FAILED_POSTS: Statement = Statement::asset(
    "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at) VALUES ($1, $4, $5, '配信予定', 'judge_failed', 'blocked', NULL, NULL, NULL, NULL), ($2, $4, $6, '時間変更', 'match_failed', 'invalid_changes', 0.9, 'change', $8, $9), ($3, $4, $7, '来週の話', 'relevant', '', 0.9, 'change', NULL, NULL)",
);
const REASON: Statement = Statement::asset(
    "UPDATE schedule_poster_posts SET reason = $1 WHERE status IN ('judge_failed', 'match_failed')",
);
const CAPACITY: Statement = Statement::asset(
    "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, schedule_info, kind) SELECT 3000000000000000000 + g, p.channel_id, p.posted_at + g * interval '1 second', '予定', CASE WHEN g <= 200 THEN 'relevant' ELSE 'not_relevant' END, 0.9, 'change' FROM schedule_posters p, generate_series(1, 250) AS g WHERE p.id = $1",
);

const REVOKE_STEPS: &[Row] = &[
    ("GET", "$base/1/changes", CHANGES, "", 404, ""),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$unrelated"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$unjudged"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$judge_failed"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$early"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$next_week"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$base/1/changes/revoke",
        REVOKE,
        r#"{"postId":"$matched"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"0"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"07"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":7}"#,
        400,
        "",
    ),
    ("POST", "$poster/changes/revoke", REVOKE, "{}", 400, ""),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$matched","note":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$matched"}"#,
        200,
        DONE,
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$matched"}"#,
        409,
        INVALID_STATE,
    ),
];

const RESTORE_STEPS: &[Row] = &[
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$stale"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$unjudged"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$early"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$next_week"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$base/1/changes/restore",
        RESTORE,
        r#"{"postId":"$matched"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"07"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":7}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$matched","note":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$matched"}"#,
        200,
        DONE,
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$matched"}"#,
        409,
        INVALID_STATE,
    ),
];

const REJECT_STEPS: &[Row] = &[
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$matched"}"#,
        200,
        DONE,
    ),
    (
        "POST",
        "$poster/reject",
        REJECT,
        r#"{"expectedRevision":"$revision"}"#,
        200,
        "",
    ),
    (
        "POST",
        "$poster/changes/revoke",
        REVOKE,
        r#"{"postId":"$stale"}"#,
        409,
        INVALID_STATE,
    ),
    (
        "POST",
        "$poster/changes/restore",
        RESTORE,
        r#"{"postId":"$matched"}"#,
        409,
        INVALID_STATE,
    ),
];

pub(super) fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).expect("rfc3339")
}

pub(super) fn day(date: Date) -> String {
    date.to_string()
}

pub(super) struct Ids {
    pub(super) poster: i64,
    pub(super) matched: i64,
    pub(super) stale: i64,
    pub(super) unrelated: i64,
    pub(super) unjudged: i64,
    pub(super) early: i64,
    pub(super) judge_failed: i64,
    pub(super) match_failed: i64,
    pub(super) next_week: i64,
    pub(super) moved_out: i64,
}

pub(super) const IDS: Ids = Ids {
    poster: 2_119_784_604_752_343_300,
    matched: 2_119_784_604_752_343_310,
    stale: 2_119_784_604_752_343_320,
    unrelated: 2_119_784_604_752_343_330,
    unjudged: 2_119_784_604_752_343_340,
    early: 2_119_784_604_752_343_350,
    judge_failed: 2_119_784_604_752_343_360,
    match_failed: 2_119_784_604_752_343_370,
    next_week: 2_119_784_604_752_343_380,
    moved_out: 2_119_784_604_752_343_390,
};

pub(super) struct Fixture {
    pub(super) harness: Harness,
    pub(super) revision: i64,
    pub(super) week_start: Date,
    pub(super) rows_at: OffsetDateTime,
    pub(super) changes_at: OffsetDateTime,
    pub(super) posted_at: HashMap<i64, OffsetDateTime>,
}

pub(super) async fn execute(
    harness: &Harness,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) {
    let lease = harness.admin.acquire().await.expect("lease");
    lease.execute(statement, params).await.expect("seed");
}

fn posted_at(
    now: OffsetDateTime,
    poster_at: OffsetDateTime,
    week_start: Date,
) -> HashMap<i64, OffsetDateTime> {
    let next_week = (week_start + Duration::days(7)).midnight().assume_utc() - Duration::hours(9);
    HashMap::from([
        (IDS.unjudged, now - Duration::minutes(40)),
        (IDS.judge_failed, now - Duration::minutes(45)),
        (IDS.unrelated, now - Duration::minutes(50)),
        (IDS.match_failed, now - Duration::minutes(55)),
        (IDS.matched, now - Duration::minutes(60)),
        (IDS.stale, now - Duration::minutes(70)),
        (IDS.early, poster_at - Duration::minutes(1)),
        (IDS.next_week, next_week),
    ])
}

impl Fixture {
    pub(super) async fn seed() -> Self {
        let harness = Harness::with(Setup {
            now: OffsetDateTime::now_utc,
            ..Setup::default()
        })
        .await;
        let now = OffsetDateTime::now_utc()
            .replace_nanosecond(0)
            .expect("whole second");
        let poster_at = now - Duration::hours(2);
        let week_start = poster_at.to_offset(offset!(+9)).date();
        let revision = confirm_poster(&harness, poster_at, week_start).await;
        let fixture = Self {
            harness,
            revision,
            week_start,
            rows_at: now - Duration::minutes(90),
            changes_at: now,
            posted_at: posted_at(now, poster_at, week_start),
        };
        fixture.seed_posts().await;
        fixture.seed_changes().await;
        fixture
    }

    async fn seed_posts(&self) {
        let at = |id: i64| self.posted_at[&id];
        let matched_rows_at = self.rows_at - Duration::hours(1);
        let harness = &self.harness;
        execute(harness, &ROWS_FAILED, &[&IDS.poster, &self.rows_at]).await;
        execute(harness, &SEED_ROWS, &[&IDS.poster, &day(self.week_start)]).await;
        let posts: [&(dyn ToSql + Sync); 14] = [
            &IDS.matched,
            &IDS.stale,
            &IDS.unrelated,
            &IDS.unjudged,
            &IDS.early,
            &CHANNEL,
            &at(IDS.matched),
            &at(IDS.stale),
            &at(IDS.unrelated),
            &at(IDS.unjudged),
            &IDS.poster,
            &self.rows_at,
            &matched_rows_at,
            &at(IDS.early),
        ];
        execute(harness, &SEED_POSTS, &posts).await;
        let failed: [&(dyn ToSql + Sync); 9] = [
            &IDS.judge_failed,
            &IDS.match_failed,
            &IDS.next_week,
            &CHANNEL,
            &at(IDS.judge_failed),
            &at(IDS.match_failed),
            &at(IDS.next_week),
            &IDS.poster,
            &matched_rows_at,
        ];
        execute(harness, &SEED_FAILED_POSTS, &failed).await;
    }

    async fn seed_changes(&self) {
        let week_start = day(self.week_start);
        let next_day = day(self.week_start + Duration::days(1));
        execute(
            &self.harness,
            &SEED_CHANGES,
            &[&IDS.matched, &IDS.stale, &week_start, &next_day, &CHANNEL],
        )
        .await;
    }

    pub(super) fn path() -> String {
        format!("{POSTERS}/{}", IDS.poster)
    }

    pub(super) fn vars(&self) -> Vec<(&'static str, String)> {
        vec![
            ("$poster_id", IDS.poster.to_string()),
            ("$poster", Self::path()),
            ("$base", POSTERS.to_owned()),
            ("$matched", IDS.matched.to_string()),
            ("$stale", IDS.stale.to_string()),
            ("$unrelated", IDS.unrelated.to_string()),
            ("$unjudged", IDS.unjudged.to_string()),
            ("$early", IDS.early.to_string()),
            ("$judge_failed", IDS.judge_failed.to_string()),
            ("$next_week", IDS.next_week.to_string()),
            ("$revision", self.revision.to_string()),
            ("$bumped", (self.revision + 1).to_string()),
        ]
    }
}

async fn confirm_poster(harness: &Harness, poster_at: OffsetDateTime, week_start: Date) -> i64 {
    let store = Store::new(harness.admin.clone());
    let candidate = Candidate {
        id: IDS.poster,
        channel_id: CHANNEL.to_owned(),
        x_user_id: "2054825907916054528".to_owned(),
        post_url: post_url(IDS.poster, ""),
        image_url: "https://pbs.twimg.com/media/b.jpg?name=orig".to_owned(),
        text_excerpt: "週間スケジュール".to_owned(),
        posted_at: poster_at,
    };
    store
        .insert_candidates(&[candidate], false)
        .await
        .expect("insert");
    let week = Week::new(week_start, week_start + Duration::days(6)).expect("week");
    store.confirm(IDS.poster, 1, week).await.expect("confirm")
}

fn excerpt(id: i64) -> String {
    let fixed = [
        (IDS.unjudged, "今日は20時から"),
        (IDS.judge_failed, "配信予定"),
        (
            IDS.unrelated,
            "Post by the hololive official schedule about a stream this streamer joins: https://www.youtube.com/watch?v=VCUUUBdtlG4",
        ),
        (IDS.match_failed, "時間変更"),
        (IDS.stale, "昨日の配信ありがとう"),
    ];
    fixed
        .iter()
        .find(|(known, _)| *known == id)
        .map_or_else(|| "あ".repeat(280), |(_, text)| (*text).to_owned())
}

impl Fixture {
    fn post(&self, id: i64, status: &str, flags: [bool; 3]) -> Value {
        let [current, revocable, restorable] = flags;
        let reason = match status {
            "judge_failed" => "blocked",
            "match_failed" => "invalid_changes",
            _ => "",
        };
        json!({
            "id": id.to_string(),
            "postUrl": post_url(id, &excerpt(id)),
            "postedAt": rfc3339(self.posted_at[&id]),
            "textExcerpt": excerpt(id),
            "status": status,
            "reason": reason,
            "current": current,
            "revocable": revocable,
            "restorable": restorable,
            "changes": [],
        })
    }

    fn matched_changes(&self) -> Value {
        let day = day(self.week_start);
        let next_day = self::day(self.week_start + Duration::days(1));
        json!([
            {"item": 1, "kind": "time_changed", "reason": "", "slot": 1, "day": day, "start": "21:00", "status": "", "text": "21時から", "titleKo": ""},
            {"item": 2, "kind": "rejected", "reason": "past_time", "slot": 2, "day": null, "start": null, "status": "", "text": "", "titleKo": ""},
            {"item": 3, "kind": "same", "reason": "", "slot": null, "day": day, "start": "25:00", "status": "planned", "text": "25時もいつも通り", "titleKo": ""},
            {"item": 4, "kind": "added", "reason": "", "slot": null, "day": next_day, "start": "", "status": "off", "text": "明日は休み", "titleKo": "휴방"},
        ])
    }

    fn posts(&self, matched: &Value, confirmed: bool) -> Value {
        json!({"posts": [
            self.post(IDS.unjudged, "unjudged", [false; 3]),
            self.post(IDS.judge_failed, "judge_failed", [false; 3]),
            self.post(IDS.unrelated, "not_relevant", [false; 3]),
            self.post(IDS.match_failed, "match_failed", [false, confirmed, false]),
            matched,
            self.post(IDS.stale, "matched", [false, confirmed, false]),
        ]})
    }

    async fn changes_are(&self, expected: Value) {
        let changes = format!("{}/changes", Self::path());
        run(
            &self.harness,
            vec![get(changes, CHANGES, 200).answers(expected)],
        )
        .await;
    }
}

#[tokio::test]
async fn schedule_poster_changes_match_the_admin_contract() {
    let fixture = Fixture::seed().await;
    let mut matched = fixture.post(IDS.matched, "matched", [true, true, false]);
    matched["changes"] = fixture.matched_changes();
    fixture.changes_are(fixture.posts(&matched, true)).await;
    run(&fixture.harness, rows(REVOKE_STEPS, &fixture.vars())).await;
    let revoked = fixture.post(IDS.matched, "revoked", [false, false, true]);
    fixture.changes_are(fixture.posts(&revoked, true)).await;
    fixture.harness.stop().await;
}

#[tokio::test]
async fn schedule_poster_restore_matches_the_admin_contract() {
    let fixture = Fixture::seed().await;
    let vars = fixture.vars();
    let revoke = &REVOKE_STEPS[REVOKE_STEPS.len() - 2..REVOKE_STEPS.len() - 1];
    run(
        &fixture.harness,
        rows(&RESTORE_STEPS[RESTORE_STEPS.len() - 1..], &vars),
    )
    .await;
    run(&fixture.harness, rows(revoke, &vars)).await;
    let revoked = fixture.post(IDS.matched, "revoked", [false, false, true]);
    fixture.changes_are(fixture.posts(&revoked, true)).await;
    run(&fixture.harness, rows(RESTORE_STEPS, &vars)).await;
    let restored = fixture.post(IDS.matched, "relevant", [false, true, false]);
    fixture.changes_are(fixture.posts(&restored, true)).await;
    run(&fixture.harness, rows(REJECT_STEPS, &vars)).await;
    let rejected = fixture.post(IDS.matched, "revoked", [false; 3]);
    fixture.changes_are(fixture.posts(&rejected, false)).await;
    fixture.harness.stop().await;
}

#[tokio::test]
async fn schedule_poster_post_reasons_match_the_admin_contract() {
    let reasons = [
        "",
        "unavailable",
        "blocked",
        "bad_answer",
        "invalid_changes",
    ];
    let fixture = Fixture::seed().await;
    let changes = format!("{}/changes", Fixture::path());
    for reason in &reasons[1..] {
        execute(&fixture.harness, &REASON, &[reason]).await;
        run(&fixture.harness, vec![get(&changes, CHANGES, 200)]).await;
    }
    let mut declared: Vec<&str> = openapi::component("SchedulePosterPost")["properties"]["reason"]
        ["enum"]
        .as_array()
        .expect("reason enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    declared.sort_unstable();
    let mut expected = reasons.to_vec();
    expected.sort_unstable();
    assert_eq!(declared, expected);
    fixture.harness.stop().await;
}

#[tokio::test]
async fn schedule_poster_changes_at_capacity_match_the_admin_contract() {
    let fixture = Fixture::seed().await;
    execute(&fixture.harness, &CAPACITY, &[&IDS.poster]).await;
    let changes = format!("{}/changes", Fixture::path());
    let answer = exchange(&fixture.harness, get(changes, CHANGES, 200))
        .await
        .json();
    let posts = answer["posts"].as_array().expect("posts");
    let actionable = posts
        .iter()
        .filter(|post| {
            ["relevant", "matched", "match_failed", "revoked"]
                .contains(&post["status"].as_str().unwrap_or_default())
        })
        .count();
    assert_eq!((actionable, posts.len()), (200, 250));
    fixture.harness.stop().await;
}
