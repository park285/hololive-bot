use hololive_shared::failure;
use hololive_shared::httpserver::Reply;
use hololive_shared::secret::Secret;
use hololive_shared::xspaces::{self, Cookies, Sessions, Status};
use http::StatusCode;
use serde::{Deserialize, Serialize};

use super::reply;
use super::request::Call;
use super::router::Endpoint;

pub(super) const BODY_LIMIT: u64 = 4096;
const UNCONFIRMED: &str = "X session submission outcome unconfirmed; read status";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Connection<'a> {
    available: bool,
    revision: &'a str,
    state: &'a str,
    candidate_state: &'a str,
    last_error: &'a str,
    candidate_error: &'a str,
    last_checked_at: Option<String>,
    last_success_at: Option<String>,
    next_check_at: Option<String>,
}

impl<'a> From<&'a Status> for Connection<'a> {
    fn from(status: &'a Status) -> Self {
        Self {
            available: status.available,
            revision: &status.revision,
            state: &status.state,
            candidate_state: &status.candidate_state,
            last_error: &status.last_error,
            candidate_error: &status.candidate_error,
            last_checked_at: status.last_checked_at.map(reply::seoul),
            last_success_at: status.last_success_at.map(reply::seoul),
            next_check_at: status.next_check_at.map(reply::seoul),
        }
    }
}

#[derive(Serialize)]
struct Session<'a> {
    status: &'a str,
    connection: Connection<'a>,
    accepted: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Submission {
    auth_token: String,
    csrf_token: String,
    expected_revision: String,
}

async fn read(sessions: Option<&Sessions>) -> Result<Status, xspaces::Error> {
    match sessions {
        Some(sessions) => sessions.status().await,
        None => Ok(Status::disabled()),
    }
}

fn respond(status: &Status, accepted: bool) -> Reply {
    reply::ok(&Session {
        status: "ok",
        connection: Connection::from(status),
        accepted,
    })
}

pub(super) async fn handle(sessions: Option<&Sessions>, call: &Call) -> Reply {
    if call.endpoint == Endpoint::XSession {
        status(sessions).await
    } else {
        submit(sessions, call).await
    }
}

async fn status(sessions: Option<&Sessions>) -> Reply {
    match read(sessions).await {
        Ok(status) => respond(&status, false),
        Err(error) => {
            tracing::warn!(error = %failure::render(&error), "read X session status");
            reply::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "X session status unavailable",
            )
        }
    }
}

async fn submit(sessions: Option<&Sessions>, call: &Call) -> Reply {
    let Some(request) = call.decode::<Submission>() else {
        return reply::bad_request("invalid X session request");
    };
    let Submission {
        auth_token,
        csrf_token,
        expected_revision,
    } = request;
    let Ok(cookies) = Cookies::new(Secret::new(auth_token), Secret::new(csrf_token)) else {
        return reply::bad_request("invalid X session cookies");
    };
    let accepted = match sessions {
        Some(sessions) => {
            let Some(revision) = xspaces::parse_revision(&expected_revision) else {
                return reply::bad_request("invalid X session revision");
            };
            match sessions.submit(&cookies, revision).await {
                Ok(accepted) => accepted,
                Err(error) => return unconfirmed(&error),
            }
        }
        None => false,
    };
    match read(sessions).await {
        Ok(status) => respond(&status, accepted),
        Err(error) => unconfirmed(&error),
    }
}

fn unconfirmed(error: &xspaces::Error) -> Reply {
    tracing::warn!(error = %failure::render(error), "submit X session");
    reply::error(StatusCode::SERVICE_UNAVAILABLE, UNCONFIRMED)
}
