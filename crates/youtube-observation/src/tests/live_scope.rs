use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement, ToSql};
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, GlobalChannelCoverageV1, LiveFiltersV1, ObservationKind,
};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{
    Decision, Evidence, FactStatus, LifecycleOrigin, PendingEnd, SessionFact, SessionState, State,
    reduce,
};

use super::super::consumer::live::absence::{load_for_positive, load_slots};
use super::super::consumer::live::persist_decision;
use super::super::consumer::live::state::{
    load, load_heads, load_ignored, load_pending, load_sessions,
};
use super::support::{Fixture, at};

pub const SCOPE: &str = "UC_SCOPE";
const HOUR: Duration = Duration::from_hours(1);
const MINUTE: Duration = Duration::from_secs(60);
const NEW_UPCOMING: &str = "new-up";
const ENDED_LATE: [&str; 3] = ["end-1", "end-7", "end-40"];

pub async fn load_unscoped(querier: &impl Querier, ids: &[String]) -> State {
    let mut state = load_sessions(querier, &[], ids)
        .await
        .expect("unscoped sessions");
    load_heads(querier, &mut state, ids)
        .await
        .expect("unscoped heads");
    load_ignored(querier, &mut state, ids)
        .await
        .expect("unscoped ignored absences");
    for session in state
        .sessions
        .values_mut()
        .filter(|session| !session.head_present)
    {
        session.ignored_absences = Some(Vec::new());
    }
    load_pending(querier, &mut state, ids)
        .await
        .expect("unscoped pending ends");
    state
}

const SEED: [&str; 8] = [
    "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, started_at, ended_at,
         last_seen_at, live_first_seen_at, lifecycle_origin, status_observed_at)
     VALUES
       ('up-1', $2, 'UPCOMING', 'u', $1::timestamptz + interval '3 hours', NULL, NULL, $1, NULL, 'observed', $1),
       ('live-1', $2, 'LIVE', 'l1', $1, $1, NULL, $1, $1, 'observed', $1),
       ('live-2', $2, 'LIVE', 'l2', $1, $1, NULL, $1, $1, 'observed', $1),
       ('meta-1', $2, 'UPCOMING', 'm', $1::timestamptz + interval '5 hours', NULL, NULL, $1, NULL, 'metadata_only', NULL),
       ('legacy-1', $2, 'UPCOMING', 'g', $1::timestamptz + interval '5 hours', NULL, NULL, $1, NULL, 'legacy_unknown', NULL),
       ('end-due', $2, 'ENDED', 'd', $1, $1, $1, $1, $1, 'observed', $1),
       ('end-fut', $2, 'ENDED', 'f', $1, $1, $1, $1, $1, 'observed', $1),
       ('oth-1', 'UC_OTHER', 'LIVE', 'o', $1, $1, NULL, $1, $1, 'observed', $1)",
    "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, started_at, ended_at, last_seen_at,
         live_first_seen_at, lifecycle_origin, status_observed_at)
     SELECT 'end-' || g, $2, 'ENDED', 't', $1::timestamptz - g * interval '1 day',
            $1::timestamptz - g * interval '1 day' + interval '1 hour', $1::timestamptz - g * interval '1 day',
            $1::timestamptz - g * interval '1 day', 'observed', $1::timestamptz - g * interval '1 day'
     FROM generate_series(1, 40) AS g",
    "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at,
         last_live_positive_at, last_live_positive_seen_at, ended_at, end_reason, ignored_absence_scheduled_for)
     SELECT 'end-' || g, 'ENDED', $1::timestamptz - g * interval '1 day', $1::timestamptz - g * interval '1 day',
            $1::timestamptz - g * interval '1 day', $1::timestamptz - g * interval '1 day',
            $1::timestamptz - g * interval '1 day' + interval '1 hour', 'EXPLICIT_END',
            ARRAY(SELECT $1::timestamptz - g * interval '1 day' - s * interval '1 minute' FROM generate_series(1, 1000) AS s)
     FROM generate_series(1, 40) AS g, (SELECT $2::text) AS unused",
    "INSERT INTO youtube_live_pending_ends (video_id, channel_id, kind, observation_id, effective_at, received_at,
         scheduled_for, ended_at, negative_eligible, scope_covers)
     VALUES ('end-1', $2, 'EXPLICIT_END', 800, $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
             $1::timestamptz - interval '1 hour', NULL, true, true),
            ('end-due', $2, 'EXPLICIT_END', 900, $1, $1, $1, NULL, true, true),
            ('end-fut', $2, 'EXPLICIT_END', 901, $1, $1, $1, NULL, true, true),
            ('end-7', $2, 'EXPLICIT_END', 902, $1::timestamptz - interval '2 hours', $1::timestamptz - interval '2 hours',
             $1::timestamptz - interval '2 hours', NULL, true, true),
            ('end-3', $2, 'EXPLICIT_END', 903, $1::timestamptz - interval '3 hours', $1::timestamptz - interval '3 hours',
             $1::timestamptz - interval '3 hours', NULL, true, true),
            ('head-1', $2, 'EXPLICIT_END', 904, $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
             $1::timestamptz - interval '1 hour', NULL, true, true),
            ('orphan-1', $2, 'EXPLICIT_END', 905, $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
             $1::timestamptz - interval '1 hour', NULL, true, true)",
    "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at,
         last_live_positive_at, last_live_positive_seen_at, ended_at, end_reason, ignored_absence_scheduled_for)
     SELECT 'head-1', 'ENDED', $1::timestamptz - interval '3 hours', $1::timestamptz - interval '3 hours',
            $1::timestamptz - interval '3 hours', $1::timestamptz - interval '3 hours', $1::timestamptz - interval '2 hours',
            'EXPLICIT_END', ARRAY[$1::timestamptz - interval '4 hours']
     FROM (SELECT $2::text) AS unused",
    "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at,
         last_live_positive_at, last_live_positive_seen_at, end_candidate_kind, end_candidate_observation_id, next_end_check_at,
         consecutive_absence_slots, first_absence_scheduled_for, last_absence_scheduled_for, last_absence_observation_id,
         ignored_absence_scheduled_for)
     SELECT video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at, last_live_positive_at,
            last_live_positive_seen_at, end_candidate_kind, end_candidate_observation_id, next_end_check_at,
            consecutive_absence_slots, first_absence_scheduled_for, last_absence_scheduled_for, last_absence_observation_id,
            ignored_absence_scheduled_for
     FROM (VALUES
       ('up-1', 'UPCOMING', $1, $1, NULL::timestamptz, NULL::timestamptz, NULL, NULL::bigint, NULL::timestamptz, 0, NULL::timestamptz,
           NULL::timestamptz, 0, ARRAY[$1::timestamptz - interval '10 minutes', $1::timestamptz - interval '20 minutes']),
       ('live-1', 'LIVE', $1, $1, $1, $1, NULL, NULL, NULL, 0, NULL, NULL, 0, '{}'),
       ('live-2', 'LIVE', $1, $1, $1, $1, NULL, NULL, NULL, 1, $1::timestamptz + interval '30 minutes',
           $1::timestamptz + interval '30 minutes', 777, '{}'),
       ('end-due', 'LIVE', $1, $1, $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
           'EXPLICIT_END', 900, $1::timestamptz + interval '1 hour', 0, NULL, NULL, 0,
           ARRAY[$1::timestamptz - interval '3 hours']),
       ('end-fut', 'LIVE', $1, $1, $1::timestamptz - interval '1 hour', $1::timestamptz - interval '1 hour',
           'EXPLICIT_END', 901, $1::timestamptz + interval '100 days', 0, NULL, NULL, 0, '{}'),
       ('oth-1', 'LIVE', $1, $1, $1, $1, NULL, NULL, NULL, 0, NULL, NULL, 0, '{}')
     ) AS head (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at, last_live_positive_at,
            last_live_positive_seen_at, end_candidate_kind, end_candidate_observation_id, next_end_check_at,
            consecutive_absence_slots, first_absence_scheduled_for, last_absence_scheduled_for, last_absence_observation_id,
            ignored_absence_scheduled_for), (SELECT $2::text) AS unused",
    "INSERT INTO youtube_live_reconciliation_heads (video_id, status, ignored_absence_scheduled_for)
     SELECT video_id, 'UPCOMING', ARRAY[$1::timestamptz - interval '10 minutes']
     FROM unnest(ARRAY['meta-1', 'legacy-1']) AS video_id, (SELECT $2::text) AS unused",
    "INSERT INTO youtube_live_absence_slots (observation_id, scheduled_for, evidence_sha256, effective_at, received_at,
         scope_sha256, coverage)
     SELECT 700 + g, $1::timestamptz + g * interval '10 minutes', decode(repeat('a', 64), 'hex'),
            $1::timestamptz + g * interval '10 minutes', $1::timestamptz + g * interval '10 minutes',
            decode(repeat('b', 64), 'hex'),
            jsonb_build_object('requested_channel_ids', jsonb_build_array($2::text),
                'filters', jsonb_build_object('statuses', jsonb_build_array('ENDED', 'LIVE', 'UPCOMING')))
     FROM generate_series(1, 3) AS g",
];

pub async fn seed_scope(fixture: &Fixture, base: SystemTime) {
    for sql in SEED {
        fixture.execute(sql, &[&base, &SCOPE]).await;
    }
}

pub fn scope_base() -> SystemTime {
    system_time(at("2026-10-01T00:00:00Z"))
}

pub fn fact(video_id: &str, status: FactStatus) -> SessionFact {
    SessionFact {
        video_id: video_id.to_owned(),
        channel_id: SCOPE.to_owned(),
        status,
        live_start_confirmed: status == FactStatus::Live,
        ..SessionFact::default()
    }
}

pub fn scope_evidence(
    at: SystemTime,
    id: i64,
    completeness: Completeness,
    sessions: Vec<SessionFact>,
) -> Evidence {
    Evidence {
        kind: ObservationKind::LiveSnapshot,
        observation_id: id,
        observation_key: format!("scope-{id}"),
        evidence_sha256: format!("{id:064}"),
        scope_sha256: "ab".repeat(32),
        scheduled_for: at,
        effective_at: at,
        received_at: at,
        completeness,
        continuity: Continuity::NotApplicable,
        sessions,
        coverage: GlobalChannelCoverageV1 {
            requested_channel_ids: vec![SCOPE.to_owned()],
            group_key: SCOPE.to_owned(),
            filters: LiveFiltersV1 {
                statuses: ["ENDED", "LIVE", "UPCOMING"].map(str::to_owned).to_vec(),
            },
        },
    }
}

fn sort_decision(decision: &mut Decision) {
    decision
        .sessions
        .sort_by(|a, b| a.video_id.cmp(&b.video_id));
    decision
        .pending_ends
        .sort_by(|a, b| a.video_id.cmp(&b.video_id));
    decision
        .applications
        .sort_by(|a, b| (&a.key, a.outcome.into_str()).cmp(&(&b.key, b.outcome.into_str())));
}

pub fn assert_same_decision(
    full: &State,
    mut want: Decision,
    mut got: Decision,
    omitted: &BTreeSet<String>,
) {
    sort_decision(&mut want);
    sort_decision(&mut got);
    assert_eq!(want.applications, got.applications);
    assert_eq!(want.absence_slot, got.absence_slot);
    assert_same_sessions(&want.sessions, got.sessions, omitted);
    assert_same_pending(full, want.pending_ends, got.pending_ends);
}

fn assert_same_sessions(want: &[SessionState], got: Vec<SessionState>, omitted: &BTreeSet<String>) {
    assert_eq!(got.len(), want.len(), "dirty sessions differ");
    for (want, mut got) in want.iter().zip(got) {
        if omitted.contains(&got.video_id) {
            assert_eq!(
                got.ignored_absences, None,
                "{}: omitted history became loaded",
                got.video_id
            );
            got.ignored_absences.clone_from(&want.ignored_absences);
        }
        assert_eq!(&got, want, "dirty session {} differs", want.video_id);
    }
}

fn assert_same_pending(full: &State, want: Vec<PendingEnd>, got: Vec<PendingEnd>) {
    let mut pending: std::collections::BTreeMap<_, _> = want
        .into_iter()
        .map(|end| (end.video_id.clone(), end))
        .collect();
    for end in got {
        assert_eq!(
            pending.remove(&end.video_id).as_ref(),
            Some(&end),
            "pending {} differs",
            end.video_id
        );
    }
    for (video_id, end) in pending {
        assert_eq!(
            full.pending_ends.get(&video_id),
            Some(&end),
            "unloaded pending {video_id} was changed"
        );
    }
}

struct Scenario {
    name: &'static str,
    evidence: Evidence,
    payload_ended: &'static [&'static str],
    unloaded_ended: &'static [&'static str],
    frozen_pending: &'static [&'static str],
    loaded_pending: &'static [&'static str],
    omit_active_history: bool,
}

fn scenario(name: &'static str, evidence: Evidence) -> Scenario {
    Scenario {
        name,
        evidence,
        payload_ended: &[],
        unloaded_ended: &ENDED_LATE,
        frozen_pending: &[],
        loaded_pending: &[],
        omit_active_history: false,
    }
}

fn ended(video_id: &str, ended_at: SystemTime) -> SessionFact {
    SessionFact {
        ended_at: Some(ended_at),
        ..fact(video_id, FactStatus::Ended)
    }
}

fn started(video_id: &str, started_at: SystemTime) -> SessionFact {
    SessionFact {
        started_at: Some(started_at),
        ..fact(video_id, FactStatus::Live)
    }
}

fn complete_with_past_ended(at: SystemTime, ended_at: SystemTime) -> Evidence {
    scope_evidence(
        at,
        1001,
        Completeness::Complete,
        vec![
            ended("end-1", ended_at),
            ended("end-2", ended_at),
            fact("live-1", FactStatus::Live),
            fact("new-1", FactStatus::Upcoming),
            ended("head-1", ended_at),
            ended("orphan-1", ended_at),
        ],
    )
}

fn late_live(at: SystemTime, started_at: SystemTime) -> Evidence {
    scope_evidence(
        at,
        1002,
        Completeness::Partial,
        vec![
            fact("up-1", FactStatus::Upcoming),
            started("end-3", started_at),
            started("new-2", started_at),
        ],
    )
}

fn scenarios(base: SystemTime) -> Vec<Scenario> {
    let at = base + 2 * HOUR;
    let (ended_at, started_at) = (base - HOUR, base + 90 * MINUTE);
    let complete = complete_with_past_ended(at, ended_at);
    let late_live = late_live(at, started_at);
    let positives = vec![
        fact("up-1", FactStatus::Upcoming),
        fact("live-1", FactStatus::Live),
    ];
    vec![
        Scenario {
            payload_ended: &["end-1", "end-2"],
            unloaded_ended: &["end-3", "end-7", "end-40"],
            frozen_pending: &["end-1"],
            loaded_pending: &["head-1", "orphan-1"],
            ..scenario("youtubejs complete with past ended", complete)
        },
        Scenario {
            payload_ended: &["end-3"],
            frozen_pending: &["end-3"],
            ..scenario("holodex partial late live", late_live)
        },
        scenario(
            "complete empty",
            scope_evidence(at, 1003, Completeness::Complete, Vec::new()),
        ),
        Scenario {
            omit_active_history: true,
            ..scenario(
                "partial existing positives",
                scope_evidence(at, 1004, Completeness::Partial, positives),
            )
        },
        scenario(
            "partial new upcoming replays history",
            scope_evidence(
                at,
                1005,
                Completeness::Partial,
                vec![fact(NEW_UPCOMING, FactStatus::Upcoming)],
            ),
        ),
        scenario(
            "partial first live replays history",
            scope_evidence(
                at,
                1006,
                Completeness::Partial,
                vec![fact("up-1", FactStatus::Live)],
            ),
        ),
    ]
}

fn with_due(extra: &[&'static str]) -> Vec<&'static str> {
    ["end-due", "end-fut"]
        .into_iter()
        .chain(extra.iter().copied())
        .collect()
}

fn assert_scope_membership(narrowed: &State, full: &State, scenario: &Scenario) {
    let name = scenario.name;
    assert_pending_scope(narrowed, full, scenario);
    for video_id in with_due(scenario.payload_ended) {
        assert!(
            narrowed.sessions.contains_key(video_id),
            "{name}: {video_id} not loaded"
        );
    }
    for video_id in std::iter::once("oth-1").chain(scenario.unloaded_ended.iter().copied()) {
        assert!(
            !narrowed.sessions.contains_key(video_id),
            "{name}: {video_id} loaded"
        );
        assert!(
            !narrowed.pending_ends.contains_key(video_id),
            "{name}: pending {video_id} loaded"
        );
    }
}

fn assert_pending_scope(narrowed: &State, full: &State, scenario: &Scenario) {
    let name = scenario.name;
    for video_id in scenario.frozen_pending {
        assert!(
            full.pending_ends.contains_key(*video_id),
            "{name}: fixture lacks {video_id}"
        );
        assert!(
            !narrowed.pending_ends.contains_key(*video_id),
            "{name}: frozen {video_id} loaded"
        );
    }
    for video_id in with_due(scenario.loaded_pending) {
        assert_eq!(
            narrowed.pending_ends.get(video_id),
            full.pending_ends.get(video_id),
            "{name}: {video_id}"
        );
        assert!(
            narrowed.pending_ends.contains_key(video_id),
            "{name}: pending {video_id} missing"
        );
    }
}

fn metadata_without_positive(session: &SessionState) -> bool {
    session.present
        && matches!(
            session.lifecycle_origin,
            LifecycleOrigin::MetadataOnly | LifecycleOrigin::LegacyUnknown
        )
        && session.clock.last_upcoming_positive_at.is_none()
        && session.clock.last_live_positive_at.is_none()
}

fn omitted_histories(narrowed: &State, full: &State, scenario: &Scenario) -> BTreeSet<String> {
    let mut omitted = BTreeSet::new();
    for (video_id, session) in &narrowed.sessions {
        let irrelevant = session.status == LiveStatus::Ended
            || metadata_without_positive(session)
            || scenario.omit_active_history;
        if session.head_present && irrelevant {
            assert_eq!(
                session.ignored_absences, None,
                "{video_id}: irrelevant history loaded"
            );
            omitted.insert(video_id.clone());
            continue;
        }
        assert!(
            session.ignored_absences.is_some(),
            "{video_id}: active history not loaded"
        );
        assert_eq!(
            session.ignored_absences, full.sessions[video_id].ignored_absences,
            "{video_id}"
        );
    }
    assert_skipped_are_frozen(narrowed, full, scenario);
    omitted
}

fn assert_skipped_are_frozen(narrowed: &State, full: &State, scenario: &Scenario) {
    let payload = payload_ids(&scenario.evidence);
    for (video_id, session) in full
        .sessions
        .iter()
        .filter(|(id, _)| !narrowed.sessions.contains_key(*id))
    {
        assert!(!payload.contains(video_id));
        assert_eq!(
            session.status,
            LiveStatus::Ended,
            "non-ENDED session {video_id} was skipped"
        );
        assert_eq!(
            session.clock.next_end_check_at, None,
            "candidate session {video_id} was skipped"
        );
    }
}

pub fn payload_ids(evidence: &Evidence) -> Vec<String> {
    evidence
        .sessions
        .iter()
        .map(|fact| fact.video_id.clone())
        .collect()
}

async fn scoped_and_full(
    querier: &impl Querier,
    channel_ids: &[String],
    scenario: &Scenario,
) -> (State, State) {
    let evidence = &scenario.evidence;
    let payload = payload_ids(evidence);
    let mut narrowed = load(querier, &evidence.coverage.requested_channel_ids, &payload)
        .await
        .expect("scoped load");
    load_for_positive(querier, &mut narrowed, evidence)
        .await
        .expect("scoped absences");
    let ids: Vec<String> = channel_ids.iter().chain(&payload).cloned().collect();
    let mut full = load_unscoped(querier, &ids).await;
    if scenario.omit_active_history {
        load_slots(querier, &mut full, &[], None, evidence)
            .await
            .expect("current slot");
    } else {
        load_for_positive(querier, &mut full, evidence)
            .await
            .expect("full absences");
    }
    (narrowed, full)
}

async fn row_value<T: for<'a> hololive_db::postgres::FromSql<'a>>(
    querier: &impl Querier,
    sql: &'static str,
    params: &[&(dyn ToSql + Sync)],
) -> T {
    querier
        .query_one(&Statement::asset(sql), params)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .get(0)
}

async fn check_scenario(fixture: &Fixture, channel_ids: &[String], scenario: &Scenario) {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("scenario tx");
    let (narrowed, full) = scoped_and_full(&tx, channel_ids, scenario).await;
    assert_scope_membership(&narrowed, &full, scenario);
    let omitted = omitted_histories(&narrowed, &full, scenario);
    let evidence = &scenario.evidence;
    let want = reduce(full.clone(), evidence, HOUR, evidence.received_at).expect("full reduce");
    let mut got =
        reduce(narrowed.clone(), evidence, HOUR, evidence.received_at).expect("scoped reduce");
    assert_same_decision(&full, want, got.clone(), &omitted);
    persist_decision(&tx, &narrowed.sessions, &mut got)
        .await
        .expect("persist");
    assert_persisted(&tx, &full, scenario).await;
    tx.rollback().await.expect("rollback");
}

async fn assert_persisted(tx: &impl Querier, full: &State, scenario: &Scenario) {
    for video_id in scenario.frozen_pending {
        let stored: i64 = row_value(
            tx,
            "SELECT observation_id FROM youtube_live_pending_ends WHERE video_id = $1",
            &[video_id],
        )
        .await;
        assert_eq!(
            stored, full.pending_ends[*video_id].observation_id,
            "frozen {video_id} rewritten"
        );
    }
    let cleared: String = row_value(
        tx,
        "SELECT concat_ws('|', next_end_check_at IS NULL, ignored_absence_scheduled_for = '{}'::timestamptz[])
         FROM youtube_live_reconciliation_heads WHERE video_id = 'end-due'",
        &[],
    )
    .await;
    assert_eq!(cleared, "t|t", "{}", scenario.name);
}

#[tokio::test]
async fn state_load_skips_unmentioned_ended_sessions() {
    let fixture = Fixture::new().await;
    let base = scope_base();
    seed_scope(&fixture, base).await;
    let channel_ids: Vec<String> = fixture
        .scalar(
            "SELECT array_agg(video_id::text ORDER BY video_id) FROM youtube_live_sessions WHERE channel_id = $1",
            &[&SCOPE],
        )
        .await;
    for scenario in scenarios(base) {
        check_scenario(&fixture, &channel_ids, &scenario).await;
    }
}

const FIRST_POSITIVES: [(&str, FactStatus); 6] = [
    (NEW_UPCOMING, FactStatus::Upcoming),
    ("up-1", FactStatus::Live),
    ("meta-1", FactStatus::Live),
    ("legacy-1", FactStatus::Live),
    ("meta-1", FactStatus::Upcoming),
    ("legacy-1", FactStatus::Upcoming),
];

pub async fn replay_matches_full(
    querier: &impl Querier,
    state: &State,
    evidence: &Evidence,
) -> Decision {
    let ids: Vec<String> = state.sessions.keys().cloned().collect();
    let mut full = load_unscoped(querier, &ids).await;
    full.absence_slots.clone_from(&state.absence_slots);
    let omitted: BTreeSet<String> = state
        .sessions
        .iter()
        .filter(|(_, session)| session.ignored_absences.is_none())
        .map(|(video_id, _)| video_id.clone())
        .collect();
    let want = reduce(full.clone(), evidence, HOUR, evidence.received_at).expect("full reduce");
    let got = reduce(state.clone(), evidence, HOUR, evidence.received_at).expect("scoped reduce");
    assert_same_decision(&full, want, got.clone(), &omitted);
    got
}

fn first_positive_evidence(base: SystemTime, (video_id, status): (&str, FactStatus)) -> Evidence {
    let mut sessions = vec![SessionFact {
        live_start_confirmed: true,
        ..fact(video_id, status)
    }];
    if status == FactStatus::Upcoming && video_id != NEW_UPCOMING {
        sessions.push(fact(NEW_UPCOMING, FactStatus::Upcoming));
    }
    scope_evidence(base + 5 * MINUTE, 1100, Completeness::Partial, sessions)
}

fn assert_first_positive(session: &SessionState, status: FactStatus, base: SystemTime) {
    if status == FactStatus::Upcoming {
        let want = if session.video_id == NEW_UPCOMING {
            3
        } else {
            4
        };
        assert_eq!(
            session.ignored_absences.as_ref().map(Vec::len),
            Some(want),
            "{}",
            session.video_id
        );
        return;
    }
    assert_eq!(
        session.clock.consecutive_absence_slots, 2,
        "{}",
        session.video_id
    );
    assert_eq!(session.last_absence_observation_id, 703);
    assert_eq!(
        session.first_absence_scheduled_for,
        Some(base + 20 * MINUTE)
    );
    assert!(session.clock.end_candidate_observation_id.is_some());
}

async fn seed_ignored(tx: &impl Querier, video_id: &str, ignored: SystemTime) {
    tx.execute(
        &Statement::asset(
            "UPDATE youtube_live_reconciliation_heads SET ignored_absence_scheduled_for = ARRAY[$2::timestamptz]
             WHERE video_id = $1",
        ),
        &[&video_id, &ignored],
    )
    .await
    .expect("seed ignored");
}

async fn scoped_first_positive(
    tx: &impl Querier,
    base: SystemTime,
    case: (&str, FactStatus),
) -> (State, Evidence) {
    if case.1 == FactStatus::Live {
        seed_ignored(tx, case.0, base + 10 * MINUTE).await;
    }
    let evidence = first_positive_evidence(base, case);
    let mut state = load(tx, &[SCOPE.to_owned()], &payload_ids(&evidence))
        .await
        .expect("load");
    load_for_positive(tx, &mut state, &evidence)
        .await
        .expect("absences");
    (state, evidence)
}

async fn first_positive(fixture: &Fixture, base: SystemTime, case: (&str, FactStatus)) {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let (state, evidence) = scoped_first_positive(&tx, base, case).await;
    assert_eq!(state.absence_slots.len(), 3, "{case:?}");
    let got = replay_matches_full(&tx, &state, &evidence).await;
    let session = got
        .sessions
        .iter()
        .find(|session| session.video_id == case.0)
        .expect("dirty session");
    assert_first_positive(session, case.1, base);
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn partial_first_positive_replays_absences() {
    let fixture = Fixture::new().await;
    let base = scope_base();
    seed_scope(&fixture, base).await;
    for case in FIRST_POSITIVES {
        first_positive(&fixture, base, case).await;
    }
}

#[tokio::test]
async fn head_only_session_loads_history_like_go_empty_origin() {
    let fixture = Fixture::new().await;
    let base = scope_base();
    let history = vec![base - MINUTE];
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, last_seen_at, lifecycle_origin)
             VALUES ('meta-only', $2, 'UPCOMING', $1, 'metadata_only')",
            &[&base, &SCOPE],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status, ignored_absence_scheduled_for)
             SELECT video_id, 'UPCOMING', $1 FROM unnest(ARRAY['head-only', 'meta-only']) AS video_id",
            &[&history],
        )
        .await;
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let ids = ["head-only", "meta-only"].map(str::to_owned);
    let mut state = load(&lease, &[], &ids).await.expect("load");
    let head_only = &state.sessions["head-only"];
    assert_eq!(head_only.lifecycle_origin, LifecycleOrigin::MetadataOnly);
    assert!(!head_only.present && head_only.head_present);
    let mut evidence = scope_evidence(base, 1200, Completeness::Complete, Vec::new());
    evidence.continuity = Continuity::Contiguous;
    load_for_positive(&lease, &mut state, &evidence)
        .await
        .expect("absences");
    assert_eq!(state.sessions["head-only"].ignored_absences, Some(history));
    assert_eq!(state.sessions["meta-only"].ignored_absences, None);
}
