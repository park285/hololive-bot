use hololive_api_shared::scheduleposter::Error;
use hololive_http::httpserver::Reply;
use http::StatusCode;

use super::super::reply;
use super::request::INVALID_BODY;

pub(super) fn store_error(action: &str, error: &Error) -> Reply {
    let conflict = |message: &str, code: &str| reply::coded(StatusCode::CONFLICT, message, code);
    match error {
        Error::InvalidKorean(_) | Error::InvalidMemo => reply::bad_request(INVALID_BODY),
        Error::NotFound => reply::error(StatusCode::NOT_FOUND, "schedule poster not found"),
        Error::RevisionConflict => conflict(
            "schedule poster changed; refresh before retrying",
            "revision_conflict",
        ),
        Error::LeaseLost => conflict("schedule poster notice lease lost", "lease_lost"),
        Error::InvalidState => conflict(
            "schedule poster state does not allow this change",
            "invalid_state",
        ),
        Error::UnknownMember => conflict("schedule poster member not found", "unknown_member"),
        Error::UnsupportedImage => conflict(
            "schedule poster image must be JPEG, PNG or WebP",
            "unsupported_image",
        ),
        Error::InvalidWeek => conflict(
            "week must span at most 7 days within 7 days of the post",
            "invalid_week",
        ),
        Error::Invalid(_) | Error::Corrupt { .. } | Error::Db { .. } => {
            tracing::error!(error = %hololive_shared::failure::render(error), "{action}");
            reply::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "schedule poster operation failed",
            )
        }
    }
}
