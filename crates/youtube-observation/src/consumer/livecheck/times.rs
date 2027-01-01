use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Row, Statement};
use hololive_model::contracts::sourceobservation::{LiveCheckUnknownReason, VideoAvailability};
use hololive_youtube_canonical::model::system_time;
use hololive_youtube_reconcile::live::{EndReason, LifecycleOrigin, SessionState};

use super::super::super::application::Decision;
use super::super::super::error::Error;
use super::super::super::rows::column;
use super::{Check, wire};

pub const TIME_FINALIZATION_NEW_WINDOW: Duration = Duration::from_hours(48);
pub const TIME_FINALIZATION_FIRST_ATTEMPT_DELAY: Duration = Duration::from_mins(3);

const LOAD_STATE: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_time_finalization_state.sql"
));
const WRITE: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_time_finalization_write.sql"
));
const TIMES_SOURCE_OBSERVED: &str = "observed";
const QUEUE_NEW: &str = "new";
const PENDING: &str = "pending";
const FINALIZED: &str = "finalized";
const EXHAUSTED: &str = "exhausted";
const CONFLICT: &str = "conflict";
const MEMBERS_ONLY: &str = "members_only";
const MAX_ATTEMPTS: i16 = 4;
const MAX_DEFERRALS: i16 = 12;
const DEFERRAL: Duration = Duration::from_mins(10);
const END_SLACK: Duration = Duration::from_mins(10);
const START_TOLERANCE: Duration = Duration::from_mins(15);
const RETRY_DELAYS: [Duration; 4] = [
    TIME_FINALIZATION_FIRST_ATTEMPT_DELAY,
    Duration::from_mins(30),
    Duration::from_hours(3),
    Duration::from_hours(24),
];
const LOAD_ACTION: &str = "load live time finalization";

struct Progress {
    queue: String,
    outcome: String,
    attempts: i16,
    deferrals: i16,
    retry_base_at: Option<SystemTime>,
    next_attempt_at: Option<SystemTime>,
    observation_id: Option<i64>,
    enqueued_at: SystemTime,
}

enum Verdict {
    Finalize {
        started_at: SystemTime,
        ended_at: SystemTime,
    },
    Conflict(&'static str),
    MembersOnly,
    Unknown(Option<String>),
    RequestFailed(Option<String>),
}

struct Write<'a> {
    video_id: &'a str,
    queue: String,
    outcome: &'static str,
    reason: Option<String>,
    attempts: i16,
    deferrals: i16,
    retry_base_at: Option<SystemTime>,
    next_attempt_at: Option<SystemTime>,
    last_attempt_at: SystemTime,
    observation_id: i64,
    observed: (Option<SystemTime>, Option<SystemTime>),
    finalized: (Option<SystemTime>, Option<SystemTime>),
    expect: (i16, i16, Option<i64>),
}

fn progress(row: &Row) -> Result<Option<Progress>, Error> {
    let action = LOAD_ACTION;
    let queue: Option<String> = column(row, 1, action)?;
    let outcome: Option<String> = column(row, 2, action)?;
    let attempts: Option<i16> = column(row, 3, action)?;
    let deferrals: Option<i16> = column(row, 4, action)?;
    let enqueued_at: Option<SystemTime> = column(row, 8, action)?;
    let (Some(queue), Some(outcome), Some(attempts), Some(deferrals), Some(enqueued_at)) =
        (queue, outcome, attempts, deferrals, enqueued_at)
    else {
        return Ok(None);
    };
    Ok(Some(Progress {
        queue,
        outcome,
        attempts,
        deferrals,
        retry_base_at: column(row, 5, action)?,
        next_attempt_at: column(row, 6, action)?,
        observation_id: column(row, 7, action)?,
        enqueued_at,
    }))
}

fn candidate(session: &SessionState, progress: Option<&Progress>, observed_at: SystemTime) -> bool {
    if session.end_reason == Some(EndReason::CancelledBeforeLive)
        || (session.started_at.is_none() && session.clock.last_live_positive_at.is_none())
    {
        return false;
    }
    match progress {
        Some(progress) => progress.outcome == PENDING,
        None => session
            .status_observed_at
            .is_some_and(|status| status + TIME_FINALIZATION_NEW_WINDOW >= observed_at),
    }
}

fn stored_conflict(
    session: &SessionState,
    started_at: SystemTime,
    ended_at: SystemTime,
) -> Option<&'static str> {
    if session.lifecycle_origin == LifecycleOrigin::LegacyUnknown {
        return None;
    }
    let explicit = matches!(
        session.end_reason,
        Some(EndReason::ExplicitEnd | EndReason::ScopedAbsence)
    );
    if explicit
        && session
            .ended_at
            .is_some_and(|stored| ended_at > stored + END_SLACK)
    {
        return Some("end_after_stored_end");
    }
    if session
        .clock
        .last_live_positive_at
        .is_some_and(|positive| ended_at + END_SLACK < positive)
    {
        return Some("end_before_live_positive");
    }
    session
        .started_at
        .is_some_and(|stored| {
            started_at
                .duration_since(stored)
                .is_ok_and(|ahead| ahead > START_TOLERANCE)
        })
        .then_some("start_mismatch")
}

impl Check<'_> {
    fn unknown_reason(&self) -> Option<String> {
        self.payload
            .unknown_reason
            .map(wire)
            .filter(|reason| !reason.is_empty())
    }

    fn verdict(&self, session: &SessionState) -> Verdict {
        let payload = &self.payload;
        if payload.unknown_reason == Some(LiveCheckUnknownReason::RequestFailed) {
            return Verdict::RequestFailed(self.unknown_reason());
        }
        if !payload.identity_confirmed {
            return Verdict::Unknown(self.unknown_reason());
        }
        if payload.channel_id != session.channel_id {
            return Verdict::Conflict("channel_mismatch");
        }
        if !payload.lifecycle_facts_trusted() {
            return Verdict::Unknown(self.unknown_reason());
        }
        if payload.currently_live() {
            return Verdict::Conflict("provider_live");
        }
        let Some(ended_at) = payload.verified_ended_at().map(system_time) else {
            if payload.availability == Some(VideoAvailability::MembersOnly) {
                return Verdict::MembersOnly;
            }
            return Verdict::Unknown(Some("end_time_missing".to_owned()));
        };
        let Some(started_at) = payload.started_at.map(system_time) else {
            return Verdict::Unknown(Some("start_time_missing".to_owned()));
        };
        stored_conflict(session, started_at, ended_at).map_or(
            Verdict::Finalize {
                started_at,
                ended_at,
            },
            Verdict::Conflict,
        )
    }
}

fn due(session: &SessionState, progress: Option<&Progress>, observed_at: SystemTime) -> bool {
    match progress {
        None => session
            .status_observed_at
            .is_some_and(|status| observed_at >= status + RETRY_DELAYS[0]),
        Some(Progress {
            next_attempt_at: Some(next),
            ..
        }) => observed_at >= *next,
        Some(progress) => observed_at >= progress.enqueued_at,
    }
}

fn write<'a>(
    session: &'a SessionState,
    progress: Option<&Progress>,
    check: &Check<'_>,
) -> Write<'a> {
    let observed_at = system_time(check.observation.envelope.observed_at);
    let mut write = Write {
        video_id: &session.video_id,
        queue: QUEUE_NEW.to_owned(),
        outcome: PENDING,
        reason: None,
        attempts: 0,
        deferrals: 0,
        retry_base_at: session.status_observed_at,
        next_attempt_at: None,
        last_attempt_at: observed_at,
        observation_id: check.observation.id,
        observed: (session.started_at, session.ended_at),
        finalized: (None, None),
        expect: (0, 0, None),
    };
    if let Some(progress) = progress {
        write.queue.clone_from(&progress.queue);
        write.attempts = progress.attempts;
        write.deferrals = progress.deferrals;
        write.retry_base_at = progress.retry_base_at.or(Some(observed_at));
        write.expect = (
            progress.attempts,
            progress.deferrals,
            progress.observation_id,
        );
    }
    write
}

fn settle(write: &mut Write<'_>, verdict: Verdict, observed_at: SystemTime) -> Decision {
    match verdict {
        Verdict::Finalize {
            started_at,
            ended_at,
        } => {
            write.outcome = FINALIZED;
            write.finalized = (Some(started_at), Some(ended_at));
            return Decision::TimeFinalized;
        }
        Verdict::Conflict(rule) => {
            write.outcome = CONFLICT;
            write.reason = Some(rule.to_owned());
            return Decision::TimeConflict;
        }
        Verdict::MembersOnly => write.outcome = MEMBERS_ONLY,
        Verdict::Unknown(reason) => {
            write.reason = reason;
            write.attempts += 1;
            match RETRY_DELAYS.get(usize::try_from(write.attempts).unwrap_or(usize::MAX)) {
                Some(delay) if write.attempts < MAX_ATTEMPTS => {
                    write.next_attempt_at = write.retry_base_at.map(|base| base + *delay);
                }
                _ => write.outcome = EXHAUSTED,
            }
        }
        Verdict::RequestFailed(reason) => {
            write.reason = reason;
            if write.deferrals >= MAX_DEFERRALS {
                write.outcome = EXHAUSTED;
            } else {
                write.deferrals += 1;
                write.next_attempt_at = Some(observed_at + DEFERRAL);
            }
        }
    }
    Decision::TimeAttempted
}

pub(super) async fn finalize(
    querier: &impl Querier,
    check: &Check<'_>,
    session: &SessionState,
) -> Result<Decision, Error> {
    let row = querier
        .query_one(&LOAD_STATE, &[&session.video_id])
        .await
        .map_err(Error::query(LOAD_ACTION))?;
    let times_source: String = column(&row, 0, LOAD_ACTION)?;
    let progress = progress(&row)?;
    let observed_at = system_time(check.observation.envelope.observed_at);
    if times_source != TIMES_SOURCE_OBSERVED || !candidate(session, progress.as_ref(), observed_at)
    {
        return Ok(Decision::KEEP_ENDED);
    }
    let verdict = check.verdict(session);
    let finalizing = matches!(verdict, Verdict::Finalize { .. });
    if !finalizing && !due(session, progress.as_ref(), observed_at) {
        return Ok(Decision::KEEP_ENDED);
    }
    let mut write = write(session, progress.as_ref(), check);
    let decision = settle(&mut write, verdict, observed_at);
    persist(querier, &write).await?;
    Ok(decision)
}

async fn persist(querier: &impl Querier, write: &Write<'_>) -> Result<(), Error> {
    let action = "persist live time finalization";
    let row = querier
        .query_opt(
            &WRITE,
            &[
                &write.video_id,
                &write.queue,
                &write.outcome,
                &write.reason,
                &write.attempts,
                &write.deferrals,
                &write.retry_base_at,
                &write.next_attempt_at,
                &write.last_attempt_at,
                &write.observation_id,
                &write.observed.0,
                &write.observed.1,
                &write.finalized.0,
                &write.finalized.1,
                &write.expect.0,
                &write.expect.1,
                &write.expect.2,
            ],
        )
        .await
        .map_err(Error::query(action))?
        .ok_or(Error::Inconsistent(
            "persist live time finalization: progress row changed after lock",
        ))?;
    let outcome: String = column(&row, 0, action)?;
    let session_updated: bool = column(&row, 1, action)?;
    if outcome == FINALIZED && !session_updated {
        return Err(Error::Inconsistent(
            "persist live time finalization: finalized session was not updated",
        ));
    }
    Ok(())
}
