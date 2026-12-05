use std::fmt;

use serde::Deserialize;

const SAFETY_CODES: [&str; 5] = [
    "safety",
    "prohibited_content",
    "blocklist",
    "image_safety",
    "content_blocked",
];
const FAILED_PRECONDITION: &str = "FAILED_PRECONDITION";
const API_KEY_INVALID: &str = "API_KEY_INVALID";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transport {
    timed_out: bool,
    outcome_unknown: bool,
}

impl Transport {
    pub(super) fn from_reqwest(error: &reqwest::Error) -> Self {
        Self::new(error.is_timeout(), !error.is_connect())
    }

    pub(super) const fn new(timed_out: bool, outcome_unknown: bool) -> Self {
        Self {
            timed_out,
            outcome_unknown,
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

impl fmt::Display for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("gemini request failed")
    }
}

impl std::error::Error for Transport {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusError {
    http_status: u16,
    safety_code: Option<&'static str>,
    status: Option<&'static str>,
    reason: Option<&'static str>,
}

impl StatusError {
    const fn new(http_status: u16) -> Self {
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

impl fmt::Display for StatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "decision status {}", self.http_status)?;
        for known in [self.safety_code, self.status, self.reason]
            .into_iter()
            .flatten()
        {
            write!(f, " {known}")?;
        }
        Ok(())
    }
}

impl std::error::Error for StatusError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Status(StatusError),
    Transport(Transport),
}

#[derive(Debug)]
pub enum Error {
    Build(Box<dyn std::error::Error + Send + Sync>),
    Encode,
    Transport(Transport),
    Read(Transport),
    ResponseTooLarge,
    Status(StatusError),
    Unavailable(Cause),
    Blocked(Option<StatusError>),
    Rejected(StatusError),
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

    pub const fn is_rejected(&self) -> bool {
        matches!(self, Self::Rejected(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Build(_) => f.write_str("build gemini decisions client"),
            Self::Encode => f.write_str("encode decision request"),
            Self::Transport(transport) => transport.fmt(f),
            Self::Read(_) => f.write_str("read decision response"),
            Self::ResponseTooLarge => {
                f.write_str("read decision response: response body too large")
            }
            Self::Status(status) => status.fmt(f),
            Self::Unavailable(_) => f.write_str("gemini decisions api is unavailable"),
            Self::Blocked(_) => f.write_str("gemini decisions input blocked"),
            Self::Rejected(_) => f.write_str("gemini decisions request rejected"),
            Self::InvalidResponse => f.write_str("decode decision response"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Build(source) => Some(source.as_ref()),
            Self::Read(transport) | Self::Unavailable(Cause::Transport(transport)) => {
                Some(transport)
            }
            Self::Unavailable(Cause::Status(status))
            | Self::Rejected(status)
            | Self::Blocked(Some(status)) => Some(status),
            _ => None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Envelope {
    error: Body,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Body {
    status: Option<String>,
    message: Option<String>,
    code: Option<serde_json::Value>,
    details: Option<Vec<Detail>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Detail {
    reason: Option<String>,
}

fn known(value: Option<&str>, candidates: &[&'static str]) -> Option<&'static str> {
    value.and_then(|value| candidates.iter().copied().find(|known| *known == value))
}

fn bad_request(raw: &[u8]) -> Error {
    let mut status = StatusError::new(400);
    let Ok(envelope) = serde_json::from_slice::<Envelope>(raw) else {
        return Error::Rejected(status);
    };
    let body = envelope.error;
    status.safety_code = known(
        body.code.as_ref().and_then(serde_json::Value::as_str),
        &SAFETY_CODES,
    );
    status.status = known(body.status.as_deref(), &[FAILED_PRECONDITION]);
    status.reason = body
        .details
        .unwrap_or_default()
        .iter()
        .find_map(|detail| known(detail.reason.as_deref(), &[API_KEY_INVALID]));
    if status.safety_blocked() {
        Error::Blocked(Some(status))
    } else if status.configuration_failure() {
        Error::Unavailable(Cause::Status(status))
    } else {
        Error::Rejected(status)
    }
}

pub(super) fn failure(http_status: u16, raw: &[u8]) -> Error {
    match http_status {
        400 => bad_request(raw),
        401 | 403 | 404 | 429 | 503 => {
            Error::Unavailable(Cause::Status(StatusError::new(http_status)))
        }
        _ => Error::Status(StatusError::new(http_status)),
    }
}
