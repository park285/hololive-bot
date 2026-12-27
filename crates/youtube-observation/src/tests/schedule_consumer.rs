use std::time::Duration;

use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, LeaseProof, ObservationKind, Provider, ScheduleCoverageV1,
    ScheduleItemV1, ScheduleSnapshotV1, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;

use super::schedule::{item, lease, schedule};
use super::support::{CHANNEL, Fixture, Spec, at, back, envelope, shift};

const GROUP: &str = "global:hololive-schedule";
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_hours(1);
const ITEM_ROW: &str = "SELECT concat_ws('|', title, array_to_string(collabo_talent_names, ','), observed_at, scheduled_at, is_live)
                        FROM youtube_schedule_items WHERE external_id = 'vid-a'";

async fn move_lease(fixture: &Fixture, proof: &LeaseProof, delta: i64) -> LeaseProof {
    let step = Duration::from_secs(delta.unsigned_abs() * 60);
    let at = if delta >= 0 {
        shift(proof.scheduled_for, step)
    } else {
        back(proof.scheduled_for, step)
    };
    fixture.advance_lease_to(proof, at).await
}

fn sample(initial: Timestamp, stale: bool) -> ScheduleItemV1 {
    if stale {
        ScheduleItemV1 {
            title: "Older title".to_owned(),
            collabo_talent_names: vec!["Older guest".to_owned()],
            scheduled_at: shift(initial, 2 * HOUR),
            is_live: false,
            ..item("Older title")
        }
    } else {
        ScheduleItemV1 {
            collabo_talent_names: vec!["Latest guest".to_owned()],
            description: "本日おやすみ　@OtonoseKanade".to_owned(),
            scheduled_at: shift(initial, HOUR),
            is_live: true,
            ..item("Latest title")
        }
    }
}

#[tokio::test]
async fn newest_item_survives_reverse_observation_order() {
    let fixture = Fixture::new().await;
    let consumer = fixture.consumer();
    let mut proof = lease(&fixture).await;
    let initial = proof.scheduled_for;
    for (delta, stale) in [(10, false), (10, false), (-5, true), (-10, true)] {
        proof = move_lease(&fixture, &proof, delta).await;
        fixture
            .consume(&consumer, &schedule(&proof, sample(initial, stale)))
            .await;
    }
    let row: String = fixture.scalar(ITEM_ROW, &[]).await;
    let want: String = fixture
        .scalar(
            "SELECT concat_ws('|', 'Latest title', 'Latest guest', $1::timestamptz, $2::timestamptz, true)",
            &[&system_time(shift(initial, 20 * MINUTE)), &system_time(shift(initial, HOUR))],
        )
        .await;
    assert_eq!(row, want);
    let description: String = fixture
        .scalar(
            "SELECT description FROM youtube_schedule_items WHERE external_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(description, "本日おやすみ　@OtonoseKanade");
}

#[tokio::test]
async fn official_collabo_talent_names_persist_in_order() {
    let fixture = Fixture::new().await;
    let proof = lease(&fixture).await;
    let collab = ScheduleItemV1 {
        collabo_talent_names: vec!["Guest One".to_owned(), "Guest Two".to_owned()],
        ..item("Official Collab")
    };
    fixture
        .consume(&fixture.consumer(), &schedule(&proof, collab))
        .await;
    let names: Vec<String> = fixture
        .scalar(
            "SELECT collabo_talent_names FROM youtube_schedule_items WHERE external_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(names, ["Guest One", "Guest Two"]);
}

#[tokio::test]
async fn retained_item_history_is_neither_locked_nor_touched() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, updated_at)
             SELECT 'global:hololive-schedule', 'hololive_official', 'history-' || n, 'history-' || n, 'UC_TEST',
                    'History ' || n, TIMESTAMPTZ '2026-08-01 00:00:00+00' + n * INTERVAL '1 hour',
                    TIMESTAMPTZ '2026-08-02 00:00:00+00'
             FROM generate_series(1, 50) AS n",
            &[],
        )
        .await;
    let proof = lease(&fixture).await;
    fixture
        .consume(
            &fixture.consumer(),
            &schedule(&proof, item("Official Upcoming")),
        )
        .await;
    let history: String = fixture
        .scalar(
            "SELECT concat_ws('|', count(external_id),
                    count(external_id) FILTER (WHERE xmax::text <> '0'),
                    count(external_id) FILTER (WHERE updated_at <> TIMESTAMPTZ '2026-08-02 00:00:00+00'))
             FROM youtube_schedule_items WHERE external_id LIKE 'history-%'",
            &[],
        )
        .await;
    let observed = (
        history,
        fixture
            .scalar::<String>(
                "SELECT title FROM youtube_schedule_items WHERE external_id = 'vid-a'",
                &[],
            )
            .await,
        fixture
            .scalar::<String>(
                "SELECT status FROM youtube_live_sessions WHERE video_id = 'vid-a'",
                &[],
            )
            .await,
    );
    assert_eq!(
        observed,
        (
            "50|0|0".to_owned(),
            "Official Upcoming".to_owned(),
            "UPCOMING".to_owned()
        )
    );
}

fn holodex_schedule(proof: &LeaseProof, item: ScheduleItemV1) -> Envelope {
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
        provider: Provider::Holodex,
        kind: ObservationKind::Schedule,
        subject: GROUP,
        completeness: Completeness::Complete,
        continuity: Continuity::NotApplicable,
    };
    envelope(&spec, proof, payload, 1)
}

#[tokio::test]
async fn temporary_item_does_not_merge_into_a_session() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, lifecycle_origin)
             VALUES ('vid-a', 'UC_TEST', 'UPCOMING', 'Keep', NOW(), 'metadata_only')",
            &[],
        )
        .await;
    let proof = fixture
        .seed_lease(
            Provider::Holodex,
            ObservationKind::Schedule,
            GROUP,
            "holodex_schedule",
        )
        .await;
    let temporary = ScheduleItemV1 {
        external_id: "holodex-temp".to_owned(),
        video_id: String::new(),
        channel_id: String::new(),
        title: "Temp".to_owned(),
        scheduled_at: at("2026-08-14T09:00:00Z"),
        ..ScheduleItemV1::default()
    };
    fixture
        .consume(&fixture.consumer(), &holodex_schedule(&proof, temporary))
        .await;
    let title: String = fixture
        .scalar(
            "SELECT title FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(title, "Keep");
}

struct Arbitration {
    name: &'static str,
    title_age: i64,
    schedule_age: i64,
    incoming_title: bool,
    incoming_start: bool,
}

const ARBITRATIONS: [Arbitration; 5] = [
    Arbitration {
        name: "older source",
        title_age: 1,
        schedule_age: 1,
        incoming_title: false,
        incoming_start: false,
    },
    Arbitration {
        name: "equal clock conflict",
        title_age: 0,
        schedule_age: 0,
        incoming_title: false,
        incoming_start: false,
    },
    Arbitration {
        name: "newer source",
        title_age: -1,
        schedule_age: -1,
        incoming_title: true,
        incoming_start: true,
    },
    Arbitration {
        name: "newer schedule only",
        title_age: 1,
        schedule_age: -1,
        incoming_title: false,
        incoming_start: true,
    },
    Arbitration {
        name: "newer title only",
        title_age: -1,
        schedule_age: 1,
        incoming_title: true,
        incoming_start: false,
    },
];

fn aged(base: Timestamp, minutes: i64) -> Timestamp {
    let step = Duration::from_secs(minutes.unsigned_abs() * 60);
    if minutes >= 0 {
        shift(base, step)
    } else {
        back(base, step)
    }
}

async fn arbitrate(case: &Arbitration) -> String {
    let fixture = Fixture::new().await;
    let proof = lease(&fixture).await;
    let observed = proof.scheduled_for;
    let (current_start, incoming_start) = (shift(observed, HOUR), shift(observed, 2 * HOUR));
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time,
                 title_observed_at, schedule_observed_at, lifecycle_origin)
             VALUES ('vid-a', $1, 'UPCOMING', 'Current', $2, $3, $4, 'metadata_only')",
            &[
                &CHANNEL,
                &system_time(current_start),
                &system_time(aged(observed, case.title_age)),
                &system_time(aged(observed, case.schedule_age)),
            ],
        )
        .await;
    let incoming = ScheduleItemV1 {
        scheduled_at: incoming_start,
        ..item("Incoming")
    };
    fixture
        .consume(&fixture.consumer(), &schedule(&proof, incoming))
        .await;
    fixture
        .scalar(
            "SELECT concat_ws('|', title, scheduled_start_time, title_observed_at, schedule_observed_at)
             FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            &[],
        )
        .await
}

async fn arbitration_want(case: &Arbitration) -> String {
    let fixture = Fixture::new().await;
    let observed = super::support::proof("official_schedule", GROUP, 1).scheduled_for;
    let title_clock = if case.incoming_title {
        observed
    } else {
        aged(observed, case.title_age)
    };
    let (start, schedule_clock) = if case.incoming_start {
        (shift(observed, 2 * HOUR), observed)
    } else {
        (shift(observed, HOUR), aged(observed, case.schedule_age))
    };
    let title = if case.incoming_title {
        "Incoming"
    } else {
        "Current"
    };
    fixture
        .scalar(
            "SELECT concat_ws('|', $1::text, $2::timestamptz, $3::timestamptz, $4::timestamptz)",
            &[
                &title,
                &system_time(start),
                &system_time(title_clock),
                &system_time(schedule_clock),
            ],
        )
        .await
}

#[tokio::test]
async fn metadata_is_arbitrated_per_field_observation_clock() {
    for case in &ARBITRATIONS {
        let got = Box::pin(arbitrate(case)).await;
        let want = Box::pin(arbitration_want(case)).await;
        assert_eq!(got, want, "{}", case.name);
    }
}
