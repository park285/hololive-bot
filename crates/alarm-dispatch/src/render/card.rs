use hololive_alarm_core::payload::Broadcast;
use hololive_shared::kakaotext::{ZERO_WIDTH_SPACE, without_brackets};
use hololive_shared::streampage;
use hololive_store::template::{AlarmDispatch, AlarmDispatchGroup};
use kakaotalk_bot::model::limits::{
    BASIC_CARD_DESCRIPTION_MAX_CHARS, CARD_TITLE_MAX_CHARS, MAX_LIST_CARD_ITEMS,
};
use kakaotalk_bot::model::{BasicCard, Button, LimitError, Link, ListCard, ListItem, Thumbnail};
use kakaotalk_bot::{Component, Outputs, SkillResponse, ValidationError};

pub(super) const WATCH_URL: &str = "https://youtube.com/watch?v=";

const THUMBNAIL_URL: &str = "https://i.ytimg.com/vi/";
const CARD_THUMBNAIL: &str = "hqdefault.jpg";
const LIST_THUMBNAIL: &str = "mqdefault.jpg";
const WATCH_LABEL: &str = "방송 보기";
const MORE_LABEL: &str = "더보기";
const ELLIPSIS: char = '…';

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("alarm card exceeds the output limit: {0}")]
    Limit(#[from] LimitError),
    #[error("alarm card is invalid for a group chatroom: {0}")]
    Invalid(#[from] ValidationError),
    #[error("encode alarm card: {0}")]
    Encode(#[from] serde_json::Error),
}

struct Video<'a> {
    id: &'a str,
    link: String,
}

fn video(broadcast: &Broadcast) -> Option<Video<'_>> {
    let id = broadcast.stream.as_ref()?.id.trim();
    let link = watch_url(broadcast);
    (streampage::is_video_id(id) && !link.is_empty()).then_some(Video { id, link })
}

pub fn single(broadcast: &Broadcast, entry: &AlarmDispatch) -> Result<Option<String>, Error> {
    let Some(video) = video(broadcast) else {
        return Ok(None);
    };
    let headline = format!(
        "{} {} {}",
        icon(entry.is_starting),
        line(&entry.member_name),
        status(entry)
    );
    let card = BasicCard {
        title: fit(&headline, CARD_TITLE_MAX_CHARS),
        description: fit(&details(entry), BASIC_CARD_DESCRIPTION_MAX_CHARS),
        thumbnail: Thumbnail {
            link: Some(web(&video.link)),
            ..Thumbnail::new(thumbnail(video.id, CARD_THUMBNAIL))
        },
        buttons: vec![Button::web_link(WATCH_LABEL, &video.link)],
        button_layout: None,
    };
    encode(vec![Component::BasicCard(card)]).map(Some)
}

pub fn group(
    broadcasts: &[&Broadcast],
    group: &AlarmDispatchGroup,
    origin: Option<&str>,
) -> Result<Option<String>, Error> {
    let Some(videos) = broadcasts
        .iter()
        .map(|broadcast| video(broadcast))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let more = if videos.len() > MAX_LIST_CARD_ITEMS {
        let path = streampage::path(videos.iter().map(|video| video.id));
        let (Some(origin), Some(path)) = (origin, path) else {
            return Ok(None);
        };
        vec![Button::web_link(MORE_LABEL, format!("{origin}{path}"))]
    } else {
        Vec::new()
    };
    let kind = kind(group.all_premiere);
    let shared = if group.is_starting {
        format!("{kind} 시작")
    } else {
        format!("{kind} {}분 전", group.minutes_until)
    };
    let total = group.entries.len();
    let count = if total > MAX_LIST_CARD_ITEMS {
        format!("{MAX_LIST_CARD_ITEMS}+{}", total - MAX_LIST_CARD_ITEMS)
    } else {
        total.to_string()
    };
    let header = format!("{} {shared} · {count}개", icon(group.is_starting));
    let items: Vec<ListItem> = videos
        .iter()
        .zip(&group.entries)
        .take(MAX_LIST_CARD_ITEMS)
        .map(|(video, entry)| list_item(video, entry, &shared))
        .collect();
    let card = ListCard {
        header: ListItem::new(fit(&header, CARD_TITLE_MAX_CHARS)),
        items,
        buttons: more,
        button_layout: None,
    };
    encode(vec![Component::ListCard(card)]).map(Some)
}

fn list_item(video: &Video<'_>, entry: &AlarmDispatch, shared: &str) -> ListItem {
    let own = status(entry);
    let collabs = line(&entry.collab_members);
    let parts = [
        if entry.is_scheduled || own == shared {
            String::new()
        } else {
            own
        },
        if collabs.is_empty() {
            collabs
        } else {
            format!("콜라보 {collabs}")
        },
        line(&without_brackets(&entry.title)),
    ];
    ListItem {
        description: Some(
            parts
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        ),
        image_url: Some(thumbnail(video.id, LIST_THUMBNAIL)),
        link: Some(web(&video.link)),
        ..ListItem::new(line(&entry.member_name))
    }
}

fn details(entry: &AlarmDispatch) -> String {
    let collabs = line(&entry.collab_members);
    let mut lines = vec![line(&entry.title)];
    if !collabs.is_empty() {
        lines.push(format!("콜라보: {collabs}"));
    }
    lines.extend(
        entry
            .schedule_message
            .lines()
            .map(line)
            .filter(|text| !text.is_empty()),
    );
    lines.retain(|text| !text.is_empty());
    lines.join("\n")
}

const fn kind(premiere: bool) -> &'static str {
    if premiere { "선행공개" } else { "방송" }
}

const fn icon(starting: bool) -> &'static str {
    if starting { "🔴" } else { "⏰" }
}

fn status(entry: &AlarmDispatch) -> String {
    let kind = kind(entry.is_premiere);
    if entry.is_starting {
        format!("{kind} 시작")
    } else if entry.is_scheduled {
        format!("{kind} 예정")
    } else {
        format!("{kind} {}분 전", entry.minutes_until)
    }
}

fn line(text: &str) -> String {
    text.split(|ch: char| ch.is_whitespace() || ch == ZERO_WIDTH_SPACE)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fit(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max_chars - 1).collect();
    format!("{}{ELLIPSIS}", kept.trim_end())
}

fn thumbnail(id: &str, name: &str) -> String {
    format!("{THUMBNAIL_URL}{id}/{name}")
}

fn web(url: &str) -> Link {
    Link {
        web: Some(url.to_owned()),
        ..Link::default()
    }
}

fn encode(outputs: Vec<Component>) -> Result<String, Error> {
    let response = SkillResponse::new(Outputs::try_from_vec(outputs)?);
    response.validate_for_chatroom(false)?;
    Ok(serde_json::to_string(&response)?)
}

pub(super) fn watch_url(broadcast: &Broadcast) -> String {
    match &broadcast.stream {
        Some(stream) if stream.id.is_empty() => String::new(),
        Some(stream) if !stream.link.is_empty() => stream.link.clone(),
        Some(stream) => format!("{WATCH_URL}{}", stream.id),
        None => String::new(),
    }
}
