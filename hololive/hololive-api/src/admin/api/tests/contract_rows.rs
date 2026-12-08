use hololive_shared::postgres::Statement;
use serde_json::{Value, json};
use time::Duration;

use super::contract_changes::{Fixture, IDS, INVALID_STATE, POSTERS, day, execute, rfc3339};
use super::openapi::{Row, project, rows, run};

const ROWS: &str = "/api/holo/schedule-posters/{id}/rows";
const POSTER: &str = "/api/holo/schedule-posters/{id}";

const SLOT_DETAILS: Statement = Statement::asset(
    "UPDATE schedule_poster_rows SET end_time = '24:30', with_ko = '{\"쿠로가네 노에루\"}', place_ko = '공식 채널', tags_ko = '{\"콜라보\"}', note_ko = '노래 포함', doubt_ko = '장소가 흐림', warnings = '{\"E1 날짜: 요일과 날짜가 다릅니다\"}' WHERE poster_id = $1 AND ordinal = 2",
);
const MOVED_OUT_POST: Statement = Statement::asset(
    "INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at) SELECT $2, channel_id, $3, '雑談は来週に', 'matched', '', 0.9, 'change', id, rows_extracted_at FROM schedule_posters WHERE id = $1",
);
const MOVED_OUT_CHANGE: Statement = Statement::asset(
    "INSERT INTO schedule_poster_changes (post_id, channel_id, item, kind, slot, day, source_text) SELECT $2, channel_id, 1, 'moved_out', 2, $3::text::date, '雑談は来週に' FROM schedule_posters WHERE id = $1",
);
const CHANGES_AT: Statement =
    Statement::asset("UPDATE schedule_poster_changes SET created_at = $1");
const ROWS_STEPS: &[Row] = &[
    ("GET", "$poster", POSTER, "", 200, ""),
    ("GET", "$poster/rows", ROWS, "", 200, ""),
    ("GET", "$base/1/rows", ROWS, "", 404, ""),
    ("GET", "$base/07/rows", ROWS, "", 400, ""),
    (
        "POST",
        "$poster/rows",
        ROWS,
        r#"{"expectedRevision":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$poster/rows",
        ROWS,
        r#"{"expectedRevision":"1","note":"x"}"#,
        400,
        "",
    ),
    (
        "POST",
        "$base/1/rows",
        ROWS,
        r#"{"expectedRevision":"1"}"#,
        404,
        "",
    ),
    (
        "POST",
        "$poster/rows",
        ROWS,
        r#"{"expectedRevision":"$bumped"}"#,
        409,
        r#"{"error":"schedule poster changed; refresh before retrying","code":"revision_conflict"}"#,
    ),
    (
        "POST",
        "$poster/rows",
        ROWS,
        r#"{"expectedRevision":"$revision"}"#,
        200,
        r#"{"id":"$poster_id","revision":"$revision"}"#,
    ),
    (
        "POST",
        "$poster/rows",
        ROWS,
        r#"{"expectedRevision":"$revision"}"#,
        409,
        INVALID_STATE,
    ),
    ("GET", "$base?status=confirmed", POSTERS, "", 200, ""),
];

impl Fixture {
    async fn seed_slot_details(&mut self) {
        let moved_at = self.rows_at + Duration::minutes(55);
        self.posted_at.insert(IDS.moved_out, moved_at);
        self.changes_at = self.rows_at + Duration::minutes(80);
        let harness = &self.harness;
        let moved_to = day(self.week_start + Duration::days(8));
        execute(harness, &SLOT_DETAILS, &[&IDS.poster]).await;
        execute(
            harness,
            &MOVED_OUT_POST,
            &[&IDS.poster, &IDS.moved_out, &moved_at],
        )
        .await;
        execute(
            harness,
            &MOVED_OUT_CHANGE,
            &[&IDS.poster, &IDS.moved_out, &moved_to],
        )
        .await;
        execute(harness, &CHANGES_AT, &[&self.changes_at]).await;
    }
}

const SLOT_KEYS: &[&str] = &[
    "number",
    "ordinal",
    "addedPostId",
    "day",
    "start",
    "end",
    "status",
    "titleKo",
    "withKo",
    "placeKo",
    "tagsKo",
    "noteKo",
    "doubtKo",
    "warnings",
    "timeChanged",
    "origDay",
    "origStart",
    "movedTo",
];

fn slot(value: &Value) -> Value {
    let mut shown = project(value, SLOT_KEYS);
    shown["steps"] = value["steps"]
        .as_array()
        .map_or_else(Vec::new, |steps| {
            steps
                .iter()
                .map(|step| project(step, &["postId", "item", "kind"]))
                .collect()
        })
        .into();
    shown
}

impl Fixture {
    async fn require_rows_state(&self, status: &str, error: &str) {
        let detail = self.harness.get(&Self::path()).await;
        assert_eq!(detail.status, 200, "{:?}", detail.body);
        assert_eq!(
            project(
                &detail.json(),
                &["rowsStatus", "rowsError", "rowsExtractedAt", "rowsCount"]
            ),
            json!({"rowsStatus": status, "rowsError": error, "rowsExtractedAt": rfc3339(self.rows_at), "rowsCount": 2}),
        );
    }

    fn header(&self) -> Value {
        json!({
            "id": IDS.poster.to_string(),
            "rowsExtractedAt": rfc3339(self.rows_at),
            "publishStart": day(self.week_start),
            "publishEnd": day(self.week_start + Duration::days(6)),
            "updatedAt": rfc3339(self.changes_at),
            "publishedToday": true,
            "todayPosterId": IDS.poster.to_string(),
        })
    }

    async fn require_slots(&self, expected: &Value) {
        let answer = self.harness.get(&format!("{}/rows", Self::path())).await;
        assert_eq!(answer.status, 200, "{:?}", answer.body);
        let got = answer.json();
        let header = self.header();
        let keys: Vec<&str> = header
            .as_object()
            .expect("header")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(project(&got, &keys), header);
        let slots: Vec<Value> = got["slots"]
            .as_array()
            .expect("slots")
            .iter()
            .map(slot)
            .collect();
        assert_eq!(&Value::Array(slots), expected);
    }
}

#[tokio::test]
async fn schedule_poster_rows_match_the_admin_contract() {
    let mut fixture = Fixture::seed().await;
    fixture.seed_slot_details().await;
    let expected = fixture.expected_slots();
    fixture
        .require_rows_state("failed", "unsupported_zone")
        .await;
    fixture.require_slots(&expected).await;
    run(&fixture.harness, rows(ROWS_STEPS, &fixture.vars())).await;
    fixture.require_rows_state("pending", "").await;
    fixture.require_slots(&expected).await;
    fixture.harness.stop().await;
}

impl Fixture {
    fn expected_slots(&self) -> Value {
        let day = day(self.week_start);
        let matched = IDS.matched.to_string();
        let empty = json!({"end": "", "placeKo": "", "noteKo": "", "doubtKo": "", "withKo": [], "tagsKo": [], "warnings": []});
        let mut moved = json!({"number": 1, "ordinal": 1, "addedPostId": null, "day": day, "start": "21:00", "status": "planned", "titleKo": "마인크래프트", "timeChanged": true, "origDay": day, "origStart": "20:00", "movedTo": null,
            "steps": [{"postId": matched, "item": 1, "kind": "time_changed"}]});
        let kept = json!({"number": 2, "ordinal": 2, "addedPostId": null, "day": day, "start": "23:00", "end": "24:30", "status": "cancelled", "titleKo": "잡담", "withKo": ["쿠로가네 노에루"], "placeKo": "공식 채널", "tagsKo": ["콜라보"], "noteKo": "노래 포함", "doubtKo": "장소가 흐림", "warnings": ["E1 날짜: 요일과 날짜가 다릅니다"], "timeChanged": false, "origDay": day, "origStart": "23:00", "movedTo": self::day(self.week_start + Duration::days(8)),
            "steps": [{"postId": IDS.moved_out.to_string(), "item": 1, "kind": "moved_out"}]});
        let mut added = json!({"number": 3, "ordinal": null, "addedPostId": matched, "day": self::day(self.week_start + Duration::days(1)), "start": "", "status": "off", "titleKo": "휴방", "timeChanged": false, "origDay": null, "origStart": null, "movedTo": null,
            "steps": [{"postId": matched, "item": 4, "kind": "added"}]});
        for slot in [&mut moved, &mut added] {
            slot.as_object_mut()
                .expect("slot")
                .extend(empty.as_object().expect("empty").clone());
        }
        json!([moved, kept, added])
    }
}
