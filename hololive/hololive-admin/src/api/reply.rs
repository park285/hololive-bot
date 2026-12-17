use hololive_shared::failure;
use hololive_shared::httpserver::{self, Reply};
use hololive_shared::rfc3339;
use http::StatusCode;
use serde::Serialize;
use time::macros::offset;
use time::{OffsetDateTime, UtcOffset};

const SEOUL: UtcOffset = offset!(+9);

#[derive(Serialize)]
struct Failure<'a> {
    error: &'a str,
}

#[derive(Serialize)]
struct CodedFailure<'a> {
    error: &'a str,
    code: &'a str,
}

pub(super) fn error(status: StatusCode, message: &str) -> Reply {
    httpserver::json(status, &Failure { error: message })
}

pub(super) fn coded(status: StatusCode, message: &str, code: &str) -> Reply {
    httpserver::json(
        status,
        &CodedFailure {
            error: message,
            code,
        },
    )
}

pub(super) fn seoul(at: OffsetDateTime) -> String {
    rfc3339::format(at.to_offset(SEOUL))
}

pub(super) fn utc(at: OffsetDateTime) -> String {
    rfc3339::format(at.to_offset(UtcOffset::UTC))
}

pub(super) fn ok<T: Serialize + ?Sized>(value: &T) -> Reply {
    httpserver::json(StatusCode::OK, value)
}

pub(super) fn bad_request(message: &str) -> Reply {
    error(StatusCode::BAD_REQUEST, message)
}

pub(super) fn internal(message: &str, error: &(dyn std::error::Error + 'static)) -> Reply {
    tracing::error!(error = %failure::render(error), "{message}");
    self::error(StatusCode::INTERNAL_SERVER_ERROR, message)
}
