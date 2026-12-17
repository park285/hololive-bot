use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Querier, Statement, ToSql, Tx};

use super::super::finalize::lock_live_runtime;
use super::super::{Claim, Error, Observation, Reconcile, Reconciled, RetentionConfig};
use super::live::VIDEO;
use super::live_evidence::wait_blocked_by;
use super::live_runtime::{claim_community, drift};
use super::retention::processed;
use super::support::{CHANNEL, Fixture, deadline};

const HOUR: Duration = Duration::from_hours(1);
const CLEAN: [i64; 3] = [0, 0, 0];
const REJECTED: &str = "reject canonical transaction after projection refresh";
const INSERT_GUARDED: Statement = Statement::asset(
    "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, lifecycle_origin)
     VALUES ($1, $2, 'LIVE', 'guarded live', 'observed')",
);

struct Projection {
    rollback: bool,
}

impl Reconcile for Projection {
    async fn reconcile(
        &self,
        tx: &Tx<'_>,
        _observation: &Observation,
    ) -> Result<Reconciled, Error> {
        tx.execute(&INSERT_GUARDED, &[&VIDEO, &CHANNEL])
            .await
            .map_err(Error::query("insert live session"))?;
        if self.rollback {
            return Err(Error::Inconsistent(REJECTED));
        }
        Ok(Reconciled {
            live_runtime_video_ids: vec![VIDEO.to_owned()],
            ..Reconciled::default()
        })
    }
}

async fn backend_pid(tx: &Tx<'_>) -> i32 {
    tx.query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("backend pid")
        .get(0)
}

async fn nowait(tx: &Tx<'_>, sql: &'static str, id: &(dyn ToSql + Sync)) {
    tx.execute(&Statement::asset(sql), &[id])
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
}

async fn guarded_finalize(fixture: &Fixture, claim: &Claim, rollback: bool) -> Result<(), Error> {
    let mut holder = fixture.admin().await;
    let tx = holder.transaction().await.expect("holder tx");
    tx.execute(
        &Statement::asset("SELECT lock_youtube_live_runtime_state()"),
        &[],
    )
    .await
    .expect("exclusive runtime lock");
    let finalize = spawn_finalize(fixture, claim.clone(), rollback);
    let queue = "SELECT observation_id FROM source_observation_queue WHERE observation_id = $1 FOR UPDATE NOWAIT";
    release_when_blocked(fixture, tx, &[(queue, &claim.observation_id)]).await;
    finalize.await.expect("finalize task")
}

type Probe<'a> = (&'static str, &'a (dyn ToSql + Sync));

async fn release_when_blocked(fixture: &Fixture, tx: Tx<'_>, probes: &[Probe<'_>]) {
    wait_blocked_by(fixture, backend_pid(&tx).await).await;
    for (sql, id) in probes {
        nowait(&tx, sql, *id).await;
    }
    tx.commit().await.expect("release runtime lock");
}

fn spawn_finalize(
    fixture: &Fixture,
    claim: Claim,
    rollback: bool,
) -> tokio::task::JoinHandle<Result<(), Error>> {
    let repository = fixture.repository();
    tokio::spawn(async move {
        repository
            .finalize(&claim, &Projection { rollback }, deadline())
            .await
            .map(drop)
    })
}

async fn queue_row(fixture: &Fixture, observation_id: i64) -> String {
    fixture
        .scalar(
            "SELECT concat_ws('|', status, COALESCE(last_error_code, ''), COALESCE(lease_token, ''))
             FROM source_observation_queue WHERE observation_id = $1",
            &[&observation_id],
        )
        .await
}

async fn projection_counts(fixture: &Fixture) -> (i64, i64, [i64; 3]) {
    (
        fixture.count("youtube_live_sessions").await,
        fixture.count("youtube_live_runtime_state").await,
        drift(fixture).await,
    )
}

#[tokio::test]
async fn finalize_runtime_guard_precedes_claim_and_rolls_back_projection() {
    for rollback in [false, true] {
        let fixture = Fixture::new().await;
        let claim = claim_community(&fixture).await;
        let result = guarded_finalize(&fixture, &claim, rollback).await;
        let rejected = matches!(result, Err(Error::Inconsistent(REJECTED)));
        let queue = queue_row(&fixture, claim.observation_id).await;
        let want = if rollback {
            (
                true,
                format!("PROCESSING||{}", claim.lease_token),
                (0, 0, CLEAN),
            )
        } else {
            (false, "PROCESSED||".to_owned(), (1, 1, CLEAN))
        };
        assert_eq!(
            (rejected, queue, projection_counts(&fixture).await),
            want,
            "rollback={rollback}"
        );
        assert!(rollback || result.is_ok(), "{result:?}");
        fixture
            .execute("SELECT lock_youtube_live_runtime_state()", &[])
            .await;
    }
}

const SEED_RETAINED_AVAILABILITY: [&str; 6] = [
    "DELETE FROM source_observation_queue",
    "UPDATE youtube_collection_projection_generations SET status = 'RETIRED'",
    "UPDATE youtube_collection_job_leases SET slot_state = 'IDLE', owner_instance = NULL,
     lease_expires_at = NULL, retry_not_before = NULL",
    "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, lifecycle_origin)
     VALUES ('vid-a', 'UC_TEST', 'LIVE', 'retained availability', 'observed')",
    "INSERT INTO youtube_video_availability (
         video_id, channel_id, provider, identity_confirmed, availability, method,
         observation_id, evidence_sha256, scheduled_for, effective_at, observed_at, received_at
     ) SELECT 'vid-a', 'UC_TEST', 'youtubejs', true, 'PUBLIC', 'player_public',
         id, encode(evidence_sha256, 'hex'), scheduled_for, scheduled_for, observed_at, received_at
     FROM source_observations",
    "SELECT refresh_youtube_live_runtime_state(ARRAY(
         SELECT video_id FROM youtube_live_runtime_state
         UNION SELECT video_id FROM youtube_live_sessions
         UNION SELECT video_id FROM youtube_live_reconciliation_heads))",
];
const REJECT_RETENTION: [&str; 2] = [
    "CREATE FUNCTION reject_retention_commit() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN RAISE EXCEPTION 'retention rollback probe'; END $$",
    "CREATE TRIGGER reject_retention_commit AFTER DELETE ON source_observations
     FOR EACH STATEMENT EXECUTE FUNCTION reject_retention_commit()",
];
const RUNTIME_ROW: &str = "SELECT to_jsonb(state)::text FROM youtube_live_runtime_state AS state WHERE video_id = 'vid-a'";

async fn seed_retained_availability(fixture: &Fixture, rollback: bool) -> i64 {
    let id = processed(fixture, 1).await[0];
    for sql in SEED_RETAINED_AVAILABILITY {
        fixture.execute(sql, &[]).await;
    }
    for sql in REJECT_RETENTION.iter().filter(|_| rollback) {
        fixture.execute(sql, &[]).await;
    }
    id
}

fn observations_deleted(result: &super::super::RetentionResult) -> i64 {
    result
        .by_table
        .iter()
        .filter(|part| part.table == Some("source_observations"))
        .map(|part| part.deleted)
        .sum()
}

async fn guarded_retention(fixture: &Fixture, id: i64) -> (i64, Option<String>) {
    let mut holder = fixture.admin().await;
    let tx = holder.transaction().await.expect("holder tx");
    lock_live_runtime(&tx).await.expect("shared runtime lock");
    let retention = spawn_retention(fixture);
    let probes: [Probe<'_>; 2] = [
        (
            "SELECT id FROM source_observations WHERE id = $1 FOR UPDATE NOWAIT",
            &id,
        ),
        (
            "SELECT video_id FROM youtube_video_availability WHERE video_id = $1 FOR UPDATE NOWAIT",
            &VIDEO,
        ),
    ];
    release_when_blocked(fixture, tx, &probes).await;
    retention_outcome(retention.await.expect("retention task"))
}

fn retention_outcome(
    result: Result<super::super::RetentionResult, Error>,
) -> (i64, Option<String>) {
    match result {
        Ok(result) => (observations_deleted(&result), None),
        Err(Error::Retention {
            partial, source, ..
        }) => (observations_deleted(&partial), Some(format!("{source:?}"))),
        Err(error) => panic!("unexpected retention error: {error:?}"),
    }
}

fn spawn_retention(
    fixture: &Fixture,
) -> tokio::task::JoinHandle<Result<super::super::RetentionResult, Error>> {
    let repository = fixture.repository();
    tokio::spawn(async move {
        let config = RetentionConfig {
            evidence_age_by_kind: [(ObservationKind::CommunityPage, HOUR)].into(),
            batch_size: 10,
            ..RetentionConfig::default()
        };
        repository
            .run_retention_tick(&config, SystemTime::now() + 48 * HOUR, deadline())
            .await
    })
}

async fn retained_outcome(fixture: &Fixture) -> (Option<i64>, i64, [i64; 3]) {
    (
        fixture
            .scalar(
                "SELECT observation_id FROM youtube_video_availability WHERE video_id = 'vid-a'",
                &[],
            )
            .await,
        fixture.count("source_observations").await,
        drift(fixture).await,
    )
}

#[tokio::test]
async fn evidence_retention_guards_before_candidate_and_preserves_availability() {
    for rollback in [false, true] {
        let fixture = Fixture::new().await;
        let id = seed_retained_availability(&fixture, rollback).await;
        let before: String = fixture.scalar(RUNTIME_ROW, &[]).await;
        let (deleted, failure) = guarded_retention(&fixture, id).await;
        let probed = failure.is_some_and(|text| text.contains("retention rollback probe"));
        let want = if rollback {
            (0, true, (Some(id), 1, CLEAN))
        } else {
            (1, false, (None, 0, CLEAN))
        };
        assert_eq!(
            (deleted, probed, retained_outcome(&fixture).await),
            want,
            "rollback={rollback}"
        );
        let after: String = fixture.scalar(RUNTIME_ROW, &[]).await;
        assert_eq!(
            before, after,
            "retention must not erase retained availability clocks"
        );
    }
}
