use hololive_api_shared::alarmhttp;
use hololive_http::httpserver::Reply;
use hololive_model::contracts::alarm::subscription::{
    Entry, EntryCursor, EntryPageRequest, MAX_CHANNEL_ID_LENGTH, RoomSubscription, Unsubscribe,
};
use hololive_model::contracts::alarm::{AlarmKind, MAX_ROOM_ID_LENGTH};
use hololive_shared::{mekparkhost, privacylog};
use serde::{Deserialize, Serialize};

use super::context::Api;
use super::reply;
use super::request::Call;
use super::router::{Alarm, AlarmTarget};
use crate::activity;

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
#[serde(rename_all = "camelCase")]
struct CursorView<'a> {
    room_id: &'a str,
    channel_id: &'a str,
}

#[derive(Serialize)]
struct Page<'a> {
    status: &'a str,
    alarms: Vec<EntryView<'a>>,
    next: Option<CursorView<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoomDetail<'a> {
    status: &'a str,
    room_id: &'a str,
    subscriptions: Vec<SubscriptionView<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionView<'a> {
    channel_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    host_id: &'a str,
    member_name: &'a str,
    alarm_types: &'a [AlarmKind],
}

impl<'a> From<&'a RoomSubscription> for SubscriptionView<'a> {
    fn from(subscription: &'a RoomSubscription) -> Self {
        Self {
            channel_id: &subscription.channel_id,
            host_id: &subscription.host_id,
            member_name: &subscription.member_name,
            alarm_types: &subscription.alarm_types,
        }
    }
}

#[derive(Serialize)]
struct Removed<'a> {
    status: &'a str,
    removed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    #[serde(rename = "roomId")]
    room: String,
    #[serde(rename = "channelId")]
    channel: String,
    #[serde(rename = "hostId", default, deserialize_with = "present_host")]
    host: Option<String>,
}

fn present_host<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn valid_id(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && !value.contains('\0') && value.trim().chars().count() <= max
}

impl Removal {
    fn into_request(self, target: AlarmTarget) -> Option<Unsubscribe> {
        if !valid_id(&self.room, MAX_ROOM_ID_LENGTH)
            || !valid_id(&self.channel, MAX_CHANNEL_ID_LENGTH)
        {
            return None;
        }
        let channel_id = self.channel.trim().to_owned();
        let host_id = match (target, self.host) {
            (AlarmTarget::Channel, None) => String::new(),
            (AlarmTarget::Host, Some(host)) => {
                mekparkhost::subscription_host(&channel_id, &host)?;
                host
            }
            _ => return None,
        };
        Some(Unsubscribe {
            room_id: self.room.trim().to_owned(),
            channel_id,
            host_id,
            ..Unsubscribe::default()
        })
    }
}

pub(super) async fn handle(api: &Api, route: Alarm, call: &Call) -> Reply {
    match route {
        Alarm::List => list(api).await,
        Alarm::Page => page(api, call).await,
        Alarm::Room => room(api, call).await,
        Alarm::Delete(target) => delete(api, call, target).await,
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

fn page_request(call: &Call) -> Option<EntryPageRequest> {
    let query = call.query();
    if !query.single_values_only(&["limit", "afterRoomId", "afterChannelId"]) {
        return None;
    }
    let limit = if query.has("limit") {
        query.get("limit").parse().ok()?
    } else {
        100
    };
    let after = match (query.has("afterRoomId"), query.has("afterChannelId")) {
        (false, false) => None,
        (true, true) => Some(EntryCursor {
            room_id: query.get("afterRoomId").to_owned(),
            channel_id: query.get("afterChannelId").to_owned(),
        }),
        _ => return None,
    };
    let request = EntryPageRequest { limit, after };
    request.valid().then_some(request)
}

async fn page(api: &Api, call: &Call) -> Reply {
    let Some(request) = page_request(call) else {
        return reply::bad_request("invalid alarm page");
    };
    match alarmhttp::within(api.deadline(), api.deps.alarms.entry_page(&request)).await {
        Ok(page) => reply::ok(&Page {
            status: "ok",
            alarms: page.entries.iter().map(EntryView::from).collect(),
            next: page.next.as_ref().map(|cursor| CursorView {
                room_id: &cursor.room_id,
                channel_id: &cursor.channel_id,
            }),
        }),
        Err(error) => reply::internal("Failed to get alarms", &error),
    }
}

async fn room(api: &Api, call: &Call) -> Reply {
    let query = call.query();
    let room_id = query.get("roomId").trim();
    if !query.single_values_only(&["roomId"]) || !valid_id(room_id, MAX_ROOM_ID_LENGTH) {
        return reply::bad_request("invalid roomId");
    }
    match alarmhttp::within(api.deadline(), api.deps.alarms.room_view(room_id)).await {
        Ok(subscriptions) => reply::ok(&RoomDetail {
            status: "ok",
            room_id,
            subscriptions: subscriptions.iter().map(SubscriptionView::from).collect(),
        }),
        Err(error) => reply::internal("Failed to get room subscriptions", &error),
    }
}

async fn delete(api: &Api, call: &Call, target: AlarmTarget) -> Reply {
    let Some(unsubscribe) = call
        .decode::<Removal>()
        .filter(|_| call.query.is_empty())
        .and_then(|request| request.into_request(target))
    else {
        return reply::bad_request("invalid request body");
    };
    let removed =
        alarmhttp::within(api.deadline(), api.deps.alarms.unsubscribe(&unsubscribe)).await;
    match removed {
        Ok(removed) => {
            activity!(
                "alarm_delete",
                if removed {
                    "Alarm deleted"
                } else {
                    "Alarm subscription not found"
                },
                room_id = privacylog::identifier_token(&unsubscribe.room_id),
                channel_id = unsubscribe.channel_id.as_str(),
                host_id = unsubscribe.host_id.as_str(),
                removed = removed,
            );
            reply::ok(&Removed {
                status: "ok",
                removed,
            })
        }
        Err(error) => reply::internal("Failed to delete alarm", &error),
    }
}
