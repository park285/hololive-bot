use hololive_shared::httpserver::Reply;
use hololive_shared::kakaoroom::{DeliveryPause, DeliveryPauses};
use hololive_shared::privacylog;
use serde::Serialize;

use super::super::reply;
use crate::activity;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PauseView<'a> {
    room_id: &'a str,
    reason: &'a str,
    paused_at: String,
}

impl<'a> From<&'a DeliveryPause> for PauseView<'a> {
    fn from(pause: &'a DeliveryPause) -> Self {
        Self {
            room_id: &pause.room_id,
            reason: &pause.reason,
            paused_at: reply::utc(pause.paused_at),
        }
    }
}

#[derive(Serialize)]
struct Listed<'a> {
    status: &'a str,
    pauses: Vec<PauseView<'a>>,
}

#[derive(Serialize)]
struct Resumed<'a> {
    status: &'a str,
    resumed: bool,
}

pub(super) async fn list(pauses: &DeliveryPauses) -> Reply {
    match pauses.list().await {
        Ok(listed) => reply::ok(&Listed {
            status: "ok",
            pauses: listed.iter().map(PauseView::from).collect(),
        }),
        Err(error) => reply::internal("Failed to list room delivery pauses", &error),
    }
}

pub(super) async fn resume(pauses: &DeliveryPauses, param: &str) -> Reply {
    let room_id = param.trim();
    if room_id.parse::<i64>().is_err() {
        return reply::bad_request("room must be a chat ID (signed 64-bit integer)");
    }
    match pauses.resume(room_id).await {
        Ok(resumed) => {
            if resumed {
                activity!(
                    "room_delivery_resume",
                    "Room delivery resumed: ",
                    room_id = privacylog::identifier_token(room_id),
                );
            }
            reply::ok(&Resumed {
                status: "ok",
                resumed,
            })
        }
        Err(error) => reply::internal("Failed to resume room delivery", &error),
    }
}
