use std::collections::HashMap;
use std::fmt;

use hololive_shared::contracts::youtube::{Community, OutboxKind, Video};
use hololive_shared::mekparkhost;
use hololive_shared::postgres::{self, Pool, Querier, Statement};
use hololive_shared::template::{
    self, Format, OutboxGroup, OutboxGroupItem, OutboxPost, Renderer, Request, TemplateKey,
};
use time::OffsetDateTime;

use super::metrics::Metrics;
use crate::youtube::store::Outbox;

const MEMBER_NAME: Statement = Statement::asset(include_str!("queries/member_name.sql"));
const MESSAGE_STRINGS: Statement = Statement::asset(include_str!("queries/message_strings.sql"));
const FALLBACK_NAMESPACE: &str = "misc";
const FALLBACK_KEY: &str = "vtuber_fallback";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub plain: String,
    pub rich: String,
}

#[derive(Debug)]
pub enum FormatError {
    Payload {
        kind: OutboxKind,
        source: serde_json::Error,
    },
    MemberName(postgres::Error),
    FallbackMissing,
    NameUnavailable,
    Template(template::Error),
    Empty,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Payload { kind, source } => write!(f, "unmarshal {kind} payload: {source}"),
            Self::MemberName(error) => write!(f, "get member name: {error}"),
            Self::FallbackMissing => {
                f.write_str("message strings missing required entries: misc/vtuber_fallback")
            }
            Self::NameUnavailable => f.write_str("get member name: lookup failed for this channel"),
            Self::Template(error) => write!(f, "render template: {error}"),
            Self::Empty => f.write_str("no items to format"),
        }
    }
}

impl std::error::Error for FormatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Payload { source, .. } => Some(source),
            Self::MemberName(error) => Some(error),
            Self::Template(error) => Some(error),
            Self::FallbackMissing | Self::NameUnavailable | Self::Empty => None,
        }
    }
}

const fn post_key(kind: OutboxKind) -> TemplateKey {
    match kind {
        OutboxKind::NewVideo | OutboxKind::LiveStream => TemplateKey::OutboxVideo,
        OutboxKind::NewShort => TemplateKey::OutboxShorts,
        OutboxKind::CommunityPost => TemplateKey::OutboxCommunity,
    }
}

const fn group_key(kind: OutboxKind) -> TemplateKey {
    match kind {
        OutboxKind::NewShort => TemplateKey::OutboxShortsGroup,
        OutboxKind::CommunityPost => TemplateKey::OutboxCommunityGroup,
        OutboxKind::NewVideo | OutboxKind::LiveStream => TemplateKey::OutboxVideoGroup,
    }
}

pub fn video_url(kind: OutboxKind, video_id: &str) -> String {
    if kind == OutboxKind::NewShort {
        format!("https://www.youtube.com/shorts/{video_id}")
    } else {
        format!("https://youtu.be/{video_id}")
    }
}

fn post_url(post_id: &str) -> String {
    format!("https://www.youtube.com/post/{post_id}")
}

fn video(outbox: &Outbox) -> Result<Video, FormatError> {
    serde_json::from_str::<Option<Video>>(&outbox.payload)
        .map(Option::unwrap_or_default)
        .map_err(|source| FormatError::Payload {
            kind: outbox.kind,
            source,
        })
}

fn community(outbox: &Outbox) -> Result<Community, FormatError> {
    serde_json::from_str::<Option<Community>>(&outbox.payload)
        .map(Option::unwrap_or_default)
        .map_err(|source| FormatError::Payload {
            kind: outbox.kind,
            source,
        })
}

pub fn minutes_until_ceil(target: OffsetDateTime, now: OffsetDateTime) -> i64 {
    if target <= now {
        return -1;
    }
    let nanos = (target - now).whole_nanoseconds();
    let minute = 60_000_000_000_i128;
    i64::try_from((nanos + minute - 1) / minute).unwrap_or(i64::MAX)
}

fn premiere(post: &mut OutboxPost, kind: OutboxKind, payload: &Video, now: OffsetDateTime) {
    if kind != OutboxKind::NewVideo || payload.is_premiere != Some(true) {
        return;
    }
    post.is_premiere = true;
    let Some(scheduled) = payload.scheduled_start_at.filter(|at| !at.is_zero()) else {
        return;
    };
    post.minutes_until_premiere = minutes_until_ceil(scheduled.get(), now);
    post.is_upcoming_premiere = post.minutes_until_premiere > 0;
}

pub fn post(
    member_name: &str,
    outbox: &Outbox,
    now: OffsetDateTime,
) -> Result<OutboxPost, FormatError> {
    let mut post = OutboxPost {
        member_name: member_name.to_owned(),
        kind: outbox.kind,
        ..OutboxPost::default()
    };
    if outbox.kind == OutboxKind::CommunityPost {
        let payload = community(outbox)?;
        post.url = post_url(&payload.post_id);
        post.content_text = payload.content_text;
        post.post_id = payload.post_id;
        return Ok(post);
    }
    let payload = video(outbox)?;
    post.member_name =
        mekparkhost::display_name(&outbox.channel_id, &payload.fields.title, member_name);
    post.url = video_url(outbox.kind, &payload.fields.video_id);
    premiere(&mut post, outbox.kind, &payload, now);
    post.title.clone_from(&payload.fields.title);
    post.video_id = payload.fields.video_id;
    Ok(post)
}

fn group_item(outbox: &Outbox) -> Result<OutboxGroupItem, FormatError> {
    if outbox.kind == OutboxKind::CommunityPost {
        let payload = community(outbox)?;
        return Ok(OutboxGroupItem {
            url: post_url(&payload.post_id),
            content_text: payload.content_text,
            ..OutboxGroupItem::default()
        });
    }
    let payload = video(outbox)?;
    let title = payload.fields.title;
    let label = mekparkhost::identify(&outbox.channel_id, &title).label();
    Ok(OutboxGroupItem {
        title: if label.is_empty() {
            title
        } else {
            format!("{label} · {title}")
        },
        url: video_url(outbox.kind, &payload.fields.video_id),
        ..OutboxGroupItem::default()
    })
}

pub fn group(
    member_name: &str,
    kind: OutboxKind,
    items: &[&Outbox],
) -> Result<OutboxGroup, FormatError> {
    if items.is_empty() {
        return Err(FormatError::Empty);
    }
    Ok(OutboxGroup {
        member_name: member_name.to_owned(),
        kind,
        count: i64::try_from(items.len()).unwrap_or(i64::MAX),
        items: items
            .iter()
            .map(|outbox| group_item(outbox))
            .collect::<Result<_, _>>()?,
    })
}

fn requests<C: template::Context>(
    key: TemplateKey,
    channel_id: &str,
    context: &C,
) -> Result<[Request; 2], FormatError> {
    let request = |format| Request::new(key, channel_id, format, context);
    Ok([
        request(Format::Plain).map_err(FormatError::Template)?,
        request(Format::RichText).map_err(FormatError::Template)?,
    ])
}

fn message(
    plain: Result<String, template::Error>,
    rich: Result<String, template::Error>,
) -> Result<Message, FormatError> {
    Ok(Message {
        plain: plain.map_err(FormatError::Template)?,
        rich: rich.map_err(FormatError::Template)?,
    })
}

fn text(row: &postgres::Row, index: usize) -> Result<String, FormatError> {
    row.try_get(index)
        .map_err(|error| FormatError::MemberName(postgres::Error::Db(error)))
}

type Names = HashMap<String, Option<String>>;
type Prepared = Result<[Request; 2], FormatError>;

pub struct Formatter {
    pool: Pool,
    renderer: Renderer,
    fallback: String,
}

impl Formatter {
    pub async fn load(pool: Pool) -> Result<Self, FormatError> {
        let rows = pool
            .acquire()
            .await
            .map_err(FormatError::MemberName)?
            .query(&MESSAGE_STRINGS, &[])
            .await
            .map_err(FormatError::MemberName)?;
        let mut fallback = None;
        for row in &rows {
            if text(row, 0)? == FALLBACK_NAMESPACE && text(row, 1)? == FALLBACK_KEY {
                fallback = Some(text(row, 2)?);
            }
        }
        let fallback = fallback
            .filter(|value| !value.trim().is_empty())
            .ok_or(FormatError::FallbackMissing)?;
        Ok(Self {
            renderer: Renderer::new(pool.clone()),
            pool,
            fallback,
        })
    }

    pub async fn member_name(&self, channel_id: &str) -> Result<String, FormatError> {
        let row = self
            .pool
            .acquire()
            .await
            .map_err(FormatError::MemberName)?
            .query_opt(&MEMBER_NAME, &[&channel_id])
            .await
            .map_err(FormatError::MemberName)?;
        row.map_or_else(|| Ok(String::new()), |row| text(&row, 0))
    }

    pub fn display_name(&self, name: &str, metrics: &Metrics) -> String {
        let name = name.trim();
        if name.is_empty() {
            metrics.member_name_missing();
            return self.fallback.clone();
        }
        name.to_owned()
    }

    async fn names(&self, outboxes: &[&Outbox]) -> Names {
        let mut names = Names::new();
        for outbox in outboxes {
            if names.contains_key(&outbox.channel_id) {
                continue;
            }
            let name = match self.member_name(&outbox.channel_id).await {
                Ok(name) => Some(name),
                Err(error) => {
                    tracing::warn!(channel_id = %outbox.channel_id, %error, "Failed to get member name");
                    None
                }
            };
            names.insert(outbox.channel_id.clone(), name);
        }
        names
    }

    fn prepare(
        &self,
        outbox: &Outbox,
        name: Option<&String>,
        context: (OffsetDateTime, &Metrics),
    ) -> Prepared {
        let (now, metrics) = context;
        let name = name.ok_or(FormatError::NameUnavailable)?;
        let context = post(&self.display_name(name, metrics), outbox, now)?;
        requests(post_key(outbox.kind), &outbox.channel_id, &context)
    }

    pub async fn posts(
        &self,
        outboxes: &[&Outbox],
        now: OffsetDateTime,
        metrics: &Metrics,
    ) -> Result<Vec<Result<Message, FormatError>>, FormatError> {
        let names = self.names(outboxes).await;
        let mut results = Vec::with_capacity(outboxes.len());
        let mut pending = Vec::new();
        let mut batch = Vec::new();
        for (index, outbox) in outboxes.iter().enumerate() {
            let name = names.get(&outbox.channel_id).and_then(Option::as_ref);
            match self.prepare(outbox, name, (now, metrics)) {
                Ok(pair) => {
                    batch.extend(pair);
                    pending.push(index);
                    results.push(Err(FormatError::Empty));
                }
                Err(error) => results.push(Err(error)),
            }
        }
        if batch.is_empty() {
            return Ok(results);
        }
        let mut rendered = self
            .renderer
            .render_batch(&batch)
            .await
            .map_err(FormatError::Template)?
            .into_iter();
        for index in pending {
            if let (Some(plain), Some(rich)) = (rendered.next(), rendered.next()) {
                results[index] = message(plain, rich);
            }
        }
        Ok(results)
    }

    pub async fn grouped(
        &self,
        kind: OutboxKind,
        items: &[&Outbox],
        metrics: &Metrics,
    ) -> Result<Message, FormatError> {
        let channel_id = items
            .first()
            .map(|outbox| outbox.channel_id.as_str())
            .ok_or(FormatError::Empty)?;
        let name = self.member_name(channel_id).await?;
        let context = group(&self.display_name(&name, metrics), kind, items)?;
        let batch = requests(group_key(kind), channel_id, &context)?;
        let mut rendered = self
            .renderer
            .render_batch(&batch)
            .await
            .map_err(FormatError::Template)?
            .into_iter();
        let (Some(plain), Some(rich)) = (rendered.next(), rendered.next()) else {
            return Err(FormatError::Empty);
        };
        message(plain, rich)
    }
}
