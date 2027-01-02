use std::collections::BTreeMap;

use hololive_db::postgres::{Querier, Statement};

use super::fixture::{Fixture, SOPHIA, utc};
use crate::scheduleposter::CollectedRawStream;

const HOST_CH: &str = "UC1DCedRgGHBdm81E1llLhOQ";

#[derive(Clone, Copy)]
struct DecisionSpec {
    stored_title: &'static str,
    outcome: &'static str,
    broadcast_type: Option<&'static str>,
    confidence: Option<f64>,
}

struct CaseSpec {
    suffix: &'static str,
    title: &'static str,
    decision: Option<DecisionSpec>,
}

const fn decided(title: &'static str, confidence: f64) -> DecisionSpec {
    DecisionSpec {
        stored_title: title,
        outcome: "decided",
        broadcast_type: Some("membership"),
        confidence: Some(confidence),
    }
}

const CASES: [CaseSpec; 8] = [
    CaseSpec {
        suffix: "299",
        title: "Case 0.299",
        decision: Some(decided("Case 0.299", 0.299)),
    },
    CaseSpec {
        suffix: "300",
        title: "Case 0.300",
        decision: Some(decided("Case 0.300", 0.300)),
    },
    CaseSpec {
        suffix: "301",
        title: "Case 0.301",
        decision: Some(decided("Case 0.301", 0.301)),
    },
    CaseSpec {
        suffix: "400",
        title: "Case 0.400",
        decision: Some(decided("Case 0.400", 0.400)),
    },
    CaseSpec {
        suffix: "500",
        title: "Case 0.500",
        decision: Some(decided("Case 0.500", 0.500)),
    },
    CaseSpec {
        suffix: "non",
        title: "Case Missing",
        decision: None,
    },
    CaseSpec {
        suffix: "blk",
        title: "Case Blocked",
        decision: Some(DecisionSpec {
            stored_title: "Case Blocked",
            outcome: "blocked",
            broadcast_type: None,
            confidence: None,
        }),
    },
    CaseSpec {
        suffix: "ttl",
        title: "Case Current Title",
        decision: Some(decided("Case Stale Title", 0.95)),
    },
];

async fn seed_decision(fx: &Fixture, video_id: &str, decision: Option<DecisionSpec>) {
    let Some(spec) = decision else {
        return;
    };
    fx.exec(
        "INSERT INTO youtube_broadcast_type_decisions(video_id,title,outcome,broadcast_type,confidence,model) \
         VALUES ($1,$2,$3,$4,$5,'gemini-decision-2')",
        &[
            &video_id,
            &spec.stored_title,
            &spec.outcome,
            &spec.broadcast_type,
            &spec.confidence,
        ],
    )
    .await;
}

async fn seed_case(fx: &Fixture, idx: usize, case: &CaseSpec) {
    let when = utc("2026-12-16", 12);
    let session_id = format!("memS_{}_{idx}", case.suffix);
    fx.exec(
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) \
         VALUES ($1,$2,'ENDED',$3,$4,$4,$4,'',false,'observed',$4)",
        &[&session_id, &SOPHIA, &case.title, &when],
    )
    .await;
    seed_decision(fx, &session_id, case.decision).await;

    let item_id = format!("memI_{}_{idx}", case.suffix);
    fx.exec(
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) \
         VALUES ($1,$2,'UPCOMING',$3,NULL,NULL,NULL,'',false,'observed',$4)",
        &[&item_id, &SOPHIA, &case.title, &when],
    )
    .await;
    let item_ext = format!("ext-item-{idx}");
    fx.exec(
        "INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,ended_at,is_live,collabo_talent_names,updated_at) \
         VALUES ('g','holodex',$1,$2,$3,$4,$5,NULL,false,ARRAY[]::text[],$5)",
        &[&item_ext, &item_id, &SOPHIA, &case.title, &when],
    )
    .await;
    seed_decision(fx, &item_id, case.decision).await;

    let guest_id = format!("gstS_{}_{idx}", case.suffix);
    fx.exec(
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,started_at,ended_at,topic_id,is_premiere,lifecycle_origin,schedule_observed_at) \
         VALUES ($1,$2,'ENDED',$3,$4,$4,$4,'',false,'observed',$4)",
        &[&guest_id, &HOST_CH, &case.title, &when],
    )
    .await;
    let guest_ext = format!("ext-guest-{idx}");
    fx.exec(
        "INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,ended_at,is_live,collabo_talent_names,updated_at) \
         VALUES ('g','holodex',$1,$2,$3,$4,$5,NULL,false,ARRAY['空科そぴあ'],$5)",
        &[&guest_ext, &guest_id, &HOST_CH, &case.title, &when],
    )
    .await;
    seed_decision(fx, &guest_id, case.decision).await;
}

async fn seed_three_sql_paths(fx: &Fixture) {
    for (idx, case) in CASES.iter().enumerate() {
        seed_case(fx, idx, case).await;
    }
    hololive_dbtest::confirm_collabs(&fx.db).await;
}

fn broadcast_types(
    streams: &[CollectedRawStream],
    prefix: &str,
) -> BTreeMap<String, Option<String>> {
    streams
        .iter()
        .filter(|stream| stream.video_id.starts_with(prefix))
        .map(|stream| (stream.video_id.clone(), stream.broadcast_type.clone()))
        .collect::<BTreeMap<_, _>>()
}

fn assert_path_outcomes(
    types: &BTreeMap<String, Option<String>>,
    prefix: &str,
    accepted_suffixes: &[&str],
) {
    for (idx, case) in CASES.iter().enumerate() {
        let id = format!("{prefix}_{}_{idx}", case.suffix);
        let expected = accepted_suffixes
            .contains(&case.suffix)
            .then(|| "membership".to_owned());
        assert_eq!(
            types.get(&id),
            Some(&expected),
            "unexpected broadcast_type for {id}"
        );
    }
}

#[tokio::test]
async fn collected_stream_queries_share_decision_confidence_threshold_across_all_three_sql_paths() {
    let fx = Fixture::new().await;
    seed_three_sql_paths(&fx).await;
    let window = (utc("2026-12-16", 0), utc("2026-12-17", 0));

    let default_batch = fx
        .store
        .collected_streams_for_channels(&[SOPHIA], window)
        .await
        .expect("default batch");
    let default_member = default_batch
        .member_streams
        .get(SOPHIA)
        .expect("member streams");
    assert_path_outcomes(
        &broadcast_types(default_member, "memS_"),
        "memS",
        &["300", "301", "400", "500"],
    );
    assert_path_outcomes(
        &broadcast_types(default_member, "memI_"),
        "memI",
        &["300", "301", "400", "500"],
    );
    assert_path_outcomes(
        &broadcast_types(&default_batch.guest_streams, "gstS_"),
        "gstS",
        &["300", "301", "400", "500"],
    );

    let stricter_batch = fx
        .store
        .collected_streams_for_channels_with_min_confidence(&[SOPHIA], window, 0.5)
        .await
        .expect("stricter batch");
    let stricter_member = stricter_batch
        .member_streams
        .get(SOPHIA)
        .expect("member streams");
    assert_path_outcomes(&broadcast_types(stricter_member, "memS_"), "memS", &["500"]);
    assert_path_outcomes(&broadcast_types(stricter_member, "memI_"), "memI", &["500"]);
    assert_path_outcomes(
        &broadcast_types(&stricter_batch.guest_streams, "gstS_"),
        "gstS",
        &["500"],
    );

    let lease = fx.admin().acquire().await.expect("lease");
    let row = lease
        .query_one(
            &Statement::asset("SELECT count(*) FROM youtube_confirmed_collabs"),
            &[],
        )
        .await
        .expect("count");
    let confirmed_count: i64 = row.get(0);
    assert_eq!(confirmed_count, i64::try_from(CASES.len()).expect("len"));
}
