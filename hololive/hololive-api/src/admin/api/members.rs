mod view;

use hololive_shared::httpserver::Reply;
use hololive_shared::member::{self, AliasKind, Error};
use http::StatusCode;
use serde::{Deserialize, Serialize};

use super::reply;
use super::request::Call;
use super::router::Member;
use super::{Api, MemberChange};
use crate::activity;

const ALIAS_MAX_CHARS: usize = 100;
const MEMBER_NOT_FOUND: &str = "member not found";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Mutation<'a> {
    persisted: bool,
    cache_synced: bool,
    member_id: i32,
    replayed: bool,
    status: &'a str,
    message: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Graduation {
    is_graduated: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ChannelChange {
    channel_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NameChange {
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AliasChange {
    #[serde(rename = "type")]
    kind: String,
    alias: String,
}

#[derive(Clone, Copy)]
enum Change<'a> {
    Graduation(bool),
    ChannelId(&'a str),
    Name(&'a str),
    AddAlias(AliasKind, &'a str),
    RemoveAlias(AliasKind, &'a str),
}

impl Change<'_> {
    const fn failure(self) -> &'static str {
        match self {
            Self::Graduation(_) => "Failed to set graduation status",
            Self::ChannelId(_) | Self::Name(_) => "Failed to update member",
            Self::AddAlias(..) => "Failed to add alias",
            Self::RemoveAlias(..) => "Failed to remove alias",
        }
    }

    const fn success(self) -> &'static str {
        match self {
            Self::Graduation(_) => "Graduation status updated successfully",
            Self::ChannelId(_) => "Channel ID updated successfully",
            Self::Name(_) => "Member name updated successfully",
            Self::AddAlias(..) => "Alias add successfully",
            Self::RemoveAlias(..) => "Alias remove successfully",
        }
    }

    const fn alias(self) -> bool {
        matches!(self, Self::AddAlias(..) | Self::RemoveAlias(..))
    }

    async fn apply(self, api: &Api, id: i32) -> Result<(), Error> {
        let lease = api.member_lease(api.deadline()).await?;
        match self {
            Self::Graduation(graduated) => member::set_graduation(&lease, id, graduated).await,
            Self::ChannelId(value) => member::update_channel_id(&lease, id, value).await,
            Self::Name(value) => member::update_name(&lease, id, value).await,
            Self::AddAlias(kind, value) => member::add_alias(&lease, id, kind, value).await,
            Self::RemoveAlias(kind, value) => member::remove_alias(&lease, id, kind, value).await,
        }
    }

    fn record(self, id: i32) {
        match self {
            Self::Graduation(graduated) => activity!(
                "member_graduation",
                "Member graduation status updated",
                is_graduated = graduated,
                member_id = id,
                persisted = true,
            ),
            Self::ChannelId(value) => activity!(
                "member_channel_update",
                "Member channel ID updated",
                channel_id = value,
                member_id = id,
                persisted = true,
            ),
            Self::Name(value) => activity!(
                "member_name_update",
                "Member name updated",
                name = value,
                member_id = id,
                persisted = true,
            ),
            Self::AddAlias(kind, value) => activity!(
                "member_alias_add",
                "Member alias added",
                r#type = kind.as_str(),
                alias = value,
                member_id = id,
                persisted = true,
            ),
            Self::RemoveAlias(kind, value) => activity!(
                "member_alias_remove",
                "Member alias removed",
                r#type = kind.as_str(),
                alias = value,
                member_id = id,
                persisted = true,
            ),
        }
    }
}

pub(super) async fn handle(api: &Api, route: Member, call: &Call) -> Reply {
    match route {
        Member::List | Member::Calendar | Member::Add => view::handle(api, route, call).await,
        Member::Graduation => graduation(api, call).await,
        Member::ChannelId => channel_id(api, call).await,
        Member::Name => name(api, call).await,
        Member::AddAlias | Member::RemoveAlias => alias(api, route, call).await,
    }
}

enum MemberId {
    Valid(i32),
    OutOfRange,
}

fn member_id(raw: &str) -> Result<MemberId, Reply> {
    let Ok(id) = raw.parse::<i64>() else {
        tracing::warn!(id = raw, "Invalid member ID");
        return Err(reply::bad_request("Invalid member ID"));
    };
    if id <= 0 {
        tracing::warn!(id, "Member ID must be positive");
        return Err(reply::bad_request("Member ID must be positive"));
    }
    Ok(i32::try_from(id).map_or(MemberId::OutOfRange, MemberId::Valid))
}

async fn graduation(api: &Api, call: &Call) -> Reply {
    let id = match member_id(&call.param) {
        Ok(id) => id,
        Err(rejected) => return rejected,
    };
    let Some(request) = call.decode::<Graduation>() else {
        return reply::bad_request("invalid request body");
    };
    let Some(graduated) = request.is_graduated else {
        return reply::bad_request("isGraduated is required");
    };
    mutate(api, id, Change::Graduation(graduated)).await
}

async fn channel_id(api: &Api, call: &Call) -> Reply {
    let Some(request) = call
        .decode::<ChannelChange>()
        .filter(|request| !request.channel_id.is_empty())
    else {
        return reply::bad_request("invalid request body");
    };
    let value = Limited {
        value: request.channel_id.trim(),
        limit: 64,
    };
    field(api, call, value, Change::ChannelId).await
}

async fn name(api: &Api, call: &Call) -> Reply {
    let Some(request) = call
        .decode::<NameChange>()
        .filter(|request| !request.name.is_empty())
    else {
        return reply::bad_request("invalid request body");
    };
    let value = Limited {
        value: request.name.trim(),
        limit: 200,
    };
    field(api, call, value, Change::Name).await
}

struct Limited<'a> {
    value: &'a str,
    limit: usize,
}

async fn field<'a>(
    api: &Api,
    call: &Call,
    Limited { value, limit }: Limited<'a>,
    change: fn(&'a str) -> Change<'a>,
) -> Reply {
    let id = match member_id(&call.param) {
        Ok(id) => id,
        Err(rejected) => return rejected,
    };
    if value.is_empty() || value.chars().count() > limit {
        return reply::bad_request("invalid request body");
    }
    mutate(api, id, change(value)).await
}

async fn alias(api: &Api, route: Member, call: &Call) -> Reply {
    let id = match member_id(&call.param) {
        Ok(id) => id,
        Err(rejected) => return rejected,
    };
    let Some((kind, request)) = call.decode::<AliasChange>().and_then(|request| {
        let kind: AliasKind = request
            .kind
            .parse()
            .ok()
            .filter(|_| !request.alias.is_empty())?;
        Some((kind, request))
    }) else {
        return reply::bad_request("invalid request body");
    };
    let alias = match normalized_alias(&request.alias) {
        Ok(alias) => alias,
        Err(message) => return reply::bad_request(&message),
    };
    let change = if route == Member::AddAlias {
        Change::AddAlias(kind, &alias)
    } else {
        Change::RemoveAlias(kind, &alias)
    };
    mutate(api, id, change).await
}

fn normalized_alias(raw: &str) -> Result<String, String> {
    let alias = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if alias.is_empty() {
        return Err("Alias must not be empty".to_owned());
    }
    if alias.chars().count() > ALIAS_MAX_CHARS {
        return Err(format!(
            "Alias must be at most {ALIAS_MAX_CHARS} characters"
        ));
    }
    Ok(alias)
}

async fn mutate(api: &Api, id: MemberId, change: Change<'_>) -> Reply {
    let MemberId::Valid(id) = id else {
        return reply::error(StatusCode::NOT_FOUND, MEMBER_NOT_FOUND);
    };
    match change.apply(api, id).await {
        Ok(()) => {}
        Err(Error::NotFound(_)) => return reply::error(StatusCode::NOT_FOUND, MEMBER_NOT_FOUND),
        Err(error) => return reply::internal(change.failure(), &error),
    }
    change.record(id);
    let changed = if change.alias() {
        MemberChange::Aliases(id)
    } else {
        MemberChange::Profile(id)
    };
    committed(api, changed, false).await;
    mutation(StatusCode::OK, id, false, change.success())
}

async fn committed(api: &Api, change: MemberChange, replayed: bool) {
    api.deps.directory.invalidate().await;
    if !replayed && let Some(changed) = &api.deps.on_member_changed {
        changed(change);
    }
}

fn mutation(status: StatusCode, id: i32, replayed: bool, message: &str) -> Reply {
    hololive_shared::httpserver::json(
        status,
        &Mutation {
            persisted: true,
            cache_synced: true,
            member_id: id,
            replayed,
            status: "ok",
            message,
        },
    )
}
