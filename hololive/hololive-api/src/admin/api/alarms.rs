use hololive_shared::contracts::alarm::subscription::{Entry, Unsubscribe};
use hololive_shared::httpserver::Reply;
use hololive_shared::privacylog;
use serde::{Deserialize, Serialize};

use super::Api;
use super::reply;
use super::request::Call;
use super::router::Alarm;
use crate::{activity, alarmhttp};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryView<'a> {
    room_id: &'a str,
    room_name: &'a str,
    channel_id: &'a str,
    member_name: &'a str,
}

impl<'a> From<&'a Entry> for EntryView<'a> {
    fn from(entry: &'a Entry) -> Self {
        Self {
            room_id: &entry.room_id,
            room_name: &entry.room_name,
            channel_id: &entry.channel_id,
            member_name: &entry.member_name,
        }
    }
}

#[derive(Serialize)]
struct Listed<'a> {
    status: &'a str,
    alarms: Vec<EntryView<'a>>,
}

#[derive(Serialize)]
struct Removed<'a> {
    status: &'a str,
    removed: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Removal {
    room_id: String,
    channel_id: String,
}

pub(super) async fn handle(api: &Api, route: Alarm, call: &Call) -> Reply {
    match route {
        Alarm::List => list(api).await,
        Alarm::Delete => delete(api, call).await,
    }
}

async fn list(api: &Api) -> Reply {
    match alarmhttp::within(api.deadline(), api.deps.alarms.entries()).await {
        Ok(entries) => reply::ok(&Listed {
            status: "ok",
            alarms: entries.iter().map(EntryView::from).collect(),
        }),
        Err(error) => reply::internal("Failed to get alarms", &error),
    }
}

async fn delete(api: &Api, call: &Call) -> Reply {
    let Some(request) = call
        .decode::<Removal>()
        .filter(|request| !request.room_id.is_empty() && !request.channel_id.is_empty())
    else {
        return reply::bad_request("invalid request body");
    };
    let unsubscribe = Unsubscribe {
        room_id: request.room_id,
        channel_id: request.channel_id,
        ..Unsubscribe::default()
    };
    let removed =
        alarmhttp::within(api.deadline(), api.deps.alarms.unsubscribe(&unsubscribe)).await;
    match removed {
        Ok(removed) => {
            activity!(
                "alarm_delete",
                "Alarm deleted",
                room_id = privacylog::identifier_token(&unsubscribe.room_id),
                channel_id = unsubscribe.channel_id.as_str(),
            );
            reply::ok(&Removed {
                status: "ok",
                removed,
            })
        }
        Err(error) => reply::internal("Failed to delete alarm", &error),
    }
}
