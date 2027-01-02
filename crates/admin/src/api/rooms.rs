mod pauses;

use hololive_api_shared::acl::{self, Mode};
use hololive_http::httpserver::Reply;
use hololive_shared::failure;
use http::StatusCode;
use iris_client::RoomSummary;
use serde::{Deserialize, Serialize};

use super::context::Api;
use super::reply;
use super::request::Call;
use super::router::Room;
use crate::activity;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed<'a> {
    status: &'a str,
    rooms: &'a [String],
    acl_enabled: bool,
    acl_mode: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Joined {
    chat_id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    member_count: i64,
}

impl From<&RoomSummary> for Joined {
    fn from(summary: &RoomSummary) -> Self {
        Self {
            chat_id: summary.chat_id.to_string(),
            name: summary.link_name.clone().unwrap_or_default(),
            kind: summary.kind.clone().unwrap_or_default(),
            member_count: summary.active_members_count.unwrap_or_default(),
        }
    }
}

#[derive(Serialize)]
struct JoinedList<'a> {
    status: &'a str,
    rooms: Vec<Joined>,
}

#[derive(Serialize)]
struct RoomOutcome<'a> {
    status: &'a str,
    message: &'a str,
    changed: bool,
}

#[derive(Serialize)]
struct AclUpdated<'a> {
    status: &'a str,
    message: &'a str,
    enabled: bool,
    mode: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RoomChange {
    room: String,
    mode: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AclChange {
    enabled: Option<bool>,
    mode: Option<String>,
}

#[derive(Clone, Copy)]
enum Direction {
    Add,
    Remove,
}

impl Direction {
    const fn messages(self) -> [&'static str; 4] {
        match self {
            Self::Add => [
                "Failed to add room",
                "Room added successfully",
                "Room already exists",
                "room_add",
            ],
            Self::Remove => [
                "Failed to remove room",
                "Room removed successfully",
                "Room not found",
                "room_remove",
            ],
        }
    }
}

pub(super) async fn handle(api: &Api, route: Room, call: &Call) -> Reply {
    match route {
        Room::List => list(api),
        Room::Joined => joined(api).await,
        Room::Add => change(api, call, Direction::Add).await,
        Room::Remove => change(api, call, Direction::Remove).await,
        Room::Acl => set_acl(api, call).await,
        Room::Pauses => pauses::list(&api.deps.pauses).await,
        Room::Resume => pauses::resume(&api.deps.pauses, &call.param).await,
    }
}

fn list(api: &Api) -> Reply {
    let status = api.deps.acl.status();
    reply::ok(&Listed {
        status: "ok",
        rooms: &status.rooms,
        acl_enabled: status.enabled,
        acl_mode: status.mode.into_str(),
    })
}

async fn joined(api: &Api) -> Reply {
    let Some(rooms) = &api.deps.rooms else {
        return reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "iris room listing not available",
        );
    };
    match rooms.get_rooms().await {
        Ok(listed) => reply::ok(&JoinedList {
            status: "ok",
            rooms: listed.rooms.iter().map(Joined::from).collect(),
        }),
        Err(error) => {
            tracing::error!(error = %failure::render(&error), "Failed to list joined rooms from Iris");
            reply::error(StatusCode::BAD_GATEWAY, "Failed to list joined rooms")
        }
    }
}

fn parse_mode(raw: &str) -> Result<Mode, Reply> {
    raw.parse().map_err(|_| {
        tracing::warn!(mode = raw, "Invalid ACL mode");
        reply::bad_request("invalid ACL mode")
    })
}

async fn change(api: &Api, call: &Call, direction: Direction) -> Reply {
    let Some(request) = call
        .decode::<RoomChange>()
        .filter(|request| !request.room.is_empty() && !request.mode.is_empty())
    else {
        return reply::bad_request("invalid request body");
    };
    let mode = match parse_mode(&request.mode) {
        Ok(mode) => mode,
        Err(rejected) => return rejected,
    };
    let acl = &api.deps.acl;
    let applied = match direction {
        Direction::Add => acl.add_room(mode, &request.room).await,
        Direction::Remove => acl.remove_room(mode, &request.room).await,
    };
    let [failed, changed, unchanged, kind] = direction.messages();
    match applied {
        Err(acl::Error::InvalidRoom) => {
            reply::bad_request("room must be a chat ID (signed 64-bit integer)")
        }
        Err(acl::Error::ModeChanged) => {
            reply::coded(StatusCode::CONFLICT, "ACL mode changed", "acl_mode_changed")
        }
        Err(error) => reply::internal(failed, &error),
        Ok(false) => reply::ok(&RoomOutcome {
            status: "ok",
            message: unchanged,
            changed: false,
        }),
        Ok(true) => {
            activity!(
                kind,
                changed_summary(direction),
                room = request.room.as_str()
            );
            reply::ok(&RoomOutcome {
                status: "ok",
                message: changed,
                changed: true,
            })
        }
    }
}

const fn changed_summary(direction: Direction) -> &'static str {
    match direction {
        Direction::Add => "Room added to ACL list: ",
        Direction::Remove => "Room removed from ACL list: ",
    }
}

async fn set_acl(api: &Api, call: &Call) -> Reply {
    let Some(request) = call.decode::<AclChange>() else {
        return reply::bad_request("invalid request body");
    };
    if request.enabled.is_none() && request.mode.is_none() {
        return reply::bad_request("at least one of 'enabled' or 'mode' must be provided");
    }
    let mode = match request.mode.as_deref().map(parse_mode).transpose() {
        Ok(mode) => mode,
        Err(rejected) => return rejected,
    };
    let acl = &api.deps.acl;
    let before = acl.status();
    if let Err(rejected) = apply_acl(acl, request.enabled, mode).await {
        let after = acl.status();
        if after.enabled != before.enabled || after.mode != before.mode {
            activity!(
                "acl_update",
                "Room ACL updated before later step failed",
                enabled = after.enabled,
                mode = after.mode.into_str(),
                partial = true,
            );
        }
        return rejected;
    }
    let status = acl.status();
    tracing::info!(
        enabled = status.enabled,
        mode = status.mode.into_str(),
        "Room ACL updated"
    );
    activity!(
        "acl_update",
        "Room ACL updated",
        enabled = status.enabled,
        mode = status.mode.into_str(),
    );
    reply::ok(&AclUpdated {
        status: "ok",
        message: "ACL setting updated successfully",
        enabled: status.enabled,
        mode: status.mode.into_str(),
    })
}

async fn apply_acl(acl: &acl::Acl, enabled: Option<bool>, mode: Option<Mode>) -> Result<(), Reply> {
    if let Some(enabled) = enabled {
        acl.set_enabled(enabled)
            .await
            .map_err(|error| reply::internal("Failed to set ACL enabled", &error))?;
    }
    if let Some(mode) = mode {
        acl.set_mode(mode)
            .await
            .map_err(|error| reply::internal("Failed to set ACL mode", &error))?;
    }
    Ok(())
}
