use hololive_http::httpserver::Reply;
use hololive_shared::rfc3339::Timestamp;
use hololive_store::member::{self, Aliases, CalendarEntry, Error, NewMember};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use time::Date;
use time::macros::{format_description, offset};

use super::super::context::{Api, MemberChange};
use super::super::reply;
use super::super::request::Call;
use super::super::router::Member;
use super::{committed, mutation, normalized_alias};
use crate::activity;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MemberView<'a> {
    id: i32,
    channel_id: &'a str,
    name: &'a str,
    aliases: AliasesView<'a>,
    #[serde(skip_serializing_if = "str::is_empty")]
    name_ja: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    name_ko: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    short_korean_name: &'a str,
    is_graduated: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    photo: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    units: &'a [String],
    #[serde(skip_serializing_if = "str::is_empty")]
    official_url: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    org: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    suborg: &'a str,
    #[serde(rename = "sync_source", skip_serializing_if = "str::is_empty")]
    sync_source: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    chzzk_channel_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    twitch_user_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    birthday: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    debut_date: Option<String>,
}

#[derive(Serialize)]
struct AliasesView<'a> {
    ko: &'a [String],
    ja: &'a [String],
}

fn midnight(date: Date) -> String {
    let format = format_description!("[year]-[month]-[day]T00:00:00Z");
    date.format(&format).unwrap_or_default()
}

impl<'a> From<&'a member::Member> for MemberView<'a> {
    fn from(member: &'a member::Member) -> Self {
        Self {
            id: member.id,
            channel_id: &member.channel_id,
            name: &member.name,
            aliases: AliasesView {
                ko: &member.aliases.ko,
                ja: &member.aliases.ja,
            },
            name_ja: &member.name_ja,
            name_ko: &member.name_ko,
            short_korean_name: &member.short_korean_name,
            is_graduated: member.is_graduated,
            photo: &member.photo,
            units: &member.units,
            official_url: &member.official_url,
            org: &member.org,
            suborg: &member.suborg,
            sync_source: &member.sync_source,
            chzzk_channel_id: &member.chzzk_channel_id,
            twitch_user_id: &member.twitch_user_id,
            birthday: member.birthday.map(midnight),
            debut_date: member.debut_date.map(midnight),
        }
    }
}

#[derive(Serialize)]
struct Listed<'a> {
    status: &'a str,
    members: Vec<MemberView<'a>>,
}

pub(super) async fn handle(api: &Api, route: Member, call: &Call) -> Reply {
    match route {
        Member::List => list(api).await,
        Member::Calendar => calendar(api, call).await,
        _ => add(api, call).await,
    }
}

async fn list(api: &Api) -> Reply {
    let listed = async {
        let lease = api.member_lease(api.deadline()).await?;
        member::read_all(&lease).await
    };
    match listed.await {
        Ok(members) => reply::ok(&Listed {
            status: "ok",
            members: members.iter().map(MemberView::from).collect(),
        }),
        Err(error) => reply::internal("Failed to get members", &error),
    }
}

#[derive(Serialize)]
struct EntryView<'a> {
    kind: &'a str,
    member: MemberView<'a>,
    day: i32,
    ordinal: i32,
}

impl<'a> From<&'a CalendarEntry> for EntryView<'a> {
    fn from(entry: &'a CalendarEntry) -> Self {
        Self {
            kind: entry.kind.into_str(),
            member: MemberView::from(&entry.member),
            day: entry.day,
            ordinal: entry.ordinal,
        }
    }
}

#[derive(Serialize)]
struct Calendar<'a> {
    status: &'a str,
    month: u8,
    year: i32,
    entries: Vec<EntryView<'a>>,
}

async fn calendar(api: &Api, call: &Call) -> Reply {
    let now = (api.deps.now)().to_offset(offset!(+9));
    let query = call.query();
    let Some(month) = bounded(query.get("month"), 1, 12, i32::from(u8::from(now.month()))) else {
        return reply::bad_request("Invalid month parameter (1-12)");
    };
    let Some(year) = bounded(query.get("year"), 2000, 2100, now.year()) else {
        return reply::bad_request("Invalid year parameter");
    };
    let month = u8::try_from(month).unwrap_or_default();
    let found = async {
        let lease = api.member_lease(api.deadline()).await?;
        member::celebrations_in_month(&lease, month, year).await
    };
    match found.await {
        Ok(entries) => reply::ok(&Calendar {
            status: "ok",
            month,
            year,
            entries: entries.iter().map(EntryView::from).collect(),
        }),
        Err(error) => {
            tracing::error!(month, year, error = %hololive_shared::failure::render(&error), "Failed to get calendar entries");
            reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to get calendar")
        }
    }
}

fn bounded(raw: &str, low: i32, high: i32, fallback: i32) -> Option<i32> {
    if raw.is_empty() {
        return Some(fallback);
    }
    raw.parse::<i32>()
        .ok()
        .filter(|value| (low..=high).contains(value))
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Creation {
    name: String,
    channel_id: String,
    name_ja: String,
    name_ko: String,
    short_korean_name: String,
    is_graduated: bool,
    aliases: Option<Aliases>,
    org: String,
    units: Option<Vec<String>>,
    official_url: String,
    birthday: Option<Timestamp>,
    debut_date: Option<Timestamp>,
    chzzk_channel_id: String,
    twitch_user_id: String,
}

fn normalized_aliases(aliases: Aliases) -> Result<Aliases, String> {
    let normalized = |raw: Vec<String>| {
        let mut kept: Vec<String> = Vec::with_capacity(raw.len());
        for alias in raw {
            let alias = normalized_alias(&alias)?;
            if !kept.contains(&alias) {
                kept.push(alias);
            }
        }
        Ok::<_, String>(kept)
    };
    Ok(Aliases {
        ko: normalized(aliases.ko)?,
        ja: normalized(aliases.ja)?,
    })
}

impl Creation {
    fn member(self) -> Result<NewMember, String> {
        let member = NewMember {
            name: self.name.trim().to_owned(),
            channel_id: self.channel_id.trim().to_owned(),
            name_ja: self.name_ja.trim().to_owned(),
            name_ko: self.name_ko.trim().to_owned(),
            short_korean_name: self.short_korean_name.trim().to_owned(),
            is_graduated: self.is_graduated,
            aliases: normalized_aliases(self.aliases.unwrap_or_default())?,
            org: self.org.trim().to_owned(),
            units: self.units,
            official_url: self.official_url,
            birthday: self.birthday.map(|at| at.get().date()),
            debut_date: self.debut_date.map(|at| at.get().date()),
            chzzk_channel_id: self.chzzk_channel_id.trim().to_owned(),
            twitch_user_id: self.twitch_user_id.trim().to_owned(),
        };
        if member.name.is_empty() {
            return Err("name is required".to_owned());
        }
        let limits = [
            ("name", &member.name, 100),
            ("channelId", &member.channel_id, 64),
            ("nameJa", &member.name_ja, 200),
            ("nameKo", &member.name_ko, 200),
            ("shortKoreanName", &member.short_korean_name, 64),
            ("org", &member.org, 50),
            ("chzzkChannelId", &member.chzzk_channel_id, 32),
            ("twitchUserId", &member.twitch_user_id, 50),
        ];
        if let Some((field, _, limit)) = limits
            .iter()
            .find(|(_, value, limit)| value.chars().count() > *limit)
        {
            return Err(format!("{field} must be at most {limit} characters"));
        }
        Ok(member)
    }
}

async fn add(api: &Api, call: &Call) -> Reply {
    let Some(request) = call.decode::<Creation>() else {
        return reply::bad_request("invalid request body");
    };
    let member = match request.member() {
        Ok(member) => member,
        Err(message) => return reply::bad_request(&message),
    };
    let attempt = async {
        let lease = api.member_lease(api.deadline()).await?;
        member::create_or_match(&lease, &member).await
    };
    let created = match attempt.await {
        Ok(created) => created,
        Err(Error::Conflict) => {
            return reply::error(
                StatusCode::CONFLICT,
                "Member already exists with different values",
            );
        }
        Err(error) => return reply::internal("Failed to add member", &error),
    };
    if !created.replayed {
        activity!(
            "member_add",
            "Member added",
            name = member.name.as_str(),
            member_id = created.id,
            persisted = true,
        );
    }
    committed(api, MemberChange::Profile(created.id), created.replayed).await;
    mutation(
        StatusCode::CREATED,
        created.id,
        created.replayed,
        "Member added successfully",
    )
}
