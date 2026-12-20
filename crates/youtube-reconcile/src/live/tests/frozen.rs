use std::time::SystemTime;

use hololive_model::contracts::sourceobservation::{Completeness, Continuity};
use hololive_youtube_canonical::model::LiveStatus;

use super::super::{
    AbsenceSlot, Clock, EndEvidenceKind, FactStatus, PendingEnd, SessionFact, SessionState, State,
};
use super::scope::{Run, ended, observed};
use super::{
    Grade, VIDEO, channel_coverage, complete, end_a, fact, hours, live_a, minutes, pending_end,
    snapshot, sorted, stored_ended, video_check,
};

const COMPANION: &str = "vid-b";
const DUE: &str = "vid-due";

fn base_state(
    frozen: &SessionState,
    frozen_pending: Option<&PendingEnd>,
    slots: &[AbsenceSlot],
) -> State {
    let started = live_a().effective_at;
    let mut companion = observed(COMPANION, LiveStatus::Live);
    companion.started_at = Some(started);
    companion.clock.last_live_positive_at = Some(started);
    companion.clock.last_live_positive_seen_at = Some(started);
    let mut due = ended(DUE, 0);
    due.ignored_absences = None;
    due.clock.end_candidate_kind = Some(EndEvidenceKind::ExplicitEnd);
    due.clock.end_candidate_observation_id = Some(901);
    due.clock.next_end_check_at = Some(end_a().effective_at + minutes(30));
    let mut state = State::default();
    for session in [frozen.clone(), companion, due] {
        state.sessions.insert(session.video_id.clone(), session);
    }
    state
        .pending_ends
        .insert(DUE.to_owned(), pending_end(DUE, 901, end_a().effective_at));
    if let Some(pending) = frozen_pending {
        state.pending_ends.insert(VIDEO.to_owned(), pending.clone());
    }
    state.absence_slots = slots.to_vec();
    state
}

fn edited(status: FactStatus, edit: impl FnOnce(&mut SessionFact)) -> SessionFact {
    let mut item = fact(status);
    edit(&mut item);
    item
}

struct Scenario {
    slots: Vec<AbsenceSlot>,
    run: Run,
    dirty: &'static [&'static str],
}

fn scenario(run: Run, dirty: &'static [&'static str]) -> Scenario {
    Scenario {
        slots: Vec::new(),
        run,
        dirty,
    }
}

fn partial(id: i64, when: SystemTime, item: SessionFact) -> Run {
    Run::evidence(snapshot(
        id,
        when,
        Grade(Completeness::Partial, Continuity::Contiguous),
        vec![item],
    ))
}

fn fact_scenarios(when: SystemTime) -> Vec<Scenario> {
    let ended_at = when - minutes(30);
    let verified = edited(FactStatus::Ended, |item| {
        item.ended_at = Some(ended_at);
        item.verified_terminal = true;
    });
    let unconfirmed = edited(FactStatus::Live, |item| item.live_start_confirmed = false);
    let ended = edited(FactStatus::Ended, |item| item.ended_at = Some(ended_at));
    vec![
        scenario(partial(30, when, fact(FactStatus::Upcoming)), &[DUE]),
        scenario(partial(31, when, fact(FactStatus::Live)), &[DUE]),
        scenario(partial(32, when, unconfirmed), &[DUE]),
        scenario(partial(33, when, ended), &[DUE]),
        scenario(partial(34, when, fact(FactStatus::Cancelled)), &[DUE]),
        scenario(Run::evidence(video_check(41, when, vec![verified])), &[DUE]),
    ]
}

fn absence_scenarios(when: SystemTime) -> Vec<Scenario> {
    let stored_slot = AbsenceSlot {
        scheduled_for: when - hours(1),
        observation_id: 39,
        evidence_sha256: String::new(),
        effective_at: when - hours(1),
        received_at: when - hours(1),
        scope_sha256: String::new(),
        coverage: channel_coverage(),
    };
    vec![
        scenario(
            Run::evidence(complete(40, when, Vec::new())),
            &[COMPANION, DUE],
        ),
        Scenario {
            slots: vec![stored_slot],
            run: partial(35, when, fact(FactStatus::Live)),
            dirty: &[COMPANION, DUE],
        },
        scenario(Run::Finalize, &[DUE]),
    ]
}

fn variants() -> [SessionState; 2] {
    let mut headless = stored_ended();
    headless.head_present = false;
    headless.clock = Clock::default();
    headless.end_reason = None;
    headless.ignored_absences = Some(Vec::new());
    [stored_ended(), headless]
}

#[test]
fn a_frozen_ended_session_is_never_dirtied_and_keeps_its_pending_end() {
    let when = end_a().effective_at + hours(2);
    let stored = pending_end(VIDEO, 800, end_a().effective_at);
    for frozen in variants() {
        for Scenario { slots, run, dirty } in fact_scenarios(when)
            .into_iter()
            .chain(absence_scenarios(when))
        {
            let mut with_pending = run
                .execute(base_state(&frozen, Some(&stored), &slots), when)
                .expect("with");
            let without_pending = run
                .execute(base_state(&frozen, None, &slots), when)
                .expect("without");
            for decision in [&with_pending, &without_pending] {
                let ids: Vec<&str> = decision
                    .sessions
                    .iter()
                    .map(|session| session.video_id.as_str())
                    .collect();
                assert_eq!(ids, dirty);
            }
            assert!(with_pending.pending_ends.contains(&stored));
            assert!(
                without_pending
                    .pending_ends
                    .iter()
                    .all(|pending| pending.video_id != VIDEO)
            );
            with_pending
                .pending_ends
                .retain(|pending| pending.video_id != VIDEO);
            assert_eq!(sorted(with_pending), sorted(without_pending));
        }
    }
}
