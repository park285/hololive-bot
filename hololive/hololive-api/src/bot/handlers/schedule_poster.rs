use bytes::Bytes;
use hololive_shared::member::Member;
use time::OffsetDateTime;
use time::macros::offset;

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{
    CollectedScheduleCardRenderer, CollectedScheduleReader, MemberLookup, ScheduleCardRenderer,
    SchedulePosterReader,
};
use super::reply::{DispatchContext, ImageOptions, ReplyAttachment, ReplySink, TextFile};
use super::schedule_poster_text::{format_collected_schedule_text, format_schedule_text};
use crate::bot::collectedschedule::{self, CollectedRequest, CollectedSchedule};
use crate::bot::matcher;
use crate::bot::messaging::ErrorKey;
use crate::bot::render::{CollectedScheduleRequest, ScheduleRequest};
use crate::scheduleposter::{CardRequest, PublishedSchedule};

const MAX_ALBUM_IMAGES: usize = 8;
const MAX_ALBUM_BYTES: usize = 30 << 20;

pub struct SchedulePosterHandler<P, F, C, L> {
    posters: P,
    collected: F,
    cards: C,
    lookup: L,
}

enum LoadedSchedule {
    Confirmed(PublishedSchedule),
    Collected(CollectedSchedule),
}

struct LoadedMemberSchedule {
    member: Member,
    schedule: LoadedSchedule,
}

pub(super) struct RenderTarget<'a> {
    pub member: &'a Member,
    pub schedule: &'a PublishedSchedule,
    pub notice_posts: Option<&'a [i64]>,
    pub variant_seed: Option<u64>,
}

pub(super) enum ScheduleReply {
    Image(Bytes),
    Text(String),
}

impl<
    P: SchedulePosterReader,
    F: CollectedScheduleReader,
    C: ScheduleCardRenderer + CollectedScheduleCardRenderer,
    L: MemberLookup,
> SchedulePosterHandler<P, F, C, L>
{
    pub const fn new(posters: P, collected: F, cards: C, lookup: L) -> Self {
        Self {
            posters,
            collected,
            cards,
            lookup,
        }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_query: &str,
    ) -> Result<(), HandlerError> {
        if member_query.is_empty() {
            ctx.send_error(ErrorKey::SchedulePosterNeedMemberName)
                .await?;
            return Ok(());
        }
        let members = self.resolve_members(ctx, member_query).await?;
        if members.is_empty() {
            return Ok(());
        }
        self.reply_schedules(ctx, &members).await
    }

    async fn resolve_members<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member_query: &str,
    ) -> Result<Vec<Member>, HandlerError> {
        if let Some(group) = self.lookup.find_group(member_query).await?
            && !group.members.is_empty()
        {
            return Ok(group.members);
        }
        let lookup_ctx = ctx.lookup(&self.lookup);
        match lookup::find_active_member_profile(&lookup_ctx, member_query, "스케쥴").await? {
            LookupOutcome::Resolved(member) => Ok(vec![member]),
            LookupOutcome::Handled => Ok(Vec::new()),
        }
    }

    async fn reply_schedules<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        members: &[Member],
    ) -> Result<(), HandlerError> {
        let Some(published) = self.load_published(ctx, members).await? else {
            return Ok(());
        };
        if published.is_empty() {
            let text = ctx.formatter.schedule_poster_not_found();
            if text.is_empty() {
                return Err(HandlerError::SchedulePosterNotFoundEmpty);
            }
            ctx.send_message(text).await?;
            return Ok(());
        }
        let mut replies = Vec::with_capacity(published.len());
        for item in &published {
            let reply = match &item.schedule {
                LoadedSchedule::Confirmed(schedule) => {
                    let target = RenderTarget {
                        member: &item.member,
                        schedule,
                        notice_posts: None,
                        variant_seed: None,
                    };
                    render_schedule_reply(&self.cards, target, None).await?
                }
                LoadedSchedule::Collected(schedule) => {
                    render_collected_reply(&self.cards, &item.member, schedule).await?
                }
            };
            replies.push(reply);
        }
        send_schedule_replies(ctx.reply, &ctx.cmd.room, replies).await
    }

    async fn load_published<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        members: &[Member],
    ) -> Result<Option<Vec<LoadedMemberSchedule>>, HandlerError> {
        let day = jst_day(ctx.now);
        let mut published = Vec::with_capacity(members.len());
        for member in members {
            let Some(loaded) = self.load_member_schedule(ctx, member, day).await? else {
                return Ok(None);
            };
            if let Some(schedule) = loaded {
                published.push(LoadedMemberSchedule {
                    member: member.clone(),
                    schedule,
                });
            }
        }
        Ok(Some(published))
    }

    async fn load_member_schedule<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member: &Member,
        day: time::Date,
    ) -> Result<Option<Option<LoadedSchedule>>, HandlerError> {
        let request = CardRequest {
            channel_id: member.channel_id.clone(),
            on: day,
        };
        let card = match self.posters.published_member_rows(&request).await {
            Ok(card) => card,
            Err(error) => {
                tracing::error!(channel_id = member.channel_id, error = %error, "failed to load schedule poster");
                ctx.send_error(ErrorKey::SchedulePosterQueryFailed).await?;
                return Ok(None);
            }
        };
        if let Some(card) = card {
            return Ok(Some(Some(LoadedSchedule::Confirmed(card))));
        }
        if !collectedschedule::is_fallback_allowed(&member.channel_id) {
            return Ok(Some(None));
        }
        let collected_request = CollectedRequest {
            channel_id: member.channel_id.clone(),
            on: day,
            now: ctx.now,
        };
        match self
            .collected
            .collected_member_week(&collected_request)
            .await
        {
            Ok(collected) => Ok(Some(collected.map(LoadedSchedule::Collected))),
            Err(error) => {
                tracing::error!(channel_id = member.channel_id, error = %error, "failed to load collected schedule");
                ctx.send_error(ErrorKey::SchedulePosterQueryFailed).await?;
                Ok(None)
            }
        }
    }
}

async fn render_collected_reply<C: CollectedScheduleCardRenderer>(
    cards: &C,
    member: &Member,
    schedule: &CollectedSchedule,
) -> Result<ScheduleReply, HandlerError> {
    let request = CollectedScheduleRequest {
        member,
        schedule,
        variant_seed: None,
    };
    match cards.render_collected_schedule(request).await {
        Ok(image) => Ok(ScheduleReply::Image(image)),
        Err(error) if error.is_budget() => {
            tracing::info!(
                channel_id = member.channel_id,
                member_id = member.id,
                "sending collected schedule as text file"
            );
            let name = matcher::display_name(member);
            Ok(ScheduleReply::Text(format_collected_schedule_text(
                name, schedule,
            )))
        }
        Err(error) => Err(HandlerError::ScheduleRender(error)),
    }
}

pub(super) const fn jst_day(at: OffsetDateTime) -> time::Date {
    at.to_offset(offset!(+9)).date()
}

pub(super) async fn render_schedule_reply<C: ScheduleCardRenderer>(
    cards: &C,
    target: RenderTarget<'_>,
    deadline: Option<tokio::time::Instant>,
) -> Result<ScheduleReply, HandlerError> {
    let request = ScheduleRequest {
        member: target.member,
        schedule: target.schedule,
        variant_seed: target.variant_seed,
    };
    let result = match deadline {
        Some(until) => {
            tokio::time::timeout_at(until, run_card_render(cards, request, target.notice_posts))
                .await
                .unwrap_or(Err(crate::bot::render::ScheduleError::Timeout))
        }
        None => run_card_render(cards, request, target.notice_posts).await,
    };
    match result {
        Ok(image) => Ok(ScheduleReply::Image(image)),
        Err(error) if error.is_budget() => {
            if deadline.is_some_and(|until| tokio::time::Instant::now() >= until) {
                return Err(HandlerError::ScheduleRender(
                    crate::bot::render::ScheduleError::Timeout,
                ));
            }
            tracing::info!(
                poster_id = target.schedule.poster_id,
                member_id = target.member.id,
                "sending complete schedule as text file"
            );
            let name = matcher::display_name(target.member);
            Ok(ScheduleReply::Text(format_schedule_text(
                name,
                target.schedule,
            )))
        }
        Err(error) => Err(HandlerError::ScheduleRender(error)),
    }
}

async fn run_card_render<C: ScheduleCardRenderer>(
    cards: &C,
    request: ScheduleRequest<'_>,
    notice_posts: Option<&[i64]>,
) -> Result<Bytes, crate::bot::render::ScheduleError> {
    match notice_posts {
        Some(posts) => cards.render_notice(request, posts).await,
        None => cards.render_schedule(request).await,
    }
}

pub(super) const fn starts_new_album(count: usize, size: usize, next: usize) -> bool {
    count > 0 && (count >= MAX_ALBUM_IMAGES || size + next > MAX_ALBUM_BYTES)
}

async fn send_schedule_replies<R: ReplySink>(
    sink: &R,
    room: &str,
    replies: Vec<ScheduleReply>,
) -> Result<(), HandlerError> {
    let mut texts = Vec::new();
    let mut album = Vec::with_capacity(replies.len().min(MAX_ALBUM_IMAGES));
    let mut size = 0;
    for reply in replies {
        match reply {
            ScheduleReply::Text(text) => texts.push(text),
            ScheduleReply::Image(image) => {
                if starts_new_album(album.len(), size, image.len()) {
                    schedule_images(&album, None).send(sink, room).await?;
                    album.clear();
                    size = 0;
                }
                size += image.len();
                album.push(image);
            }
        }
    }
    if !album.is_empty() {
        schedule_images(&album, None).send(sink, room).await?;
    }
    send_schedule_texts(sink, room, &texts).await
}

async fn send_schedule_texts<R: ReplySink>(
    sink: &R,
    room: &str,
    texts: &[String],
) -> Result<(), HandlerError> {
    if !texts.is_empty() {
        let joined = texts.join("\n\n");
        ScheduleReply::Text(joined)
            .attachment(None)
            .send(sink, room)
            .await?;
    }
    Ok(())
}

impl ScheduleReply {
    pub(super) fn attachment<'a>(&'a self, reply_identity: Option<&'a str>) -> ReplyAttachment<'a> {
        match self {
            Self::Text(text) => ReplyAttachment::File(TextFile {
                name: "schedule.txt",
                text,
                reply_identity,
            }),
            Self::Image(image) => schedule_images(std::slice::from_ref(image), reply_identity),
        }
    }
}

fn schedule_images<'a>(
    images: &'a [Bytes],
    reply_identity: Option<&'a str>,
) -> ReplyAttachment<'a> {
    ReplyAttachment::Images(
        images,
        ImageOptions {
            content_type: (images.len() == 1).then_some(hololive_render::CARD_CONTENT_TYPE),
            reply_identity,
        },
    )
}
