use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use hololive_shared::template::Format;
use kakaotalk_bot::model::limits::{
    MAX_CAROUSEL_ITEMS, MAX_LIST_CARD_ITEMS, MAX_OUTPUTS, SIMPLE_TEXT_MAX_CHARS,
};
use kakaotalk_bot::model::{
    BasicCard, Button, Carousel, CarouselCards, LimitError, Link, ListCard, ListItem, SimpleImage,
    SimpleText, Thumbnail,
};
use kakaotalk_bot::{Component, Outputs, SkillResponse, ValidationError};
use serde::{Deserialize, Serialize};

use super::Callback;
use super::images::ImageHost;
use crate::bot::handlers::{ImageOptions, ListEntry, ListReply, ReplySink, SendError};

pub const UNSUPPORTED_NOTICE: &str = "이 기능은 공식 카카오톡 봇에서 아직 지원하지 않습니다.";
pub const IMAGE_ALT_TEXT: &str = "홀로봇 이미지";
const TRUNCATED_MARKER: &str = "\n(이하 생략)";
const MORE_LABEL: &str = "더보기";
const ZERO_WIDTH_SPACE: char = '\u{200b}';
const FOLD_MARKER: &str = "\u{200b}\u{200b}";
const SEE_MORE_VISIBLE_CHARS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallbackReply {
    pub response: SkillResponse,
    pub callback: Callback,
}

#[derive(Debug, thiserror::Error)]
pub enum ReplyBuildError {
    #[error("kakao callback reply exceeds the output limit")]
    Limit(#[from] LimitError),
    #[error("kakao callback reply is invalid for this chatroom")]
    Invalid(#[from] ValidationError),
}

impl CallbackReply {
    pub fn build(
        components: Vec<Component>,
        callback: Callback,
        channel_chatroom: bool,
    ) -> Result<Self, ReplyBuildError> {
        let response = SkillResponse::new(Outputs::try_from_vec(components)?);
        response.validate_for_chatroom(channel_chatroom)?;
        Ok(Self { response, callback })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Text(String),
    Image(String),
    List(ListReply, Option<String>),
}

pub struct ReplyBuffer {
    room: String,
    items: Mutex<Vec<Item>>,
    images: Option<Arc<ImageHost>>,
    images_rejected: AtomicBool,
}

impl ReplyBuffer {
    pub fn new(room: &str, images: Option<Arc<ImageHost>>) -> Self {
        Self {
            room: room.to_owned(),
            items: Mutex::new(Vec::new()),
            images,
            images_rejected: AtomicBool::new(false),
        }
    }

    pub fn push_notice(&self) {
        self.push(Item::Text(UNSUPPORTED_NOTICE.to_owned()));
    }

    pub fn images_rejected(&self) -> bool {
        self.images_rejected.load(Ordering::Acquire)
    }

    pub fn into_components(self, channel_chatroom: bool) -> Vec<Component> {
        components(
            &self
                .items
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner),
            channel_chatroom,
        )
    }

    fn push(&self, item: Item) {
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(item);
    }

    fn check_room(&self, room: &str) -> Result<(), SendError> {
        if room.trim() == self.room {
            Ok(())
        } else {
            Err(SendError::Failed(
                "kakao official reply targets another room".to_owned(),
            ))
        }
    }

    async fn publish(&self, host: &ImageHost, images: &[Bytes]) -> Result<(), SendError> {
        let mut urls = Vec::with_capacity(images.len());
        for image in images {
            let url = host.publish(image.clone()).await.map_err(|error| {
                SendError::Failed(format!("publish kakao official image: {error}"))
            })?;
            urls.push(Item::Image(url));
        }
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(urls);
        Ok(())
    }
}

impl ReplySink for ReplyBuffer {
    fn format(&self) -> Format {
        Format::Plain
    }

    fn supports_images(&self) -> bool {
        self.images.is_some()
    }

    fn send_message(
        &self,
        room: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let pushed = self
            .check_room(room)
            .map(|()| self.push(Item::Text(kakaoformat::render(message))));
        std::future::ready(pushed)
    }

    async fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        _options: ImageOptions<'_>,
    ) -> Result<(), SendError> {
        self.check_room(room)?;
        let Some(host) = self.images.as_deref() else {
            self.images_rejected.store(true, Ordering::Release);
            return Err(SendError::Failed(
                "kakao official image hosting is not configured".to_owned(),
            ));
        };
        self.publish(host, images).await
    }

    fn send_text_file(
        &self,
        room: &str,
        _file_name: &str,
        text: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let pushed = self
            .check_room(room)
            .map(|()| self.push(Item::Text(text.to_owned())));
        std::future::ready(pushed)
    }

    fn list_capacity(&self) -> usize {
        MAX_OUTPUTS * MAX_LIST_CARD_ITEMS
    }

    fn send_list(
        &self,
        room: &str,
        list: ListReply,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let more = list
            .more_path
            .as_deref()
            .zip(self.images.as_deref())
            .map(|(path, host)| host.page_url(path));
        let pushed = self
            .check_room(room)
            .map(|()| self.push(Item::List(list, more)));
        std::future::ready(pushed)
    }
}

pub fn components(items: &[Item], channel_chatroom: bool) -> Vec<Component> {
    let mut out = Vec::new();
    let mut rest = items;
    while let Some(first) = rest.first()
        && out.len() <= MAX_OUTPUTS
    {
        let run = match first {
            Item::Text(text) => {
                push_text(&mut out, text);
                1
            }
            Item::List(list, more) => {
                push_list(&mut out, list, more.as_deref());
                1
            }
            Item::Image(_) => {
                let run = rest
                    .iter()
                    .take_while(|item| matches!(item, Item::Image(_)))
                    .count();
                push_images(&mut out, &rest[..run], channel_chatroom);
                run
            }
        };
        rest = &rest[run..];
    }
    if out.len() > MAX_OUTPUTS {
        out.truncate(MAX_OUTPUTS);
        if let Some(Component::SimpleText(last)) = out.last_mut() {
            last.text = with_marker(&last.text);
        }
    }
    out
}

fn push_text(out: &mut Vec<Component>, text: &str) {
    let Some((head, body)) = text.split_once(FOLD_MARKER) else {
        push_bubbles(out, without_zero_width(text).trim());
        return;
    };
    let head = without_zero_width(head);
    let body = without_zero_width(body);
    let (head, body) = (head.trim(), body.trim());
    let head_chars = head.chars().count();
    if head.is_empty() || body.is_empty() || head_chars >= SEE_MORE_VISIBLE_CHARS {
        push_bubbles(out, format!("{head}\n{body}").trim());
        return;
    }
    let (shown, rest) = split_at_limit(body, SIMPLE_TEXT_MAX_CHARS - SEE_MORE_VISIBLE_CHARS - 1);
    let mut folded = String::with_capacity(
        head.len()
            + (SEE_MORE_VISIBLE_CHARS - head_chars) * ZERO_WIDTH_SPACE.len_utf8()
            + shown.len()
            + 1,
    );
    folded.push_str(head);
    folded.extend(std::iter::repeat_n(
        ZERO_WIDTH_SPACE,
        SEE_MORE_VISIBLE_CHARS - head_chars,
    ));
    folded.push('\n');
    folded.push_str(shown.trim_end());
    out.push(Component::SimpleText(SimpleText::new(folded)));
    push_bubbles(out, rest.trim());
}

fn push_bubbles(out: &mut Vec<Component>, mut text: &str) {
    while !text.is_empty() && out.len() <= MAX_OUTPUTS {
        let (head, rest) = split_at_limit(text, SIMPLE_TEXT_MAX_CHARS);
        let head = head.trim_end();
        if !head.is_empty() {
            out.push(Component::SimpleText(SimpleText::new(head)));
        }
        text = rest.trim_start();
    }
}

fn without_zero_width(text: &str) -> String {
    text.chars().filter(|ch| *ch != ZERO_WIDTH_SPACE).collect()
}

fn push_list(out: &mut Vec<Component>, list: &ListReply, more: Option<&str>) {
    let pages = list.entries.len().div_ceil(MAX_LIST_CARD_ITEMS);
    for (index, chunk) in list.entries.chunks(MAX_LIST_CARD_ITEMS).enumerate() {
        let title = if pages > 1 {
            format!("{} ({}/{pages})", list.title, index + 1)
        } else {
            list.title.clone()
        };
        out.push(Component::ListCard(ListCard {
            header: ListItem::new(title),
            items: chunk.iter().map(list_item).collect(),
            buttons: Vec::new(),
            button_layout: None,
        }));
    }
    if let (Some(url), Some(Component::ListCard(last))) = (more, out.last_mut()) {
        last.buttons.push(Button::web_link(MORE_LABEL, url));
    }
}

fn list_item(entry: &ListEntry) -> ListItem {
    ListItem {
        description: (!entry.description.is_empty()).then(|| entry.description.clone()),
        image_url: (!entry.image_url.is_empty()).then(|| entry.image_url.clone()),
        link: (!entry.link.is_empty()).then(|| Link {
            web: Some(entry.link.clone()),
            ..Link::default()
        }),
        ..ListItem::new(entry.title.clone())
    }
}

fn push_images(out: &mut Vec<Component>, run: &[Item], channel_chatroom: bool) {
    let urls = run.iter().filter_map(|item| match item {
        Item::Image(url) => Some(url.as_str()),
        Item::Text(_) | Item::List(..) => None,
    });
    if channel_chatroom && run.len() > 1 {
        let cards: Vec<BasicCard> = urls.map(image_card).collect();
        out.extend(cards.chunks(MAX_CAROUSEL_ITEMS).map(|chunk| {
            Component::Carousel(Carousel {
                cards: CarouselCards::BasicCard(chunk.to_vec()),
                header: None,
            })
        }));
    } else {
        out.extend(urls.map(|url| {
            Component::SimpleImage(SimpleImage::new(url).with_alt_text(IMAGE_ALT_TEXT))
        }));
    }
}

fn image_card(url: &str) -> BasicCard {
    BasicCard {
        title: String::new(),
        description: String::new(),
        thumbnail: Thumbnail {
            alt_text: Some(IMAGE_ALT_TEXT.to_owned()),
            ..Thumbnail::new(url)
        },
        buttons: Vec::new(),
        button_layout: None,
    }
}

fn split_at_limit(text: &str, limit: usize) -> (&str, &str) {
    let Some((end, _)) = text.char_indices().nth(limit) else {
        return (text, "");
    };
    let cut = text[..end]
        .rfind('\n')
        .filter(|index| *index > 0)
        .unwrap_or(end);
    text.split_at(cut)
}

fn with_marker(text: &str) -> String {
    let keep = SIMPLE_TEXT_MAX_CHARS - TRUNCATED_MARKER.chars().count();
    let end = text
        .char_indices()
        .nth(keep)
        .map_or(text.len(), |(index, _)| index);
    format!("{}{TRUNCATED_MARKER}", text[..end].trim_end())
}
