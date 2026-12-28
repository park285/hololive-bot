use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, GlobalChannelCoverageV1, LiveFiltersV1, ObservationKind,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::{LiveStatus, system_time};

use super::{
    Decision, EndEvidenceKind, EndReason, Evidence, FactStatus, LifecycleOrigin, PendingEnd,
    SessionFact, SessionState, State, finalize_due, reduce,
};

mod coverage;
mod frozen;
mod pending;
mod premiere;
mod reduce;
mod scope;
mod start;
mod stored;
mod unresolvable;

const VIDEO: &str = "vid-a";
const CHANNEL: &str = "UC_TEST";

fn at(text: &str) -> SystemTime {
    system_time(text.parse::<Timestamp>().expect("time"))
}

fn hours(count: u64) -> Duration {
    Duration::from_hours(count)
}

fn minutes(count: u64) -> Duration {
    Duration::from_mins(count)
}

fn channel_coverage() -> GlobalChannelCoverageV1 {
    GlobalChannelCoverageV1 {
        requested_channel_ids: vec![CHANNEL.to_owned()],
        group_key: String::new(),
        filters: LiveFiltersV1 {
            statuses: ["UPCOMING", "LIVE", "ENDED", "CANCELLED"]
                .map(str::to_owned)
                .to_vec(),
        },
    }
}

fn fact(status: FactStatus) -> SessionFact {
    SessionFact {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        status,
        live_start_confirmed: status == FactStatus::Live,
        ..SessionFact::default()
    }
}

#[derive(Clone, Copy)]
struct Grade(Completeness, Continuity);

fn snapshot(id: i64, when: SystemTime, grade: Grade, sessions: Vec<SessionFact>) -> Evidence {
    let Grade(completeness, continuity) = grade;
    Evidence {
        kind: ObservationKind::LiveSnapshot,
        observation_id: id,
        observation_key: String::new(),
        evidence_sha256: format!("{id:064}"),
        scope_sha256: "ab".repeat(32),
        scheduled_for: when,
        effective_at: when,
        received_at: when,
        completeness,
        continuity,
        sessions,
        coverage: channel_coverage(),
    }
}

fn complete(id: i64, when: SystemTime, sessions: Vec<SessionFact>) -> Evidence {
    snapshot(
        id,
        when,
        Grade(Completeness::Complete, Continuity::Contiguous),
        sessions,
    )
}

fn upcoming_a() -> Evidence {
    complete(
        1,
        at("2026-08-14T01:00:00Z"),
        vec![fact(FactStatus::Upcoming)],
    )
}

fn live_a() -> Evidence {
    complete(2, at("2026-08-14T02:00:00Z"), vec![fact(FactStatus::Live)])
}

fn end_a() -> Evidence {
    complete(3, at("2026-08-14T03:00:00Z"), vec![fact(FactStatus::Ended)])
}

fn cancel_a() -> Evidence {
    complete(
        8,
        at("2026-08-14T03:00:00Z"),
        vec![fact(FactStatus::Cancelled)],
    )
}

fn first_absence() -> Evidence {
    complete(4, at("2026-08-14T03:00:00Z"), Vec::new())
}

fn second_absence(grace: Duration) -> Evidence {
    let when = at("2026-08-14T04:00:00Z");
    Evidence {
        received_at: when + grace,
        ..complete(5, when, Vec::new())
    }
}

fn partial_absence() -> Evidence {
    snapshot(
        6,
        at("2026-08-14T03:00:00Z"),
        Grade(Completeness::Partial, Continuity::Contiguous),
        Vec::new(),
    )
}

fn gap_absence() -> Evidence {
    snapshot(
        7,
        at("2026-08-14T03:00:00Z"),
        Grade(Completeness::Complete, Continuity::GapUnresolved),
        Vec::new(),
    )
}

fn late_live_a() -> Evidence {
    complete(9, at("2026-08-14T05:00:00Z"), vec![fact(FactStatus::Live)])
}

fn same_time_live_a() -> Evidence {
    complete(10, at("2026-08-14T03:00:00Z"), vec![fact(FactStatus::Live)])
}

fn stored(status: LiveStatus, last_seen_at: SystemTime) -> SessionState {
    let mut session = SessionState::new(VIDEO, status, last_seen_at);
    session.channel_id = CHANNEL.to_owned();
    session.lifecycle_origin = LifecycleOrigin::Observed;
    session
}

fn with_session(session: SessionState) -> State {
    let mut state = State::default();
    state.sessions.insert(session.video_id.clone(), session);
    state
}

fn apply(previous: &State, decision: &Decision) -> State {
    let mut next = previous.clone();
    for session in &decision.sessions {
        next.sessions
            .insert(session.video_id.clone(), session.clone());
    }
    next.pending_ends = decision
        .pending_ends
        .iter()
        .map(|pending| (pending.video_id.clone(), pending.clone()))
        .collect();
    if let Some(slot) = &decision.absence_slot {
        match next
            .absence_slots
            .iter_mut()
            .find(|stored| stored.scheduled_for == slot.scheduled_for)
        {
            Some(stored) => stored.clone_from(slot),
            None => next.absence_slots.push(slot.clone()),
        }
    }
    next
}

fn step(state: &State, evidence: &Evidence, grace: Duration) -> (Decision, State) {
    let decision = reduce(state.clone(), evidence, grace, evidence.received_at).expect("reduce");
    let next = apply(state, &decision);
    (decision, next)
}

fn reduce_all(state: &State, evidence: &[Evidence], grace: Duration) -> State {
    let mut current = state.clone();
    for evidence in evidence {
        current = step(&current, evidence, grace).1;
    }
    match evidence.iter().map(|evidence| evidence.received_at).max() {
        Some(latest) => {
            let decision = finalize_due(current.clone(), latest, grace);
            apply(&current, &decision)
        }
        None => current,
    }
}

fn video_check(id: i64, when: SystemTime, sessions: Vec<SessionFact>) -> Evidence {
    Evidence {
        kind: ObservationKind::VideoLiveCheck,
        coverage: GlobalChannelCoverageV1::default(),
        ..snapshot(
            id,
            when,
            Grade(Completeness::Partial, Continuity::NotApplicable),
            sessions,
        )
    }
}

fn outcomes(decision: &Decision) -> Vec<crate::Outcome> {
    decision
        .applications
        .iter()
        .filter(|application| application.key == VIDEO)
        .map(|application| application.outcome)
        .collect()
}

fn session_of(state: &State) -> &SessionState {
    &state.sessions[VIDEO]
}

fn run(evidence: &[Evidence], grace: Duration) -> SessionState {
    session_of(&reduce_all(&State::default(), evidence, grace)).clone()
}

fn stored_ended() -> SessionState {
    let started = live_a().effective_at;
    let ended = end_a().effective_at;
    let mut session = stored(LiveStatus::Ended, ended);
    session.lifecycle_origin = LifecycleOrigin::Observed;
    session.started_at = Some(started);
    session.ended_at = Some(ended);
    session.live_first_seen_at = Some(started);
    session.status_observed_at = Some(ended);
    session.end_reason = Some(EndReason::ExplicitEnd);
    session.clock.last_live_positive_at = Some(started);
    session.clock.last_live_positive_seen_at = Some(started);
    session.clock.last_end_evidence_at = Some(ended);
    session.clock.ended_at = Some(ended);
    session.head_present = true;
    session.ignored_absences = None;
    session
}

fn pending_end(video_id: &str, observation_id: i64, effective_at: SystemTime) -> PendingEnd {
    PendingEnd {
        kind: EndEvidenceKind::ExplicitEnd,
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        observation_id,
        effective_at,
        received_at: effective_at,
        scheduled_for: effective_at,
        ended_at: None,
        negative_eligible: true,
        scope_covers: true,
    }
}

fn sorted(mut decision: Decision) -> Decision {
    decision.applications.sort_by(|left, right| {
        (left.key.as_str(), left.outcome.into_str())
            .cmp(&(right.key.as_str(), right.outcome.into_str()))
    });
    decision
}
