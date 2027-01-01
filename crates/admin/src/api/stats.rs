use hololive_api_shared::alarmhttp;
use hololive_http::httpserver::Reply;
use hololive_shared::failure;
use hololive_store::member;
use http::StatusCode;
use serde::Serialize;

use super::context::Api;
use super::reply;

#[derive(Serialize)]
struct Stats<'a> {
    status: &'a str,
    members: i64,
    alarms: u64,
    rooms: usize,
    version: &'a str,
    uptime: String,
}

pub(super) async fn handle(api: &Api) -> Reply {
    let deadline = api.deadline();
    let members = Box::pin(async {
        let lease = api.member_lease(deadline).await?;
        member::count(&lease).await
    });
    let alarms = alarmhttp::within(deadline, api.deps.alarms.count());
    let (members, alarms) = tokio::join!(members, alarms);
    let (members, alarms) = match (members, alarms) {
        (Ok(members), Ok(alarms)) => (members, alarms),
        (members, alarms) => {
            tracing::error!(
                member_error = %members.err().map_or_else(String::new, |error| failure::render(&error)),
                alarm_error = %alarms.err().map_or_else(String::new, |error| failure::render(&error)),
                "failed to collect stats"
            );
            return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "failed to collect stats");
        }
    };
    let health = &api.deps.health;
    reply::ok(&Stats {
        status: "ok",
        members,
        alarms,
        rooms: api.deps.acl.status().rooms.len(),
        version: health.version(),
        uptime: health.uptime(),
    })
}
