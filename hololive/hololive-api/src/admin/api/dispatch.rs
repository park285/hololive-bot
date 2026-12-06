use hololive_shared::httpserver::Reply;
use http::{HeaderValue, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::reply;
use super::request::{Body, Call};
use super::router::Dispatch;
use crate::admin::dispatchops::{
    DeliveryId, Error, Filter, FilterInput, Repository, RequeueRequest, SettleRequest,
};

const BODY_LIMIT: u64 = 64 << 10;
const FILTERS: [&str; 6] = [
    "status",
    "roomId",
    "channelId",
    "beforeId",
    "alarmType",
    "errorCode",
];

pub(super) const fn body_limit(route: Dispatch) -> u64 {
    match route {
        Dispatch::Requeue | Dispatch::Settle => BODY_LIMIT,
        _ => 0,
    }
}

pub(super) async fn handle(repository: &Repository, route: Dispatch, call: &Call) -> Reply {
    let mut reply = respond(repository, route, call).await;
    reply.headers_mut().insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    reply
}

const fn allowed_keys(route: Dispatch) -> &'static [&'static str] {
    match route {
        Dispatch::Deliveries => &FILTERS,
        Dispatch::Actions => &["beforeId"],
        _ => &[],
    }
}

async fn respond(repository: &Repository, route: Dispatch, call: &Call) -> Reply {
    if !query_allowed(call, allowed_keys(route)) {
        return reply::bad_request("invalid dispatch query");
    }
    match route {
        Dispatch::Summary | Dispatch::Failures => overview(repository, route).await,
        Dispatch::Deliveries => deliveries(repository, call).await,
        Dispatch::Delivery => detail(repository, call).await,
        Dispatch::Actions => actions(repository, call).await,
        Dispatch::Requeue | Dispatch::Settle => mutate(repository, route, call).await,
    }
}

async fn overview(repository: &Repository, route: Dispatch) -> Reply {
    if route == Dispatch::Summary {
        outcome(repository.summary().await)
    } else {
        outcome(repository.failures().await)
    }
}

async fn mutate(repository: &Repository, route: Dispatch, call: &Call) -> Reply {
    if route == Dispatch::Requeue {
        requeue(repository, call).await
    } else {
        settle(repository, call).await
    }
}

fn query_allowed(call: &Call, allowed: &[&str]) -> bool {
    let query = call.query();
    query.valid
        && query.keys().into_iter().all(|key| {
            allowed.contains(&key) && query.values(key).count() == 1 && !query.get(key).is_empty()
        })
}

async fn detail(repository: &Repository, call: &Call) -> Reply {
    match DeliveryId::parse(&call.param) {
        Ok(id) => outcome(repository.detail(id).await),
        Err(error) => failure(&error),
    }
}

async fn deliveries(repository: &Repository, call: &Call) -> Reply {
    let query = call.query();
    let input = FilterInput {
        status: query.get("status").to_owned(),
        room_id: query.get("roomId").to_owned(),
        channel_id: query.get("channelId").to_owned(),
        before_id: query.get("beforeId").to_owned(),
        alarm_type: query.get("alarmType").to_owned(),
        error_code: query.get("errorCode").to_owned(),
    };
    match Filter::parse(input) {
        Ok(filter) => outcome(repository.list(&filter).await),
        Err(error) => failure(&error),
    }
}

async fn actions(repository: &Repository, call: &Call) -> Reply {
    let id = match DeliveryId::parse(&call.param) {
        Ok(id) => id,
        Err(error) => return failure(&error),
    };
    let query = call.query();
    let before = match query.get("beforeId") {
        "" => None,
        raw => match DeliveryId::parse(raw) {
            Ok(before) => Some(before),
            Err(error) => return failure(&error),
        },
    };
    outcome(repository.actions(id, before).await)
}

async fn requeue(repository: &Repository, call: &Call) -> Reply {
    let (id, request) = match mutation::<RequeueRequest>(call) {
        Ok(decoded) => decoded,
        Err(rejected) => return rejected,
    };
    match request.validate(id) {
        Ok(replay) => outcome(repository.requeue(id, &replay).await),
        Err(error) => failure(&error),
    }
}

async fn settle(repository: &Repository, call: &Call) -> Reply {
    let (id, request) = match mutation::<SettleRequest>(call) {
        Ok(decoded) => decoded,
        Err(rejected) => return rejected,
    };
    match request.validate(id) {
        Ok(settle) => outcome(repository.settle(id, &settle).await),
        Err(error) => failure(&error),
    }
}

fn mutation<T: DeserializeOwned>(call: &Call) -> Result<(DeliveryId, T), Reply> {
    let id = DeliveryId::parse(&call.param).map_err(|error| failure(&error))?;
    if !call.json_media() {
        return Err(reply::error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "application/json required",
        ));
    }
    match call.body() {
        Body::Decoded(request) => Ok((id, request)),
        Body::TooLarge => Err(reply::error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "dispatch request body too large",
        )),
        Body::Invalid => Err(reply::bad_request("invalid dispatch request body")),
    }
}

fn outcome<T: Serialize>(result: Result<T, Error>) -> Reply {
    match result {
        Ok(value) => reply::ok(&value),
        Err(error) => failure(&error),
    }
}

fn failure(error: &Error) -> Reply {
    let (status, message) = match error {
        Error::InvalidInput => (StatusCode::BAD_REQUEST, "invalid dispatch operation input"),
        Error::NotFound => (StatusCode::NOT_FOUND, "dispatch delivery not found"),
        Error::Conflict => (
            StatusCode::CONFLICT,
            "delivery or send unit changed; refresh before another attempt",
        ),
        Error::Db { .. } => {
            tracing::error!(error = %hololive_shared::failure::render(error), "dispatch operation failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "dispatch operation failed; refresh the delivery and audit history before another attempt",
            )
        }
    };
    reply::error(status, message)
}
