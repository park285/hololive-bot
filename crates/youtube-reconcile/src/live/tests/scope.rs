use std::assert_matches;
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{Completeness, Continuity};
use hololive_youtube_canonical::model::LiveStatus;

use super::super::{
    AbsenceSlot, Decision, EndEvidenceKind, Evidence, FactStatus, LifecycleOrigin, PendingEnd,
    ReduceError, SessionFact, SessionState, State, finalize_due, ignored_history_required, reduce,
};
use super::{
    CHANNEL, Grade, at, channel_coverage, complete, hours, minutes, pending_end, snapshot, sorted,
    stored, video_check, with_session,
};

const DUE: &str = "end-due";
const HEAD: &str = "head-1";

pub(super) fn base() -> SystemTime {
    at("2026-08-14T00:00:00Z")
}

pub(super) fn observed(video_id: &str, status: LiveStatus) -> SessionState {
    let mut session = stored(status, base());
    session.video_id = video_id.to_owned();
    session.head_present = true;
    session
}

pub(super) fn ended(video_id: &str, history: u64) -> SessionState {
    let mut session = observed(video_id, LiveStatus::Ended);
    session.started_at = Some(base() - hours(2));
    session.ended_at = Some(base() - hours(1));
    session.clock.last_live_positive_at = Some(base() - hours(2));
    session.clock.last_live_positive_seen_at = Some(base() - hours(2));
    session.clock.ended_at = session.ended_at;
    session.ignored_absences = Some(
        (0..history)
            .map(|index| base() - minutes(index + 3))
            .collect(),
    );
    session
}

fn live(video_id: &str) -> SessionState {
    let mut session = observed(video_id, LiveStatus::Live);
    session.started_at = Some(base());
    session.clock.last_live_positive_at = Some(base());
    session.clock.last_live_positive_seen_at = Some(base());
    session
}

fn insert(state: &mut State, session: SessionState) {
    state.sessions.insert(session.video_id.clone(), session);
}

fn add_active(state: &mut State) {
    let mut upcoming = observed("up-1", LiveStatus::Upcoming);
    upcoming.clock.last_upcoming_positive_at = Some(base() - hours(1));
    upcoming.clock.last_upcoming_positive_seen_at = Some(base() - hours(1));
    upcoming.ignored_absences = Some(vec![base() - hours(3), base() - hours(2)]);
    insert(state, upcoming);
    insert(state, live("live-1"));
    let mut counted = live("live-2");
    counted.clock.consecutive_absence_slots = 1;
    counted.first_absence_scheduled_for = Some(base() + minutes(30));
    counted.last_absence_scheduled_for = Some(base() + minutes(30));
    counted.last_absence_observation_id = 703;
    insert(state, counted);
}

fn add_ended(state: &mut State) {
    for (index, video_id) in ["end-1", "end-2", "end-3", "end-4", "end-5"]
        .into_iter()
        .enumerate()
    {
        insert(state, ended(video_id, 50 * (index as u64 + 1)));
    }
    for (video_id, observation_id, next) in [
        (DUE, 900, base() + hours(1)),
        ("end-fut", 901, base() + hours(2400)),
    ] {
        let mut session = ended(video_id, 40);
        session.clock.end_candidate_kind = Some(EndEvidenceKind::ExplicitEnd);
        session.clock.end_candidate_observation_id = Some(observation_id);
        session.clock.next_end_check_at = Some(next);
        insert(state, session);
        state.pending_ends.insert(
            video_id.to_owned(),
            pending_end(video_id, observation_id, base()),
        );
    }
    state.pending_ends.insert(
        "end-1".to_owned(),
        pending_end("end-1", 800, base() - hours(1)),
    );
}

fn full_state() -> State {
    let mut state = State::default();
    add_active(&mut state);
    add_ended(&mut state);
    for index in 0..3 {
        let when = base() + minutes(10 * (index + 1));
        state.absence_slots.push(AbsenceSlot {
            scheduled_for: when,
            observation_id: 701 + i64::try_from(index).expect("index"),
            evidence_sha256: String::new(),
            effective_at: when,
            received_at: when,
            scope_sha256: String::new(),
            coverage: channel_coverage(),
        });
    }
    state
}

fn narrow(full: &State, payload: &[&str], due_arm: bool) -> (State, BTreeSet<String>) {
    let mut narrowed = full.clone();
    let mut omitted = BTreeSet::new();
    for (video_id, session) in &full.sessions {
        if !session.present || session.status != LiveStatus::Ended {
            continue;
        }
        let armed = due_arm && session.clock.next_end_check_at.is_some();
        if !payload.contains(&video_id.as_str()) && !armed {
            narrowed.sessions.remove(video_id);
            narrowed.pending_ends.remove(video_id);
            continue;
        }
        if let Some(stored) = narrowed.sessions.get_mut(video_id) {
            stored.ignored_absences = None;
        }
        omitted.insert(video_id.clone());
        if session.clock.end_candidate_observation_id.is_none()
            && session.clock.next_end_check_at.is_none()
        {
            narrowed.pending_ends.remove(video_id);
        }
    }
    (narrowed, omitted)
}

pub(super) enum Run {
    Reduce(Box<Evidence>),
    Finalize,
}

impl Run {
    pub(super) fn evidence(evidence: Evidence) -> Self {
        Self::Reduce(Box::new(evidence))
    }

    pub(super) fn execute(&self, state: State, now: SystemTime) -> Result<Decision, ReduceError> {
        match self {
            Self::Reduce(evidence) => reduce(state, evidence, hours(1), now),
            Self::Finalize => Ok(finalize_due(state, now, hours(1))),
        }
    }
}

struct Scenario {
    payload: Vec<&'static str>,
    run: Run,
}

fn session_fact(video_id: &str, status: FactStatus) -> SessionFact {
    SessionFact {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        status,
        live_start_confirmed: status == FactStatus::Live,
        ..SessionFact::default()
    }
}

fn ended_fact(video_id: &str, verified: bool) -> SessionFact {
    SessionFact {
        ended_at: Some(base() - hours(1)),
        verified_terminal: verified,
        ..session_fact(video_id, FactStatus::Ended)
    }
}

fn started_fact(video_id: &str) -> SessionFact {
    SessionFact {
        started_at: Some(base() + minutes(90)),
        ..session_fact(video_id, FactStatus::Live)
    }
}

fn scenarios() -> Vec<Scenario> {
    let when = base() + hours(2);
    let youtubejs = complete(
        1001,
        when,
        vec![
            ended_fact("end-1", false),
            ended_fact("end-2", false),
            session_fact("live-1", FactStatus::Live),
            session_fact("new-1", FactStatus::Upcoming),
        ],
    );
    let holodex = snapshot(
        1002,
        when,
        Grade(Completeness::Partial, Continuity::NotApplicable),
        vec![
            session_fact("up-1", FactStatus::Upcoming),
            started_fact("end-3"),
            started_fact("new-2"),
        ],
    );
    let video = |id, item| Run::evidence(video_check(id, when, vec![item]));
    vec![
        scenario(
            &["end-1", "end-2", "live-1", "new-1"],
            Run::evidence(youtubejs),
        ),
        scenario(&["up-1", "end-3", "new-2"], Run::evidence(holodex)),
        scenario(&[], Run::evidence(complete(1003, when, Vec::new()))),
        scenario(
            &["live-1"],
            video(1004, session_fact("live-1", FactStatus::Live)),
        ),
        scenario(&[DUE], video(1005, ended_fact(DUE, true))),
        scenario(&[], Run::Finalize),
    ]
}

fn scenario(payload: &[&'static str], run: Run) -> Scenario {
    Scenario {
        payload: payload.to_vec(),
        run,
    }
}

fn assert_equivalent(
    full: &State,
    full_decision: Decision,
    narrowed_decision: Decision,
    omitted: &BTreeSet<String>,
) {
    let (full_decision, narrowed_decision) = (sorted(full_decision), sorted(narrowed_decision));
    assert_eq!(
        full_decision.sessions.len(),
        narrowed_decision.sessions.len()
    );
    for (want, got) in full_decision
        .sessions
        .iter()
        .zip(&narrowed_decision.sessions)
    {
        assert_same_session(want, got, omitted);
    }
    assert_eq!(full_decision.applications, narrowed_decision.applications);
    assert_eq!(full_decision.absence_slot, narrowed_decision.absence_slot);
    assert_same_pending(
        full,
        full_decision.pending_ends,
        &narrowed_decision.pending_ends,
    );
}

fn assert_same_session(want: &SessionState, got: &SessionState, omitted: &BTreeSet<String>) {
    let mut got = got.clone();
    if omitted.contains(&got.video_id) {
        assert_eq!(got.ignored_absences, None, "{}", got.video_id);
        got.ignored_absences.clone_from(&want.ignored_absences);
    }
    assert_eq!(*want, got);
}

fn assert_same_pending(full: &State, mut unloaded: Vec<PendingEnd>, narrowed: &[PendingEnd]) {
    for pending in narrowed {
        let position = unloaded
            .iter()
            .position(|item| item == pending)
            .expect("pending");
        unloaded.remove(position);
    }
    for pending in &unloaded {
        assert_eq!(full.pending_ends.get(&pending.video_id), Some(pending));
    }
}

fn assert_due_cleared(decision: &Decision) {
    let due = decision
        .sessions
        .iter()
        .find(|session| session.video_id == DUE)
        .expect("due session");
    assert_eq!(
        (due.clock.next_end_check_at, due.clock.end_candidate_kind),
        (None, None)
    );
}

fn check(scenario: &Scenario, now: SystemTime) {
    let full = full_state();
    let (narrowed, omitted) = narrow(&full, &scenario.payload, true);
    let full_decision = scenario.run.execute(full.clone(), now).expect("full");
    assert_due_cleared(&full_decision);
    let narrowed_decision = scenario.run.execute(narrowed, now).expect("narrowed");
    assert_equivalent(&full, full_decision, narrowed_decision, &omitted);
    if scenario.payload.contains(&DUE) {
        return;
    }
    let (control, _) = narrow(&full, &scenario.payload, false);
    let decision = scenario.run.execute(control, now).expect("control");
    assert!(
        decision
            .sessions
            .iter()
            .all(|session| session.video_id != DUE)
    );
}

#[test]
fn a_narrowed_live_state_reduces_like_the_full_state() {
    for scenario in scenarios() {
        check(&scenario, base() + hours(2));
    }
}

#[test]
fn ignored_absence_history_is_required_only_when_read() {
    let full = full_state();
    let evidence = complete(2001, base() + hours(2), Vec::new());
    for video_id in ["up-1", "live-1"] {
        let mut state = full.clone();
        if let Some(session) = state.sessions.get_mut(video_id) {
            session.ignored_absences = None;
        }
        let error =
            reduce(state, &evidence, hours(1), evidence.received_at).expect_err("unloaded history");
        assert_matches!(
            &error,
            ReduceError::IgnoredAbsencesNotLoaded { video_id: failed, observation_id: 2001, .. } if failed == video_id,
        );
    }
    let (narrowed, _) = narrow(&full, &[], true);
    assert!(reduce(narrowed, &evidence, hours(1), evidence.received_at).is_ok());
    assert_eq!(Duration::ZERO, Duration::from_secs(0));
}

#[derive(Clone, Copy, Debug)]
struct Head {
    origin: LifecycleOrigin,
    positive: Option<LiveStatus>,
    status: LiveStatus,
    present: bool,
}

impl Head {
    fn all() -> Vec<Self> {
        let origins = [
            LifecycleOrigin::MetadataOnly,
            LifecycleOrigin::Observed,
            LifecycleOrigin::LegacyUnknown,
        ];
        let positives = [None, Some(LiveStatus::Upcoming), Some(LiveStatus::Live)];
        let statuses = [LiveStatus::Upcoming, LiveStatus::Live, LiveStatus::Ended];
        origins
            .into_iter()
            .flat_map(|origin| positives.map(move |positive| (origin, positive)))
            .flat_map(|(origin, positive)| statuses.map(move |status| (origin, positive, status)))
            .flat_map(|(origin, positive, status)| {
                [true, false].map(move |present| Self {
                    origin,
                    positive,
                    status,
                    present,
                })
            })
            .collect()
    }

    fn session(self) -> SessionState {
        let mut session = observed(HEAD, self.status);
        session.lifecycle_origin = self.origin;
        session.present = self.present;
        session.ignored_absences = None;
        match self.positive {
            Some(LiveStatus::Upcoming) => session.clock.last_upcoming_positive_at = Some(base()),
            Some(LiveStatus::Live) => session.clock.last_live_positive_at = Some(base()),
            Some(LiveStatus::Ended) | None => {}
        }
        session
    }

    const fn required(self) -> [bool; 5] {
        match (self.status, self.origin, self.positive, self.present) {
            (LiveStatus::Ended, ..) => [false; 5],
            (_, LifecycleOrigin::Observed, ..) | (_, _, Some(_), _) | (.., false) => [true; 5],
            (LiveStatus::Upcoming, _, None, true) => [false, true, true, false, false],
            (LiveStatus::Live, _, None, true) => [false, false, true, false, false],
        }
    }
}

fn head_evidence() -> [Evidence; 5] {
    let unconfirmed = SessionFact {
        live_start_confirmed: false,
        ..session_fact(HEAD, FactStatus::Live)
    };
    [
        Vec::new(),
        vec![session_fact(HEAD, FactStatus::Upcoming)],
        vec![session_fact(HEAD, FactStatus::Live)],
        vec![unconfirmed],
        vec![session_fact(HEAD, FactStatus::Ended)],
    ]
    .map(|facts| complete(3001, base() + hours(2), facts))
}

fn head_cases() -> Vec<(Head, Evidence, bool)> {
    Head::all()
        .into_iter()
        .flat_map(|head| {
            head_evidence()
                .into_iter()
                .zip(head.required())
                .map(move |(evidence, required)| (head, evidence, required))
        })
        .collect()
}

#[test]
fn ignored_history_is_required_for_confirmed_head_only_and_promoted_sessions() {
    for (head, evidence, required) in head_cases() {
        let want: &[&str] = if required { &[HEAD] } else { &[] };
        assert_eq!(
            ignored_history_required(&with_session(head.session()), &evidence),
            want,
            "{head:?} {:?}",
            evidence.sessions
        );
    }
}

#[test]
fn ignored_history_is_not_required_without_a_head_or_when_already_loaded() {
    for (head, evidence, _) in head_cases() {
        let headless = SessionState {
            head_present: false,
            ..head.session()
        };
        let loaded = SessionState {
            ignored_absences: Some(Vec::new()),
            ..head.session()
        };
        for session in [headless, loaded] {
            assert_eq!(
                ignored_history_required(&with_session(session), &evidence),
                [""; 0]
            );
        }
    }
}

#[test]
fn required_ignored_history_is_all_that_reduce_reads() {
    for (head, evidence, _) in head_cases() {
        let mut state = with_session(head.session());
        state.absence_slots = full_state().absence_slots;
        for video_id in ignored_history_required(&state, &evidence) {
            let session = state.sessions.get_mut(&video_id).expect("required session");
            session.ignored_absences = Some(Vec::new());
        }
        let reduced = reduce(state, &evidence, hours(1), evidence.received_at);
        assert!(
            reduced.is_ok(),
            "{head:?} {:?} {reduced:?}",
            evidence.sessions
        );
    }
}

#[test]
fn required_ignored_history_lists_only_matching_sessions_in_id_order() {
    let mut state = full_state();
    for video_id in ["meta-1", "meta-2"] {
        let mut metadata = observed(video_id, LiveStatus::Upcoming);
        metadata.lifecycle_origin = LifecycleOrigin::MetadataOnly;
        insert(&mut state, metadata);
    }
    for session in state.sessions.values_mut() {
        session.ignored_absences = None;
    }
    let promoting = vec![session_fact("meta-2", FactStatus::Upcoming)];
    let evidence = complete(3002, base() + hours(2), promoting);
    assert_eq!(
        ignored_history_required(&state, &evidence),
        ["live-1", "live-2", "meta-2", "up-1"]
    );
}

#[test]
fn a_never_live_session_records_each_new_absence_slot_once() {
    let count = 2000_u64;
    let (_, created) = super::step(&State::default(), &super::upcoming_a(), hours(1));
    let mut session = created.sessions[super::VIDEO].clone();
    let start = super::upcoming_a().effective_at;
    let history: Vec<SystemTime> = (1..=count).map(|index| start + minutes(index)).collect();
    let mut state = State::default();
    for (index, when) in history.iter().enumerate() {
        state.absence_slots.push(AbsenceSlot {
            scheduled_for: *when,
            observation_id: i64::try_from(index).expect("index") + 2,
            evidence_sha256: String::new(),
            effective_at: *when,
            received_at: *when,
            scope_sha256: String::new(),
            coverage: channel_coverage(),
        });
    }
    session.ignored_absences = Some(history);
    state.sessions.insert(session.video_id.clone(), session);
    let evidence = complete(9999, start + minutes(count + 1), Vec::new());
    let decision = reduce(state, &evidence, hours(1), evidence.received_at).expect("reduce");
    let recorded = decision.sessions[0]
        .ignored_absences
        .as_ref()
        .expect("loaded");
    assert_eq!(recorded.len(), usize::try_from(count).expect("count") + 1);
    assert_eq!(recorded.last(), Some(&evidence.scheduled_for));
    assert_eq!(decision.sessions[0].clock.consecutive_absence_slots, 0);
}
