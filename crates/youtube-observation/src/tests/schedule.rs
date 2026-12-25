use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, LeaseProof, ObservationKind, Provider, ScheduleCoverageV1,
    ScheduleItemV1, ScheduleSnapshotV1, marshal_payload_v1,
};

use std::time::Duration;

use super::support::{CHANNEL, Fixture, Spec, at, envelope};

const GROUP: &str = "global:hololive-schedule";
const VIDEO: &str = "vid-a";

pub fn item(title: &str) -> ScheduleItemV1 {
    ScheduleItemV1 {
        external_id: VIDEO.to_owned(),
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: title.to_owned(),
        scheduled_at: at("2026-08-14T09:00:00Z"),
        ..ScheduleItemV1::default()
    }
}

pub fn schedule(proof: &LeaseProof, item: ScheduleItemV1) -> Envelope {
    let payload = marshal_payload_v1(&ScheduleSnapshotV1 {
        group_key: GROUP.to_owned(),
        items: vec![item],
        coverage: ScheduleCoverageV1 {
            group_key: GROUP.to_owned(),
            ..ScheduleCoverageV1::default()
        },
    })
    .expect("schedule payload");
    let spec = Spec {
        provider: Provider::HololiveOfficial,
        kind: ObservationKind::Schedule,
        subject: GROUP,
        completeness: Completeness::Complete,
        continuity: Continuity::NotApplicable,
    };
    envelope(&spec, proof, payload, 1)
}

pub async fn lease(fixture: &Fixture) -> LeaseProof {
    fixture
        .seed_lease(
            Provider::HololiveOfficial,
            ObservationKind::Schedule,
            GROUP,
            "official_schedule",
        )
        .await
}

async fn session(fixture: &Fixture) -> (String, String, String, bool) {
    let row = fixture
        .admin()
        .await
        .query_one(
            &hololive_db::postgres::Statement::asset(
                "SELECT channel_id, title, lifecycle_origin,
                        last_seen_at = TIMESTAMPTZ '0001-01-01 00:00:00+00'
                 FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            ),
            &[],
        )
        .await
        .expect("session");
    (row.get(0), row.get(1), row.get(2), row.get(3))
}

#[tokio::test]
async fn head_only_session_keeps_go_zero_last_seen_across_rewrites() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status) VALUES ('vid-a', 'UPCOMING')",
            &[],
        )
        .await;
    let consumer = fixture.consumer();
    let proof = lease(&fixture).await;
    fixture
        .consume(&consumer, &schedule(&proof, item("Official")))
        .await;
    let expected = (
        CHANNEL.to_owned(),
        "Official".to_owned(),
        "metadata_only".to_owned(),
        true,
    );
    assert_eq!(session(&fixture).await, expected);
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    fixture
        .consume(&consumer, &schedule(&proof, item("Retitled")))
        .await;
    let expected = (
        CHANNEL.to_owned(),
        "Retitled".to_owned(),
        "metadata_only".to_owned(),
        true,
    );
    assert_eq!(session(&fixture).await, expected);
}

#[tokio::test]
async fn official_is_live_stays_upcoming_metadata() {
    let fixture = Fixture::new().await;
    let consumer = fixture.consumer();
    let proof = lease(&fixture).await;
    let live = ScheduleItemV1 {
        is_live: true,
        ..item("Official Live")
    };
    fixture.consume(&consumer, &schedule(&proof, live)).await;
    let status: String = fixture
        .scalar(
            "SELECT status FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(status, "UPCOMING");
    let (_, _, origin, zero) = session(&fixture).await;
    assert_eq!(origin, "metadata_only");
    assert!(!zero);
    assert_eq!(fixture.count("youtube_live_reconciliation_heads").await, 0);
    let is_live: bool = fixture
        .scalar(
            "SELECT is_live FROM youtube_schedule_items WHERE external_id = 'vid-a'",
            &[],
        )
        .await;
    assert!(is_live);
}

#[tokio::test]
async fn schedule_does_not_advance_observed_live_last_seen() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, is_premiere, lifecycle_origin)
             VALUES ('vid-a', 'UC_TEST', 'LIVE', 'Keep', TIMESTAMPTZ '2026-01-02 03:04:05+00', TRUE, 'observed')",
            &[],
        )
        .await;
    let consumer = fixture.consumer();
    let proof = lease(&fixture).await;
    let live = ScheduleItemV1 {
        is_live: true,
        ..item("Schedule Title")
    };
    fixture.consume(&consumer, &schedule(&proof, live)).await;
    let kept: bool = fixture
        .scalar(
            "SELECT status = 'LIVE' AND is_premiere AND last_seen_at = TIMESTAMPTZ '2026-01-02 03:04:05+00'
             FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    assert!(kept);
}
