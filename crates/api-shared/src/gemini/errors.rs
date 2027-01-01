use std::io;

use llm::gemini::decisions::BadRequest;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("gemini request failed{}", cause.map_or_default(|kind| format!(": {kind}")))]
pub struct Transport {
    timed_out: bool,
    outcome_unknown: bool,
    cause: Option<io::ErrorKind>,
}

impl Transport {
    pub(super) fn from_reqwest(error: &reqwest::Error) -> Self {
        let timed_out = error.is_timeout();
        let cause = std::iter::successors(Some(error as &dyn std::error::Error), |e| e.source())
            .find_map(|e| e.downcast_ref::<io::Error>())
            .map(io::Error::kind)
            .or_else(|| timed_out.then_some(io::ErrorKind::TimedOut));
        Self {
            cause,
            ..Self::new(timed_out, !error.is_connect())
        }
    }

    pub(super) const fn new(timed_out: bool, outcome_unknown: bool) -> Self {
        Self {
            timed_out,
            outcome_unknown,
            cause: None,
        }
    }

    pub(super) const fn unavailable(self) -> bool {
        !self.timed_out || !self.outcome_unknown
    }

    pub const fn timed_out(self) -> bool {
        self.timed_out
    }

    pub const fn outcome_unknown(self) -> bool {
        self.outcome_unknown
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("decision status {http_status}{}", details([*safety_code, *status, *reason]))]
pub struct StatusError {
    http_status: u16,
    safety_code: Option<&'static str>,
    status: Option<&'static str>,
    reason: Option<&'static str>,
}

impl StatusError {
    pub const fn new(http_status: u16) -> Self {
        Self {
            http_status,
            safety_code: None,
            status: None,
            reason: None,
        }
    }

    pub const fn http_status(self) -> u16 {
        self.http_status
    }

    pub const fn safety_blocked(self) -> bool {
        self.safety_code.is_some()
    }

    pub const fn configuration_failure(self) -> bool {
        self.status.is_some() || self.reason.is_some()
    }
}

fn details(parts: [Option<&str>; 3]) -> String {
    parts
        .into_iter()
        .flatten()
        .fold(String::new(), |mut out, part| {
            out.push(' ');
            out.push_str(part);
            out
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Cause {
    #[error(transparent)]
    Status(StatusError),
    #[error(transparent)]
    Transport(Transport),
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("build gemini decisions client")]
    Build(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("encode decision request")]
    Encode,
    #[error("{0}")]
    Transport(Transport),
    #[error("read decision response")]
    Read(#[source] Transport),
    #[error("read decision response: response body too large")]
    ResponseTooLarge,
    #[error("{0}")]
    Status(StatusError),
    #[error("gemini decisions api is unavailable")]
    Unavailable(#[source] Cause),
    #[error("gemini decisions input blocked")]
    Blocked(#[source] Option<StatusError>),
    #[error("gemini decisions request rejected")]
    Rejected(#[source] StatusError),
    #[error("decode decision response")]
    InvalidResponse,
}

impl Error {
    pub const fn status(&self) -> Option<StatusError> {
        match self {
            Self::Status(status)
            | Self::Rejected(status)
            | Self::Blocked(Some(status))
            | Self::Unavailable(Cause::Status(status)) => Some(*status),
            _ => None,
        }
    }

    pub const fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    pub const fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked(_))
    }
}

pub(super) fn bad_request(raw: &[u8]) -> Error {
    let BadRequest {
        safety_code,
        status,
        reason,
    } = BadRequest::from_body(raw);
    let status = StatusError {
        safety_code,
        status,
        reason,
        ..StatusError::new(400)
    };
    if status.safety_blocked() {
        Error::Blocked(Some(status))
    } else if status.configuration_failure() {
        Error::Unavailable(Cause::Status(status))
    } else {
        Error::Rejected(status)
    }
}

pub(super) const fn failure(http_status: u16) -> Error {
    match http_status {
        401 | 403 | 404 | 429 | 503 => {
            Error::Unavailable(Cause::Status(StatusError::new(http_status)))
        }
        _ => Error::Status(StatusError::new(http_status)),
    }
}
