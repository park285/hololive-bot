use std::time::Duration;

use hololive_model::contracts::sourceobservation::{Completeness, Continuity, ObservationKind};
use hololive_youtube_canonical::model::LiveStatus;

use super::super::{EndEvidenceKind, EndReason, Evidence, FactStatus, ReduceError, State, reduce};
use super::{
    CHANNEL, Grade, at, cancel_a, complete, end_a, fact, first_absence, gap_absence, hours,
    late_live_a, live_a, minutes, partial_absence, reduce_all, run, same_time_live_a,
    second_absence, session_of, snapshot, stored, upcoming_a, with_session,
};

#[test]
fn upcoming_live_and_ended_follow_the_normal_path() {
    let session = run(&[upcoming_a(), live_a(), end_a()], Duration::ZERO);
    assert_eq!(session.status, LiveStatus::Ended);
    assert_eq!(session.end_reason, Some(EndReason::ExplicitEnd));
}

#[test]
fn a_sparse_live_positive_keeps_earlier_metadata() {
    let mut metadata = fact(FactStatus::Upcoming);
    metadata.title = "Minecraft live".to_owned();
    metadata.topic_id = "minecraft".to_owned();
    metadata.thumbnail_url = "https://i.ytimg.com/vi/vid-a/maxresdefault.jpg".to_owned();
    metadata.scheduled_at = Some(at("2026-08-14T03:00:00Z"));
    let first = complete(1, at("2026-08-14T01:00:00Z"), vec![metadata.clone()]);
    let second = complete(2, at("2026-08-14T02:00:00Z"), vec![fact(FactStatus::Live)]);
    let session = run(&[first.clone(), second.clone()], Duration::ZERO);
    assert_eq!(
        (
            session.title.as_str(),
            session.topic_id.as_str(),
            session.thumbnail_url.as_str()
        ),
        (
            metadata.title.as_str(),
            metadata.topic_id.as_str(),
            metadata.thumbnail_url.as_str()
        )
    );
    assert_eq!(session.schedule_observed_at, Some(first.effective_at));
    assert_eq!(session.status_observed_at, Some(second.effective_at));
    assert_eq!(session.started_at, Some(second.effective_at));
}

#[test]
fn an_older_positive_cannot_regress_schedule_metadata() {
    let observed = at("2026-10-03T03:00:00Z");
    let start = observed + hours(1);
    let mut existing = stored(LiveStatus::Upcoming, observed);
    existing.title = "Latest schedule title".to_owned();
    existing.title_observed_at = Some(observed);
    existing.scheduled_start_time = Some(start);
    existing.schedule_observed_at = Some(observed);
    existing.clock.last_upcoming_positive_at = Some(observed - minutes(2));
    let mut older = fact(FactStatus::Upcoming);
    older.title = "Older live snapshot title".to_owned();
    older.scheduled_at = Some(start + hours(1));
    let incoming = complete(2, observed - minutes(1), vec![older]);
    let got = reduce_all(&with_session(existing), &[incoming], Duration::ZERO);
    let session = session_of(&got);
    assert_eq!(session.title, "Latest schedule title");
    assert_eq!(
        (session.scheduled_start_time, session.title_observed_at),
        (Some(start), Some(observed))
    );
    assert_eq!(session.schedule_observed_at, Some(observed));
}

#[test]
fn partial_gapped_or_unknown_absences_cannot_end() {
    let timeout = snapshot(
        11,
        at("2026-08-14T03:00:00Z"),
        Grade(Completeness::Unknown, Continuity::Contiguous),
        Vec::new(),
    );
    for absence in [partial_absence(), gap_absence(), timeout] {
        assert_eq!(run(&[live_a(), absence], hours(1)).status, LiveStatus::Live);
    }
}

#[test]
fn scoped_absences_end_only_after_two_slots_and_the_grace_period() {
    let before_grace = run(
        &[live_a(), first_absence(), second_absence(Duration::ZERO)],
        hours(4),
    );
    assert_eq!(before_grace.status, LiveStatus::Live);
    assert_eq!(before_grace.clock.consecutive_absence_slots, 2);

    let mut late = first_absence();
    late.received_at += hours(1);
    let one_slot = run(&[live_a(), late], hours(1));
    assert_eq!(one_slot.status, LiveStatus::Live);
    assert_eq!(one_slot.clock.consecutive_absence_slots, 1);

    let ended = run(
        &[live_a(), first_absence(), second_absence(hours(1))],
        hours(1),
    );
    assert_eq!(ended.status, LiveStatus::Ended);
    assert_eq!(ended.end_reason, Some(EndReason::ScopedAbsence));
}

#[test]
fn explicit_end_and_cancel_end_without_absence_capability() {
    assert_eq!(
        run(&[live_a(), end_a()], Duration::ZERO).status,
        LiveStatus::Ended
    );
    let cancelled = run(&[upcoming_a(), cancel_a()], Duration::ZERO);
    assert_eq!(cancelled.status, LiveStatus::Ended);
    assert_eq!(cancelled.end_reason, Some(EndReason::CancelledBeforeLive));
}

#[test]
fn scoped_absence_never_counts_against_a_never_live_upcoming_session() {
    let upcoming = run(
        &[
            upcoming_a(),
            first_absence(),
            second_absence(Duration::ZERO),
        ],
        Duration::ZERO,
    );
    assert_eq!(upcoming.status, LiveStatus::Upcoming);
    assert_eq!(upcoming.clock.consecutive_absence_slots, 0);

    let mut live_only = first_absence();
    live_only.coverage.filters.statuses = vec!["LIVE".to_owned()];
    assert_eq!(
        run(&[upcoming_a(), live_only], Duration::ZERO)
            .clock
            .consecutive_absence_slots,
        0
    );

    let evidence = [
        upcoming_a(),
        first_absence(),
        second_absence(Duration::ZERO),
        live_a(),
    ];
    let live = run(&evidence, Duration::ZERO);
    assert_eq!(live.status, LiveStatus::Live);
    assert_eq!(live.clock.consecutive_absence_slots, 0);
}

#[test]
fn a_newer_or_same_time_positive_prevents_and_clears_an_end_candidate() {
    for positive in [late_live_a(), same_time_live_a()] {
        let session = run(&[live_a(), end_a(), positive], hours(4));
        assert_eq!(session.status, LiveStatus::Live);
        assert_eq!(session.clock.end_candidate_kind, None);
    }
    let candidate = run(&[live_a(), end_a()], hours(4));
    assert_eq!(
        candidate.clock.end_candidate_kind,
        Some(EndEvidenceKind::ExplicitEnd)
    );
    assert_eq!(
        candidate.clock.next_end_check_at,
        Some(at("2026-08-14T06:00:00Z"))
    );
}

#[test]
fn an_ended_session_never_returns_to_live() {
    assert_eq!(
        run(&[live_a(), end_a(), late_live_a()], Duration::ZERO).status,
        LiveStatus::Ended
    );
}

#[test]
fn the_collector_clock_cannot_shorten_the_grace_period() {
    let mut end = end_a();
    end.received_at = live_a().received_at + minutes(1);
    assert_eq!(run(&[live_a(), end], hours(4)).status, LiveStatus::Live);
}

fn permutations(items: &[Evidence]) -> Vec<Vec<Evidence>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut result = Vec::new();
    for index in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(index);
        for mut tail in permutations(&rest) {
            tail.insert(0, head.clone());
            result.push(tail);
        }
    }
    result
}

fn converged(state: &State) -> Vec<String> {
    state
        .sessions
        .values()
        .map(|session| {
            format!(
                "{}|{}|slots={}|cand={:?}|reason={:?}",
                session.video_id,
                session.status.into_str(),
                session.clock.consecutive_absence_slots,
                session.clock.end_candidate_kind,
                session.end_reason
            )
        })
        .collect()
}

fn assert_converges(evidence: &[Evidence], grace: Duration) {
    let orders = permutations(evidence);
    let expected = converged(&reduce_all(&State::default(), &orders[0], grace));
    for order in &orders {
        let ids: Vec<i64> = order
            .iter()
            .map(|evidence| evidence.observation_id)
            .collect();
        assert_eq!(
            converged(&reduce_all(&State::default(), order, grace)),
            expected,
            "{ids:?}"
        );
    }
}

#[test]
fn every_evidence_order_converges() {
    assert_converges(&[upcoming_a(), live_a()], Duration::ZERO);
    assert_converges(&[live_a(), end_a()], Duration::ZERO);
    assert_converges(&[upcoming_a(), cancel_a()], Duration::ZERO);
    assert_converges(&[live_a(), first_absence()], Duration::ZERO);
    assert_converges(&[live_a(), late_live_a()], Duration::ZERO);
    assert_converges(
        &[live_a(), first_absence(), second_absence(hours(1))],
        hours(1),
    );
}

#[test]
fn a_reused_schedule_never_reverts_a_newer_observation() {
    let reused_at = at("2026-11-06T01:00:00Z");
    let newer_at = reused_at + minutes(2);
    let original = reused_at + hours(10);
    let moved = original - hours(1);
    let mut existing = stored(LiveStatus::Upcoming, reused_at);
    existing.scheduled_start_time = Some(moved);
    existing.schedule_observed_at = Some(newer_at);
    existing.clock.last_upcoming_positive_at = Some(newer_at);
    let mut reused = fact(FactStatus::Upcoming);
    reused.scheduled_at = Some(original);
    reused.schedule_observed_at = Some(reused_at);
    let got = reduce_all(
        &with_session(existing),
        &[complete(2, newer_at + minutes(2), vec![reused])],
        Duration::ZERO,
    );
    let session = session_of(&got);
    assert_eq!(
        (session.scheduled_start_time, session.schedule_observed_at),
        (Some(moved), Some(newer_at))
    );
}

#[test]
fn a_reused_schedule_keeps_its_original_observation_time() {
    let stored_at = at("2026-11-06T01:00:00Z");
    let reused_at = stored_at + minutes(2);
    let scheduled = stored_at + hours(10);
    let mut existing = stored(LiveStatus::Upcoming, stored_at);
    existing.scheduled_start_time = Some(scheduled + hours(1));
    existing.schedule_observed_at = Some(stored_at);
    existing.clock.last_upcoming_positive_at = Some(stored_at);
    let mut reused = fact(FactStatus::Upcoming);
    reused.scheduled_at = Some(scheduled);
    reused.schedule_observed_at = Some(reused_at);
    let incoming = complete(2, reused_at + minutes(4), vec![reused]);
    let expected = (Some(scheduled), Some(reused_at));
    let updated = reduce_all(
        &with_session(existing),
        std::slice::from_ref(&incoming),
        Duration::ZERO,
    );
    let session = session_of(&updated);
    assert_eq!(
        (session.scheduled_start_time, session.schedule_observed_at),
        expected
    );
    let created = run(&[incoming], Duration::ZERO);
    assert_eq!(
        (created.scheduled_start_time, created.schedule_observed_at),
        expected
    );
}

#[test]
fn a_late_newer_schedule_replaces_an_earlier_applied_reuse_and_nothing_else() {
    let reused_at = at("2026-11-06T01:00:00Z");
    let confirmed_at = reused_at + minutes(2);
    let reuse_slot = reused_at + minutes(4);
    let original = reused_at + hours(10);
    let moved = original - hours(1);
    let mut existing = stored(LiveStatus::Upcoming, reused_at);
    existing.scheduled_start_time = Some(original);
    existing.schedule_observed_at = Some(reused_at);
    existing.clock.last_upcoming_positive_at = Some(reused_at);
    let mut reused = fact(FactStatus::Upcoming);
    reused.scheduled_at = Some(original);
    reused.schedule_observed_at = Some(reused_at);
    reused.title = "latest title".to_owned();
    let mut confirmed = fact(FactStatus::Upcoming);
    confirmed.scheduled_at = Some(moved);
    confirmed.title = "earlier title".to_owned();
    let evidence = [
        complete(2, reuse_slot, vec![reused]),
        complete(3, confirmed_at, vec![confirmed]),
    ];
    let got = reduce_all(&with_session(existing), &evidence, Duration::ZERO);
    let session = session_of(&got);
    assert_eq!(
        (session.scheduled_start_time, session.schedule_observed_at),
        (Some(moved), Some(confirmed_at))
    );
    assert_eq!(session.clock.last_upcoming_positive_at, Some(reuse_slot));
    assert_eq!(
        (session.status_observed_at, session.title.as_str()),
        (Some(reuse_slot), "latest title")
    );
}

#[test]
fn only_live_snapshots_and_video_live_checks_are_reduced() {
    let mut list = live_a();
    list.kind = ObservationKind::VideoList;
    let error =
        reduce(State::default(), &list, Duration::ZERO, list.received_at).expect_err("kind");
    assert_eq!(
        error,
        ReduceError::UnsupportedKind(ObservationKind::VideoList)
    );
    assert_eq!(
        error.to_string(),
        "live reducer received kind \"video_list\""
    );
    assert_eq!(CHANNEL, "UC_TEST");
}
