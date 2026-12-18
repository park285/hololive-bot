use std::time::Duration;

use hololive_collector_core::collection::{
    DeferCollectionInput, RetryBounds, RetrySchedule, Revoked, RunOutput,
};
use hololive_collector_core::collection::{EnvelopeSpec, JobKind, envelope};
use hololive_db::postgres::{Pool, Querier, Statement, ToSql};
use hololive_model::contracts::sourceobservation::{
    ChannelPhotoCoverageV1, ChannelPhotoV1, CollectionErrorCode, Completeness, Continuity,
    Envelope, FailureClass, FailureDiagnostic, LeaseProof, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use crate::JobSpec;
use crate::fixture::{
    CHANNEL_A, DEFERRED_STATE, Fixture, LEASE_ROW, Target, community as community_job, fixture,
    fixture_with,
};
pub(super) use crate::publish::fixture::Page;
use crate::publish::fixture::community_page;
use crate::publish::{Error, Outcome, Prepared, PublishResult, Repository, Terminal};

const BUDGET: Duration = Duration::from_secs(10);
const REACTIVATE: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases
     SET slot_state = 'ACTIVE', owner_instance = $2, lease_expires_at = NOW() + INTERVAL '1 hour',
         retry_not_before = NULL, last_error_code = NULL
     WHERE job_key = $1",
);
const NEXT_SLOT: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases
     SET slot_state = 'ACTIVE', owner_instance = 'collector-a', lease_expires_at = NOW() + INTERVAL '1 hour',
         retry_not_before = NULL, fence_epoch = fence_epoch + 1,
         scheduled_for = scheduled_for + INTERVAL '1 minute', next_due_at = scheduled_for + INTERVAL '1 minute'
     WHERE job_key = $1
     RETURNING scheduled_for, fence_epoch",
);
const COUNTS: Statement = Statement::asset(
    "SELECT (SELECT count(*) FROM source_observations),
            (SELECT count(*) FROM source_observation_queue),
            (SELECT count(*) FROM source_collection_checkpoints),
            (SELECT count(*) FROM source_observation_collisions)",
);
const BREAK_FENCE: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases SET fence_epoch = fence_epoch + 1 WHERE job_key = $1",
);
const STALE_PROJECTION: Statement = Statement::asset(
    "UPDATE youtube_collection_projection_generations
     SET valid_until = clock_timestamp() - INTERVAL '1 second' WHERE generation = $1",
);
const MOVE_SUBJECT: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases SET subject_key = 'UC_OTHER' WHERE job_key = $1",
);
const DISABLE_TARGETS: Statement = Statement::asset(
    "UPDATE youtube_collection_targets SET enabled = FALSE WHERE projection_generation = $1",
);
const STALE_CONTRACT: Statement = Statement::asset(
    "UPDATE observation_contract_generations SET current_generation = 2
     WHERE provider = 'youtubejs' AND observation_kind = 'community_page'",
);
const SKIP_LEASE_UPDATES: [Statement; 2] = [
    Statement::asset(
        "CREATE FUNCTION skip_lease_update() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END'",
    ),
    Statement::asset(
        "CREATE TRIGGER skip_lease_update BEFORE UPDATE ON youtube_collection_job_leases
         FOR EACH ROW EXECUTE FUNCTION skip_lease_update()",
    ),
];
const FAIL_QUEUE_INSERTS: [Statement; 2] = [
    Statement::asset(
        "CREATE FUNCTION fail_queue_insert() RETURNS trigger LANGUAGE plpgsql
         AS 'BEGIN RAISE EXCEPTION ''queue unavailable''; END'",
    ),
    Statement::asset(
        "CREATE TRIGGER fail_queue_insert BEFORE INSERT ON source_observation_queue
         FOR EACH ROW EXECUTE FUNCTION fail_queue_insert()",
    ),
];

pub(super) struct Publishing {
    pub(super) fixture: Fixture,
    pub(super) proof: LeaseProof,
    repository: Repository,
}

pub(super) async fn publishing() -> Publishing {
    publishing_as("collector-a").await
}

async fn publishing_as(owner: &str) -> Publishing {
    publishing_with(&[(CHANNEL_A, "community_page")], &community_job(), owner).await
}

async fn publishing_with(targets: &[(&str, &str)], spec: &JobSpec, owner: &str) -> Publishing {
    let fixture = fixture(targets).await;
    publishing_on(fixture, spec, owner).await
}

async fn publishing_on(fixture: Fixture, spec: &JobSpec, owner: &str) -> Publishing {
    let lease = fixture
        .repository
        .acquire(spec, owner)
        .await
        .expect("acquire");
    let proof = lease.proof().clone();
    let repository = Repository::new(fixture.pool.clone(), BUDGET);
    Publishing {
        fixture,
        proof,
        repository,
    }
}

impl Publishing {
    async fn publish(
        &self,
        observations: Vec<Envelope>,
        terminal: Terminal<'_>,
    ) -> Result<PublishResult, Error> {
        self.publish_as(&self.proof, observations, terminal).await
    }

    async fn publish_as(
        &self,
        proof: &LeaseProof,
        observations: Vec<Envelope>,
        terminal: Terminal<'_>,
    ) -> Result<PublishResult, Error> {
        let cursors = vec![r#"{"page": 1}"#.to_owned(); observations.len()];
        let output =
            RunOutput::with_cursors(observations, cursors, Duration::from_secs(1)).expect("output");
        let prepared = Prepared::new(proof, &output).expect("prepared");
        self.repository.publish(&prepared, terminal, BUDGET).await
    }

    pub(super) fn page(&self, page: &Page<'_>) -> Envelope {
        community_page(&self.proof, CHANNEL_A, 1, page)
    }

    async fn run(&self, statement: &Statement) {
        admin(&self.fixture.pool, statement, &[]).await;
    }

    async fn run_keyed(&self, statement: &Statement) {
        admin(&self.fixture.pool, statement, &[&self.proof.job_key]).await;
    }

    async fn reactivate(&self) {
        let params: [&(dyn ToSql + Sync); 2] = [&self.proof.job_key, &self.proof.owner_instance];
        admin(&self.fixture.pool, &REACTIVATE, &params).await;
    }

    async fn counts(&self) -> [i64; 4] {
        let row = self
            .fixture
            .pool
            .acquire()
            .await
            .expect("lease")
            .query_one(&COUNTS, &[])
            .await
            .expect("counts");
        [row.get(0), row.get(1), row.get(2), row.get(3)]
    }

    pub(super) async fn slot(&self) -> (String, Option<String>) {
        let row = self
            .fixture
            .pool
            .acquire()
            .await
            .expect("lease")
            .query_one(&LEASE_ROW, &[&self.proof.job_key])
            .await
            .expect("lease row");
        (row.get(1), row.get(4))
    }
}

async fn admin(pool: &Pool, statement: &Statement, params: &[&(dyn ToSql + Sync)]) {
    pool.acquire()
        .await
        .expect("lease")
        .execute(statement, params)
        .await
        .expect("admin statement");
}

fn revoked(result: Result<PublishResult, Error>) -> Option<Revoked> {
    result.expect_err("publish accepted").revoked()
}

fn outcomes(result: &PublishResult) -> Vec<Outcome> {
    result
        .results
        .iter()
        .map(|published| published.outcome)
        .collect()
}

#[tokio::test]
async fn a_first_publish_inserts_and_a_repeat_is_a_duplicate_of_the_same_row() {
    let publishing = publishing().await;
    let observation = publishing.page(&Page::default());
    let first = publishing
        .publish(vec![observation.clone()], Terminal::Complete)
        .await
        .expect("first");
    assert_eq!(outcomes(&first), [Outcome::Inserted]);
    assert!(first.encoded_bytes > 0);
    assert_eq!(first.results[0].accepted_interval, None);
    assert_eq!(publishing.counts().await, [1, 1, 1, 0]);
    assert_eq!(publishing.slot().await.0, "IDLE");
    publishing.reactivate().await;
    let repeat = publishing
        .publish(vec![observation], Terminal::Complete)
        .await
        .expect("repeat");
    assert_eq!(outcomes(&repeat), [Outcome::Duplicate]);
    assert_eq!(
        repeat.results[0].observation_id,
        first.results[0].observation_id
    );
    assert_eq!(publishing.counts().await, [1, 1, 1, 0]);
}

#[tokio::test]
async fn a_collision_is_audited_and_completes_with_a_durable_diagnostic() {
    let publishing = publishing().await;
    let base = publishing.page(&Page {
        post: Some("post-base"),
        ..Page::default()
    });
    let first = publishing
        .publish(vec![base.clone()], Terminal::Complete)
        .await
        .expect("base");
    publishing.reactivate().await;
    let collision = publishing.page(&Page {
        post: Some("post-collision"),
        ..Page::default()
    });
    let independent = publishing.page(&Page {
        post: Some("post-independent"),
        max_results: Some(20),
    });
    assert_eq!(collision.observation_key, base.observation_key);
    let mixed = publishing
        .publish(vec![collision, independent], Terminal::Complete)
        .await
        .expect("mixed");
    assert_eq!(outcomes(&mixed), [Outcome::Collision, Outcome::Inserted]);
    assert_eq!(
        mixed.results[0].observation_id,
        first.results[0].observation_id
    );
    assert_eq!(publishing.counts().await, [2, 2, 2, 1]);
    assert_eq!(
        publishing.slot().await,
        ("IDLE".to_owned(), Some("observation_collision".to_owned()))
    );
}

type Precedence = (&'static [Breaker], Revoked, bool);

#[derive(Clone, Copy, Debug)]
pub(super) enum Breaker {
    Fence,
    Projection,
    Subject,
    Targets,
    Contract,
}

impl Publishing {
    pub(super) async fn break_guard(&self, breaker: Breaker) {
        let pool = &self.fixture.pool;
        let generation = &self.proof.projection_generation;
        match breaker {
            Breaker::Fence => self.run_keyed(&BREAK_FENCE).await,
            Breaker::Projection => admin(pool, &STALE_PROJECTION, &[generation]).await,
            Breaker::Subject => self.run_keyed(&MOVE_SUBJECT).await,
            Breaker::Targets => admin(pool, &DISABLE_TARGETS, &[generation]).await,
            Breaker::Contract => self.run(&STALE_CONTRACT).await,
        }
    }

    async fn publish_one(&self, terminal: Terminal<'_>) -> Result<PublishResult, Error> {
        self.publish(vec![self.page(&Page::default())], terminal)
            .await
    }
}

#[tokio::test]
async fn verification_reports_the_first_broken_guard_and_writes_nothing() {
    use Breaker::{Contract, Fence, Projection, Subject, Targets};
    let cases: [Precedence; 5] = [
        (&[Projection], Revoked::ProjectionStale, false),
        (
            &[Fence, Projection, Targets, Contract],
            Revoked::FenceLost,
            false,
        ),
        (
            &[Projection, Subject, Targets, Contract],
            Revoked::ProjectionStale,
            false,
        ),
        (&[Subject, Targets, Contract], Revoked::TargetDisabled, true),
        (&[Targets, Contract], Revoked::TargetDisabled, true),
    ];
    for (breakers, want, membership) in cases {
        let publishing = publishing().await;
        for breaker in breakers {
            publishing.break_guard(*breaker).await;
        }
        let error = publishing
            .publish_one(Terminal::Complete)
            .await
            .expect_err("publish accepted");
        assert_eq!(error.revoked(), Some(want), "{breakers:?}: {error}");
        assert_eq!(
            matches!(error, Error::Lease(_)),
            membership,
            "{breakers:?}: {error}"
        );
        assert_eq!(publishing.counts().await, [0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn a_stale_contract_rejects_the_batch_without_writes() {
    let publishing = publishing().await;
    publishing.break_guard(Breaker::Contract).await;
    let error = publishing
        .publish_one(Terminal::Complete)
        .await
        .expect_err("publish accepted");
    assert!(matches!(error, Error::StaleContract), "{error}");
    assert_eq!(publishing.counts().await, [0, 0, 0, 0]);
}

#[tokio::test]
async fn a_terminal_that_updates_no_lease_rolls_back_every_observation() {
    let publishing = publishing().await;
    for statement in &SKIP_LEASE_UPDATES {
        publishing.run(statement).await;
    }
    assert_eq!(
        revoked(publishing.publish_one(Terminal::Complete).await),
        Some(Revoked::FenceLost)
    );
    assert_eq!(publishing.counts().await, [0, 0, 0, 0]);
}

#[tokio::test]
async fn a_failed_queue_insert_rolls_back_evidence_checkpoint_and_terminal() {
    let publishing = publishing().await;
    for statement in &FAIL_QUEUE_INSERTS {
        publishing.run(statement).await;
    }
    let error = publishing
        .publish_one(Terminal::Complete)
        .await
        .expect_err("publish accepted");
    assert!(error.to_string().contains("queue unavailable"), "{error}");
    assert_eq!(publishing.counts().await, [0, 0, 0, 0]);
    assert_eq!(publishing.slot().await.0, "ACTIVE");
}

fn defer_input(detail: &str) -> DeferCollectionInput {
    let retry_at =
        Timestamp::new(OffsetDateTime::now_utc() + time::Duration::minutes(5)).expect("retry");
    let diagnostic = FailureDiagnostic::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        detail,
    )
    .expect("diagnostic");
    let bounds = RetryBounds::new(Duration::from_secs(1), Duration::from_hours(1)).expect("bounds");
    DeferCollectionInput::new(
        diagnostic,
        bounds,
        RetrySchedule::at(retry_at).expect("schedule"),
    )
    .expect("defer")
}

#[tokio::test]
async fn a_partial_publish_defers_the_slot_in_the_same_transaction() {
    let publishing = publishing().await;
    let input = defer_input("page 2 timed out");
    let published = publishing
        .publish_one(Terminal::Defer(&input))
        .await
        .expect("publish");
    assert_eq!(outcomes(&published), [Outcome::Inserted]);
    assert_eq!(publishing.counts().await, [1, 1, 1, 0]);
    let state = publishing
        .fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&DEFERRED_STATE, &[&publishing.proof.job_key])
        .await
        .expect("state");
    assert_eq!(state.get::<_, String>(0), "DEFERRED");
    assert_eq!(
        publishing.slot().await.1.as_deref(),
        Some("collection_timeout")
    );
}

#[tokio::test]
async fn a_partial_collision_completes_the_slot_instead_of_deferring() {
    let publishing = publishing().await;
    publishing
        .publish(
            vec![publishing.page(&Page {
                post: Some("a"),
                ..Page::default()
            })],
            Terminal::Complete,
        )
        .await
        .expect("base");
    publishing.reactivate().await;
    let input = defer_input("page 2 timed out");
    let collided = publishing
        .publish(
            vec![publishing.page(&Page {
                post: Some("b"),
                ..Page::default()
            })],
            Terminal::Defer(&input),
        )
        .await
        .expect("collision");
    assert_eq!(outcomes(&collided), [Outcome::Collision]);
    assert_eq!(
        publishing.slot().await,
        ("IDLE".to_owned(), Some("observation_collision".to_owned()))
    );
}

#[tokio::test]
async fn an_advancing_checkpoint_reports_the_accepted_interval_and_keeps_the_cursor() {
    let publishing = publishing().await;
    publishing
        .publish_one(Terminal::Complete)
        .await
        .expect("first");
    let row = publishing
        .fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&NEXT_SLOT, &[&publishing.proof.job_key])
        .await
        .expect("next slot");
    let next = LeaseProof {
        scheduled_for: Timestamp::new(OffsetDateTime::from(row.get::<_, std::time::SystemTime>(0)))
            .expect("slot"),
        fence_epoch: row.get(1),
        ..publishing.proof.clone()
    };
    let observation = community_page(&next, CHANNEL_A, 1, &Page::default());
    let second = publishing
        .publish_as(&next, vec![observation], Terminal::Complete)
        .await
        .expect("second");
    assert_eq!(outcomes(&second), [Outcome::Inserted]);
    assert!(second.results[0].accepted_interval.is_some());
    assert_eq!(publishing.counts().await, [2, 2, 1, 0]);
    publishing.reactivate().await;
    let collided = community_page(
        &next,
        CHANNEL_A,
        1,
        &Page {
            post: Some("other"),
            ..Page::default()
        },
    );
    let third = publishing
        .publish_as(&next, vec![collided], Terminal::Complete)
        .await
        .expect("third");
    assert_eq!(outcomes(&third), [Outcome::Collision]);
    assert_eq!(third.results[0].accepted_interval, None);
}

#[tokio::test]
async fn the_latest_checkpoint_cursor_is_the_stored_object() {
    let publishing = publishing().await;
    publishing
        .publish_one(Terminal::Complete)
        .await
        .expect("publish");
    let cursor = publishing
        .repository
        .latest_checkpoint_cursor(Provider::YouTubeJs, Kind::CommunityPage, CHANNEL_A)
        .await
        .expect("cursor")
        .expect("stored cursor");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&cursor).expect("json"),
        serde_json::json!({"page": 1})
    );
    let missing = publishing
        .repository
        .latest_checkpoint_cursor(Provider::YouTubeJs, Kind::CommunityPage, "UC_missing")
        .await
        .expect("missing");
    assert_eq!(missing, None);
    assert!(
        publishing
            .repository
            .latest_checkpoint_cursor(Provider::YouTubeJs, Kind::CommunityPage, " padded")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_collector_session_role_can_publish_and_audit_collisions() {
    let publishing = publishing_as("collector-d:00112233445566778899aabbccddeeff").await;
    let session = publishing
        .fixture
        .database()
        .open_session_pool("hololive_collector_d")
        .await;
    let repository = Repository::new(session, BUDGET);
    let first = publishing.page(&Page {
        post: Some("a"),
        ..Page::default()
    });
    let cursors = vec![String::new()];
    let output =
        RunOutput::with_cursors(vec![first], cursors.clone(), Duration::ZERO).expect("output");
    let prepared = Prepared::new(&publishing.proof, &output).expect("prepared");
    repository
        .publish(&prepared, Terminal::Complete, BUDGET)
        .await
        .expect("publish");
    publishing.reactivate().await;
    let collision = publishing.page(&Page {
        post: Some("b"),
        ..Page::default()
    });
    let output = RunOutput::with_cursors(vec![collision], cursors, Duration::ZERO).expect("output");
    let prepared = Prepared::new(&publishing.proof, &output).expect("prepared");
    let result = repository
        .publish(&prepared, Terminal::Complete, BUDGET)
        .await
        .expect("collision");
    assert_eq!(outcomes(&result), [Outcome::Collision]);
    assert_eq!(publishing.counts().await, [1, 1, 1, 1]);
}

#[tokio::test]
async fn an_exact_job_cannot_publish_another_subject_even_when_that_target_is_enabled() {
    let targets = [
        (CHANNEL_A, "community_page"),
        ("channel:b", "community_page"),
    ];
    let publishing = publishing_with(&targets, &community_job(), "collector-a").await;
    let foreign = community_page(&publishing.proof, "channel:b", 1, &Page::default());
    let error = publishing
        .publish(vec![foreign], Terminal::Complete)
        .await
        .expect_err("foreign subject accepted");
    assert!(
        matches!(error, Error::Revoked(Revoked::TargetDisabled)),
        "{error}"
    );
    assert_eq!(publishing.counts().await, [0, 0, 0, 0]);
}

fn photo(proof: &LeaseProof, subject: &str) -> Envelope {
    let spec = EnvelopeSpec {
        provider: Provider::Holodex,
        kind: Kind::ChannelPhoto,
        subject,
        generation: 1,
        lease: proof,
        completeness: Completeness::Complete,
        continuity: Continuity::NotApplicable,
    };
    let payload = ChannelPhotoV1 {
        channel_id: subject.to_owned(),
        variants: Vec::new(),
        coverage: ChannelPhotoCoverageV1 {
            channel_id: subject.to_owned(),
            variants: vec!["avatar".to_owned()],
        },
    };
    envelope(&spec, &payload).expect("photo")
}

#[tokio::test]
async fn a_global_bundle_checks_every_published_target() {
    let fixture = fixture_with(&[
        Target {
            subject: "UC_A",
            kind: "channel_photo",
            interval_ms: 60_000,
            enabled: true,
        },
        Target {
            subject: "UC_OTHER",
            kind: "channel_photo",
            interval_ms: 60_000,
            enabled: false,
        },
    ])
    .await;
    let spec = JobSpec::new(
        JobKind::HolodexMetadata,
        "global:holodex_metadata",
        Duration::from_mins(1),
    )
    .expect("spec");
    let publishing = publishing_on(fixture, &spec, "collector-a").await;
    let enabled = photo(&publishing.proof, "UC_A");
    let published = publishing
        .publish(vec![enabled.clone()], Terminal::Complete)
        .await
        .expect("enabled target");
    assert_eq!(outcomes(&published), [Outcome::Inserted]);
    publishing.reactivate().await;
    let disabled = photo(&publishing.proof, "UC_OTHER");
    let error = publishing
        .publish(vec![enabled, disabled], Terminal::Complete)
        .await
        .expect_err("disabled target accepted");
    assert!(
        matches!(error, Error::Revoked(Revoked::TargetDisabled)),
        "{error}"
    );
    assert_eq!(publishing.counts().await, [1, 1, 1, 0]);
}

pub(super) async fn counts(publishing: &Publishing) -> [i64; 4] {
    publishing.counts().await
}
