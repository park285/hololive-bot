use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{
    Completeness, Envelope, LeaseProof, LiveSessionV1, ObservationKind, Provider,
    VIDEO_LIFECYCLE_CONTRACT_GENERATION, VIDEO_LIFECYCLE_SCHEMA_VERSION, VideoAvailability,
};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{
    Decision, EndEvidenceKind, EndReason, Evidence, State, reduce,
};

use super::super::consumer::live::absence::load_slots;
use super::super::consumer::live::{evidence, persist_decision};
use super::super::observation::Observation;
use super::super::{Consumer, Graces};
use super::live::{Live, VIDEO, session, snapshot, video_check};
use super::live_evidence::holodex_snapshot;
use super::live_head::{stored_ignored, toast_history, toast_ids};
use super::live_scope::load_unscoped;
use super::livekit::{LIVE_KINDS, live_check, started};
use super::support::{CHANNEL, Fixture, back, deadline};

const HOUR: Duration = Duration::from_hours(1);
const MINUTE: Duration = Duration::from_secs(60);
const HOLODEX_KEY: &str = "global:holodex_live";
const NONE: [i64; 0] = [];

async fn seed_ended_history(
    live: &Live,
    base: SystemTime,
    histories: (&[SystemTime], &[SystemTime]),
) {
    let (history, active) = histories;
    for sql in [
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, started_at, ended_at, last_seen_at,
             live_first_seen_at, lifecycle_origin, status_observed_at)
         VALUES ('end-fin', $2, 'ENDED', 'f', $1, $1, $1, $1, 'observed', $1),
                ('end-con', $2, 'ENDED', 'c', $1, $1, $1, $1, 'observed', $1)",
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, last_seen_at,
             lifecycle_origin, status_observed_at)
         VALUES ('up-hist', $2, 'UPCOMING', 'u', $1::timestamptz + interval '1 day', $1, 'observed', $1)",
        "INSERT INTO youtube_live_pending_ends (video_id, channel_id, kind, observation_id, effective_at, received_at,
             scheduled_for, ended_at, negative_eligible, scope_covers)
         VALUES ('end-fin', $2, 'EXPLICIT_END', 900, $1, $1, $1, NULL, true, true),
                ('end-con', $2, 'EXPLICIT_END', 901, $1, $1, $1, NULL, true, true)",
    ] {
        live.exec(sql, &[&base, &CHANNEL]).await;
    }
    live.exec(
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_live_positive_at, last_live_positive_seen_at,
             end_candidate_kind, end_candidate_observation_id, next_end_check_at, ignored_absence_scheduled_for)
         VALUES ('end-fin', 'LIVE', $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
                 'EXPLICIT_END', 900, NOW() - interval '2 hours', $2),
                ('end-con', 'LIVE', $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
                 'EXPLICIT_END', 901, NOW() - interval '1 hour', $2)",
        &[&base, &history],
    )
    .await;
    live.exec(
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at,
             last_upcoming_positive_seen_at, ignored_absence_scheduled_for)
         VALUES ('up-hist', 'UPCOMING', $1, $1, $2)",
        &[&base, &active],
    )
    .await;
}

async fn candidate_cleared(live: &Live, video_id: &str) -> bool {
    live.fixture
        .scalar(
            "SELECT next_end_check_at IS NULL AND end_candidate_kind IS NULL
             FROM youtube_live_reconciliation_heads WHERE video_id = $1",
            &[&video_id],
        )
        .await
}

fn micros(time: SystemTime) -> SystemTime {
    let since = time.duration_since(UNIX_EPOCH).expect("after epoch");
    UNIX_EPOCH + Duration::from_micros(u64::try_from(since.as_micros()).expect("micros"))
}

#[tokio::test]
async fn ended_session_save_clears_ignored_history() {
    let mut live = Live::new(Duration::ZERO).await;
    let base = micros(SystemTime::now() - 3 * HOUR);
    let history: Vec<SystemTime> = (1..=17_000).map(|minute| base - MINUTE * minute).collect();
    let active = [base - 2 * HOUR, base - HOUR];
    seed_ended_history(&live, base, (&history, &active)).await;
    assert_ne!(toast_ids(&live.fixture).await, NONE);
    let processed = live
        .fixture
        .repository()
        .finalize_next_due_live_end(HOUR, deadline())
        .await
        .expect("finalize");
    assert!(processed);
    assert!(candidate_cleared(&live, "end-fin").await);
    assert!(
        !candidate_cleared(&live, "end-con").await,
        "one due head per call"
    );
    live.publish(vec![LiveSessionV1 {
        video_id: "end-con".to_owned(),
        ..session("ENDED")
    }])
    .await;
    assert!(candidate_cleared(&live, "end-con").await);
    for video_id in ["end-fin", "end-con"] {
        assert!(
            stored_ignored(&live.fixture, video_id, &[]).await,
            "{video_id}"
        );
    }
    assert_eq!(toast_ids(&live.fixture).await, NONE);
    let active_count: i32 = live
        .fixture
        .scalar(
            "SELECT cardinality(ignored_absence_scheduled_for) FROM youtube_live_reconciliation_heads WHERE video_id = 'up-hist'",
            &[],
        )
        .await;
    assert_eq!(active_count, 3);
}

struct Holodex {
    fixture: Fixture,
    consumer: Consumer,
    proof: LeaseProof,
}

impl Holodex {
    async fn new(grace: Duration) -> Self {
        let fixture = Fixture::new().await;
        let graces = Graces {
            live: grace,
            ..Graces::default()
        };
        let consumer = Consumer::new(fixture.repository(), graces);
        let proof = fixture
            .seed_lease(
                (Provider::Holodex, ObservationKind::LiveSnapshot),
                HOLODEX_KEY,
                "holodex_live",
            )
            .await;
        Self {
            fixture,
            consumer,
            proof,
        }
    }

    async fn seed_partials(&self, base: SystemTime) {
        let history = toast_history(base - MINUTE * 17_000);
        self.fixture
            .execute(
                "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, lifecycle_origin)
                 VALUES ('partial-up', $1, 'UPCOMING', 'up', $2, 'observed'),
                        ('partial-live', $1, 'LIVE', 'live', $2, 'observed'),
                        ('partial-meta', $1, 'UPCOMING', 'meta', $2, 'metadata_only')",
                &[&CHANNEL, &base],
            )
            .await;
        self.fixture
            .execute(
                "INSERT INTO youtube_live_reconciliation_heads
                     (video_id, status, last_upcoming_positive_at, last_live_positive_at, last_live_positive_seen_at,
                      ignored_absence_scheduled_for)
                 VALUES ('partial-up', 'UPCOMING', $1, NULL, NULL, $2),
                        ('partial-live', 'LIVE', $1, $1, $1, $2),
                        ('partial-meta', 'UPCOMING', NULL, NULL, NULL, $2)",
                &[&base, &history],
            )
            .await;
    }

    async fn publish_partial(&self, proof: &LeaseProof, sessions: Vec<LiveSessionV1>) -> Evidence {
        let envelope = holodex_snapshot(proof, (HOLODEX_KEY, Completeness::Partial), sessions);
        let id = self.fixture.publish(&envelope).await;
        self.evidence(id, envelope).await
    }

    async fn evidence(&self, id: i64, envelope: Envelope) -> Evidence {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &hololive_db::postgres::Statement::asset(
                    "SELECT scheduled_for, received_at FROM source_observations WHERE id = $1",
                ),
                &[&id],
            )
            .await
            .expect("observation clocks");
        let observation = Observation {
            id,
            envelope,
            received_at: row.get(1),
            attempt_count: 0,
            lease_owner: String::new(),
            lease_token: String::new(),
            lease_expires_at: UNIX_EPOCH,
            effective_at: row.get(0),
            source_event_fallback: false,
        };
        evidence(&observation).expect("live evidence")
    }

    async fn consume(&self, kinds: &[ObservationKind]) {
        let errors = self.fixture.consume_kinds(&self.consumer, kinds).await;
        assert!(errors.is_empty(), "{errors:?}");
    }

    async fn state(&self, ids: &[&str]) -> State {
        let lease = self.fixture.runtime.acquire().await.expect("runtime lease");
        let ids: Vec<String> = ids.iter().map(|&id| id.to_owned()).collect();
        load_unscoped(&lease, &ids).await
    }

    async fn fully_loaded(&self, evidence: &Evidence, ids: &[&str]) -> (State, Decision) {
        let ids: Vec<String> = ids.iter().map(|&id| id.to_owned()).collect();
        let mut lease = self.fixture.runtime.acquire().await.expect("runtime lease");
        let tx = lease.transaction().await.expect("oracle tx");
        let mut full = load_unscoped(&tx, &ids).await;
        load_current_slot(&tx, &mut full, evidence).await;
        let mut decision =
            reduce(full.clone(), evidence, Duration::ZERO, evidence.received_at).expect("reduce");
        persist_decision(&tx, &full.sessions, &mut decision)
            .await
            .expect("persist oracle");
        let want = load_unscoped(&tx, &ids).await;
        tx.rollback().await.expect("rollback oracle");
        (want, decision)
    }

    async fn stored_decision(&self, observation_id: i64, key: &str) -> String {
        self.fixture
            .scalar(
                "SELECT decision.name FROM source_observation_applications AS application
                 JOIN source_observation_decisions AS decision ON decision.id = application.decision_id
                 WHERE application.observation_id = $1 AND application.entity_key = $2
                   AND application.entity_kind_id =
                       (SELECT kind.id FROM source_observation_entity_kinds AS kind WHERE kind.name = 'youtube_live_session')",
                &[&observation_id, &key],
            )
            .await
    }
}

async fn load_current_slot(querier: &impl Querier, full: &mut State, evidence: &Evidence) {
    load_slots(querier, full, (&[], None), evidence)
        .await
        .expect("current slot");
    assert_eq!(
        full.absence_slots.len(),
        1,
        "oracle must replay the current slot"
    );
}

const PARTIAL_IDS: [&str; 3] = ["partial-up", "partial-live", "partial-meta"];

#[tokio::test]
async fn consumed_partial_matches_fully_loaded_decision() {
    let holodex = Holodex::new(Duration::ZERO).await;
    let base = system_time(holodex.proof.scheduled_for) - HOUR;
    holodex.seed_partials(base).await;
    let partial_live = started(
        "LIVE",
        hololive_youtube_canonical::model::timestamp(base).expect("base"),
    );
    let evidence = holodex
        .publish_partial(
            &holodex.proof,
            vec![
                LiveSessionV1 {
                    video_id: "partial-up".to_owned(),
                    ..session("UPCOMING")
                },
                LiveSessionV1 {
                    video_id: "partial-live".to_owned(),
                    ..partial_live
                },
            ],
        )
        .await;
    holodex
        .fixture
        .execute(
            "INSERT INTO youtube_live_absence_slots
                 (observation_id, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage)
             VALUES (1900, $1, decode(repeat('a', 64), 'hex'), $1, $2, decode(repeat('b', 64), 'hex'),
                 jsonb_build_object('requested_channel_ids', jsonb_build_array($3::text),
                     'filters', jsonb_build_object('statuses', jsonb_build_array('UPCOMING', 'LIVE'))))",
            &[&evidence.scheduled_for, &evidence.received_at, &CHANNEL],
        )
        .await;
    let (want, decision) = holodex.fully_loaded(&evidence, &PARTIAL_IDS).await;
    let before = toast_ids(&holodex.fixture).await;
    assert_ne!(before, NONE);
    holodex.consume(&[ObservationKind::LiveSnapshot]).await;
    assert_eq!(holodex.state(&PARTIAL_IDS).await, want);
    assert_eq!(toast_ids(&holodex.fixture).await, before);
    assert_eq!(holodex.fixture.count("youtube_live_absence_slots").await, 1);
    for application in &decision.applications {
        let stored = holodex
            .stored_decision(evidence.observation_id, &application.key)
            .await;
        assert_eq!(stored, application.outcome.label(), "{}", application.key);
    }
}

struct Delayed {
    holodex: Holodex,
    channel: LeaseProof,
    complete_id: i64,
}

async fn consecutive_slots(fixture: &Fixture) -> i16 {
    fixture
        .scalar(
            "SELECT consecutive_absence_slots FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'",
            &[],
        )
        .await
}

pub async fn finalize_roster_count(fixture: &Fixture, proof: &LeaseProof) {
    let updated = fixture
        .execute(
            "UPDATE youtube_collection_job_leases AS job
             SET membership_target_count = (
                 SELECT count(*)
                 FROM youtube_collection_targets AS target
                 JOIN youtube_collection_projection_generations AS projection
                   ON projection.generation = target.projection_generation
                 WHERE target.projection_generation = job.projection_generation
                   AND target.observation_kind = ANY(job.membership_kinds)
                   AND target.enabled
                   AND projection.status = 'CURRENT' AND projection.valid_until > NOW()
                   AND (NOT job.membership_exact_subject OR target.subject_key = job.subject_key)
             )
             WHERE job.job_key = $1",
            &[&proof.job_key],
        )
        .await;
    assert_eq!(updated, 1);
}

impl Delayed {
    async fn new(grace: Duration) -> Self {
        let holodex = Holodex::new(grace).await;
        let fixture = &holodex.fixture;
        let channel = fixture
            .seed_additional_lease(
                &holodex.proof,
                (ObservationKind::LiveSnapshot, CHANNEL),
                "youtubejs_channel_live",
            )
            .await;
        let video = fixture
            .seed_additional_lease(
                &channel,
                (ObservationKind::VideoLiveCheck, VIDEO),
                "youtubejs_video_live",
            )
            .await;
        let video = fixture
            .advance_lease_to(&video, back(video.scheduled_for, MINUTE))
            .await;
        finalize_roster_count(fixture, &holodex.proof).await;
        let complete_id = promote(&holodex, &channel, &video).await;
        Self {
            holodex,
            channel,
            complete_id,
        }
    }
}

async fn seed_promotion(holodex: &Holodex, base: SystemTime) {
    let fixture = &holodex.fixture;
    fixture
        .execute(
            "UPDATE observation_contract_generations
             SET current_schema_version = $1, current_generation = $2
             WHERE provider = 'youtubejs' AND observation_kind = 'video_live_check'",
            &[
                &VIDEO_LIFECYCLE_SCHEMA_VERSION,
                &VIDEO_LIFECYCLE_CONTRACT_GENERATION,
            ],
        )
        .await;
    holodex.seed_partials(base).await;
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, lifecycle_origin)
             VALUES ($1, $2, 'UPCOMING', 'metadata', $3, 'metadata_only')",
            &[&VIDEO, &CHANNEL, &base],
        )
        .await;
}

async fn promote(holodex: &Holodex, channel: &LeaseProof, video: &LeaseProof) -> i64 {
    let fixture = &holodex.fixture;
    seed_promotion(holodex, system_time(channel.scheduled_for) - HOUR).await;
    let complete_id = fixture
        .consume(&holodex.consumer, &snapshot(channel, Vec::new()))
        .await;
    let metadata = promotion(fixture).await;
    let observed = confirm_live(holodex, video).await;
    assert_eq!(
        (metadata.as_str(), observed.as_str()),
        ("UPCOMING|0|metadata_only|1", "LIVE|0|observed|1")
    );
    complete_id
}

async fn confirm_live(holodex: &Holodex, video: &LeaseProof) -> String {
    holodex
        .fixture
        .publish(&video_check(video, &live_check(VideoAvailability::Public)))
        .await;
    holodex.consume(&LIVE_KINDS).await;
    promotion(&holodex.fixture).await
}

async fn promotion(fixture: &Fixture) -> String {
    fixture
        .scalar(
            "SELECT concat_ws('|', session.status, COALESCE(head.consecutive_absence_slots, 0), session.lifecycle_origin,
                    (SELECT count(*) FROM youtube_live_absence_slots))
             FROM youtube_live_sessions AS session
             LEFT JOIN youtube_live_reconciliation_heads AS head USING (video_id)
             WHERE session.video_id = 'vid-a'",
            &[],
        )
        .await
}

const REPLAY_IDS: [&str; 4] = [VIDEO, "partial-up", "partial-live", "partial-meta"];

fn companion(base: SystemTime) -> LiveSessionV1 {
    LiveSessionV1 {
        video_id: "partial-live".to_owned(),
        ..started(
            "LIVE",
            hololive_youtube_canonical::model::timestamp(base).expect("base"),
        )
    }
}

async fn replay_current_slot(delayed: &Delayed, evidence: &Evidence) -> Vec<i64> {
    let holodex = &delayed.holodex;
    let (want, _) = holodex.fully_loaded(evidence, &REPLAY_IDS).await;
    let before = external_toast(&holodex.fixture).await;
    holodex.consume(&[ObservationKind::LiveSnapshot]).await;
    let got = holodex.state(&REPLAY_IDS).await;
    assert_eq!(
        got, want,
        "current-slot replay must match the fully loaded oracle"
    );
    let session = &got.sessions[VIDEO];
    assert_eq!(
        (
            session.clock.consecutive_absence_slots,
            session.first_absence_scheduled_for,
            session.last_absence_observation_id,
            session.clock.end_candidate_observation_id
        ),
        (1, Some(evidence.scheduled_for), delayed.complete_id, None)
    );
    assert_storage_kept(&holodex.fixture, &before).await;
    before
}

async fn external_toast(fixture: &Fixture) -> Vec<i64> {
    let ids = toast_ids(fixture).await;
    assert_ne!(ids, NONE, "fixture must use external TOAST storage");
    ids
}

async fn assert_storage_kept(fixture: &Fixture, before: &[i64]) {
    let after = (
        toast_ids(fixture).await,
        fixture.count("youtube_live_absence_slots").await,
    );
    assert_eq!(
        after,
        (before.to_vec(), 1),
        "unchanged history must keep its TOAST value"
    );
}

async fn assert_absence_end(holodex: &Holodex, (at, last_id): (SystemTime, i64), grace: Duration) {
    let state = holodex.state(&[VIDEO]).await;
    let session = &state.sessions[VIDEO];
    assert_eq!(
        (
            session.first_absence_scheduled_for,
            session.second_absence_scheduled_for
        ),
        (Some(at), Some(at + 2 * MINUTE))
    );
    let outcome = (
        session.status,
        session.end_reason,
        session.clock.end_candidate_observation_id,
        session.clock.end_candidate_kind,
        session.clock.next_end_check_at.is_some(),
        state.pending_ends.len(),
    );
    let want = if grace.is_zero() {
        (
            LiveStatus::Ended,
            Some(EndReason::ScopedAbsence),
            None,
            None,
            false,
            0,
        )
    } else {
        (
            LiveStatus::Live,
            None,
            Some(last_id),
            Some(EndEvidenceKind::ScopedAbsence),
            true,
            outcome.5,
        )
    };
    assert_eq!(outcome, want);
}

async fn partial_current_slot(grace: Duration) {
    let delayed = Delayed::new(grace).await;
    let holodex = &delayed.holodex;
    let at = system_time(delayed.channel.scheduled_for);
    let evidence = holodex
        .publish_partial(&holodex.proof, vec![companion(at - HOUR)])
        .await;
    let before = replay_current_slot(&delayed, &evidence).await;
    partial_cannot_add_slot(holodex, at, &before).await;
    complete_absence_ends(&delayed, at, grace).await;
}

async fn complete_absence_ends(delayed: &Delayed, at: SystemTime, grace: Duration) {
    let holodex = &delayed.holodex;
    let channel = holodex
        .fixture
        .advance_lease(&delayed.channel, 2 * MINUTE)
        .await;
    let last_id = holodex
        .fixture
        .consume(&holodex.consumer, &snapshot(&channel, Vec::new()))
        .await;
    let slots = (
        consecutive_slots(&holodex.fixture).await,
        holodex.fixture.count("youtube_live_absence_slots").await,
    );
    assert_eq!(slots, (2, 2));
    assert_absence_end(holodex, (at, last_id), grace).await;
}

async fn partial_cannot_add_slot(holodex: &Holodex, at: SystemTime, before: &[i64]) {
    let next = holodex.fixture.advance_lease(&holodex.proof, MINUTE).await;
    holodex
        .publish_partial(&next, vec![companion(at - HOUR)])
        .await;
    holodex.consume(&[ObservationKind::LiveSnapshot]).await;
    assert_eq!(
        consecutive_slots(&holodex.fixture).await,
        1,
        "PARTIAL cannot supply a new slot"
    );
    assert_storage_kept(&holodex.fixture, before).await;
}

#[tokio::test]
async fn partial_current_slot_replays_after_delayed_video_check() {
    for grace in [Duration::ZERO, HOUR] {
        Box::pin(partial_current_slot(grace)).await;
    }
}
