use std::future::ready;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use hololive_db::postgres::{Querier, Statement, Tx};
use hololive_model::contracts::sourceobservation::{Envelope, ObservationKind};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;
use time::OffsetDateTime;

use super::super::application::{Application, Decision, EntityKind};
use super::super::types::MAX_ERROR_TEXT_BYTES;
use super::super::{
    Claim, Error, Observation, Reconcile, Reconciled, Repository, SupportedContracts,
};
use super::live_evidence::wait_blocked_by;
use super::support::{Fixture, at, claim_options, community_envelope, community_lease, deadline};

const KINDS: [ObservationKind; 1] = [ObservationKind::CommunityPage];

struct Generation(AtomicI64);

impl Reconcile for Generation {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        self.0
            .store(observation.envelope.contract_generation, Ordering::SeqCst);
        ready(Ok(Reconciled::default()))
    }
}

struct Forbidden(AtomicBool);

impl Reconcile for Forbidden {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        _observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        self.0.store(true, Ordering::SeqCst);
        ready(Err(Error::Inconsistent(
            "unsupported contract must not reconcile",
        )))
    }
}

async fn publish_and_claim(fixture: &Fixture, envelope: &Envelope) -> Claim {
    fixture.publish(envelope).await;
    let batch = fixture
        .repository()
        .claim_batch(&claim_options(&KINDS), deadline())
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    batch.claims[0].claim(&batch.consumer_name)
}

async fn community_claim(fixture: &Fixture) -> Claim {
    let proof = community_lease(fixture).await;
    publish_and_claim(fixture, &community_envelope(&proof, &["post-1"])).await
}

#[tokio::test]
async fn claim_does_not_strand_a_supported_old_generation_after_a_current_bump() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    fixture
        .publish(&community_envelope(&proof, &["post-1"]))
        .await;
    fixture
        .execute(
            "UPDATE observation_contract_generations SET current_generation = 2
             WHERE provider = 'youtubejs' AND observation_kind = 'community_page'",
            &[],
        )
        .await;
    let batch = fixture
        .repository()
        .claim_batch(&claim_options(&KINDS), deadline())
        .await
        .expect("claim old supported generation");
    assert_eq!(batch.claims.len(), 1);
    let generation = Generation(AtomicI64::new(0));
    fixture
        .repository()
        .finalize(
            &batch.claims[0].claim(&batch.consumer_name),
            &generation,
            deadline(),
        )
        .await
        .expect("finalize old supported generation");
    assert_eq!(generation.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unsupported_contract_dead_letters_with_a_bounded_audit() {
    let fixture = Fixture::new().await;
    let claim = community_claim(&fixture).await;
    let repository =
        Repository::with_contracts(fixture.runtime.clone(), SupportedContracts::default());
    let forbidden = Forbidden(AtomicBool::new(false));
    repository
        .finalize(&claim, &forbidden, deadline())
        .await
        .expect("finalize unsupported");
    let audit: String = fixture
        .scalar(
            "SELECT concat_ws('|', status, last_error_code, octet_length(COALESCE(last_error_detail, '')) <= $2)
             FROM source_observation_queue WHERE observation_id = $1",
            &[&claim.observation_id, &i32::try_from(MAX_ERROR_TEXT_BYTES).expect("bound")],
        )
        .await;
    assert_eq!(
        (forbidden.0.load(Ordering::SeqCst), audit),
        (false, "DEAD_LETTER|unsupported_contract|t".to_owned())
    );
}

struct Captured(OnceLock<Observation>);

impl Reconcile for Captured {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        ready(
            self.0
                .set(observation.clone())
                .map(|()| Reconciled::default())
                .map_err(|_| Error::Inconsistent("observation reconciled twice")),
        )
    }
}

async fn reconciled_with_source_event(source_event_at: Timestamp) -> Observation {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let mut envelope = community_envelope(&proof, &["post-1"]);
    envelope.source_event_at = Some(source_event_at);
    let prepared = envelope.prepare().expect("prepare source event");
    let claim = publish_and_claim(&fixture, &prepared).await;
    let captured = Captured(OnceLock::new());
    fixture
        .repository()
        .finalize(&claim, &captured, deadline())
        .await
        .expect("finalize source event");
    let observation = captured.0.into_inner().expect("reconciler must run");
    let stored = &observation.envelope;
    assert_eq!(
        (
            stored.source_event_at,
            &stored.scope_sha256,
            &stored.evidence_sha256
        ),
        (
            prepared.source_event_at,
            &prepared.scope_sha256,
            &prepared.evidence_sha256
        )
    );
    observation
}

#[tokio::test]
async fn future_source_event_falls_back_to_the_scheduled_slot() {
    let future = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("truncate")
        + Duration::from_hours(1);
    let observation = reconciled_with_source_event(Timestamp::new(future).expect("future")).await;
    assert_eq!(observation.effective_at, observation.scheduled_for());
}

#[tokio::test]
async fn allowed_source_event_sets_the_effective_time() {
    let source_event_at = at("2026-08-14T00:59:30Z");
    let observation = reconciled_with_source_event(source_event_at).await;
    assert_ne!(observation.scheduled_for(), system_time(source_event_at));
    assert_eq!(observation.effective_at, system_time(source_event_at));
}

async fn hold_lease(fixture: &Fixture, claim: &Claim) {
    let lease_ms =
        i64::try_from(claim_options(&KINDS).lease_duration.as_millis()).expect("lease ms");
    let held = fixture
        .execute(
            "UPDATE source_observation_queue SET lease_expires_at = TIMESTAMPTZ '9999-12-31 00:00:00+00'
             WHERE observation_id = $1 AND lease_expires_at = updated_at + $2::bigint * INTERVAL '1 millisecond'",
            &[&claim.observation_id, &lease_ms],
        )
        .await;
    assert_eq!(held, 1);
}

async fn claim_intact(fixture: &Fixture, claim: &Claim) -> (String, [i64; 3]) {
    let queue: String = fixture
        .scalar(
            "SELECT concat_ws('|', status, COALESCE(last_error_code, ''), COALESCE(lease_token, '') = $2)
             FROM source_observation_queue WHERE observation_id = $1",
            &[&claim.observation_id, &claim.lease_token],
        )
        .await;
    let side_effects = [
        fixture.count("youtube_community_posts").await,
        fixture.count("source_observation_applications").await,
        fixture.count("source_observation_consumer_offsets").await,
    ];
    (queue, side_effects)
}

struct ExpireDuringReconcile;

impl Reconcile for ExpireDuringReconcile {
    async fn reconcile(&self, tx: &Tx<'_>, claimed: &Observation) -> Result<Reconciled, Error> {
        tx.execute(
            &Statement::asset(
                "INSERT INTO youtube_community_posts (post_id, channel_id) VALUES ('finalize-expiry-post', $1)",
            ),
            &[&claimed.subject_key()],
        )
        .await
        .map_err(Error::query("seed canonical side effect"))?;
        tx.execute(
            &Statement::asset(
                "UPDATE source_observation_queue SET lease_expires_at = clock_timestamp() - INTERVAL '1 second'
                 WHERE observation_id = $1",
            ),
            &[&claimed.id],
        )
        .await
        .map_err(Error::query("expire claim before terminal update"))?;
        Ok(Reconciled {
            applications: vec![Application {
                kind: EntityKind::CommunityPost,
                key: "finalize-expiry-post".to_owned(),
                decision: Decision::APPLIED,
            }],
            ..Reconciled::default()
        })
    }
}

#[tokio::test]
async fn lease_expiry_at_the_terminal_update_rolls_back_every_side_effect() {
    let fixture = Fixture::new().await;
    let claim = community_claim(&fixture).await;
    hold_lease(&fixture, &claim).await;
    let result = fixture
        .repository()
        .finalize(&claim, &ExpireDuringReconcile, deadline())
        .await;
    assert!(matches!(result, Err(Error::ClaimLost)), "{result:?}");
    assert_eq!(
        claim_intact(&fixture, &claim).await,
        ("PROCESSING||t".to_owned(), [0, 0, 0])
    );
}

async fn expire_while_blocked(fixture: &Fixture, holder: i32) -> bool {
    wait_blocked_by(fixture, holder).await;
    let admitted: bool = fixture
        .scalar(
            "SELECT activity.xact_start < queue.lease_expires_at
             FROM pg_stat_activity AS activity, source_observation_queue AS queue
             WHERE $1 = ANY(pg_blocking_pids(activity.pid))",
            &[&holder],
        )
        .await;
    while fixture
        .scalar::<bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM source_observation_queue",
            &[],
        )
        .await
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    admitted
}

#[tokio::test]
async fn unsupported_contract_expiry_at_the_dead_letter_rolls_back_state() {
    let fixture = Fixture::new().await;
    let claim = community_claim(&fixture).await;
    let mut holder = fixture.admin().await;
    let tx = holder.transaction().await.expect("holder tx");
    tx.execute(
        &Statement::asset("SELECT lock_youtube_live_runtime_state()"),
        &[],
    )
    .await
    .expect("exclusive runtime lock");
    let holder_pid: i32 = tx
        .query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("pid")
        .get(0);
    fixture
        .execute(
            "UPDATE source_observation_queue SET lease_expires_at = clock_timestamp() + INTERVAL '1500 milliseconds'
             WHERE observation_id = $1",
            &[&claim.observation_id],
        )
        .await;
    let repository =
        Repository::with_contracts(fixture.runtime.clone(), SupportedContracts::default());
    let spawned = claim.clone();
    let finalize = tokio::spawn(async move {
        repository
            .finalize(&spawned, &Forbidden(AtomicBool::new(false)), deadline())
            .await
    });
    let admitted = expire_while_blocked(&fixture, holder_pid).await;
    tx.commit().await.expect("release runtime lock");
    let result = finalize.await.expect("finalize task");
    assert!(
        admitted,
        "the claim must be live when the finalize transaction started"
    );
    assert!(matches!(result, Err(Error::ClaimLost)), "{result:?}");
    assert_eq!(
        claim_intact(&fixture, &claim).await,
        ("PROCESSING||t".to_owned(), [0, 0, 0])
    );
}

async fn finalize_unknown_shape(supported: bool) -> (bool, String) {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO source_observation_completeness_values (id, name) VALUES (99, 'SUPERSEDED')",
            &[],
        )
        .await;
    let claim = community_claim(&fixture).await;
    fixture
        .execute(
            "UPDATE source_observations SET completeness_id = 99 WHERE id = $1",
            &[&claim.observation_id],
        )
        .await;
    let repository = if supported {
        fixture.repository()
    } else {
        Repository::with_contracts(fixture.runtime.clone(), SupportedContracts::default())
    };
    let forbidden = Forbidden(AtomicBool::new(false));
    repository
        .finalize(&claim, &forbidden, deadline())
        .await
        .expect("finalize unknown shape");
    let code: String = fixture
        .scalar(
            "SELECT last_error_code FROM source_observation_queue WHERE observation_id = $1",
            &[&claim.observation_id],
        )
        .await;
    (forbidden.0.load(Ordering::SeqCst), code)
}

#[tokio::test]
async fn unknown_shape_prefers_unsupported_contract_over_invalid_payload() {
    assert_eq!(
        finalize_unknown_shape(false).await,
        (false, "unsupported_contract".to_owned())
    );
    assert_eq!(
        finalize_unknown_shape(true).await,
        (false, "invalid_payload".to_owned())
    );
}
