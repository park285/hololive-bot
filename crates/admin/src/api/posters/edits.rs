use std::sync::LazyLock;

use bytes::{Buf as _, Bytes};
use hololive_api_shared::scheduleposter::{
    self, Korean, MAX_CHANGE_ITEMS, MAX_ROWS, ManualUpload, SlotEdit, SlotKey, Store,
};
use hololive_http::httpserver::{Payload, Reply};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use http::StatusCode;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::super::context::Collect;
use super::super::reply;
use super::super::request::Call;
use super::super::router::Poster;
use super::views::timestamp;
use super::{
    failure::store_error,
    request::{INVALID_BODY, decode, parse_id, poster_id},
};

const MAX_IMAGE_BYTES: usize = 750_000;
const MAX_POST_URL_CHARS: usize = 2048;
const MAX_METADATA_BYTES: usize = 32 * 1024;

static CHANNEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^UC[A-Za-z0-9_-]{22}$").expect("channel pattern compiles"));
static POST_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[^\x00-\x20\x7F](?:[^\x00-\x1F\x7F]*[^\x00-\x20\x7F])?$")
        .expect("post URL pattern compiles")
});

#[derive(Serialize)]
struct Queued {
    queued: bool,
}

pub(super) fn collect(collect: Option<&Collect>, call: &Call) -> Reply {
    let Some(collect) = collect else {
        return reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "schedule poster collection unavailable",
        );
    };
    match decode::<Option<serde_json::Map<String, serde_json::Value>>>(call) {
        Ok(Some(fields)) if fields.is_empty() => reply::ok(&Queued { queued: collect() }),
        Ok(_) => reply::bad_request(INVALID_BODY),
        Err(rejected) => rejected,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Upload {
    channel_id: String,
    post_url: String,
}

impl Upload {
    fn parse(mut body: Bytes) -> Option<(Self, Bytes)> {
        let (size, rest) = body.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*size)).ok()?;
        if !(1..=MAX_METADATA_BYTES).contains(&length) {
            return None;
        }
        let (metadata, image) = rest.split_at_checked(length)?;
        if !(1..=MAX_IMAGE_BYTES).contains(&image.len()) {
            return None;
        }
        let request: Self = strictjson::decode(metadata).ok()?;
        if !CHANNEL.is_match(&request.channel_id)
            || request.post_url.chars().count() > MAX_POST_URL_CHARS
            || !POST_URL.is_match(&request.post_url)
        {
            return None;
        }
        body.advance(4 + length);
        Some((request, body))
    }
}

#[derive(Serialize)]
struct Uploaded {
    id: String,
    created: bool,
}

pub(super) async fn handle(store: &Store, route: Poster, call: Call) -> Reply {
    match route {
        Poster::Upload => upload(store, call).await,
        Poster::Memo => memo(store).await,
        Poster::SaveMemo => save_memo(store, &call).await,
        _ => polish(store, route, &call).await,
    }
}

async fn upload(store: &Store, call: Call) -> Reply {
    if !call
        .content_type
        .as_deref()
        .is_some_and(|media| media.eq_ignore_ascii_case("application/octet-stream"))
    {
        return reply::error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "application/octet-stream required",
        );
    }
    let Payload::Read(body) = call.payload else {
        return reply::bad_request(INVALID_BODY);
    };
    let Some((request, data)) = Upload::parse(body) else {
        return reply::bad_request(INVALID_BODY);
    };
    let image = match scheduleposter::sniff_image(data.into()) {
        Ok(image) => image,
        Err(error) => return store_error("upload schedule poster", &error),
    };
    let upload = ManualUpload {
        channel_id: request.channel_id,
        post_url: request.post_url,
        image,
    };
    match store.insert_manual(&upload).await {
        Ok((id, created)) => reply::ok(&Uploaded {
            id: id.to_string(),
            created,
        }),
        Err(error) => store_error("upload schedule poster", &error),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoView<'a> {
    body: &'a str,
    revision: String,
    updated_at: Option<String>,
}

async fn memo(store: &Store) -> Reply {
    match store.translation_memo().await {
        Ok(memo) => reply::ok(&MemoView {
            body: &memo.body,
            revision: memo.revision.to_string(),
            updated_at: memo.updated_at.map(timestamp),
        }),
        Err(error) => store_error("load schedule poster translation memo", &error),
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct MemoChange {
    expected_revision: String,
    body: String,
}

#[derive(Serialize)]
struct Revision {
    revision: String,
}

async fn save_memo(store: &Store, call: &Call) -> Reply {
    let request = match decode::<MemoChange>(call) {
        Ok(request) => request,
        Err(rejected) => return rejected,
    };
    let Some(revision) = request
        .expected_revision
        .parse::<i64>()
        .ok()
        .filter(|revision| *revision > 0)
    else {
        return reply::bad_request(INVALID_BODY);
    };
    let body = request.body.replace("\r\n", "\n").replace('\r', "\n");
    match store.save_translation_memo(revision, body.trim()).await {
        Ok(next) => reply::ok(&Revision {
            revision: next.to_string(),
        }),
        Err(error) => store_error("save schedule poster translation memo", &error),
    }
}

macro_rules! polish_request {
    ($name:ident { $($field:ident: $kind:ty),* $(,)? }) => {
        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields, rename_all = "camelCase")]
        struct $name {
            expected_updated_at: String,
            title_ko: String,
            with_ko: Vec<String>,
            place_ko: String,
            tags_ko: Vec<String>,
            note_ko: String,
            $($field: $kind),*
        }

        impl $name {
            fn edit(&self, key: Option<SlotKey>) -> Option<SlotEdit> {
                let trimmed = |items: &[String]| {
                    items.iter().map(|item| item.trim().to_owned()).collect::<Vec<String>>()
                };
                let seen: Timestamp = self.expected_updated_at.parse().ok()?;
                Some(SlotEdit {
                    key: key?,
                    seen: seen.get(),
                    korean: Korean {
                        title_ko: self.title_ko.trim().to_owned(),
                        with_ko: trimmed(&self.with_ko),
                        place_ko: self.place_ko.trim().to_owned(),
                        tags_ko: trimmed(&self.tags_ko),
                        note_ko: self.note_ko.trim().to_owned(),
                    },
                })
            }
        }
    };
}

polish_request!(RowPolish { ordinal: i64 });
polish_request!(AddedPolish {
    post_id: String,
    item: i64
});

impl RowPolish {
    fn key(&self) -> Option<SlotKey> {
        let rows = i64::try_from(MAX_ROWS).unwrap_or(i64::MAX);
        (1..=rows)
            .contains(&self.ordinal)
            .then(|| i32::try_from(self.ordinal).ok().map(SlotKey::Row))
            .flatten()
    }
}

impl AddedPolish {
    fn key(&self) -> Option<SlotKey> {
        let post_id = parse_id(&self.post_id)?;
        let item = i32::try_from(self.item)
            .ok()
            .filter(|item| (1..=MAX_CHANGE_ITEMS).contains(item))?;
        Some(SlotKey::Added { post_id, item })
    }
}

fn slot_edit(route: Poster, call: &Call) -> Result<SlotEdit, Reply> {
    let edit = if route == Poster::PolishRow {
        let request = decode::<RowPolish>(call)?;
        request.edit(request.key())
    } else {
        let request = decode::<AddedPolish>(call)?;
        request.edit(request.key())
    };
    edit.ok_or_else(|| reply::bad_request(INVALID_BODY))
}

#[derive(Serialize)]
struct Polished {
    id: String,
}

async fn polish(store: &Store, route: Poster, call: &Call) -> Reply {
    let id = match poster_id(call) {
        Ok(id) => id,
        Err(rejected) => return rejected,
    };
    let edit = match slot_edit(route, call) {
        Ok(edit) => edit,
        Err(rejected) => return rejected,
    };
    match store.polish_slot(id, &edit).await {
        Ok(()) => reply::ok(&Polished { id: id.to_string() }),
        Err(error) => store_error("polish schedule poster slot", &error),
    }
}
