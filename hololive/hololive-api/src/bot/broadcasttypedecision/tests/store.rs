use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_api_shared::gemini;
use hololive_bot_commands::broadcasttype::Type;
use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::Querier;

use crate::bot::broadcasttypedecision::worker::{END_GRACE, RECENT_WINDOW};
use crate::bot::broadcasttypedecision::{
    Candidate, CandidateQuery, Outcome, PgStore, Store, StoredDecision, TYPE_CRITERIA,
};

const ROLE: &str = "hololive_runtime";

const SEED: &str = "
INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, ended_at, last_seen_at, lifecycle_origin)
VALUES ('pending0001', 'UCchannel', 'ENDED', 'にょ', '2026-11-14T12:00:00Z'::timestamptz, '2026-11-14T12:00:00Z'::timestamptz, 'observed'),
       ('decided0001', 'UCchannel', 'ENDED', 'a', '2026-11-14T12:00:00Z'::timestamptz - interval '1 minute', '2026-11-14T12:00:00Z'::timestamptz, 'observed'),
       ('retitled001', 'UCchannel', 'ENDED', 'new title', '2026-11-14T12:00:00Z'::timestamptz - interval '2 minutes', '2026-11-14T12:00:00Z'::timestamptz, 'observed'),
       ('fallback001', 'UCchannel', 'ENDED', NULL, '2026-11-14T12:00:00Z'::timestamptz - interval '3 minutes', '2026-11-14T12:00:00Z'::timestamptz, 'observed'),
       ('livenow0001', 'UCchannel', 'LIVE', 'b', NULL, '2026-11-14T12:00:00Z'::timestamptz, 'observed'),
       ('tooold00001', 'UCchannel', 'ENDED', 'c', '2026-11-14T12:00:00Z'::timestamptz - interval '10 days', '2026-11-14T12:00:00Z'::timestamptz, 'observed');

INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, ended_at, last_seen_at, lifecycle_origin, status_observed_at)
VALUES ('memberend01', 'UCchannel', 'ENDED', 'd', '2026-11-14T12:00:00Z'::timestamptz - interval '4 minutes', '2026-11-14T12:00:00Z'::timestamptz, 'observed', NULL),
       ('memberview1', 'UCchannel', 'ENDED', 'e', '2026-11-14T12:00:00Z'::timestamptz - interval '5 minutes', '2026-11-14T12:00:00Z'::timestamptz, 'observed', NULL),
       ('justended01', 'UCchannel', 'ENDED', 'f', '2026-11-14T12:00:00Z'::timestamptz - interval '6 minutes', '2026-11-14T12:00:00Z'::timestamptz, 'observed', '2026-11-14T12:00:00Z'::timestamptz - interval '30 minutes');

INSERT INTO youtube_live_time_finalizations(video_id, queue, outcome, completed_at)
VALUES ('memberend01', 'new', 'members_only', '2026-11-14T12:00:00Z'::timestamptz);

INSERT INTO youtube_video_availability(video_id, channel_id, provider, identity_confirmed, availability, method,
     evidence_sha256, scheduled_for, effective_at, observed_at, received_at)
VALUES ('memberview1', 'UCchannel', 'youtubejs', true, 'MEMBERS_ONLY', 'player_members_only', repeat('a', 64),
        '2026-11-14T12:00:00Z'::timestamptz, '2026-11-14T12:00:00Z'::timestamptz, '2026-11-14T12:00:00Z'::timestamptz, '2026-11-14T12:00:00Z'::timestamptz);

INSERT INTO alarm_dispatch_events(event_key, payload_hash, alarm_type, channel_id, stream_id, category, payload)
VALUES ('broadcast-type-decision-fallback', repeat('a', 64), 'LIVE'::alarm_type, 'UCchannel', 'fallback001', '',
        '{\"notification\":{\"stream\":{\"topic_id\":\"Rubinite\",\"thumbnail\":\"https://i.ytimg.com/vi/fallback001/hqdefault.jpg\"}}}'::jsonb);
";

fn seed_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_hours(498_516)
}

async fn seed_initial_decisions(store: &PgStore) {
    store
        .save(&StoredDecision {
            video_id: "decided0001".to_owned(),
            title: "a".to_owned(),
            outcome: Outcome::Decided,
            kind: Some(Type::Talk),
            confidence: Some(0.9),
            model: gemini::MODEL.to_owned(),
        })
        .await
        .expect("save decided");
    store
        .save(&StoredDecision {
            video_id: "retitled001".to_owned(),
            title: "old title".to_owned(),
            outcome: Outcome::Blocked,
            kind: None,
            confidence: None,
            model: gemini::MODEL.to_owned(),
        })
        .await
        .expect("save blocked");
}

async fn assert_all_types_saved(store: &PgStore) {
    for (kind, _) in TYPE_CRITERIA {
        store
            .save(&StoredDecision {
                video_id: "pending0001".to_owned(),
                title: "にょ".to_owned(),
                outcome: Outcome::Decided,
                kind: Some(kind),
                confidence: Some(0.5),
                model: gemini::MODEL.to_owned(),
            })
            .await
            .expect("save type");
    }
    store
        .save(&StoredDecision {
            video_id: "pending0001".to_owned(),
            title: "にょ".to_owned(),
            outcome: Outcome::Decided,
            kind: Some(Type::Unknown),
            confidence: Some(0.5),
            model: gemini::MODEL.to_owned(),
        })
        .await
        .expect_err("unknown must not be saved as decided");
}

fn expected_candidates(now: SystemTime) -> Vec<Candidate> {
    vec![
        Candidate {
            video_id: "pending0001".to_owned(),
            channel_id: "UCchannel".to_owned(),
            title: "にょ".to_owned(),
            topic_id: String::new(),
            thumbnail_url: String::new(),
            sort_at: now,
        },
        Candidate {
            video_id: "retitled001".to_owned(),
            channel_id: "UCchannel".to_owned(),
            title: "new title".to_owned(),
            topic_id: String::new(),
            thumbnail_url: String::new(),
            sort_at: now - Duration::from_mins(2),
        },
        Candidate {
            video_id: "fallback001".to_owned(),
            channel_id: "UCchannel".to_owned(),
            title: String::new(),
            topic_id: "Rubinite".to_owned(),
            thumbnail_url: "https://i.ytimg.com/vi/fallback001/hqdefault.jpg".to_owned(),
            sort_at: now - Duration::from_mins(3),
        },
    ]
}

async fn assert_candidate_pages(store: &PgStore, now: SystemTime) {
    let page = store
        .candidates(CandidateQuery {
            since: now - RECENT_WINDOW,
            ended_before: now - END_GRACE,
            cursor_at: None,
            cursor_video_id: "",
            limit: 10,
        })
        .await
        .expect("candidates");
    assert_eq!(page, expected_candidates(now));

    let next = store
        .candidates(CandidateQuery {
            since: now - RECENT_WINDOW,
            ended_before: now - END_GRACE,
            cursor_at: Some(page[0].sort_at),
            cursor_video_id: &page[0].video_id,
            limit: 1,
        })
        .await
        .expect("next page");
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].video_id, "retitled001");
}

#[tokio::test]
async fn pg_store_selects_undecided_ended_broadcasts_and_saves_every_type() {
    let db = TestDatabase::new().await;
    let lease = db.pool().acquire().await.expect("admin lease");
    lease.batch_execute(SEED).await.expect("seed");
    drop(lease);

    let now = seed_time();
    let store = PgStore::new(db.open_role_pool(ROLE).await);
    seed_initial_decisions(&store).await;
    assert_candidate_pages(&store, now).await;
    assert_all_types_saved(&store).await;
}
