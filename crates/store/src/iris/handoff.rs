use std::time::Duration;

use iris_client::{
    Error, REPLY_REISSUE_MAX_GENERATIONS, ReplyStatusClass, ReplyStatusSnapshot,
    classify_reply_status, reply_status_room_not_joined,
};

#[cfg(test)]
mod tests;

pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(5);
const STEPS: [Duration; 3] = [
    Duration::from_secs(15),
    Duration::from_mins(1),
    Duration::from_mins(5),
];
const STATUS_NOT_FOUND: u16 = 404;
const QUERY_FAILED: &str = "iris reply status query failed";

pub fn next_step(elapsed: Duration) -> Duration {
    let mut offset = FIRST_CHECK_DELAY;
    for step in STEPS {
        offset += step;
        if elapsed < offset {
            return step;
        }
    }
    STEPS[STEPS.len() - 1]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Failed,
    OutcomeUnknown,
    StatusMissing,
    Unconfirmed,
    RoomNotJoined,
}

impl Code {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "handoff_failed",
            Self::OutcomeUnknown => "handoff_outcome_unknown",
            Self::StatusMissing => "handoff_status_missing",
            Self::Unconfirmed => "handoff_unconfirmed",
            Self::RoomNotJoined => "handoff_room_not_joined",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Reschedule,
    Complete,
    Reissue,
    Exhausted,
    RoomNotJoined,
    Quarantine { code: Code, detail: String },
}

impl Decision {
    pub const fn action(&self) -> &'static str {
        match self {
            Self::Reschedule => "reschedule",
            Self::Complete => "complete",
            Self::Reissue => "reissue",
            Self::Exhausted => "exhausted",
            Self::RoomNotJoined => "room_not_joined",
            Self::Quarantine { .. } => "quarantine",
        }
    }

    pub const fn code(&self) -> Option<Code> {
        match self {
            Self::Reschedule | Self::Complete => None,
            Self::Reissue | Self::Exhausted => Some(Code::Failed),
            Self::RoomNotJoined => Some(Code::RoomNotJoined),
            Self::Quarantine { code, .. } => Some(*code),
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Reschedule | Self::Complete => "",
            Self::Reissue => "iris reply status failed",
            Self::Exhausted => "iris reply status failed; reissue budget exhausted",
            Self::RoomNotJoined => "iris reply status failed: bot account is not in the room",
            Self::Quarantine { detail, .. } => detail,
        }
    }

    fn quarantine(code: Code, detail: impl Into<String>) -> Self {
        Self::Quarantine {
            code,
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Lookup<'a> {
    Found(&'a ReplyStatusSnapshot),
    Failed(&'a Error),
    TimedOut,
}

impl Lookup<'_> {
    pub fn failure(&self) -> Option<String> {
        match self {
            Self::Found(_) => None,
            Self::Failed(error) => Some(error.http_error().map_or_else(
                || QUERY_FAILED.to_owned(),
                |failure| format!("{QUERY_FAILED} with http {}", failure.status()),
            )),
            Self::TimedOut => Some(QUERY_FAILED.to_owned()),
        }
    }
}

pub struct Check<'a> {
    pub request_id: &'a str,
    pub status: Lookup<'a>,
    pub elapsed: Duration,
    pub horizon: Duration,
    pub generation: u32,
    pub retry_budget_left: bool,
}

pub fn decide(check: &Check<'_>) -> Decision {
    let snapshot = match check.status {
        Lookup::Found(snapshot) => snapshot,
        Lookup::Failed(error) => return queried(check, error),
        Lookup::TimedOut => return pending(check, QUERY_FAILED),
    };
    if snapshot.request_id != check.request_id {
        return Decision::quarantine(
            Code::OutcomeUnknown,
            "iris reply status request id does not match",
        );
    }
    match classify_reply_status(&snapshot.state) {
        ReplyStatusClass::HandoffCompleted => Decision::Complete,
        ReplyStatusClass::Failed if reply_status_room_not_joined(snapshot) => {
            Decision::RoomNotJoined
        }
        ReplyStatusClass::Failed if !snapshot.is_reissuable() => Decision::quarantine(
            Code::OutcomeUnknown,
            "iris reply failure reason is not recognized",
        ),
        ReplyStatusClass::Failed
            if check.generation < REPLY_REISSUE_MAX_GENERATIONS && check.retry_budget_left =>
        {
            Decision::Reissue
        }
        ReplyStatusClass::Failed => Decision::Exhausted,
        ReplyStatusClass::Pending => {
            pending(check, &format!("iris reply status {}", snapshot.state))
        }
        ReplyStatusClass::OutcomeUnknown => {
            Decision::quarantine(Code::OutcomeUnknown, "iris reply status outcome_unknown")
        }
        _ => Decision::quarantine(Code::OutcomeUnknown, "iris reply status is not recognized"),
    }
}

fn queried(check: &Check<'_>, error: &Error) -> Decision {
    if error
        .http_error()
        .is_some_and(|failure| failure.status() == STATUS_NOT_FOUND)
    {
        return Decision::quarantine(Code::StatusMissing, "iris reply status not found");
    }
    if error.is_transport() && error.is_permanent() {
        return Decision::quarantine(
            Code::OutcomeUnknown,
            "iris reply status request id does not match",
        );
    }
    pending(check, &check.status.failure().unwrap_or_default())
}

fn pending(check: &Check<'_>, last: &str) -> Decision {
    if check.elapsed >= check.horizon {
        return Decision::quarantine(
            Code::Unconfirmed,
            format!("iris handoff unconfirmed at horizon: {last}"),
        );
    }
    Decision::Reschedule
}
