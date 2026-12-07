use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Querier, Statement};

use super::super::{Error, MAX_RETENTION_BATCH_SIZE, RetentionConfig, RetentionResult};
use super::retention::{
    age_observations, evidence_part, finalize_next, processed, retire_queue_and_leases,
};
use super::support::{
    CHANNEL, Fixture, claim_options, community_envelope, community_lease, deadline,
};

const DAY: Duration = Duration::from_hours(24);
const PENDING_END_UPSERT: Statement = Statement::asset(include_str!(
    "../queries/repository_live_pending_end_upsert.sql"
));

fn millis(age: Duration) -> i64 {
    i64::try_from(age.as_millis()).expect("age millis")
}

async fn age_queue_terminal(fixture: &Fixture, ids: &[i64], age: Duration) {
    let ids = ids.to_vec();
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET processed_at = CASE WHEN status = 'PROCESSED' THEN NOW() - ($2::bigint * INTERVAL '1 millisecond') ELSE processed_at END,
                 dead_lettered_at = CASE WHEN status = 'DEAD_LETTER' THEN NOW() - ($2::bigint * INTERVAL '1 millisecond') ELSE dead_lettered_at END,
                 updated_at = NOW() - ($2::bigint * INTERVAL '1 millisecond')
             WHERE observation_id = ANY($1)",
            &[&ids, &millis(age)],
        )
        .await;
}

async fn queue_status(fixture: &Fixture, id: i64) -> Option<String> {
    fixture
        .admin()
        .await
        .query_opt(
            &Statement::asset(
                "SELECT status FROM source_observation_queue WHERE observation_id = $1",
            ),
            &[&id],
        )
        .await
        .expect("queue status")
        .map(|row| row.get(0))
}

async fn tick(fixture: &Fixture, config: &RetentionConfig) -> RetentionResult {
    fixture
        .repository()
        .run_retention_tick(config, SystemTime::now(), deadline())
        .await
        .expect("retention tick")
}

type TableCount = (Option<&'static str>, i64);

fn parts(result: &RetentionResult) -> Vec<TableCount> {
    result
        .by_table
        .iter()
        .map(|part| (part.table, part.deleted))
        .collect()
}

fn evidence_policy(age: Duration) -> BTreeMap<ObservationKind, Duration> {
    BTreeMap::from([(ObservationKind::CommunityPage, age)])
}

async fn insert_live_absence_slot(fixture: &Fixture, id: i64, age: Duration) {
    fixture
        .execute(
            "INSERT INTO youtube_live_absence_slots (
                 observation_id, scheduled_for, evidence_sha256, effective_at,
                 received_at, scope_sha256, coverage
             ) SELECT $1, at, decode(repeat('a', 64), 'hex'), at, at, decode(repeat('b', 64), 'hex'),
                      '{\"requested_channel_ids\": [\"UC_TEST\"]}'::jsonb
               FROM (SELECT NOW() - ($2::bigint * INTERVAL '1 millisecond') AS at) AS slot",
            &[&id, &millis(age)],
        )
        .await;
}

#[tokio::test]
async fn retention_tick_bounds_live_absence_slots() {
    let fixture = Fixture::new().await;
    for (id, days) in [(91_001_i64, 32), (91_002, 31), (91_003, 29)] {
        insert_live_absence_slot(&fixture, id, DAY * days).await;
    }
    let config = RetentionConfig {
        live_absence_slot_age: DAY * 30,
        batch_size: 1,
        ..RetentionConfig::default()
    };
    for _ in 0..2 {
        let result = tick(&fixture, &config).await;
        assert_eq!(result.table, Some("youtube_live_absence_slots"));
        assert_eq!(result.deleted, 1);
    }
    let remaining: i64 = fixture
        .scalar("SELECT observation_id FROM youtube_live_absence_slots", &[])
        .await;
    assert_eq!(remaining, 91_003);
}

async fn insert_audit_rows(fixture: &Fixture, channel: &str, age: Duration) {
    let age = millis(age);
    for sql in [
        "INSERT INTO youtube_content_absence_slots (
             channel_id, observation_kind, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage
         ) SELECT $1, 'video_list', at, decode(repeat('a', 64), 'hex'), at, at, decode(repeat('b', 64), 'hex'), '{}'::jsonb
           FROM (SELECT NOW() - ($2::bigint * INTERVAL '1 millisecond') AS at) AS slot",
        "INSERT INTO youtube_channel_profile_evidence (
             channel_id, scheduled_for, provider, handle_present, description_present, country_present,
             joined_date_present, complete, effective_at, received_at
         ) SELECT $1, at, 'youtubejs', false, false, false, false, true, at, at
           FROM (SELECT NOW() - ($2::bigint * INTERVAL '1 millisecond') AS at) AS slot",
        "INSERT INTO youtube_channel_photo_variants (
             channel_id, kind, provider, scheduled_for, url, effective_at, received_at
         ) SELECT $1, 'avatar', 'youtubejs', at, 'https://example.invalid/avatar', at, at
           FROM (SELECT NOW() - ($2::bigint * INTERVAL '1 millisecond') AS at) AS slot",
    ] {
        fixture.execute(sql, &[&channel, &age]).await;
    }
}

#[tokio::test]
async fn retention_tick_bounds_audit_tables_and_orphan_provenances() {
    let fixture = Fixture::new().await;
    insert_audit_rows(&fixture, "UC_old", DAY * 31).await;
    insert_audit_rows(&fixture, "UC_new", DAY).await;
    fixture
        .execute(
            "SELECT source_observation_provenance_id('orphan-job', 'retention-test', 'live_snapshot')",
            &[],
        )
        .await;
    let config = RetentionConfig {
        content_absence_slot_age: DAY * 14,
        evidence_age_by_kind: BTreeMap::from([
            (ObservationKind::ChannelProfile, DAY * 30),
            (ObservationKind::ChannelPhoto, DAY * 30),
        ]),
        batch_size: MAX_RETENTION_BATCH_SIZE,
        ..RetentionConfig::default()
    };
    assert_eq!(tick(&fixture, &config).await.deleted, 4);
    for table in [
        "youtube_content_absence_slots",
        "youtube_channel_profile_evidence",
        "youtube_channel_photo_variants",
    ] {
        assert_eq!(fixture.count(table).await, 1, "{table}");
    }
    assert_eq!(fixture.count("source_observation_provenances").await, 0);
}

#[tokio::test]
async fn retention_tick_runs_every_step_in_order_and_sums_deletions() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 1).await;
    age_queue_terminal(&fixture, &ids, DAY * 2).await;
    insert_live_absence_slot(&fixture, 91_001, DAY * 2).await;
    insert_live_absence_slot(&fixture, 91_002, DAY * 2).await;
    let config = RetentionConfig {
        queue_processed_age: DAY,
        live_absence_slot_age: DAY,
        batch_size: 10,
        ..RetentionConfig::default()
    };
    let result = tick(&fixture, &config).await;
    assert_eq!(result.deleted, 3);
    assert_eq!(
        parts(&result),
        [
            (Some("source_observation_queue"), 1),
            (Some("youtube_live_absence_slots"), 2)
        ]
    );
}

async fn fail_deleting(fixture: &Fixture, observation_id: i64) {
    let function: &'static str = format!(
        "CREATE FUNCTION fail_retention_delete() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN IF OLD.id = {observation_id} THEN RAISE EXCEPTION ''window timeout''; END IF; RETURN OLD; END'"
    )
    .leak();
    fixture.execute(function, &[]).await;
    fixture
        .execute(
            "CREATE TRIGGER fail_retention_delete BEFORE DELETE ON source_observations
             FOR EACH ROW EXECUTE FUNCTION fail_retention_delete()",
            &[],
        )
        .await;
}

#[tokio::test]
async fn retention_keeps_committed_windows_of_the_failed_step_and_stops() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 3).await;
    for (index, id) in ids.iter().enumerate() {
        let days = u32::try_from(100 - index).expect("days");
        age_observations(&fixture, &[*id], DAY * days).await;
    }
    retire_queue_and_leases(&fixture).await;
    fail_deleting(&fixture, ids[1]).await;
    let payloads = fixture.count("source_observation_payloads").await;
    let config = RetentionConfig {
        evidence_age_by_kind: evidence_policy(DAY * 90),
        batch_size: 1,
        ..RetentionConfig::default()
    };
    let error = fixture
        .repository()
        .run_retention_tick(&config, SystemTime::now(), deadline())
        .await
        .expect_err("second window fails");
    let Error::Retention { table, partial, .. } = error else {
        panic!("unexpected error {error}");
    };
    assert_eq!(table, "source_observations");
    assert_eq!(partial.failed_table, Some("source_observations"));
    assert_eq!(partial.deleted, 1);
    assert_eq!(parts(&partial), [(Some("source_observations"), 1)]);
    assert!(partial.by_table[0].scanned >= 1, "{partial:?}");
    assert_eq!(fixture.count("source_observation_payloads").await, payloads);
    assert_eq!(fixture.count("source_observations").await, 2);
}

#[tokio::test]
async fn retention_stops_cleanly_when_cancelled_between_steps() {
    let fixture = Fixture::new().await;
    let config = RetentionConfig {
        evidence_age_by_kind: evidence_policy(DAY * 90),
        batch_size: 1,
        ..RetentionConfig::default()
    };
    let stop = tokio_util::sync::CancellationToken::new();
    stop.cancel();
    let error = fixture
        .repository()
        .run_retention_tick_until(
            &config,
            &super::super::RetentionBudget {
                now: SystemTime::now(),
                deadline: deadline(),
                stop: &stop,
            },
        )
        .await
        .expect_err("cancelled before steps run");
    let Error::Stopping { partial } = error else {
        panic!("unexpected error {error}");
    };
    assert_eq!(*partial, RetentionResult::default());
}

async fn claim_next(fixture: &Fixture) -> super::super::ClaimWork {
    let mut batch = fixture
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    batch.claims.remove(0)
}

async fn insert_live_end_candidate(fixture: &Fixture, observation_id: i64) {
    let now = SystemTime::now();
    let ended: Option<SystemTime> = None;
    fixture
        .admin()
        .await
        .execute(
            &PENDING_END_UPSERT,
            &[
                &"video-end-candidate",
                &CHANNEL,
                &"SCOPED_ABSENCE",
                &observation_id,
                &now,
                &now,
                &now,
                &ended,
                &true,
                &true,
            ],
        )
        .await
        .expect("pending end");
    fixture
        .execute(
            "INSERT INTO youtube_live_reconciliation_heads (
                 video_id, status, end_candidate_kind, end_candidate_observation_id, next_end_check_at
             ) VALUES ('video-end-candidate', 'LIVE', 'SCOPED_ABSENCE', $1, NOW() + INTERVAL '1 minute')",
            &[&observation_id],
        )
        .await;
}

#[tokio::test]
async fn retention_tick_does_not_delete_active_or_queued_evidence() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let processed_id = finalize_next(&fixture, &proof).await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let active_id = fixture
        .publish(&community_envelope(&proof, &["post-active"]))
        .await;
    assert_eq!(claim_next(&fixture).await.observation_id, active_id);
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let candidate_id = finalize_next(&fixture, &proof).await;
    insert_live_end_candidate(&fixture, candidate_id).await;
    age_observations(&fixture, &[processed_id, active_id, candidate_id], DAY * 2).await;
    let config = RetentionConfig {
        evidence_age_by_kind: evidence_policy(DAY),
        batch_size: 10,
        ..RetentionConfig::default()
    };
    let result = tick(&fixture, &config).await;
    assert_eq!(result.deleted, 0);
    let part = evidence_part(&result);
    assert!(part.backlog_known, "{part:?}");
    assert_eq!(part.backlog_age, Duration::ZERO);
    assert_eq!(fixture.count("source_observations").await, 3);
}

#[tokio::test]
async fn retention_tick_does_not_delete_evidence_while_queue_remains() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 1).await;
    age_observations(&fixture, &ids, DAY * 2).await;
    let config = RetentionConfig {
        evidence_age_by_kind: evidence_policy(DAY),
        batch_size: 10,
        ..RetentionConfig::default()
    };
    assert_eq!(tick(&fixture, &config).await.deleted, 0);
    assert_eq!(fixture.count("source_observations").await, 1);
    assert_eq!(fixture.count("source_observation_queue").await, 1);
}

#[tokio::test]
async fn retention_tick_skips_locked_terminal_queue_and_keeps_replayed_row() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 1).await;
    age_queue_terminal(&fixture, &ids, DAY * 2).await;
    let config = RetentionConfig {
        queue_processed_age: DAY,
        batch_size: 10,
        ..RetentionConfig::default()
    };
    let mut holder = fixture.admin().await;
    let tx = holder.transaction().await.expect("begin holder");
    tx.execute(
        &Statement::asset(
            "SELECT status FROM source_observation_queue WHERE observation_id = $1 FOR UPDATE",
        ),
        &[&ids[0]],
    )
    .await
    .expect("lock queue row");
    assert_eq!(tick(&fixture, &config).await.deleted, 0);
    assert_eq!(
        queue_status(&fixture, ids[0]).await.as_deref(),
        Some("PROCESSED")
    );
    tx.execute(
        &Statement::asset(
            "UPDATE source_observation_queue SET status = 'PENDING', processed_at = NULL, updated_at = NOW()
             WHERE observation_id = $1",
        ),
        &[&ids[0]],
    )
    .await
    .expect("replay");
    tx.commit().await.expect("commit holder");
    assert_eq!(tick(&fixture, &config).await.deleted, 0);
    assert_eq!(
        queue_status(&fixture, ids[0]).await.as_deref(),
        Some("PENDING")
    );
}

#[tokio::test]
async fn retention_tick_cascades_applications_with_parent() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 1).await;
    fixture
        .execute(
            "INSERT INTO source_observation_applications (
                 observation_id, entity_kind_id, entity_key, decision_id, applied_at
             ) VALUES ($1, source_observation_entity_kind_id('retention_test'), 'retained',
                       source_observation_decision_id('APPLIED'), NOW() - INTERVAL '120 days')",
            &[&ids[0]],
        )
        .await;
    age_observations(&fixture, &ids, DAY * 2).await;
    retire_queue_and_leases(&fixture).await;
    let config = RetentionConfig {
        evidence_age_by_kind: evidence_policy(DAY),
        batch_size: 10,
        ..RetentionConfig::default()
    };
    assert_eq!(evidence_part(&tick(&fixture, &config).await).deleted, 1);
    let exists: bool = fixture
        .scalar(
            "SELECT EXISTS (SELECT 1 FROM source_observation_applications WHERE entity_key = 'retained')",
            &[],
        )
        .await;
    assert!(!exists);
}

async fn insert_checkpoint(fixture: &Fixture, subject: &str, seed: &str, age: Duration) {
    fixture
        .execute(
            "INSERT INTO source_collection_checkpoints (
                 provider, observation_kind, subject_key, scope_sha256, contract_generation,
                 last_observation_key, last_evidence_sha256, last_scheduled_for, last_success_at,
                 collection_latency_ms, continuity, created_at, updated_at
             ) VALUES (
                 'youtubejs', 'video_list', $1, repeat($2, 64), 1,
                 $1 || ':' || $2, repeat('b', 64), NOW(), NOW(), 1, 'NOT_APPLICABLE',
                 NOW() - ($3::bigint * INTERVAL '1 millisecond'),
                 NOW() - ($3::bigint * INTERVAL '1 millisecond')
             )",
            &[&subject, &seed, &millis(age)],
        )
        .await;
}

#[tokio::test]
async fn retention_tick_keeps_latest_checkpoint_per_logical_identity() {
    let fixture = Fixture::new().await;
    insert_checkpoint(&fixture, "video-history", "a", DAY * 10).await;
    insert_checkpoint(&fixture, "video-history", "b", DAY * 9).await;
    insert_checkpoint(&fixture, "video-history", "c", Duration::from_hours(1)).await;
    insert_checkpoint(&fixture, "video-inactive", "d", DAY * 30).await;
    let config = RetentionConfig {
        checkpoint_history_age: DAY * 7,
        batch_size: 1,
        ..RetentionConfig::default()
    };
    for expected in [1, 1, 0] {
        assert_eq!(tick(&fixture, &config).await.deleted, expected);
    }
    let counts: String = fixture
        .scalar(
            "SELECT string_agg(subject_key || '=' || n, ',' ORDER BY subject_key)
             FROM (SELECT subject_key, count(*) AS n FROM source_collection_checkpoints GROUP BY subject_key) AS c",
            &[],
        )
        .await;
    assert_eq!(counts, "video-history=1,video-inactive=1");
}
