use std::time::Duration;

use hololive_render::schedulecard::Template;
use hololive_shared::member::Member;
use hololive_shared::privacylog;

use super::error::{HandlerError, SendError};
use super::ports::{LiveRoomLister, MemberLookup, ScheduleCardRenderer, ScheduleNoticeRepo};
use super::reply::{ReplySink, ScopedReplySink};
use super::schedule_poster::{
    RenderTarget, ScheduleReply, jst_day, render_schedule_reply, send_schedule_reply,
};
use crate::bot::matcher;
use crate::scheduleposter::{CardRequest, Notice, NoticeKind, PublishedSchedule, Settlement};

pub const NOTICE_LEASE: Duration = Duration::from_mins(5);
pub const NOTICE_DEADLINE: Duration = Duration::from_mins(4);
pub const NOTICE_MAX_AGE: time::Duration = time::Duration::hours(6);
pub const NOTICE_RENDER_TIMEOUT: Duration = Duration::from_mins(1);

pub struct NoticeDeps<N, M, C, R, S> {
    pub notices: N,
    pub lookup: M,
    pub cards: C,
    pub rooms: R,
    pub sink: S,
}

pub struct SchedulePosterNotifier<N, M, C, R, S> {
    notices: N,
    lookup: M,
    cards: C,
    rooms: R,
    sink: S,
}

struct LoadedNotice {
    schedule: PublishedSchedule,
    template: Template,
    changed_posts: Vec<i64>,
}

enum NoticeLoad {
    Ready(LoadedNotice),
    Skipped,
}

struct NoticeDelivery<'a> {
    notice: &'a Notice,
    member: &'a Member,
    loaded: &'a LoadedNotice,
}

impl<N, M, C, R, S> SchedulePosterNotifier<N, M, C, R, S>
where
    N: ScheduleNoticeRepo,
    M: MemberLookup,
    C: ScheduleCardRenderer,
    R: LiveRoomLister,
    S: ScopedReplySink,
{
    pub fn new(deps: NoticeDeps<N, M, C, R, S>) -> Self {
        Self {
            notices: deps.notices,
            lookup: deps.lookup,
            cards: deps.cards,
            rooms: deps.rooms,
            sink: deps.sink,
        }
    }

    pub async fn notify_next(&self) -> Result<bool, HandlerError> {
        let Some(notice) = self.notices.claim_notice(NOTICE_LEASE).await? else {
            return Ok(false);
        };
        match tokio::time::timeout(NOTICE_DEADLINE, self.process_notice(&notice)).await {
            Ok(Ok(())) => Ok(true),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(HandlerError::NoticeDelivery(format!(
                "notice {}: deadline exceeded",
                notice.id
            ))),
        }
    }

    async fn process_notice(&self, notice: &Notice) -> Result<(), HandlerError> {
        if notice.claimed_at - notice.created_at > NOTICE_MAX_AGE {
            return self.skip(notice, "expired").await;
        }
        let Some(member) = self.lookup.member_by_channel_id(&notice.channel_id).await? else {
            return self.skip(notice, "member_not_found").await;
        };
        let NoticeLoad::Ready(loaded) = self.load(notice, &member).await? else {
            return Ok(());
        };
        let rooms = self.rooms.live_rooms(&notice.channel_id).await?;
        let diverged = if rooms.is_empty() {
            false
        } else {
            self.deliver(
                NoticeDelivery {
                    notice,
                    member: &member,
                    loaded: &loaded,
                },
                &rooms,
            )
            .await?
        };
        let room_count = i32::try_from(rooms.len()).unwrap_or(i32::MAX);
        self.notices
            .settle_notice(notice, Settlement::sent(room_count, !diverged))
            .await?;
        tracing::info!(
            notice_id = notice.id,
            kind = notice.kind.as_str(),
            poster_id = notice.poster_id,
            channel_id = notice.channel_id,
            rooms = rooms.len(),
            "schedule poster notice sent"
        );
        Ok(())
    }

    async fn load(&self, notice: &Notice, member: &Member) -> Result<NoticeLoad, HandlerError> {
        let changed_posts = match notice.kind {
            NoticeKind::Published => Vec::new(),
            NoticeKind::Changed => {
                let posts = self.notices.notice_change_posts(notice).await?;
                let Some(post_id) = notice.post_id else {
                    self.skip(notice, "post_not_applied").await?;
                    return Ok(NoticeLoad::Skipped);
                };
                if !posts.contains(&post_id) {
                    self.skip(notice, "post_not_applied").await?;
                    return Ok(NoticeLoad::Skipped);
                }
                posts
            }
        };
        let request = CardRequest {
            member_id: member.id,
            channel_id: notice.channel_id.clone(),
            on: jst_day(notice.created_at),
        };
        let Some(card) = self
            .notices
            .member_poster_rows(notice.poster_id, &request)
            .await?
        else {
            self.skip(notice, "poster_unavailable").await?;
            return Ok(NoticeLoad::Skipped);
        };
        Ok(NoticeLoad::Ready(LoadedNotice {
            schedule: card.schedule,
            template: card.template,
            changed_posts,
        }))
    }

    async fn deliver(
        &self,
        delivery: NoticeDelivery<'_>,
        rooms: &[String],
    ) -> Result<bool, HandlerError> {
        let deadline = Some(tokio::time::Instant::now() + NOTICE_RENDER_TIMEOUT);
        let reply = render_schedule_reply(
            &self.cards,
            RenderTarget {
                member: delivery.member,
                schedule: &delivery.loaded.schedule,
                template: delivery.loaded.template,
                changed_posts: &delivery.loaded.changed_posts,
                variant_seed: u64::try_from(delivery.notice.id).ok(),
            },
            deadline,
        )
        .await?;
        let headline = schedule_notice_headline(
            delivery.notice,
            matcher::display_name(delivery.member),
            &delivery.loaded.schedule,
        );
        let parts = NoticeParts {
            headline: &headline,
            reply: &reply,
        };
        let mut errors = Vec::new();
        let mut diverged = false;
        for room in rooms {
            let identity = format!("schedule-notice:{}:{room}", delivery.notice.id);
            let scope = self.sink.delivery_scope();
            match stage_room(&scope, room, &identity, &parts).await {
                Ok(true) => {
                    diverged = true;
                    tracing::warn!(
                        notice_id = delivery.notice.id,
                        room = %privacylog::pseudonym(room),
                        "schedule poster notice room kept an earlier payload"
                    );
                }
                Ok(false) => {}
                Err(error) => errors.push(format!("room {}: {error}", privacylog::pseudonym(room))),
            }
        }
        if !errors.is_empty() {
            return Err(HandlerError::NoticeDelivery(format!(
                "notice {}: {}",
                delivery.notice.id,
                errors.join("; ")
            )));
        }
        Ok(diverged)
    }

    async fn skip(&self, notice: &Notice, reason: &str) -> Result<(), HandlerError> {
        self.notices
            .settle_notice(notice, Settlement::skipped())
            .await?;
        tracing::info!(
            notice_id = notice.id,
            kind = notice.kind.as_str(),
            poster_id = notice.poster_id,
            channel_id = notice.channel_id,
            reason,
            "schedule poster notice skipped"
        );
        Ok(())
    }
}

struct NoticeParts<'a> {
    headline: &'a str,
    reply: &'a ScheduleReply,
}

async fn stage_room<P: ReplySink>(
    scope: &P,
    room: &str,
    identity: &str,
    parts: &NoticeParts<'_>,
) -> Result<bool, String> {
    let headline_diverged = match scope
        .send_message_with_identity(room, parts.headline, Some(identity))
        .await
    {
        Ok(()) => false,
        Err(SendError::Diverged(_)) => true,
        Err(error) => return Err(format!("send headline: {error}")),
    };
    match send_schedule_reply(scope, room, parts.reply, Some(identity)).await {
        Ok(()) => Ok(headline_diverged),
        Err(HandlerError::Send(SendError::Diverged(_))) => Ok(true),
        Err(error) => Err(error.to_string()),
    }
}

pub fn schedule_notice_headline(
    notice: &Notice,
    name: &str,
    schedule: &PublishedSchedule,
) -> String {
    if notice.kind == NoticeKind::Changed {
        let post_id = notice.post_id.unwrap_or(0);
        return format!("🔄 {name} 일정이 변경되었습니다.\nhttps://x.com/i/status/{post_id}");
    }
    let shift = time::Duration::days(i64::from(schedule.rows_day_shift));
    let start = schedule.week.start() + shift;
    let end = schedule.week.end() + shift;
    format!(
        "📅 {name} 새 주간 일정표 ({}/{} ~ {}/{})",
        u8::from(start.month()),
        start.day(),
        u8::from(end.month()),
        end.day()
    )
}
