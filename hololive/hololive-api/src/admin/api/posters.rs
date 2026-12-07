mod edits;
mod views;

use std::sync::LazyLock;

use hololive_shared::httpserver::Reply;
use http::StatusCode;
use http::header::CONTENT_TYPE;
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use time::macros::{format_description, offset};
use time::{Date, OffsetDateTime};

use super::Api;
use super::reply;
use super::request::Call;
use super::router::Poster;
use crate::scheduleposter::{Error, ReviewStatus, Store, Week};

use views::{PostView, PosterView, RowsView};

const CHANGE_BODY_LIMIT: u64 = 4 << 10;
const TEXT_BODY_LIMIT: u64 = 64 << 10;
const UPLOAD_BODY_LIMIT: u64 = 1 << 20;
const LIST_LIMIT: i64 = 50;
const WEEK_LIMIT: i64 = 100;
const INVALID_BODY: &str = "invalid schedule poster request body";

static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[0-9]{4}-[0-9]{2}-[0-9]{2}$").expect("date pattern compiles"));

pub(super) const fn body_limit(route: Poster) -> u64 {
    match route {
        Poster::SetCardTemplate
        | Poster::Collect
        | Poster::Revoke
        | Poster::Restore
        | Poster::RequestRows
        | Poster::Confirm
        | Poster::Week
        | Poster::Reject => CHANGE_BODY_LIMIT,
        Poster::SaveMemo | Poster::PolishRow | Poster::PolishChange => TEXT_BODY_LIMIT,
        Poster::Upload => UPLOAD_BODY_LIMIT,
        Poster::CardTemplate
        | Poster::Summary
        | Poster::Memo
        | Poster::List
        | Poster::Get
        | Poster::Image
        | Poster::Changes
        | Poster::Rows => 0,
    }
}

pub(super) async fn handle(api: &Api, route: Poster, call: &Call) -> Reply {
    let store = &api.deps.posters;
    match route {
        Poster::CardTemplate | Poster::SetCardTemplate => {
            edits::card_template(store, route, call).await
        }
        Poster::Collect => edits::collect(api.deps.collect.as_ref(), call),
        Poster::Upload
        | Poster::Memo
        | Poster::SaveMemo
        | Poster::PolishRow
        | Poster::PolishChange => edits::handle(store, route, call).await,
        Poster::Revoke
        | Poster::Restore
        | Poster::RequestRows
        | Poster::Reject
        | Poster::Confirm
        | Poster::Week => mutate(store, route, call).await,
        Poster::Summary | Poster::List => browse(store, route, call).await,
        Poster::Get | Poster::Image | Poster::Changes | Poster::Rows => {
            read(store, route, call, (api.deps.now)()).await
        }
    }
}

pub(super) fn parse_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == raw)
}

fn poster_id(call: &Call) -> Result<i64, Reply> {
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

pub(super) fn store_error(action: &str, error: &Error) -> Reply {
    let conflict = |message: &str, code: &str| reply::coded(StatusCode::CONFLICT, message, code);
    match error {
        Error::InvalidKorean(_) | Error::InvalidMemo => reply::bad_request(INVALID_BODY),
        Error::NotFound => reply::error(StatusCode::NOT_FOUND, "schedule poster not found"),
        Error::RevisionConflict => conflict(
            "schedule poster changed; refresh before retrying",
            "revision_conflict",
        ),
        Error::LeaseLost => conflict("schedule poster notice lease lost", "lease_lost"),
        Error::InvalidState => conflict(
            "schedule poster state does not allow this change",
            "invalid_state",
        ),
        Error::UnknownMember => conflict("schedule poster member not found", "unknown_member"),
        Error::UnsupportedImage => conflict(
            "schedule poster image must be JPEG, PNG or WebP",
            "unsupported_image",
        ),
        Error::InvalidWeek => conflict(
            "week must span at most 7 days within 7 days of the post",
            "invalid_week",
        ),
        Error::Invalid(_) | Error::Corrupt { .. } | Error::Db { .. } => {
            tracing::error!(error = %hololive_shared::failure::render(error), "{action}");
            reply::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "schedule poster operation failed",
            )
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SummaryView {
    pending_count: i64,
    latest_candidate_id: String,
}

async fn summary(store: &Store) -> Reply {
    match store.summary().await {
        Ok(summary) => reply::ok(&SummaryView {
            pending_count: summary.pending_count,
            latest_candidate_id: summary
                .latest_candidate_id
                .filter(|id| *id > 0)
                .map_or_else(String::new, |id| id.to_string()),
        }),
        Err(error) => store_error("load schedule poster summary", &error),
    }
}

#[derive(Serialize)]
struct Posters<'a> {
    posters: Vec<PosterView<'a>>,
}

async fn list(store: &Store, call: &Call) -> Reply {
    let query = call.query();
    let status = query.get("status").parse::<ReviewStatus>().ok();
    let Some(status) = status.filter(|_| query.valid && query.values("status").count() == 1) else {
        return reply::bad_request("status must be one review status");
    };
    let listed = if query.has("weekStart") {
        let single = query.keys().len() == 2
            && query.values("weekStart").count() == 1
            && status == ReviewStatus::Confirmed;
        let week_start = if single {
            parse_date(query.get("weekStart"))
        } else {
            None
        };
        let Some(week_start) = week_start else {
            return reply::bad_request(
                "weekStart must be one YYYY-MM-DD date with status=confirmed",
            );
        };
        store.list_week(week_start, WEEK_LIMIT).await
    } else if query.keys().len() == 1 {
        store.list(status, LIST_LIMIT).await
    } else {
        return reply::bad_request("weekStart must be one YYYY-MM-DD date with status=confirmed");
    };
    match listed {
        Ok(posters) => reply::ok(&Posters {
            posters: posters.iter().map(PosterView::from).collect(),
        }),
        Err(error) => store_error("list schedule posters", &error),
    }
}

fn parse_date(raw: &str) -> Option<Date> {
    if !DATE.is_match(raw) {
        return None;
    }
    Date::parse(raw, format_description!("[year]-[month]-[day]")).ok()
}

#[derive(Serialize)]
struct Posts<'a> {
    posts: Vec<PostView<'a>>,
}

async fn browse(store: &Store, route: Poster, call: &Call) -> Reply {
    if route == Poster::Summary {
        summary(store).await
    } else {
        list(store, call).await
    }
}

async fn read(store: &Store, route: Poster, call: &Call, now: OffsetDateTime) -> Reply {
    let id = match poster_id(call) {
        Ok(id) => id,
        Err(rejected) => return rejected,
    };
    match route {
        Poster::Image => image(store, id).await,
        Poster::Changes => changes(store, id).await,
        Poster::Rows => rows(store, id, now).await,
        _ => match store.get(id).await {
            Ok(poster) => reply::ok(&PosterView::from(&poster)),
            Err(error) => store_error("get schedule poster", &error),
        },
    }
}

async fn changes(store: &Store, id: i64) -> Reply {
    match store.poster_posts(id).await {
        Ok(posts) => reply::ok(&Posts {
            posts: posts.iter().map(PostView::from).collect(),
        }),
        Err(error) => store_error("list schedule poster posts", &error),
    }
}

async fn rows(store: &Store, id: i64, now: OffsetDateTime) -> Reply {
    let today = now.to_offset(offset!(+9)).date();
    match store.poster_rows(id, today).await {
        Ok(schedule) => reply::ok(&RowsView::new(&schedule, &schedule.slots(), today)),
        Err(error) => store_error("load schedule poster rows", &error),
    }
}

async fn image(store: &Store, id: i64) -> Reply {
    match store.image(id).await {
        Ok(Some(image)) => {
            let mut reply = http::Response::new(bytes::Bytes::from(image.data));
            reply.headers_mut().insert(
                CONTENT_TYPE,
                http::HeaderValue::from_static(image.mime.as_str()),
            );
            reply
        }
        Ok(None) => reply::error(StatusCode::NOT_FOUND, "schedule poster image not stored"),
        Err(error) => store_error("get schedule poster image", &error),
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct RevisionChange {
    expected_revision: String,
    week_start: String,
    week_end: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct RevisionOnly {
    expected_revision: String,
}

#[derive(Serialize)]
struct Revised {
    id: String,
    revision: String,
}

async fn mutate(store: &Store, route: Poster, call: &Call) -> Reply {
    if matches!(route, Poster::Revoke | Poster::Restore) {
        change_post(store, route, call).await
    } else {
        change(store, route, call).await
    }
}

struct RevisionRequest {
    id: i64,
    revision: i64,
    change: RevisionChange,
}

fn revision_change(route: Poster, call: &Call) -> Result<RevisionRequest, Reply> {
    let id = poster_id(call)?;
    let request = if matches!(route, Poster::Confirm | Poster::Week) {
        decode::<RevisionChange>(call)?
    } else {
        let request = decode::<RevisionOnly>(call)?;
        RevisionChange {
            expected_revision: request.expected_revision,
            ..RevisionChange::default()
        }
    };
    let revision = request
        .expected_revision
        .parse::<i64>()
        .ok()
        .filter(|revision| *revision > 0)
        .ok_or_else(|| reply::bad_request(INVALID_BODY))?;
    Ok(RevisionRequest {
        id,
        revision,
        change: request,
    })
}

async fn change(store: &Store, route: Poster, call: &Call) -> Reply {
    let request = match revision_change(route, call) {
        Ok(decoded) => decoded,
        Err(rejected) => return rejected,
    };
    match apply(store, route, &request).await {
        Ok(Ok(next)) => reply::ok(&Revised {
            id: request.id.to_string(),
            revision: next.to_string(),
        }),
        Ok(Err(error)) => store_error("change schedule poster", &error),
        Err(rejected) => rejected,
    }
}

async fn apply(
    store: &Store,
    route: Poster,
    request: &RevisionRequest,
) -> Result<Result<i64, Error>, Reply> {
    let RevisionRequest { id, revision, .. } = *request;
    Ok(match route {
        Poster::RequestRows => store.request_rows(id, revision).await,
        Poster::Reject => store.reject(id, revision).await,
        Poster::Confirm => store.confirm(id, revision, week(&request.change)?).await,
        _ => {
            store
                .update_week(id, revision, week(&request.change)?)
                .await
        }
    })
}

fn week(request: &RevisionChange) -> Result<Week, Reply> {
    if !DATE.is_match(&request.week_start) || !DATE.is_match(&request.week_end) {
        return Err(reply::bad_request(INVALID_BODY));
    }
    let (Some(start), Some(end)) = (
        parse_date(&request.week_start),
        parse_date(&request.week_end),
    ) else {
        return Err(store_error("change schedule poster", &Error::InvalidWeek));
    };
    Week::new(start, end).map_err(|error| store_error("change schedule poster", &error))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct PostChange {
    post_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PostChanged {
    id: String,
    post_id: String,
}

async fn change_post(store: &Store, route: Poster, call: &Call) -> Reply {
    let id = match poster_id(call) {
        Ok(id) => id,
        Err(rejected) => return rejected,
    };
    let request = match decode::<PostChange>(call) {
        Ok(request) => request,
        Err(rejected) => return rejected,
    };
    let Some(post_id) = parse_id(&request.post_id) else {
        return reply::bad_request(INVALID_BODY);
    };
    let (applied, action) = if route == Poster::Revoke {
        (
            store.revoke_post(id, post_id).await,
            "revoke schedule poster post",
        )
    } else {
        (
            store.restore_post(id, post_id).await,
            "restore schedule poster post",
        )
    };
    match applied {
        Ok(()) => reply::ok(&PostChanged {
            id: id.to_string(),
            post_id: post_id.to_string(),
        }),
        Err(error) => store_error(action, &error),
    }
}
