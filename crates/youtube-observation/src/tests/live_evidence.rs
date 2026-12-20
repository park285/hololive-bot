use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, GlobalChannelCoverageV1,
    LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION, LeaseProof, LiveFiltersV1, LiveSessionV1,
    LiveSnapshotV1, ObservationKind, Provider, marshal_payload_v1,
};
use hololive_youtube_canonical::model::system_time;

use super::super::finalize::lock_live_runtime;
use super::super::{ClaimedBatch, Consumer, Graces, RetentionConfig};
use super::live::{Live, VIDEO, session, snapshot};
use super::livekit::started;
use super::support::{CHANNEL, Fixture, Spec, back, claim_options, deadline, envelope};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_hours(1);
const MAKE_DUE: &str = "UPDATE youtube_live_reconciliation_heads
    SET last_live_positive_seen_at = NOW() - INTERVAL '2 hours', next_end_check_at = NOW()
    WHERE video_id = 'vid-a'";
const SESSION_ENDED_AT: &str =
    "SELECT ended_at FROM youtube_live_sessions WHERE video_id = 'vid-a'";

fn provider_snapshot(
    proof: &LeaseProof,
    provider: Provider,
    sessions: Vec<LiveSessionV1>,
) -> Envelope {
    if provider == Provider::Holodex {
        holodex_snapshot(proof, (CHANNEL, Completeness::Complete), sessions)
    } else {
        snapshot(proof, sessions)
    }
}

pub fn holodex_snapshot(
    proof: &LeaseProof,
    (subject, completeness): (&str, Completeness),
    sessions: Vec<LiveSessionV1>,
) -> Envelope {
    let mut statuses: Vec<String> = Vec::new();
    for fact in &sessions {
        if !statuses.contains(&fact.status) {
            statuses.push(fact.status.clone());
        }
    }
    if statuses.is_empty() {
        statuses = ["LIVE", "UPCOMING", "ENDED", "CANCELLED"]
            .map(str::to_owned)
            .to_vec();
    }
    let payload = marshal_payload_v1(&LiveSnapshotV1 {
        sessions,
        coverage: GlobalChannelCoverageV1 {
            requested_channel_ids: vec![CHANNEL.to_owned()],
            group_key: String::new(),
            filters: LiveFiltersV1 { statuses },
        },
        query: None,
    })
    .expect("holodex live payload");
    let spec = Spec {
        provider: Provider::Holodex,
        kind: ObservationKind::LiveSnapshot,
        subject,
        completeness,
        continuity: Continuity::Contiguous,
    };
    envelope(
        &spec,
        proof,
        payload,
        LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
    )
}

fn ended(ended_at: hololive_shared::rfc3339::Timestamp) -> LiveSessionV1 {
    LiveSessionV1 {
        ended_at: Some(ended_at),
        ..session("ENDED")
    }
}

async fn claim_all(consumer: &Consumer) -> ClaimedBatch {
    consumer
        .repository()
        .claim_batch(&claim_options(&[ObservationKind::LiveSnapshot]), deadline())
        .await
        .expect("claim live")
}

async fn consume_id(consumer: &Consumer, batch: &ClaimedBatch, observation_id: i64) {
    let work = batch
        .claims
        .iter()
        .find(|work| work.observation_id == observation_id)
        .unwrap_or_else(|| panic!("missing claim for observation {observation_id}"));
    consumer
        .consume_claim(&work.claim(&batch.consumer_name), deadline())
        .await
        .expect("consume live claim");
}

async fn finalize_due(live: &Live) -> bool {
    live.exec(MAKE_DUE, &[]).await;
    live.fixture
        .repository()
        .finalize_next_due_live_end(HOUR, deadline())
        .await
        .expect("finalize due live end")
}

#[tokio::test]
async fn live_end_before_positive_survives_persist() {
    let live = Live::new(Duration::ZERO).await;
    let positive = live
        .fixture
        .publish(&snapshot(&live.proof, vec![session("LIVE")]))
        .await;
    let proof = live.fixture.advance_lease(&live.proof, MINUTE).await;
    let negative = live
        .fixture
        .publish(&snapshot(&proof, vec![session("ENDED")]))
        .await;
    let batch = claim_all(&live.consumer).await;
    for id in [negative, positive] {
        consume_id(&live.consumer, &batch, id).await;
    }
    assert_eq!(live.session_status().await, "ENDED");
}

#[tokio::test]
async fn pending_explicit_end_survives_migration_replay_and_grace() {
    let mut live = Live::new(HOUR).await;
    live.publish(vec![session("LIVE")]).await;
    let ended_at = back(live.proof.scheduled_for, Duration::from_secs(15));
    live.publish(vec![ended(ended_at)]).await;
    for _ in 0..2 {
        hololive_dbtest::apply_migrations(live.fixture.db.pool())
            .await
            .expect("idempotent migration replay");
    }
    let restored = live
        .optional_time("SELECT ended_at FROM youtube_live_pending_ends WHERE video_id = 'vid-a'")
        .await;
    assert_eq!(restored, Some(system_time(ended_at)));
    assert!(finalize_due(&live).await);
    assert_eq!(live.session_status().await, "ENDED");
    assert_eq!(
        live.optional_time(SESSION_ENDED_AT).await,
        Some(system_time(ended_at))
    );
}

#[tokio::test]
async fn steady_consume_and_finalizer_ignore_old_absence_history() {
    let mut live = Live::new(HOUR).await;
    live.publish(vec![session("LIVE")]).await;
    let base = system_time(live.proof.scheduled_for) - HOUR;
    live.exec(
        "INSERT INTO youtube_live_absence_slots (
             observation_id, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage
         )
         SELECT 1000000 + g, $1::timestamptz - g * INTERVAL '1 minute', decode(repeat('a', 64), 'hex'),
                $1::timestamptz - g * INTERVAL '1 minute', $1, decode(repeat('b', 64), 'hex'),
                jsonb_build_object('requested_channel_ids', jsonb_build_array($2::text), 'filters', 'invalid')
         FROM generate_series(1, 10000) AS g",
        &[&base, &CHANNEL],
    )
    .await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![LiveSessionV1 {
        video_id: "new-video".to_owned(),
        ..session("LIVE")
    }])
    .await;
    live.publish(vec![session("ENDED")]).await;
    assert!(finalize_due(&live).await);
}

type Permutation = (
    &'static str,
    &'static [&'static str],
    &'static [&'static [usize]],
);

const PERMUTATIONS: [Permutation; 3] = [
    ("live-ended", &["LIVE", "ENDED"], &[&[0, 1], &[1, 0]]),
    (
        "upcoming-canceled",
        &["UPCOMING", "CANCELLED"],
        &[&[0, 1], &[1, 0]],
    ),
    (
        "live-two-absences",
        &["LIVE", "", ""],
        &[
            &[0, 1, 2],
            &[0, 2, 1],
            &[1, 0, 2],
            &[1, 2, 0],
            &[2, 0, 1],
            &[2, 1, 0],
        ],
    ),
];

async fn publish_statuses(fixture: &Fixture, provider: Provider, statuses: &[&str]) -> Vec<i64> {
    let job_kind = if provider == Provider::Holodex {
        "holodex_live"
    } else {
        "youtubejs_channel_live"
    };
    let mut proof = fixture
        .seed_lease((provider, ObservationKind::LiveSnapshot), CHANNEL, job_kind)
        .await;
    let mut ids = Vec::new();
    for status in statuses {
        let facts = if status.is_empty() {
            Vec::new()
        } else {
            vec![session(status)]
        };
        ids.push(
            fixture
                .publish(&provider_snapshot(&proof, provider, facts))
                .await,
        );
        proof = fixture.advance_lease(&proof, MINUTE).await;
    }
    ids
}

async fn converge(provider: Provider, statuses: &[&str], order: &[usize]) -> (String, i64) {
    let fixture = Fixture::new().await;
    let consumer = Consumer::new(fixture.repository(), Graces::default());
    let ids = publish_statuses(&fixture, provider, statuses).await;
    let batch = claim_all(&consumer).await;
    for index in order {
        consume_id(&consumer, &batch, ids[*index]).await;
    }
    let status: String = fixture
        .scalar(
            "SELECT status FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    (status, fixture.count("youtube_live_pending_ends").await)
}

#[tokio::test]
async fn live_evidence_permutations_converge() {
    for (name, statuses, orders) in PERMUTATIONS {
        let provider = if name == "upcoming-canceled" {
            Provider::Holodex
        } else {
            Provider::YouTubeJs
        };
        for order in orders {
            assert_eq!(
                converge(provider, statuses, order).await,
                ("ENDED".to_owned(), 0),
                "{name} {order:?}"
            );
        }
    }
}

async fn consecutive_slots(live: &Live) -> i16 {
    live.fixture
        .scalar(
            "SELECT consecutive_absence_slots FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'",
            &[],
        )
        .await
}

#[tokio::test]
async fn same_slot_keeps_first_coverage_across_providers() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("LIVE")]).await;
    let mut holodex = live.proof.clone();
    holodex.job_key = "job:holodex_live:slot-coverage".to_owned();
    holodex.collection_job_kind = "holodex_live".to_owned();
    live.exec(
        "INSERT INTO youtube_collection_job_leases (
             job_key, provider, job_class, collection_job_kind, subject_key,
             projection_generation, poll_interval_ms, slot_state, scheduled_for,
             next_due_at, fence_epoch, owner_instance, lease_expires_at,
             membership_kinds, membership_exact_subject, membership_target_count
         ) VALUES ($1, 'holodex', 'GLOBAL', 'holodex_live', $2, $3, 60000, 'ACTIVE', $4, $4, $5, $6, NOW() + INTERVAL '1 hour',
                   ARRAY['live_snapshot']::text[], FALSE, 1)",
        &[
            &holodex.job_key,
            &CHANNEL,
            &holodex.projection_generation,
            &system_time(holodex.scheduled_for),
            &holodex.fence_epoch,
            &holodex.owner_instance,
        ],
    )
    .await;
    let other = LiveSessionV1 {
        video_id: "other-upcoming".to_owned(),
        ..session("UPCOMING")
    };
    live.fixture
        .consume(
            &live.consumer,
            &provider_snapshot(&holodex, Provider::Holodex, vec![other]),
        )
        .await;
    live.publish(Vec::new()).await;
    assert_eq!(consecutive_slots(&live).await, 0);
    live.publish(Vec::new()).await;
    assert_eq!(consecutive_slots(&live).await, 1);
    assert_eq!(live.session_status().await, "LIVE");
}

async fn seed_retained_end(fixture: &Fixture) -> (LeaseProof, i64, i64, SystemTime) {
    let proof = fixture
        .seed_lease(
            (Provider::Holodex, ObservationKind::LiveSnapshot),
            CHANNEL,
            "holodex_live",
        )
        .await;
    let positive = started("LIVE", proof.scheduled_for);
    let positive_id = fixture
        .publish(&provider_snapshot(
            &proof,
            Provider::Holodex,
            vec![positive],
        ))
        .await;
    let proof = fixture.advance_lease(&proof, MINUTE).await;
    let ended_at = back(proof.scheduled_for, Duration::from_secs(15));
    let negative_id = fixture
        .publish(&provider_snapshot(
            &proof,
            Provider::Holodex,
            vec![ended(ended_at)],
        ))
        .await;
    (proof, positive_id, negative_id, system_time(ended_at))
}

async fn retire_evidence(live: &Live, observation_id: i64) {
    live.exec(
        "DELETE FROM source_observation_queue WHERE observation_id = $1",
        &[&observation_id],
    )
    .await;
    live.exec(
        "UPDATE youtube_collection_projection_generations SET status = 'RETIRED'",
        &[],
    )
    .await;
    live.exec(
        "UPDATE youtube_collection_job_leases
         SET slot_state = 'IDLE', owner_instance = NULL, lease_expires_at = NULL, retry_not_before = NULL",
        &[],
    )
    .await;
    let config = RetentionConfig {
        evidence_age_by_kind: [(ObservationKind::LiveSnapshot, HOUR)].into(),
        batch_size: 10,
        ..RetentionConfig::default()
    };
    let result = live
        .fixture
        .repository()
        .run_retention_tick(&config, SystemTime::now() + 2 * HOUR, deadline())
        .await
        .expect("retention");
    let evidence = result
        .by_table
        .iter()
        .find(|part| part.table == Some("source_observations"))
        .map_or(0, |part| part.deleted);
    assert_eq!(evidence, 1);
}

#[tokio::test]
async fn live_end_evidence_survives_raw_retention_and_grace() {
    let fixture = Fixture::new().await;
    let graces = Graces {
        live: HOUR,
        ..Graces::default()
    };
    let consumer = Consumer::new(fixture.repository(), graces);
    let (proof, positive, negative, ended_at) = seed_retained_end(&fixture).await;
    let live = Live {
        fixture,
        consumer,
        proof,
    };
    let batch = claim_all(&live.consumer).await;
    consume_id(&live.consumer, &batch, negative).await;
    retire_evidence(&live, negative).await;
    consume_id(&live.consumer, &batch, positive).await;
    assert!(finalize_due(&live).await);
    assert_eq!(live.optional_time(SESSION_ENDED_AT).await, Some(ended_at));
    assert_eq!(live.count("youtube_live_pending_ends").await, 0);
}

pub async fn wait_blocked_by(fixture: &Fixture, pid: i32) {
    let started = std::time::Instant::now();
    loop {
        let blocked: bool = fixture
            .scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)))",
                &[&pid],
            )
            .await;
        if blocked {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "writer never waited on the held lock"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn finalizer_uses_consumer_lock_order_and_rechecks_due() {
    let mut live = Live::new(HOUR).await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![session("ENDED")]).await;
    live.exec("UPDATE youtube_live_reconciliation_heads SET next_end_check_at = NOW() WHERE video_id = 'vid-a'", &[])
        .await;
    let mut lease = live.fixture.admin().await;
    let tx = lease.transaction().await.expect("consumer tx");
    lock_live_runtime(&tx).await.expect("lock live runtime");
    let pid: i32 = tx
        .query_one(
            &Statement::asset(
                "SELECT pg_backend_pid() FROM youtube_live_sessions WHERE video_id = $1 FOR UPDATE",
            ),
            &[&VIDEO],
        )
        .await
        .expect("lock session")
        .get(0);
    let repository = live.fixture.repository();
    let finalizer = tokio::spawn(async move {
        repository
            .finalize_next_due_live_end(HOUR, deadline())
            .await
    });
    wait_blocked_by(&live.fixture, pid).await;
    tx.execute(
        &Statement::asset("SELECT video_id FROM youtube_live_reconciliation_heads WHERE video_id = $1 FOR UPDATE NOWAIT"),
        &[&VIDEO],
    )
    .await
    .expect("heads stay unlocked while the finalizer waits");
    tx.execute(
        &Statement::asset("UPDATE youtube_live_reconciliation_heads SET next_end_check_at = clock_timestamp() WHERE video_id = $1"),
        &[&VIDEO],
    )
    .await
    .expect("move due");
    tx.commit().await.expect("commit consumer");
    let processed = finalizer.await.expect("join").expect("finalize");
    assert!(!processed);
}
