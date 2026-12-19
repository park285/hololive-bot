use std::collections::BTreeMap;
use std::time::Duration;

use hololive_model::contracts::sourceobservation::{Completeness, Continuity};
use hololive_youtube_canonical::model::LiveStatus;

use super::super::{Evidence, FactStatus, State, reduce};
use super::{
    Grade, VIDEO, cancel_a, complete, end_a, fact, hours, late_live_a, live_a, pending_end,
    reduce_all, same_time_live_a, snapshot, step, stored_ended,
};

fn assert_superseded(evidence: &[Evidence], status: LiveStatus, pending: usize) {
    let state = reduce_all(&State::default(), evidence, Duration::ZERO);
    let session = &state.sessions[VIDEO];
    assert_eq!(
        (session.status, session.clock.end_candidate_kind),
        (status, None)
    );
    assert_eq!(state.pending_ends.len(), pending);
}

#[test]
fn superseded_end_evidence_is_retained_or_consumed() {
    assert_superseded(&[live_a(), end_a(), end_a()], LiveStatus::Ended, 0);
    assert_superseded(&[late_live_a(), end_a()], LiveStatus::Live, 1);
    assert_superseded(&[same_time_live_a(), end_a()], LiveStatus::Live, 1);
}

#[test]
fn a_repeated_end_for_a_stored_ended_session_changes_nothing() {
    let repeated_at = end_a().effective_at + hours(2);
    let with_pending = BTreeMap::from([(
        VIDEO.to_owned(),
        pending_end(VIDEO, end_a().observation_id, end_a().effective_at),
    )]);
    for status in [FactStatus::Ended, FactStatus::Cancelled] {
        for pending in [BTreeMap::new(), with_pending.clone()] {
            let mut state = State::default();
            state.sessions.insert(VIDEO.to_owned(), stored_ended());
            state.pending_ends.clone_from(&pending);
            let evidence = complete(20, repeated_at, vec![fact(status)]);
            let decision =
                reduce(state, &evidence, Duration::ZERO, evidence.received_at).expect("reduce");
            assert_eq!(decision.sessions.len() + decision.applications.len(), 0);
            assert_eq!(
                decision.pending_ends,
                pending.into_values().collect::<Vec<_>>()
            );
        }
    }
    assert_eq!(cancel_a().sessions[0].status, FactStatus::Cancelled);
}

#[test]
fn the_newest_end_for_an_unknown_video_ends_a_later_session() {
    let later = complete(
        21,
        end_a().effective_at + hours(2),
        vec![fact(FactStatus::Ended)],
    );
    let mut state = State::default();
    for evidence in [end_a(), later.clone()] {
        state = step(&state, &evidence, Duration::ZERO).1;
    }
    assert_eq!(
        state.pending_ends[VIDEO].observation_id,
        later.observation_id
    );
    let late_live = snapshot(
        22,
        end_a().effective_at + hours(1),
        Grade(Completeness::Partial, Continuity::Contiguous),
        vec![fact(FactStatus::Live)],
    );
    let decision =
        reduce(state, &late_live, Duration::ZERO, late_live.received_at).expect("reduce");
    let session = &decision.sessions[0];
    assert_eq!(
        (session.status, session.ended_at),
        (LiveStatus::Ended, Some(later.effective_at))
    );
    assert_eq!(decision.pending_ends.len(), 0);
}

#[test]
fn an_end_for_a_head_only_ended_video_is_recorded_as_pending() {
    let mut head_only = stored_ended();
    head_only.present = false;
    let mut state = State::default();
    state.sessions.insert(VIDEO.to_owned(), head_only);
    let evidence = complete(
        23,
        end_a().effective_at + hours(1),
        vec![fact(FactStatus::Ended)],
    );
    let decision = reduce(state, &evidence, Duration::ZERO, evidence.received_at).expect("reduce");
    assert_eq!(decision.sessions.len() + decision.applications.len(), 0);
    let observations: Vec<i64> = decision
        .pending_ends
        .iter()
        .map(|pending| pending.observation_id)
        .collect();
    assert_eq!(observations, [evidence.observation_id]);
}
