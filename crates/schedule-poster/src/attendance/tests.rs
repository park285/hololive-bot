use hololive_db::postgres::{Querier, Statement};
use serde_json::json;

use super::*;
use crate::tests::pipeline::Pipeline;
use crate::tests::server::{Reply, Seen};

const KANADE: &str = "UCWQtYtq9EOB4-I5P-3fh8lA";
const SOPIA: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const VIDEO: &str = "7BnSaEafcDE";
const DESCRIPTION: &str = "らでんのことならなんでもわかるゲスト\n同期枠\n@IchijouRirika\n@TodorokiHajime\n本日おやすみ　@OtonoseKanade\n幼馴染枠\n@SorashinaSopia";

async fn seed(fx: &Pipeline, description: &str) {
    let lease = fx.db.pool().acquire().await.expect("admin");
    let query = Statement::asset("INSERT INTO youtube_schedule_items (group_key,provider,external_id,video_id,channel_id,title,scheduled_at,collabo_talent_names,description) VALUES
      ('g','hololive_official','o',$1,'','らでんわかりて選手権本選',$2,'{一条莉々華,轟はじめ,音乃瀬奏,宙科そぴあ}',''),
      ('g','holodex','h',$1,'UCdXAk5MpyLD8594lm_OvtGQ','らでんわかりて選手権本選',$2,ARRAY[$3::text,$4::text],$5)");
    lease
        .execute(
            &query,
            &[
                &VIDEO,
                &(fx.shared.now() + time::Duration::hours(3)),
                &KANADE,
                &SOPIA,
                &description,
            ],
        )
        .await
        .expect("seed");
}

async fn change(fx: &Pipeline, sql: &'static str) {
    fx.db
        .pool()
        .acquire()
        .await
        .expect("lease")
        .execute(&Statement::asset(sql), &[])
        .await
        .expect("change");
}

async fn guests(fx: &Pipeline) -> Vec<String> {
    fx.shared
        .store
        .official_streams(&[VIDEO.to_owned()])
        .await
        .expect("streams")
        .remove(VIDEO)
        .map_or_default(|s| s.guests)
}

fn reply(seen: &Seen) -> Reply {
    let request: serde_json::Value = serde_json::from_str(&seen.text()).expect("request");
    let input: serde_json::Value =
        serde_json::from_str(request["input"].as_str().expect("input")).expect("facts");
    let questions = request["questions"].as_object().expect("questions");
    assert_eq!(questions.len(), 4);
    assert_eq!(input["host_name"], "Juufuutei Raden");
    assert_eq!(input["host_japanese"], "儒烏風亭らでん");
    assert!(
        questions
            .values()
            .all(|q| q["instructions"].as_str().is_some_and(|text| {
                text.contains("host_name/host_japanese") && text.contains("relay")
            }))
    );
    let candidates = input["candidates"].as_array().expect("candidates");
    let ids: Vec<&str> = candidates
        .iter()
        .map(|c| c["id"].as_str().expect("id"))
        .collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
    let kanade_index = ids
        .iter()
        .position(|&id| id == KANADE)
        .expect("kanade candidate");
    let kanade = match input["description"].as_str().expect("description") {
        DESCRIPTION => "absent",
        "全員参加" | "曖昧" => "participating",
        "未定" => "unknown",
        unexpected => panic!("unexpected description {unexpected}"),
    };
    let mut answers = json!({});
    for i in 0..ids.len() {
        let decision = if i == kanade_index {
            kanade
        } else {
            "participating"
        };
        let confidence = if i == kanade_index && input["description"] == "曖昧" {
            0.5
        } else {
            0.98
        };
        answers[format!("guest_{i}")] =
            json!({"type":"choice", "choice":decision,"confidence":confidence});
    }
    Reply::json(200, json!({"answers": answers}).to_string())
}

#[tokio::test]
async fn a_tagged_day_off_is_not_attendance_and_changed_evidence_invalidates_immediately() {
    let fx = Pipeline::new(true, reply).await;
    seed(&fx, DESCRIPTION).await;
    assert_eq!(guests(&fx).await, Vec::<String>::new());
    assert!(process(&fx.shared).await.expect("review"));
    let confirmed = guests(&fx).await;
    assert_eq!(confirmed.len(), 3);
    assert!(confirmed.iter().any(|id| id == SOPIA));
    assert!(!confirmed.iter().any(|id| id == KANADE));
    assert_eq!(
        fx.texts("SELECT unnest(absent) FROM youtube_collab_decisions")
            .await,
        [KANADE]
    );
    change(&fx, "UPDATE youtube_schedule_items SET updated_at = now()").await;
    assert!(!process(&fx.shared).await.expect("unchanged"));
    change(
        &fx,
        "UPDATE youtube_schedule_items SET description = '全員参加' WHERE provider='holodex'",
    )
    .await;
    assert_eq!(guests(&fx).await, Vec::<String>::new());
    assert!(process(&fx.shared).await.expect("join"));
    assert!(guests(&fx).await.iter().any(|id| id == KANADE));
    change(
        &fx,
        "UPDATE youtube_schedule_items SET description = '未定' WHERE provider='holodex'",
    )
    .await;
    assert!(process(&fx.shared).await.expect("unknown"));
    assert_eq!(guests(&fx).await, confirmed);
    assert_eq!(
        fx.texts("SELECT unnest(uncertain) FROM youtube_collab_decisions")
            .await,
        [KANADE]
    );
    change(
        &fx,
        "UPDATE youtube_schedule_items SET description = '曖昧' WHERE provider='holodex'",
    )
    .await;
    assert!(process(&fx.shared).await.expect("uncertain"));
    assert_eq!(guests(&fx).await, confirmed);
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 4);
}

#[tokio::test]
async fn missing_evidence_and_stale_results_cannot_publish() {
    let fx = Pipeline::new(true, reply).await;
    seed(&fx, "").await;
    assert!(!process(&fx.shared).await.expect("missing"));
    change(
        &fx,
        "UPDATE youtube_schedule_items SET description = '全員参加' WHERE provider='holodex'",
    )
    .await;
    let store = &fx.shared.store;
    let old = store
        .claim_collab(fx.shared.now())
        .await
        .expect("claim")
        .expect("input");
    assert!(!process(&fx.shared).await.expect("already claimed"));
    change(
        &fx,
        "UPDATE youtube_schedule_items SET title = '訂正' WHERE provider='hololive_official'",
    )
    .await;
    assert!(
        !store
            .settle_collab(
                &old,
                CollabOutcome::Decided(Attendance {
                    participating: vec![KANADE.to_owned()],
                    ..Attendance::default()
                })
            )
            .await
            .expect("stale")
    );
    assert!(process(&fx.shared).await.expect("new title"));
    change(
        &fx,
        "UPDATE youtube_schedule_items SET collabo_talent_names = '{}' ",
    )
    .await;
    assert!(!process(&fx.shared).await.expect("solo"));
    assert_eq!(guests(&fx).await, Vec::<String>::new());
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
}

#[tokio::test]
async fn blocked_failed_and_partial_answers_stay_unpublished() {
    for (code, body, outcome) in [
        (
            200,
            r#"{"prompt_feedback":{"block_reason":"SAFETY"}}"#,
            "blocked",
        ),
        (503, "{}", "failed"),
        (
            200,
            r#"{"answers":{"guest_0":{"type":"choice","choice":"participating","confidence":1}}}"#,
            "failed",
        ),
    ] {
        let fx = Pipeline::new(true, move |_| Reply::json(code, body)).await;
        seed(&fx, DESCRIPTION).await;
        assert_eq!(process(&fx.shared).await.is_err(), outcome == "failed");
        assert_eq!(
            fx.texts("SELECT outcome FROM youtube_collab_decisions")
                .await,
            [outcome]
        );
        assert!(!process(&fx.shared).await.expect("same request"));
        assert_eq!(guests(&fx).await, Vec::<String>::new());
        assert_eq!(fx.server.requests("/v1beta/decisions").len(), 1);
    }
}

#[tokio::test]
async fn relay_timetable_slots_for_other_channels_are_classified_with_host_context() {
    let relay_description = "【クリスマスリレー】\n19:00 儒烏風亭らでん (この枠)\n20:00 @OtonoseKanade\n21:00 @SorashinaSopia";
    let fx = Pipeline::new(true, move |seen| {
        let request: serde_json::Value = serde_json::from_str(&seen.text()).expect("request");
        let input: serde_json::Value =
            serde_json::from_str(request["input"].as_str().expect("input")).expect("facts");
        assert_eq!(input["host_name"], "Juufuutei Raden");
        assert_eq!(input["host_japanese"], "儒烏風亭らでん");
        let candidates = input["candidates"].as_array().expect("candidates");
        let questions = request["questions"].as_object().expect("questions");
        let mut answers = json!({});
        for (index, candidate) in candidates.iter().enumerate() {
            let key = format!("guest_{index}");
            let prompt = questions[&key]["instructions"]
                .as_str()
                .expect("instructions");
            assert!(prompt.contains("リレー/relay"), "{prompt}");
            let choice = if candidate["id"] == SOPIA {
                "unknown"
            } else {
                "absent"
            };
            answers[key] = json!({"type": "choice", "choice": choice, "confidence": 0.95});
        }
        Reply::json(200, json!({"answers": answers}).to_string())
    })
    .await;
    seed(&fx, relay_description).await;
    assert!(process(&fx.shared).await.expect("relay review"));
    assert_eq!(guests(&fx).await, Vec::<String>::new());
    assert_eq!(
        fx.texts("SELECT unnest(uncertain) FROM youtube_collab_decisions")
            .await,
        [SOPIA]
    );
    assert!(
        fx.texts("SELECT unnest(absent) FROM youtube_collab_decisions")
            .await
            .iter()
            .any(|id| id == KANADE)
    );
}

#[tokio::test]
async fn external_or_empty_host_falls_back_cleanly_in_evidence_and_question() {
    for host_id in ["UC_external_host_00000000", ""] {
        let expected_host = host_id.to_owned();
        let fx = Pipeline::new(true, move |seen| {
            let request: serde_json::Value = serde_json::from_str(&seen.text()).expect("request");
            let input: serde_json::Value =
                serde_json::from_str(request["input"].as_str().expect("input")).expect("facts");
            assert_eq!(input["host_name"], expected_host);
            assert_eq!(input["host_japanese"], "");
            let candidates = input["candidates"].as_array().expect("candidates");
            let questions = request["questions"].as_object().expect("questions");
            let mut answers = json!({});
            for (index, _) in candidates.iter().enumerate() {
                let key = format!("guest_{index}");
                let prompt = questions[&key]["instructions"]
                    .as_str()
                    .expect("instructions");
                assert!(
                    prompt.contains("the channel identified in host_name/title/description"),
                    "{prompt}"
                );
                assert!(!prompt.contains("host_name/host_japanese"), "{prompt}");
                answers[key] = json!({"type": "choice", "choice": "absent", "confidence": 0.95});
            }
            Reply::json(200, json!({"answers": answers}).to_string())
        })
        .await;
        let lease = fx.db.pool().acquire().await.expect("admin");
        let query = Statement::asset("INSERT INTO youtube_schedule_items (group_key,provider,external_id,video_id,channel_id,title,scheduled_at,collabo_talent_names,description) VALUES
          ('g','hololive_official','o',$1,'','外部リレー配信',$2,'{音乃瀬奏}',''),
          ('g','holodex','h',$1,$3,'外部リレー配信',$2,ARRAY[$4::text],'20:00 @OtonoseKanade')");
        lease
            .execute(
                &query,
                &[
                    &VIDEO,
                    &(fx.shared.now() + time::Duration::hours(3)),
                    &host_id,
                    &KANADE,
                ],
            )
            .await
            .expect("seed external host");
        assert!(process(&fx.shared).await.expect("external host review"));
        assert_eq!(guests(&fx).await, Vec::<String>::new());
    }
}
