use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{Completeness, Continuity};

use super::super::{EndEvidenceKind, FactStatus, PendingEnd, State, reduce};
use super::{
    Grade, VIDEO, apply, at, complete, end_a, fact, hours, late_live_a, live_a, minutes, run,
    snapshot, step, stored, upcoming_a, with_session,
};
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::Outcome;

#[test]
fn an_unconfirmed_live_fact_keeps_the_upcoming_state() {
    let upcoming = upcoming_a();
    let (_, state) = step(&State::default(), &upcoming, Duration::ZERO);
    let when = upcoming.effective_at + minutes(1);
    let mut unconfirmed = fact(FactStatus::Live);
    unconfirmed.live_start_confirmed = false;
    unconfirmed.title = "updated waiting room".to_owned();
    unconfirmed.started_at = Some(upcoming.effective_at + Duration::from_secs(30));
    let decision = reduce(
        state,
        &complete(2, when, vec![unconfirmed]),
        Duration::ZERO,
        when,
    )
    .expect("reduce");
    let session = &decision.sessions[0];
    assert_eq!(session.status, LiveStatus::Upcoming);
    assert_eq!(
        (
            session.title.as_str(),
            session.last_seen_at,
            session.present
        ),
        ("updated waiting room", when, true)
    );
    assert_eq!(
        (session.started_at, session.live_first_seen_at),
        (None, None)
    );
    assert_eq!(
        (
            session.clock.last_live_positive_at,
            session.clock.last_live_positive_seen_at
        ),
        (None, None)
    );
    assert_eq!(
        session.clock.last_upcoming_positive_at,
        Some(upcoming.effective_at)
    );
    let outcomes: Vec<Outcome> = decision
        .applications
        .iter()
        .map(|application| application.outcome)
        .collect();
    assert_eq!(outcomes, [Outcome::LiveStartUnconfirmed]);
}

#[test]
fn unconfirmed_and_confirmed_live_converge_by_evidence_time() {
    let first = at("2026-08-29T09:14:00Z");
    let second = first + minutes(1);
    let mut waiting = fact(FactStatus::Live);
    waiting.live_start_confirmed = false;
    let unconfirmed = complete(1, first, vec![waiting]);
    let confirmed = complete(2, second, vec![fact(FactStatus::Live)]);
    for order in [
        [unconfirmed.clone(), confirmed.clone()],
        [confirmed, unconfirmed],
    ] {
        let session = run(&order, Duration::ZERO);
        assert_eq!(session.status, LiveStatus::Live);
        assert_eq!(
            (session.started_at, session.clock.last_live_positive_at),
            (Some(second), Some(second))
        );
    }
}

#[test]
fn an_unconfirmed_live_fact_clears_an_end_candidate_without_changing_the_start() {
    let started = at("2026-08-29T08:00:00Z");
    let end_at = started + hours(1);
    let next_check = end_at + hours(1);
    let mut existing = stored(LiveStatus::Live, started);
    existing.started_at = Some(started);
    existing.live_first_seen_at = Some(started);
    existing.clock.last_live_positive_at = Some(started);
    existing.clock.last_live_positive_seen_at = Some(started);
    existing.clock.last_end_evidence_at = Some(end_at);
    existing.clock.end_candidate_kind = Some(EndEvidenceKind::ScopedAbsence);
    existing.clock.end_candidate_observation_id = Some(41);
    existing.clock.next_end_check_at = Some(next_check);
    let mut state = with_session(existing);
    state.pending_ends.insert(
        VIDEO.to_owned(),
        PendingEnd {
            kind: EndEvidenceKind::ScopedAbsence,
            video_id: VIDEO.to_owned(),
            channel_id: String::new(),
            observation_id: 41,
            effective_at: end_at,
            received_at: end_at,
            scheduled_for: end_at,
            ended_at: None,
            negative_eligible: false,
            scope_covers: false,
        },
    );
    let mut waiting = fact(FactStatus::Live);
    waiting.live_start_confirmed = false;
    let when = next_check + minutes(1);
    let decision =
        reduce(state, &complete(42, when, vec![waiting]), hours(1), when).expect("reduce");
    let session = &decision.sessions[0];
    assert_eq!(
        (session.status, session.started_at),
        (LiveStatus::Live, Some(started))
    );
    assert_eq!(session.clock.last_live_positive_at, Some(started));
    assert_eq!(session.clock.end_candidate_kind, None);
    assert_eq!(decision.pending_ends.len(), 0);
}

#[test]
fn an_unconfirmed_live_fact_does_not_reopen_an_ended_session() {
    let mut unconfirmed = late_live_a();
    unconfirmed.sessions[0].live_start_confirmed = false;
    let session = run(
        &[upcoming_a(), live_a(), end_a(), unconfirmed],
        Duration::ZERO,
    );
    assert_eq!(session.status, LiveStatus::Ended);
}

#[test]
fn unconfirmed_or_upcoming_metadata_does_not_refresh_retained_live_provenance() {
    let positive = live_a();
    let (_, state) = step(&State::default(), &positive, Duration::ZERO);
    for status in [FactStatus::Live, FactStatus::Upcoming] {
        let mut incoming = live_a();
        incoming.observation_id += 1;
        incoming.effective_at = positive.effective_at + minutes(1);
        incoming.received_at = incoming.effective_at;
        incoming.scheduled_for = incoming.effective_at;
        incoming.sessions[0].live_start_confirmed = false;
        incoming.sessions[0].title = "new metadata".to_owned();
        incoming.sessions[0].status = status;
        let decision = reduce(
            state.clone(),
            &incoming,
            Duration::ZERO,
            incoming.received_at,
        )
        .expect("reduce");
        assert_eq!(decision.sessions.len(), 1);
        let session = &decision.sessions[0];
        assert_eq!(
            (session.status, session.status_observed_at),
            (LiveStatus::Live, Some(positive.effective_at))
        );
    }
}

#[test]
fn a_partial_snapshot_keeps_a_restricted_session_while_applying_known_transitions() {
    let when = at("2026-09-11T03:00:00Z");
    let mut restricted = fact(FactStatus::Live);
    restricted.video_id = "restricted-video".to_owned();
    let mut ending = fact(FactStatus::Live);
    ending.video_id = "ending-video".to_owned();
    let mut starting = fact(FactStatus::Upcoming);
    starting.video_id = "starting-video".to_owned();
    starting.scheduled_at = Some(when + hours(1));
    let initial = snapshot(
        1,
        when,
        Grade(Completeness::Complete, Continuity::NotApplicable),
        vec![restricted, ending.clone(), starting.clone()],
    );
    ending.status = FactStatus::Ended;
    ending.live_start_confirmed = false;
    starting.status = FactStatus::Live;
    starting.live_start_confirmed = true;
    let partial = snapshot(
        2,
        when + hours(1),
        Grade(Completeness::Partial, Continuity::NotApplicable),
        vec![ending, starting],
    );
    let (_, state) = step(&State::default(), &initial, Duration::ZERO);
    let (decision, state) = step(&state, &partial, Duration::ZERO);
    let state = apply(&state, &decision);
    assert_eq!(state.sessions["starting-video"].status, LiveStatus::Live);
    assert_eq!(state.sessions["ending-video"].status, LiveStatus::Ended);
    let retained = &state.sessions["restricted-video"];
    assert_eq!(
        (retained.status, retained.last_seen_at),
        (LiveStatus::Live, when)
    );
    assert_eq!(retained.clock.consecutive_absence_slots, 0);
}
