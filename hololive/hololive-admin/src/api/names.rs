use std::time::{Duration, Instant};

use hololive_api_shared::alarmhttp;
use hololive_shared::contracts::alarm::normalize_room_name;
use hololive_shared::httpserver::Reply;
use hololive_shared::privacylog;
use serde::{Deserialize, Serialize};

use super::reply;
use super::request::Call;
use crate::activity;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RoomName {
    room_id: String,
    room_name: Option<String>,
}

#[derive(Serialize)]
struct Named<'a> {
    status: &'a str,
    message: &'a str,
}

fn requested(call: &Call) -> Option<(String, String)> {
    let request = call
        .decode::<RoomName>()
        .filter(|request| !request.room_id.is_empty())?;
    Some((request.room_id, request.room_name?))
}

pub(super) async fn room_name(alarms: &alarmhttp::Client, call: &Call, budget: Duration) -> Reply {
    let Some((room_id, name)) = requested(call) else {
        tracing::warn!("Invalid request body");
        return reply::bad_request("invalid request body");
    };
    let (room_id, name) = match normalize_room_name(&room_id, &name) {
        Ok(normalized) => normalized,
        Err(error) => {
            tracing::warn!(%error, "Invalid room name request");
            return reply::bad_request("invalid request body");
        }
    };
    let deadline = Instant::now() + budget;
    if let Err(error) = alarmhttp::within(deadline, alarms.name_room(room_id, name)).await {
        return reply::internal("Failed to set room name", &error);
    }
    named(room_id, name)
}

fn named(room_id: &str, name: &str) -> Reply {
    let token = privacylog::identifier_token(room_id);
    if name.is_empty() {
        tracing::info!(room_id = %token, "Room name cleared");
        activity!("name_update", "Room name cleared", room_id = token);
        return reply::ok(&Named {
            status: "ok",
            message: "Room name cleared",
        });
    }
    let pseudonym = privacylog::pseudonym(name);
    tracing::info!(room_id = %token, room_name = %pseudonym, "Room name set");
    activity!(
        "name_update",
        "Room name set",
        room_id = token,
        room_name = pseudonym
    );
    reply::ok(&Named {
        status: "ok",
        message: "Room name set successfully",
    })
}
