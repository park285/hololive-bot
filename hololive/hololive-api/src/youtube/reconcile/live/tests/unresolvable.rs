use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;

use super::super::{EndReason, FactStatus, LifecycleOrigin, State, reduce, unresolvable_trackable};
use super::{
    VIDEO, apply, at, complete, fact, hours, late_live_a, live_a, outcomes, step, stored,
    upcoming_a, video_check, with_session,
};
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::Outcome;

fn first_at() -> SystemTime {
    at("2026-08-14T02:10:00Z")
}

fn later_at() -> SystemTime {
    at("2026-08-14T03:10:00Z")
}

fn unresolvable(verified: bool) -> super::super::SessionFact {
    let mut item = fact(FactStatus::Unresolvable);
    item.verified_terminal = verified;
    item
}

fn tracked_live() -> State {
    let (_, state) = step(&State::default(), &live_a(), Duration::ZERO);
    let (tracked, state) = step(
        &state,
        &video_check(30, first_at(), vec![unresolvable(false)]),
        hours(1),
    );
    assert_eq!(outcomes(&tracked), [Outcome::UnresolvableTracked]);
    let session = &state.sessions[VIDEO];
    assert_eq!(
        (session.status, session.clock.unresolvable_since),
        (LiveStatus::Live, Some(first_at()))
    );
    state
}

#[test]
fn an_unresolvable_video_is_retained_until_verified_after_the_grace_period() {
    let state = tracked_live();
    for (item, when) in [
        (unresolvable(true), at("2026-08-14T02:20:00Z")),
        (unresolvable(false), later_at()),
    ] {
        let (retained, next) = step(&state, &video_check(31, when, vec![item]), hours(1));
        assert_eq!(outcomes(&retained), [Outcome::UnresolvableRetained]);
        let session = &next.sessions[VIDEO];
        assert_eq!(
            (session.status, session.clock.unresolvable_since),
            (LiveStatus::Live, Some(first_at()))
        );
    }
}

#[test]
fn a_verified_unresolvable_video_ends_after_the_grace_period() {
    let state = tracked_live();
    let (ended, _) = step(
        &state,
        &video_check(32, later_at(), vec![unresolvable(true)]),
        hours(1),
    );
    assert_eq!(outcomes(&ended), [Outcome::Ended]);
    let session = &ended.sessions[0];
    assert_eq!(
        (session.status, session.ended_at),
        (LiveStatus::Ended, Some(first_at()))
    );
    assert_eq!(session.end_reason, Some(EndReason::UnresolvableVideo));
    assert!(session.started_at.is_some() && session.clock.last_live_positive_at.is_some());
    assert_eq!(session.clock.next_end_check_at, None);
    assert!(ended.pending_ends.is_empty() && ended.absence_slot.is_none());
}

#[test]
fn a_newer_positive_clears_unresolvable_tracking_but_an_older_one_does_not() {
    let state = tracked_live();
    let (cleared, _) = step(&state, &late_live_a(), Duration::ZERO);
    assert_eq!(cleared.sessions[0].clock.unresolvable_since, None);
    let older_live = complete(41, at("2026-08-14T02:05:00Z"), vec![fact(FactStatus::Live)]);
    let mut waiting = fact(FactStatus::Live);
    waiting.live_start_confirmed = false;
    let older_unconfirmed = complete(42, at("2026-08-14T01:50:00Z"), vec![waiting]);
    for evidence in [older_live, older_unconfirmed] {
        let (_, next) = step(&state, &evidence, Duration::ZERO);
        let session = &next.sessions[VIDEO];
        assert_eq!(
            (session.status, session.clock.unresolvable_since),
            (LiveStatus::Live, Some(first_at()))
        );
    }
}

#[test]
fn an_upcoming_session_is_tracked_but_never_ended_by_unresolvable_facts() {
    let (_, state) = step(&State::default(), &upcoming_a(), Duration::ZERO);
    let (tracked, state) = step(
        &state,
        &video_check(33, first_at(), vec![unresolvable(false)]),
        Duration::ZERO,
    );
    assert_eq!(outcomes(&tracked), [Outcome::UnresolvableTracked]);
    let (retained, state) = step(
        &state,
        &video_check(34, later_at(), vec![unresolvable(true)]),
        Duration::ZERO,
    );
    assert_eq!(outcomes(&retained), [Outcome::UnresolvableRetained]);
    let session = &state.sessions[VIDEO];
    assert_eq!(
        (session.status, session.ended_at),
        (LiveStatus::Upcoming, None)
    );
    assert_eq!(session.clock.unresolvable_since, Some(first_at()));
    let later_upcoming = complete(
        35,
        at("2026-08-14T03:20:00Z"),
        vec![fact(FactStatus::Upcoming)],
    );
    let (cleared, _) = step(&state, &later_upcoming, Duration::ZERO);
    assert_eq!(cleared.sessions[0].clock.unresolvable_since, None);
}

#[test]
fn an_unresolvable_fact_at_or_before_the_last_positive_is_ignored() {
    let (_, state) = step(&State::default(), &live_a(), Duration::ZERO);
    for when in [at("2026-08-14T02:00:00Z"), at("2026-08-14T01:59:00Z")] {
        let (retained, next) = step(
            &state,
            &video_check(40, when, vec![unresolvable(false)]),
            Duration::ZERO,
        );
        assert_eq!(outcomes(&retained), [Outcome::NewerPositiveRetained]);
        assert_eq!(next.sessions[VIDEO].clock.unresolvable_since, None);
    }
}

#[test]
fn headless_metadata_only_upcoming_sessions_are_not_trackable() {
    let mut metadata = stored(LiveStatus::Upcoming, first_at());
    metadata.lifecycle_origin = LifecycleOrigin::MetadataOnly;
    assert!(!unresolvable_trackable(&metadata));
    let (ignored, _) = step(
        &with_session(metadata),
        &video_check(44, first_at(), vec![unresolvable(false)]),
        Duration::ZERO,
    );
    assert_eq!(outcomes(&ignored), [Outcome::UnresolvableIgnored]);
    assert_eq!(ignored.sessions.len(), 0);
}

#[test]
fn unresolvable_facts_are_ignored_outside_video_live_checks() {
    let (_, state) = step(&State::default(), &live_a(), Duration::ZERO);
    let evidence = complete(45, later_at(), vec![unresolvable(true)]);
    let decision = reduce(state, &evidence, Duration::ZERO, later_at()).expect("reduce");
    assert_eq!(decision.applications.len(), 0);
    assert_eq!(evidence.kind, ObservationKind::LiveSnapshot);
}

#[test]
fn a_video_live_check_end_uses_the_upstream_end_time_and_records_no_absence() {
    let ended_at = at("2026-08-14T02:30:00Z");
    let mut ended = fact(FactStatus::Ended);
    ended.ended_at = Some(ended_at);
    let (_, state) = step(&State::default(), &live_a(), Duration::ZERO);
    let (decision, _) = step(
        &state,
        &video_check(20, at("2026-08-14T03:00:00Z"), vec![ended]),
        Duration::ZERO,
    );
    let session = &decision.sessions[0];
    assert_eq!(
        (session.status, session.ended_at),
        (LiveStatus::Ended, Some(ended_at))
    );
    assert_eq!(session.end_reason, Some(EndReason::ExplicitEnd));
    assert_eq!(decision.absence_slot, None);
}

#[test]
fn a_video_live_check_without_facts_is_not_an_absence() {
    let (_, mut state) = step(&State::default(), &live_a(), Duration::ZERO);
    for (id, when) in [
        (30, at("2026-08-14T03:00:00Z")),
        (31, at("2026-08-14T04:00:00Z")),
    ] {
        let (decision, next) = step(&state, &video_check(id, when, Vec::new()), Duration::ZERO);
        assert_eq!(decision.absence_slot, None);
        state = next;
    }
    let session = &state.sessions[VIDEO];
    assert_eq!(
        (session.status, session.clock.consecutive_absence_slots),
        (LiveStatus::Live, 0)
    );
    assert_eq!(state.pending_ends.len(), 0);
}

#[test]
fn kinds_without_lifecycle_facts_are_rejected() {
    for kind in [
        ObservationKind::ChannelLiveCheck,
        ObservationKind::ChannelProfile,
    ] {
        let mut evidence = live_a();
        evidence.kind = kind;
        assert!(
            reduce(
                State::default(),
                &evidence,
                Duration::ZERO,
                evidence.received_at
            )
            .is_err()
        );
    }
}

#[test]
fn a_verified_terminal_end_waits_for_the_grace_period_after_a_lagged_positive() {
    let ended_at = at("2026-08-14T00:59:00Z");
    let check_at = at("2026-08-14T03:00:00Z");
    let mut ended = fact(FactStatus::Ended);
    ended.ended_at = Some(ended_at);
    ended.verified_terminal = true;
    let (_, state) = step(&State::default(), &upcoming_a(), Duration::ZERO);
    let evidence = video_check(20, check_at, vec![ended]);
    let blocked = reduce(state.clone(), &evidence, hours(3), check_at).expect("reduce");
    let held = apply(&state, &blocked);
    let session = &held.sessions[VIDEO];
    assert_eq!(
        (session.status, session.ended_at),
        (LiveStatus::Upcoming, None)
    );
    let decision = reduce(state, &evidence, hours(1), check_at).expect("reduce");
    let session = &decision.sessions[0];
    assert_eq!(
        (session.status, session.ended_at, session.started_at),
        (LiveStatus::Ended, Some(ended_at), None)
    );
    assert_eq!(decision.pending_ends.len(), 0);
}
