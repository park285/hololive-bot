use hololive_shared::holodex::{Org, Provider, SUPPORTED_ORG_PARAMS, Stream};
use hololive_shared::httpserver::{self, Reply};
use http::StatusCode;
use serde::Serialize;

use super::reply;
use super::request::Call;
use super::router::Endpoint;

const DEFAULT_ORG: &str = "Hololive";
const UPCOMING_HOURS: u32 = 24;

#[derive(Serialize)]
struct StreamList<'a> {
    status: &'a str,
    org: &'a str,
    streams: &'a [Stream],
}

#[derive(Serialize)]
struct InvalidOrg<'a> {
    error: &'a str,
    default_org: &'a str,
    supported_orgs: &'a [&'a str],
}

pub(super) async fn handle(provider: &Provider, call: &Call) -> Reply {
    let query = call.query();
    let requested = if query.has("org") {
        query.get("org").trim()
    } else {
        DEFAULT_ORG
    };
    if requested.is_empty() {
        return invalid_org();
    }
    let Ok(org) = requested.parse::<Org>() else {
        return invalid_org();
    };
    let (listed, message) = if call.endpoint == Endpoint::LiveStreams {
        (
            provider.live_by_org(org).await,
            "Failed to get live streams",
        )
    } else {
        (
            provider.upcoming_by_org(UPCOMING_HOURS, org).await,
            "Failed to get upcoming streams",
        )
    };
    match listed {
        Ok(streams) => reply::ok(&StreamList {
            status: "ok",
            org: requested,
            streams: &streams,
        }),
        Err(error) => reply::internal(message, &error),
    }
}

fn invalid_org() -> Reply {
    httpserver::json(
        StatusCode::BAD_REQUEST,
        &InvalidOrg {
            error: "Invalid org parameter",
            default_org: "hololive",
            supported_orgs: &SUPPORTED_ORG_PARAMS,
        },
    )
}
