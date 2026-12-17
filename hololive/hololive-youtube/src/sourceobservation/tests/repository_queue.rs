use std::future::ready;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Querier, Statement, Tx};

use super::super::types::{
    MAX_ERROR_TEXT_BYTES, ReplayEpoch, ReplayEpochActivation, ReplayEpochInput,
    bounded_error_detail,
};
use super::super::{Error, MAX_ATTEMPTS, Observation, Reconcile, Reconciled};
use super::contentkit::{CONTENT_KINDS, Content, MINUTE};
use super::live_evidence::wait_blocked_by;
use super::plan::seed_backlog_from;
use super::support::{Fixture, claim_options, community_envelope, community_lease, deadline};

const ACTIVATE: Statement =
    Statement::asset(include_str!("../queries/activate_replay_epoch_tx.sql"));
const COMMUNITY: [ObservationKind; 1] = [ObservationKind::CommunityPage];
const EXHAUSTED: &str = "SELECT observation_id::text FROM source_observation_queue
     WHERE status = 'DEAD_LETTER' AND last_error_code = 'attempts_exhausted'
       AND lease_owner IS NULL AND lease_expires_at IS NULL AND dead_lettered_at IS NOT NULL
     ORDER BY observation_id";

fn input(by: &str, reason: &str) -> ReplayEpochInput {
    ReplayEpochInput {
        activated_by: by.to_owned(),
        reason: reason.to_owned(),
    }
}

async fn exhaust(fixture: &Fixture, id: i64, (status, available, expires): (&str, &str, &str)) {
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET attempt_count = $2, status = $3,
                 available_at = NOW() + $4::text::interval,
                 lease_owner = CASE WHEN $3 = 'PROCESSING' THEN 'other-api' END,
                 lease_token = CASE WHEN $3 = 'PROCESSING' THEN repeat('b', 64) END,
                 lease_expires_at = CASE WHEN $3 = 'PROCESSING' THEN NOW() + $5::text::interval END
             WHERE observation_id = $1",
            &[&id, &MAX_ATTEMPTS, &status, &available, &expires],
        )
        .await;
}

async fn exhausted(fixture: &Fixture) -> Vec<i64> {
    fixture
        .strings(EXHAUSTED, &[])
        .await
        .iter()
        .map(|id| id.parse().expect("observation id"))
        .collect()
}

async fn seeded_queue(content: &Content) -> Vec<i64> {
    let first = content.publish_window(&["known"]).await;
    seed_backlog_from(&content.fixture, first, 20).await;
    content
        .fixture
        .strings(
            "SELECT observation_id::text FROM source_observation_queue ORDER BY observation_id LIMIT 7",
            &[],
        )
        .await
        .iter()
        .map(|id| id.parse().expect("observation id"))
        .collect()
}

async fn claim_two(content: &Content) -> Vec<i64> {
    let mut options = claim_options(&CONTENT_KINDS);
    options.consumer_name = "youtube-content-processor".to_owned();
    options.limit = 2;
    content
        .consumer
        .repository()
        .claim_batch(&options, deadline())
        .await
        .expect("claim");
    exhausted(&content.fixture).await
}

#[tokio::test]
async fn due_exhausted_rows_dead_letter_in_queue_order_skipping_locked_rows() {
    let content = Content::for_kind(Duration::ZERO, ObservationKind::ShortsList).await;
    let ids = seeded_queue(&content).await;
    let [
        locked,
        processing_due,
        first,
        second,
        third,
        not_due,
        leased,
    ] = ids[..]
    else {
        panic!("seeded queue = {ids:?}");
    };
    for (id, shape) in [
        (locked, ("PENDING", "-60 minutes", "0")),
        (processing_due, ("PROCESSING", "-55 minutes", "-1 minute")),
        (first, ("PENDING", "-50 minutes", "0")),
        (second, ("PENDING", "-40 minutes", "0")),
        (third, ("PENDING", "-30 minutes", "0")),
        (not_due, ("PENDING", "10 minutes", "0")),
        (leased, ("PROCESSING", "-70 minutes", "10 minutes")),
    ] {
        exhaust(&content.fixture, id, shape).await;
    }
    let mut holder = content.fixture.admin().await;
    let tx = holder.transaction().await.expect("lock tx");
    tx.execute(
        &Statement::asset(
            "SELECT 1 FROM source_observation_queue WHERE observation_id = $1 FOR UPDATE",
        ),
        &[&locked],
    )
    .await
    .expect("lock row");
    let while_locked = claim_two(&content).await;
    tx.rollback().await.expect("release row");
    let after_release = claim_two(&content).await;
    let settled = claim_two(&content).await;
    assert_eq!(
        (while_locked, after_release, settled),
        (
            vec![processing_due, first],
            vec![locked, processing_due, first, second],
            vec![locked, processing_due, first, second, third]
        )
    );
}

async fn uncommitted_activation(tx: &Tx<'_>) -> (ReplayEpoch, i32) {
    let first = tx
        .query_one(
            &ACTIVATE,
            &[
                &"first-operator",
                &"first activation awaiting transaction outcome",
            ],
        )
        .await
        .expect("first activation");
    assert!(first.get::<_, bool>(3));
    let pid: i32 = tx
        .query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("pid")
        .get(0);
    let epoch = ReplayEpoch {
        cutoff_received_at: first.get(0),
        activated_by: first.get(1),
        reason: first.get(2),
    };
    (epoch, pid)
}

async fn settle(tx: Tx<'_>, commit: bool) {
    if commit {
        tx.commit().await.expect("commit blocker");
    } else {
        tx.rollback().await.expect("rollback blocker");
    }
}

async fn blocked_activation(
    fixture: &Fixture,
    commit: bool,
) -> (ReplayEpoch, ReplayEpochActivation) {
    let mut holder = fixture.admin().await;
    let tx = holder.transaction().await.expect("blocker tx");
    let (first_epoch, pid) = uncommitted_activation(&tx).await;
    let repository = fixture.repository();
    let waiting = tokio::spawn(async move {
        repository
            .activate_replay_epoch(&waiting_input(), deadline())
            .await
    });
    wait_blocked_by(fixture, pid).await;
    settle(tx, commit).await;
    let second = waiting
        .await
        .expect("activation task")
        .expect("waiting activation");
    (first_epoch, second)
}

fn waiting_input() -> ReplayEpochInput {
    input(
        "waiting-operator",
        "activation competing with an uncommitted epoch",
    )
}

#[tokio::test]
async fn replay_epoch_activation_waits_for_a_concurrent_insert() {
    for commit in [true, false] {
        let fixture = Fixture::new().await;
        let (first, second) = blocked_activation(&fixture, commit).await;
        let want = if commit {
            ReplayEpochActivation {
                epoch: first,
                activated: false,
            }
        } else {
            ReplayEpochActivation {
                epoch: ReplayEpoch {
                    cutoff_received_at: second.epoch.cutoff_received_at,
                    activated_by: "waiting-operator".to_owned(),
                    reason: "activation competing with an uncommitted epoch".to_owned(),
                },
                activated: true,
            }
        };
        let repeated = fixture
            .repository()
            .activate_replay_epoch(&waiting_input(), deadline())
            .await
            .expect("repeat activation");
        let settled = (
            second,
            repeated,
            fixture.count("source_observation_replay_epoch").await,
        );
        let repeated_want = ReplayEpochActivation {
            epoch: want.epoch.clone(),
            activated: false,
        };
        assert_eq!(settled, (want, repeated_want, 1), "commit={commit}");
    }
}

fn replay_input() -> ReplayEpochInput {
    input(
        "replay-epoch-test",
        "bound historical source observation replay",
    )
}

#[tokio::test]
async fn replay_epoch_dead_letter_takes_precedence_over_exhausted_attempts() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["pre-epoch-exhausted"]))
        .await;
    fixture
        .execute(
            "UPDATE source_observation_queue SET attempt_count = $2 WHERE observation_id = $1",
            &[&id, &MAX_ATTEMPTS],
        )
        .await;
    let repository = fixture.repository();
    repository
        .activate_replay_epoch(&replay_input(), deadline())
        .await
        .expect("activate");
    let before: SystemTime = fixture.scalar("SELECT clock_timestamp()", &[]).await;
    let batch = repository
        .claim_batch(&claim_options(&COMMUNITY), deadline())
        .await
        .expect("claim exhausted pre-epoch work");
    let row: String = fixture
        .scalar(
            "SELECT concat_ws('|', status, last_error_code, attempt_count, lease_token IS NOT NULL,
                    last_error_detail IS NOT NULL, dead_lettered_at >= $2)
             FROM source_observation_queue WHERE observation_id = $1",
            &[&id, &before],
        )
        .await;
    let outcome = (batch.claims.len(), row);
    assert_eq!(
        outcome,
        (
            0,
            format!("DEAD_LETTER|replay_epoch_expired|{MAX_ATTEMPTS}|f|f|t")
        )
    );
}

struct Called(AtomicBool);

impl Reconcile for Called {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        _observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        self.0.store(true, Ordering::SeqCst);
        ready(Ok(Reconciled::default()))
    }
}

#[tokio::test]
async fn replay_epoch_allows_a_post_epoch_observation() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();
    repository
        .activate_replay_epoch(&replay_input(), deadline())
        .await
        .expect("activate");
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["post-epoch"]))
        .await;
    let batch = repository
        .claim_batch(&claim_options(&COMMUNITY), deadline())
        .await
        .expect("claim post-epoch observation");
    assert_eq!(batch.claims.len(), 1);
    let called = Called(AtomicBool::new(false));
    repository
        .finalize(
            &batch.claims[0].claim(&batch.consumer_name),
            &called,
            deadline(),
        )
        .await
        .expect("finalize post-epoch observation");
    let outcome = (
        called.0.load(Ordering::SeqCst),
        fixture.queue_status(id).await,
    );
    assert_eq!(outcome, (true, Some("PROCESSED".to_owned())));
}

#[tokio::test]
async fn community_observations_for_one_subject_remain_independently_claimable() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let first = fixture
        .publish(&community_envelope(&proof, &["first"]))
        .await;
    let proof = fixture.advance_lease(&proof, MINUTE).await;
    let second = fixture
        .publish(&community_envelope(&proof, &["second"]))
        .await;
    let repository = fixture.repository();
    let ready = repository
        .ready_snapshot(&COMMUNITY, MAX_ATTEMPTS, deadline())
        .await
        .expect("snapshot");
    assert_eq!(ready.depth, 2);
    let batch = repository
        .claim_batch(&claim_options(&COMMUNITY), deadline())
        .await
        .expect("claim");
    let ids: Vec<_> = batch
        .claims
        .iter()
        .map(|work| work.observation_id)
        .collect();
    assert_eq!(ids, [first, second]);
}

#[tokio::test]
async fn ready_snapshot_locked_list_head_does_not_expose_its_follower() {
    let mut content = Content::for_kind(Duration::ZERO, ObservationKind::ShortsList).await;
    let first = content.publish_window(&["first"]).await;
    content.advance(MINUTE).await;
    content.publish_window(&["second"]).await;
    let mut holder = content.fixture.admin().await;
    let tx = holder.transaction().await.expect("lock tx");
    tx.execute(
        &Statement::asset("SELECT observation_id FROM source_observation_queue WHERE observation_id = $1 FOR UPDATE"),
        &[&first],
    )
    .await
    .expect("lock head");
    let while_locked = (content.ready_depth().await, content.claimed().await);
    tx.rollback().await.expect("release head");
    assert_eq!(
        (while_locked, content.claimed().await),
        ((1, Vec::new()), vec![first])
    );
}

#[test]
fn bounded_error_detail_respects_utf8_boundaries() {
    let limit = MAX_ERROR_TEXT_BYTES;
    let cases = [
        ("empty", String::new(), String::new()),
        ("ascii at limit", "a".repeat(limit), "a".repeat(limit)),
        ("ascii over limit", "a".repeat(limit + 1), "a".repeat(limit)),
        (
            "3-byte rune across limit",
            "가".repeat(683),
            "가".repeat(682),
        ),
        (
            "4-byte rune across limit",
            "a".repeat(limit - 2) + "😀",
            "a".repeat(limit - 2),
        ),
        (
            "rune ends at limit",
            "a".repeat(limit - 4) + "😀" + "b",
            "a".repeat(limit - 4) + "😀",
        ),
    ];
    for (name, value, want) in cases {
        assert_eq!(bounded_error_detail(&value), want, "{name}");
    }
}
