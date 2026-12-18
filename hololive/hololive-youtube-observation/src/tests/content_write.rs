use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, ObservationKind, marshal_payload_v1,
};
use hololive_model::contracts::youtube::OutboxKind;
use hololive_youtube_canonical::model::{Payload, system_time};
use hololive_youtube_reconcile::content::{
    Clock, Coverage, Entity, EntityState, NotificationIntent, State,
};

use super::super::consumer::content::bounded_title;
use super::super::consumer::content::persist::clocks::{
    CLOCK_COLUMNS, clock_unchanged, persist as clocks,
};
use super::super::consumer::content::persist::{field_updates, notification};
use super::super::consumer::content::state::load_clocks;
use super::contentkit::{Content, VIDEO, items, trusted, videos};
use super::support::{CHANNEL, Fixture, at, back};

fn time(value: &str) -> SystemTime {
    system_time(at(value))
}

#[test]
fn bounded_title_cuts_at_500_bytes_on_a_char_boundary() {
    let cases = [
        ("한글과 日本語 🎵".to_owned(), "한글과 日本語 🎵".to_owned()),
        ("x".repeat(501), "x".repeat(500)),
        ("가".repeat(167), "가".repeat(166)),
        (
            format!("a{}", "🎵".repeat(125)),
            format!("a{}", "🎵".repeat(124)),
        ),
        ("🎵".repeat(125), "🎵".repeat(125)),
    ];
    for (title, want) in cases {
        assert_eq!(bounded_title(&title), want);
    }
}

#[tokio::test]
async fn utf8_title_is_bounded_in_catalog_and_notification() {
    let content = Content::new(Duration::ZERO).await;
    let slot = content.proof.scheduled_for;
    let mut item = trusted(VIDEO, back(slot, Duration::from_hours(1)), slot);
    item.title = "가".repeat(167);
    content
        .publish(items(&content.proof, Completeness::Complete, vec![item]))
        .await;
    content.consume().await;
    let row = content
        .fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT v.title, n.payload->>'title'
                 FROM youtube_videos v JOIN youtube_notification_outbox n ON n.content_id = v.video_id
                 WHERE v.video_id = $1",
            ),
            &[&VIDEO],
        )
        .await
        .expect("titles");
    let want = "가".repeat(166);
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, String>(1)),
        (want.clone(), want)
    );
}

fn update(video_id: &str, title: &str) -> Entity {
    Entity {
        video_id: video_id.to_owned(),
        title: title.to_owned(),
        ..Entity::default()
    }
}

async fn watch_content_writes(fixture: &Fixture) {
    for sql in [
        "CREATE FUNCTION count_content_writes() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE
             name text := 'test.write_' || TG_TABLE_NAME;
             prior int := COALESCE(current_setting(name, true)::int, 0);
         BEGIN
             PERFORM set_config(name, (prior + 1)::text, true);
             RETURN NULL;
         END $$",
        "CREATE TRIGGER count_video_updates AFTER UPDATE ON youtube_videos
         FOR EACH STATEMENT EXECUTE FUNCTION count_content_writes()",
        "CREATE TRIGGER count_clock_writes AFTER INSERT ON youtube_content_evidence_clocks
         FOR EACH STATEMENT EXECUTE FUNCTION count_content_writes()",
    ] {
        fixture.execute(sql, &[]).await;
    }
}

#[tokio::test]
async fn a_large_observation_writes_fields_and_changed_clocks_in_bounded_batches() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
         SELECT 'field-' || i, 'UC_TEST', 'original', NOW(), NOW() FROM generate_series(1, 129) i",
            &[],
        )
        .await;
    watch_content_writes(&fixture).await;
    let updates: Vec<_> = (1..=129)
        .map(|i| update(&format!("field-{i}"), "updated"))
        .collect();
    let states: Vec<_> = updates
        .iter()
        .map(|entity| EntityState {
            entity: entity.clone(),
            last_absence_observation_id: 0,
            ..populated_clock()
        })
        .collect();
    let mut lease = fixture.runtime.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    field_updates(&tx, SystemTime::now(), &updates)
        .await
        .expect("fields");
    clocks(&tx, &BTreeMap::new(), &states)
        .await
        .expect("clocks");
    let previous = states
        .iter()
        .map(|clock| (clock.entity.video_id.clone(), clock.clone()))
        .collect();
    clocks(&tx, &previous, &states)
        .await
        .expect("unchanged clocks");
    let writes = tx.query_one(
        &Statement::asset("SELECT current_setting('test.write_youtube_videos')::int,
                                  current_setting('test.write_youtube_content_evidence_clocks')::int,
                                  (SELECT count(*) FROM youtube_videos WHERE title = 'updated'),
                                  (SELECT count(*) FROM youtube_content_evidence_clocks)"),
        &[],
    ).await.expect("counts");
    assert_eq!(
        (writes.get::<_, i64>(2), writes.get::<_, i64>(3)),
        (129, 129)
    );
    assert_eq!((writes.get::<_, i32>(0), writes.get::<_, i32>(1)), (3, 3));
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn repeated_video_field_updates_preserve_input_order_and_the_last_known_date() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
         VALUES ('repeat', 'UC_TEST', 'original', NOW(), NOW())",
            &[],
        )
        .await;
    let published = time("2026-09-02T00:00:00Z");
    let updates = [
        Entity {
            published_at: Some(published),
            ..update("repeat", "first")
        },
        update("repeat", "next"),
    ];
    let lease = fixture.runtime.acquire().await.expect("lease");
    field_updates(&lease, SystemTime::now(), &updates)
        .await
        .expect("update");
    let names = fixture
        .strings(
            "SELECT title FROM youtube_videos WHERE published_at = $1",
            &[&published],
        )
        .await;
    assert_eq!(names, ["next"]);
}

#[tokio::test]
async fn field_updates_failure_rolls_back_every_row() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
             SELECT 'field-update-' || i, 'UC_TEST', 'original', NOW(), NOW() FROM generate_series(0, 128) i",
            &[],
        )
        .await;
    let mut updates: Vec<Entity> = (0..129)
        .map(|i| update(&format!("field-update-{i}"), "updated"))
        .collect();
    updates[128].title = "invalid\u{0}title".to_owned();
    let mut lease = fixture.runtime.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    field_updates(&tx, SystemTime::now(), &updates)
        .await
        .expect_err("PostgreSQL rejects a NUL title");
    tx.commit()
        .await
        .expect("PostgreSQL answers COMMIT of an aborted transaction with ROLLBACK");
    drop(lease);
    let unchanged: i64 = fixture
        .scalar(
            "SELECT count(*) FROM youtube_videos WHERE title = 'original'",
            &[],
        )
        .await;
    assert_eq!(unchanged, 129);
}

#[tokio::test]
async fn field_updates_apply_every_row() {
    let fixture = Fixture::new().await;
    let stored = time("2026-09-01T00:00:00Z");
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, published_at, first_seen_at, last_seen_at)
             VALUES ('vid-a', 'UC_TEST', 'old a', $1, $1, $1), ('vid-b', 'UC_TEST', 'old b', $1, $1, $1),
                    ('vid-c', 'UC_TEST', 'same c', $1, $1, $1)",
            &[&stored],
        )
        .await;
    let published = stored + Duration::from_hours(1);
    let seen = stored + Duration::from_hours(2);
    let updates = [
        Entity {
            published_at: Some(published),
            ..update("vid-a", "new a")
        },
        update("vid-b", "new b"),
    ];
    let mut lease = fixture.runtime.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    field_updates(&tx, seen, &updates)
        .await
        .expect("field updates");
    tx.commit().await.expect("commit");
    let rows = fixture
        .admin()
        .await
        .query(
            &Statement::asset("SELECT video_id, title, published_at, last_seen_at FROM youtube_videos ORDER BY video_id"),
            &[],
        )
        .await
        .expect("videos");
    let got: Vec<VideoRow> = rows
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect();
    assert_eq!(
        got,
        [
            ("vid-a".to_owned(), "new a".to_owned(), published, seen),
            ("vid-b".to_owned(), "new b".to_owned(), stored, seen),
            ("vid-c".to_owned(), "same c".to_owned(), stored, stored),
        ]
    );
}

const TITLE_X: &str = "SELECT title FROM youtube_videos WHERE video_id = 'vid-x'";
type VideoRow = (String, String, SystemTime, SystemTime);
type ConflictIdentity = (i64, String, String, String, String, SystemTime);

fn coverage_json() -> String {
    marshal_payload_v1(&ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        exhausted: true,
        ..ChannelListCoverageV1::default()
    })
    .expect("coverage")
}

async fn seed_stored_conflict(content: &Content, slot: SystemTime, stored_sha: &str) {
    content
        .fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
             VALUES ('vid-x', 'UC_TEST', 'stored title', $1, $1)",
            &[&slot],
        )
        .await;
    content
        .fixture
        .execute(
            "INSERT INTO youtube_content_evidence_clocks (
                 video_id, first_positive_effective_at, last_positive_effective_at, last_positive_received_at,
                 last_positive_value_sha256, last_positive_scope_sha256, last_positive_coverage
             ) VALUES ('vid-x', $1, $1, $1, $2, $2, $3::text::jsonb)",
            &[&slot, &stored_sha, &coverage_json()],
        )
        .await;
}

#[tokio::test]
async fn equal_time_conflict_keeps_existing_value_and_is_recorded_once() {
    let content = Content::new(Duration::ZERO).await;
    let slot = system_time(content.proof.scheduled_for);
    let stored_sha = "ab".repeat(32);
    seed_stored_conflict(&content, slot, &stored_sha).await;
    let id = content
        .publish(videos(&content.proof, Completeness::Partial, &["vid-x"]))
        .await;
    content.consume().await;
    let title: String = content.fixture.scalar(TITLE_X, &[]).await;
    assert_eq!(title, "stored title");
    let row = content
        .fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT observation_id, entity_kind, entity_key, field_name, decision, effective_at,
                        existing_value_sha256, attempted_value_sha256
                 FROM source_reconciliation_conflicts",
            ),
            &[],
        )
        .await
        .expect("single conflict");
    let identity: ConflictIdentity = (
        row.get(0),
        row.get(1),
        row.get(2),
        row.get(3),
        row.get(4),
        row.get(5),
    );
    assert_eq!(
        identity,
        (
            id,
            "youtube_video".to_owned(),
            "vid-x".to_owned(),
            "content".to_owned(),
            "KEEP_EXISTING".to_owned(),
            slot
        )
    );
    assert_eq!(row.get::<_, String>(6), stored_sha);
    assert_ne!(row.get::<_, String>(7), stored_sha);
}

#[test]
fn new_video_notification_carries_premiere_schedule() {
    let scheduled = time("2026-08-24T12:30:00Z");
    let intent = NotificationIntent {
        kind: OutboxKind::NewVideo,
        channel_id: CHANNEL.to_owned(),
        content_id: VIDEO.to_owned(),
        video: Entity {
            video_id: VIDEO.to_owned(),
            channel_id: CHANNEL.to_owned(),
            title: "premiere".to_owned(),
            scheduled_for: Some(scheduled),
            is_premiere: Some(true),
            ..Entity::default()
        },
    };
    let Payload::NewVideo(payload) = notification(&intent).expect("notification").payload else {
        panic!("new video payload expected");
    };
    let json = serde_json::to_value(&payload).expect("payload json");
    assert_eq!(json["video_id"], VIDEO);
    assert_eq!(json["scheduled_start_at"], "2026-08-24T12:30:00Z");
    assert_eq!(json["is_premiere"], true);
}

fn populated_clock() -> EntityState {
    let at = time("2026-08-14T01:00:00Z");
    let negative = at + Duration::from_hours(1);
    let second = negative + Duration::from_hours(1);
    EntityState {
        entity: Entity {
            video_id: VIDEO.to_owned(),
            channel_id: CHANNEL.to_owned(),
            ..Entity::default()
        },
        clock: Clock {
            last_positive_effective_at: at,
            last_positive_received_at: at + Duration::from_secs(1),
            last_negative_effective_at: Some(negative),
            missing_since_effective_at: Some(negative),
        },
        first_positive_effective_at: at,
        last_positive_value_sha256: "ab".repeat(32),
        last_positive_scope_sha256: "cd".repeat(32),
        last_positive_coverage: Coverage::Videos(ChannelListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 10,
            exhausted: true,
            ..ChannelListCoverageV1::default()
        }),
        last_negative_received_at: Some(negative + Duration::from_secs(1)),
        first_absence_scheduled_for: Some(negative),
        second_absence_scheduled_for: Some(second),
        last_absence_observation_id: 7,
        consecutive_absence_slots: 2,
        withdrawn_at: Some(second),
        novelty_pending: false,
    }
}

type Mutation = (&'static str, fn(&mut EntityState));

const MUTATIONS: [Mutation; 15] = [
    ("first_positive_effective_at", |c| {
        c.first_positive_effective_at = SystemTime::UNIX_EPOCH;
    }),
    ("last_positive_effective_at", |c| {
        c.clock.last_positive_effective_at = SystemTime::UNIX_EPOCH;
    }),
    ("last_positive_received_at", |c| {
        c.clock.last_positive_received_at = SystemTime::UNIX_EPOCH;
    }),
    ("last_positive_value_sha256", |c| {
        c.last_positive_value_sha256 = "ef".repeat(32);
    }),
    ("last_positive_scope_sha256", |c| {
        c.last_positive_scope_sha256 = "ef".repeat(32);
    }),
    ("last_positive_coverage", |c| {
        if let Coverage::Videos(coverage) = &mut c.last_positive_coverage {
            coverage.exhausted = false;
        }
    }),
    ("last_negative_effective_at", |c| {
        c.clock.last_negative_effective_at = None;
    }),
    ("last_negative_received_at", |c| {
        c.last_negative_received_at = Some(SystemTime::UNIX_EPOCH);
    }),
    ("first_absence_scheduled_for", |c| {
        c.first_absence_scheduled_for = None;
    }),
    ("second_absence_scheduled_for", |c| {
        c.second_absence_scheduled_for = Some(SystemTime::UNIX_EPOCH);
    }),
    ("last_absence_observation_id", |c| {
        c.last_absence_observation_id = 0;
    }),
    ("missing_since_effective_at", |c| {
        c.clock.missing_since_effective_at = Some(SystemTime::UNIX_EPOCH);
    }),
    ("consecutive_absence_slots", |c| {
        c.consecutive_absence_slots = 1;
    }),
    ("withdrawn_at", |c| c.withdrawn_at = None),
    ("novelty_pending", |c| {
        c.novelty_pending = !c.novelty_pending;
    }),
];

#[test]
fn clock_comparison_detects_every_persisted_column() {
    assert_eq!(CLOCK_COLUMNS - 1, MUTATIONS.len());
    let stored = populated_clock();
    assert!(clock_unchanged(&stored, &populated_clock()).expect("compare"));
    for (column, mutate) in MUTATIONS {
        let mut next = populated_clock();
        mutate(&mut next);
        assert!(
            !clock_unchanged(&stored, &next).expect("compare"),
            "{column}"
        );
    }
}

async fn upsert_clock(
    querier: &impl Querier,
    clock: &EntityState,
) -> Result<u64, super::super::error::Error> {
    clocks(querier, &BTreeMap::new(), std::slice::from_ref(clock)).await
}

async fn clock_version(fixture: &Fixture, video_id: &str) -> (String, String) {
    let row = fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT ctid::text, updated_at::text FROM youtube_content_evidence_clocks WHERE video_id = $1",
            ),
            &[&video_id],
        )
        .await
        .expect("clock version");
    (row.get(0), row.get(1))
}

#[tokio::test]
async fn clock_upsert_guard_skips_identical_values() {
    let fixture = Fixture::new().await;
    let mut clock = populated_clock();
    clock.last_absence_observation_id = 0;
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
             VALUES ($1, 'UC_TEST', $1, NOW(), NOW())",
            &[&VIDEO],
        )
        .await;
    let lease = fixture.runtime.acquire().await.expect("lease");
    assert_eq!(upsert_clock(&lease, &clock).await.expect("insert"), 1);
    let before = clock_version(&fixture, VIDEO).await;
    assert_eq!(upsert_clock(&lease, &clock).await.expect("replay"), 0);
    assert_eq!(clock_version(&fixture, VIDEO).await, before);
    clock.consecutive_absence_slots = 1;
    assert_eq!(upsert_clock(&lease, &clock).await.expect("change"), 1);
    let slots: i16 = fixture
        .scalar(
            "SELECT consecutive_absence_slots FROM youtube_content_evidence_clocks WHERE video_id = $1",
            &[&VIDEO],
        )
        .await;
    assert_eq!(slots, 1);
}

#[tokio::test]
async fn consumer_persists_only_changed_clocks() {
    let mut content = Content::new(Duration::ZERO).await;
    content
        .publish_consume(Completeness::Partial, &["vid-a", "vid-b"])
        .await;
    let untouched = clock_version(&content.fixture, "vid-a").await;
    let observed = clock_version(&content.fixture, "vid-b").await;
    content
        .publish_consume(Completeness::Partial, &["vid-b"])
        .await;
    assert_eq!(clock_version(&content.fixture, "vid-a").await, untouched);
    assert_ne!(clock_version(&content.fixture, "vid-b").await, observed);
    let row = content
        .fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT last_positive_effective_at, first_positive_effective_at
                 FROM youtube_content_evidence_clocks WHERE video_id = 'vid-b'",
            ),
            &[],
        )
        .await
        .expect("vid-b clock");
    assert!(row.get::<_, SystemTime>(0) > row.get::<_, SystemTime>(1));
}

#[tokio::test]
async fn unix_epoch_clock_round_trips_through_go_zero_storage() {
    let fixture = Fixture::new().await;
    let mut clock = populated_clock();
    clock.last_absence_observation_id = 0;
    clock.first_positive_effective_at = SystemTime::UNIX_EPOCH;
    clock.clock.last_positive_effective_at = SystemTime::UNIX_EPOCH;
    clock.clock.last_positive_received_at = SystemTime::UNIX_EPOCH;
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
             VALUES ($1, 'UC_TEST', $1, NOW(), NOW())",
            &[&VIDEO],
        )
        .await;
    let lease = fixture.runtime.acquire().await.expect("lease");
    assert_eq!(upsert_clock(&lease, &clock).await.expect("insert"), 1);
    let stored: String = fixture
        .scalar(
            "SELECT concat_ws('|', first_positive_effective_at, last_positive_effective_at, last_positive_received_at)
             FROM youtube_content_evidence_clocks WHERE video_id = $1",
            &[&VIDEO],
        )
        .await;
    assert_eq!(
        stored,
        "0001-01-01 00:00:00+00|0001-01-01 00:00:00+00|0001-01-01 00:00:00+00"
    );
    let mut state = State::default();
    load_clocks(
        &lease,
        &mut state,
        ObservationKind::VideoList,
        &[VIDEO.to_owned()],
    )
    .await
    .expect("load clocks");
    let loaded = &state.videos[VIDEO];
    assert_eq!(loaded.first_positive_effective_at, SystemTime::UNIX_EPOCH);
    assert_eq!(
        loaded.clock.last_positive_effective_at,
        SystemTime::UNIX_EPOCH
    );
    assert_eq!(
        loaded.clock.last_positive_received_at,
        SystemTime::UNIX_EPOCH
    );
}
