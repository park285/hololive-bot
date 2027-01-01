use hololive_http::httpserver::Reply;
use http::StatusCode;
use serde::de::DeserializeOwned;

use super::super::reply;
use super::super::request::Call;

pub(super) const INVALID_BODY: &str = "invalid schedule poster request body";

pub(super) fn parse_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == raw)
}

pub(super) fn poster_id(call: &Call) -> Result<i64, Reply> {
    parse_id(&call.param).ok_or_else(|| reply::bad_request("invalid schedule poster id"))
}

pub(super) fn decode<T: DeserializeOwned>(call: &Call) -> Result<T, Reply> {
    if !call.json_media() {
        return Err(reply::error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "application/json required",
        ));
    }
    call.decode()
        .ok_or_else(|| reply::bad_request(INVALID_BODY))
}
