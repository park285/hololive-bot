use std::collections::HashMap;

use thiserror::Error;

use hololive_db::postgres::{self, Pool, Querier, Statement};
use hololive_model::contracts::youtube::{Community, OutboxKind, Video};
use hololive_shared::mekparkhost;
use hololive_store::messagestrings::{self, MISC_VTUBER_FALLBACK};
use hololive_store::template::{
    self, Format, OutboxGroup, OutboxGroupItem, OutboxPost, Renderer, Request, TemplateKey,
};
use time::OffsetDateTime;

use super::metrics::Metrics;
use crate::youtube::store::Outbox;

const MEMBER_NAME: Statement = Statement::asset(include_str!("queries/member_name.sql"));
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub plain: String,
    pub rich: String,
}

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("unmarshal {kind} payload: {source}")]
    Payload {
        kind: OutboxKind,
        #[source]
        source: serde_json::Error,
    },
    #[error("get member name: {0}")]
    MemberName(#[source] postgres::Error),
    #[error("message strings missing required entries: misc/vtuber_fallback")]
    FallbackMissing(#[source] messagestrings::Error),
    #[error("get member name: lookup failed for this channel")]
    NameUnavailable,
    #[error("render template: {0}")]
    Template(#[source] template::Error),
    #[error("no items to format")]
    Empty,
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
}

pub(super) struct Batch {
    renderer: Renderer,
    names: Names,
}

impl Formatter {
    pub fn new(pool: Pool, renderer: Renderer) -> Result<Self, FormatError> {
        renderer
            .literal(MISC_VTUBER_FALLBACK)
            .map_err(FormatError::FallbackMissing)?;
        Ok(Self { pool, renderer })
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

    fn display_name(
        renderer: &Renderer,
        name: &str,
        metrics: &Metrics,
    ) -> Result<String, FormatError> {
        let name = name.trim();
        if name.is_empty() {
            metrics.member_name_missing();
            return renderer
                .literal(MISC_VTUBER_FALLBACK)
                .map_err(FormatError::FallbackMissing);
        }
        Ok(name.to_owned())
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
        renderer: &Renderer,
        outbox: &Outbox,
        name: Option<&String>,
        context: (OffsetDateTime, &Metrics),
    ) -> Prepared {
        let (now, metrics) = context;
        let name = name.ok_or(FormatError::NameUnavailable)?;
        let context = post(&Self::display_name(renderer, name, metrics)?, outbox, now)?;
        requests(post_key(outbox.kind), &outbox.channel_id, &context)
    }

    pub async fn posts(
        &self,
        outboxes: &[&Outbox],
        now: OffsetDateTime,
        metrics: &Metrics,
    ) -> Result<Vec<Result<Message, FormatError>>, FormatError> {
        self.batch(outboxes)
            .await
            .posts(outboxes, now, metrics)
            .await
    }

    pub(super) async fn batch(&self, outboxes: &[&Outbox]) -> Batch {
        Batch {
            renderer: Renderer::new(self.renderer.snapshot()),
            names: self.names(outboxes).await,
        }
    }

    pub async fn grouped(
        &self,
        kind: OutboxKind,
        items: &[&Outbox],
        metrics: &Metrics,
    ) -> Result<Message, FormatError> {
        let first = items.first().ok_or(FormatError::Empty)?;
        let renderer = Renderer::new(self.renderer.snapshot());
        let name = self.member_name(&first.channel_id).await?;
        let batch = Batch {
            renderer,
            names: HashMap::from([(first.channel_id.clone(), Some(name))]),
        };
        batch.grouped(kind, items, metrics).await
    }
}

impl Batch {
    pub(super) async fn posts(
        &self,
        outboxes: &[&Outbox],
        now: OffsetDateTime,
        metrics: &Metrics,
    ) -> Result<Vec<Result<Message, FormatError>>, FormatError> {
        let mut results = Vec::with_capacity(outboxes.len());
        let mut pending = Vec::new();
        let mut batch = Vec::new();
        for (index, outbox) in outboxes.iter().enumerate() {
            let name = self.names.get(&outbox.channel_id).and_then(Option::as_ref);
            match Formatter::prepare(&self.renderer, outbox, name, (now, metrics)) {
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
        let mut results_iter = self
            .renderer
            .render_batch(batch)
            .await
            .map_err(FormatError::Template)?
            .into_iter();
        for index in pending {
            if let (Some(plain), Some(rich)) = (results_iter.next(), results_iter.next()) {
                results[index] = message(plain, rich);
            }
        }
        Ok(results)
    }

    pub(super) async fn grouped(
        &self,
        kind: OutboxKind,
        items: &[&Outbox],
        metrics: &Metrics,
    ) -> Result<Message, FormatError> {
        let channel_id = items
            .first()
            .map(|outbox| outbox.channel_id.as_str())
            .ok_or(FormatError::Empty)?;
        let name = self
            .names
            .get(channel_id)
            .and_then(Option::as_ref)
            .ok_or(FormatError::NameUnavailable)?;
        let context = group(
            &Formatter::display_name(&self.renderer, name, metrics)?,
            kind,
            items,
        )?;
        let batch = requests(group_key(kind), channel_id, &context)?;
        let mut results_iter = self
            .renderer
            .render_batch(batch)
            .await
            .map_err(FormatError::Template)?
            .into_iter();
        let (Some(plain), Some(rich)) = (results_iter.next(), results_iter.next()) else {
            return Err(FormatError::Empty);
        };
        message(plain, rich)
    }
}
