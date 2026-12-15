use bytes::Bytes;
use hololive_render::schedulecard::{self, Template};
use hololive_shared::member::Member;
use time::OffsetDateTime;
use time::macros::offset;

use super::error::HandlerError;
use super::lookup::{self, LookupOutcome};
use super::ports::{MemberLookup, ScheduleCardRenderer, SchedulePosterReader};
use super::reply::{DispatchContext, ImageOptions, ReplyAttachment, ReplySink, TextFile};
use super::schedule_poster_text::format_schedule_text;
use crate::bot::matcher;
use crate::bot::messaging::ErrorKey;
use crate::bot::render::ScheduleRequest;
use crate::scheduleposter::{CardRequest, PublishedSchedule};

const SCHEDULE_CARD_CONTENT_TYPE: &str = "image/jpeg";

pub struct SchedulePosterHandler<P, C, L> {
    posters: P,
    cards: C,
    lookup: L,
}

struct LoadedMemberSchedule {
    member: Member,
    schedule: PublishedSchedule,
    template: Template,
}

pub(super) struct RenderTarget<'a> {
    pub member: &'a Member,
    pub schedule: &'a PublishedSchedule,
    pub template: Template,
    pub notice_posts: Option<&'a [i64]>,
    pub variant_seed: Option<u64>,
}

pub(super) enum ScheduleReply {
    Images(Vec<Bytes>),
    Text(String),
}

impl<P: SchedulePosterReader, C: ScheduleCardRenderer, L: MemberLookup>
    SchedulePosterHandler<P, C, L>
{
    pub const fn new(posters: P, cards: C, lookup: L) -> Self {
        Self {
            posters,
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
            let target = RenderTarget {
                member: &item.member,
                schedule: &item.schedule,
                template: item.template,
                notice_posts: None,
                variant_seed: None,
            };
            replies.push(render_schedule_reply(&self.cards, target, None).await?);
        }
        send_schedule_replies(ctx.reply, &ctx.cmd.room, &replies).await
    }

    async fn load_published<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        members: &[Member],
    ) -> Result<Option<Vec<LoadedMemberSchedule>>, HandlerError> {
        let day = jst_day(ctx.now);
        let mut published = Vec::with_capacity(members.len());
        for member in members {
            let request = CardRequest {
                member_id: member.id,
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
                published.push(LoadedMemberSchedule {
                    member: member.clone(),
                    schedule: card.schedule,
                    template: card.template,
                });
            }
        }
        Ok(Some(published))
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
        template: target.template,
        deadline,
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
        Ok(pages) => Ok(ScheduleReply::Images(pages)),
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
) -> Result<Vec<Bytes>, crate::bot::render::ScheduleError> {
    match notice_posts {
        Some(posts) => cards.render_notice(request, posts).await,
        None => cards.render_schedule(request).await,
    }
}

async fn send_schedule_replies<R: ReplySink>(
    sink: &R,
    room: &str,
    replies: &[ScheduleReply],
) -> Result<(), HandlerError> {
    let mut texts: Vec<&str> = Vec::new();
    let mut albums: Vec<Vec<Bytes>> = Vec::with_capacity(replies.len());
    for reply in replies {
        match reply {
            ScheduleReply::Text(text) => texts.push(text),
            ScheduleReply::Images(pages) => append_schedule_album(&mut albums, pages),
        }
    }
    for album in albums {
        ScheduleReply::Images(album)
            .attachment(None)
            .send(sink, room)
            .await?;
    }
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
            Self::Images(pages) => ReplyAttachment::Images(
                pages,
                ImageOptions {
                    content_type: (pages.len() == 1).then_some(SCHEDULE_CARD_CONTENT_TYPE),
                    reply_identity,
                },
            ),
        }
    }
}

fn append_schedule_album(albums: &mut Vec<Vec<Bytes>>, pages: &[Bytes]) {
    if let Some(last) = albums.last_mut()
        && fits_schedule_album(last, pages)
    {
        last.extend_from_slice(pages);
        return;
    }
    albums.push(pages.to_vec());
}

fn fits_schedule_album(current: &[Bytes], incoming: &[Bytes]) -> bool {
    let count = current.len() + incoming.len();
    let total: usize = current.iter().chain(incoming.iter()).map(Bytes::len).sum();
    count <= schedulecard::MAX_PAGES && total <= schedulecard::MAX_ALBUM_BYTES
}
