use std::sync::LazyLock;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
use hololive_render::schedulecard::Template;
use hololive_shared::httpserver::Reply;
use hololive_shared::rfc3339::Timestamp;
use http::StatusCode;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::super::Collect;
use super::super::reply;
use super::super::request::Call;
use super::super::router::Poster;
use super::views::timestamp;
use super::{INVALID_BODY, decode, parse_id, poster_id, store_error};
use crate::scheduleposter::{
    self, Error, Korean, MAX_CHANGE_ITEMS, MAX_ROWS, ManualUpload, SlotEdit, SlotKey, Store,
};

const MAX_IMAGE_BYTES: usize = 750_000;
const MAX_POST_URL_CHARS: usize = 2048;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

static CHANNEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^UC[A-Za-z0-9_-]{22}$").expect("channel pattern compiles"));
static POST_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[^\x00-\x20\x7F](?:[^\x00-\x1F\x7F]*[^\x00-\x20\x7F])?$")
        .expect("post URL pattern compiles")
});
static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{4}|[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)$")
        .expect("base64 pattern compiles")
});

#[derive(Serialize)]
struct TemplateView {
    template: &'static str,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct TemplateChange {
    expected_template: String,
    template: String,
}

pub(super) async fn card_template(store: &Store, route: Poster, call: &Call) -> Reply {
    let Some(member_id) = call
        .param
        .parse::<i32>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == call.param)
    else {
        return reply::bad_request("invalid member id");
    };
    let outcome = if route == Poster::CardTemplate {
        store.member_card_template(member_id).await
    } else {
        let request = match decode::<TemplateChange>(call) {
            Ok(request) => request,
            Err(rejected) => return rejected,
        };
        let (Ok(expected), Ok(selected)) = (
            request.expected_template.parse::<Template>(),
            request.template.parse::<Template>(),
        ) else {
            return reply::bad_request("invalid schedule card template");
        };
        store
            .set_member_card_template(member_id, expected, selected)
            .await
            .map(|()| selected)
    };
    match outcome {
        Ok(template) => reply::ok(&TemplateView {
            template: template.as_str(),
        }),
        Err(Error::UnknownMember) => reply::error(StatusCode::NOT_FOUND, "member not found"),
        Err(error) => store_error("member schedule card template", &error),
    }
}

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

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Upload {
    channel_id: String,
    post_url: String,
    image: String,
}

impl Upload {
    fn image(&self) -> Option<Vec<u8>> {
        let valid = CHANNEL.is_match(&self.channel_id)
            && self.post_url.chars().count() <= MAX_POST_URL_CHARS
            && POST_URL.is_match(&self.post_url)
            && self.image.len() <= MAX_IMAGE_BYTES.div_ceil(3) * 4
            && IMAGE.is_match(&self.image);
        valid.then(|| BASE64.decode(&self.image).ok()).flatten()
    }
}

#[derive(Serialize)]
struct Uploaded {
    id: String,
    created: bool,
}

pub(super) async fn handle(store: &Store, route: Poster, call: &Call) -> Reply {
    match route {
        Poster::Upload => upload(store, call).await,
        Poster::Memo => memo(store).await,
        Poster::SaveMemo => save_memo(store, call).await,
        _ => polish(store, route, call).await,
    }
}

async fn upload(store: &Store, call: &Call) -> Reply {
    let request = match decode::<Upload>(call) {
        Ok(request) => request,
        Err(rejected) => return rejected,
    };
    let Some(data) = request.image() else {
        return reply::bad_request(INVALID_BODY);
    };
    let image = match scheduleposter::sniff_image(data) {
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
                let trimmed =
                    |items: &[String]| items.iter().map(|item| item.trim().to_owned()).collect();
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
