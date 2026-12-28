use std::time::Duration;

use hololive_api_shared::scheduleposter::{
    CardRequest, Notice, NoticeKind, PublishedSchedule, Settlement,
};
use hololive_shared::privacylog;
use hololive_store::member::Member;

use super::error::{HandlerError, NoticeStageError};
use super::ports::{LiveRoomLister, MemberLookup, ScheduleCardRenderer, ScheduleNoticeRepo};
use super::reply::{NoticeReply, NoticeStage, NoticeStager};
use super::schedule_poster::{RenderTarget, ScheduleReply, jst_day, render_schedule_reply};
use crate::matcher;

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
    changed_posts: Vec<i64>,
    revisions: serde_json::Value,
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

#[derive(Default)]
struct NoticeFailures {
    count: usize,
    source: Option<NoticeStageError>,
}

impl NoticeFailures {
    fn record(&mut self, error: NoticeStageError) {
        self.count += 1;
        if self
            .source
            .as_ref()
            .is_none_or(|first| !first.is_outcome_unknown() && error.is_outcome_unknown())
        {
            self.source = Some(error);
        }
    }
}

impl<N, M, C, R, S> SchedulePosterNotifier<N, M, C, R, S>
where
    N: ScheduleNoticeRepo,
    M: MemberLookup,
    C: ScheduleCardRenderer,
    R: LiveRoomLister,
    S: NoticeStager,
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
            Err(source) => Err(HandlerError::NoticeTimeout {
                notice_id: notice.id,
                source,
            }),
        }
    }

    async fn process_notice(&self, notice: &Notice) -> Result<(), HandlerError> {
        if notice.claimed_at - notice.created_at > NOTICE_MAX_AGE {
            return self.skip(notice, "expired").await;
        }
        let Some(member) = self.lookup.member_by_channel_id(&notice.channel_id).await? else {
            return self.skip(notice, "member_not_found").await;
        };
        let NoticeLoad::Ready(loaded) = self.load(notice).await? else {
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
            .settle_notice(
                notice,
                Settlement::sent(room_count, !diverged)
                    .rendered(&loaded.schedule, &loaded.revisions),
            )
            .await?;
        tracing::info!(
            notice_id = notice.id,
            kind = notice.kind.into_str(),
            poster_id = notice.poster_id,
            channel_id = notice.channel_id,
            rooms = rooms.len(),
            result = if rooms.is_empty() {
                "no_targets"
            } else if diverged {
                "earlier_payload"
            } else {
                "recorded"
            },
            "schedule poster notice settled"
        );
        Ok(())
    }

    async fn load(&self, notice: &Notice) -> Result<NoticeLoad, HandlerError> {
        let request = CardRequest {
            channel_id: notice.channel_id.clone(),
            on: jst_day(notice.created_at),
        };
        let Some(loaded) = self.notices.notice_card(notice, &request).await? else {
            self.skip(notice, "poster_unavailable").await?;
            return Ok(NoticeLoad::Skipped);
        };
        let changed_posts = match notice.kind {
            NoticeKind::Published => Vec::new(),
            NoticeKind::Changed => {
                if !notice
                    .post_id
                    .is_some_and(|id| loaded.changed_posts.contains(&id))
                {
                    self.skip(notice, "post_not_applied").await?;
                    return Ok(NoticeLoad::Skipped);
                }
                loaded.changed_posts
            }
        };
        Ok(NoticeLoad::Ready(LoadedNotice {
            schedule: loaded.schedule,
            changed_posts,
            revisions: loaded.revisions,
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
                notice_posts: Some(&delivery.loaded.changed_posts),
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
        self.stage_rooms(delivery.notice.id, rooms, &headline, &reply)
            .await
    }

    async fn stage_rooms(
        &self,
        notice_id: i64,
        rooms: &[String],
        headline: &str,
        reply: &ScheduleReply,
    ) -> Result<bool, HandlerError> {
        let mut failures = NoticeFailures::default();
        let mut diverged = false;
        for room in rooms {
            let identity = format!("schedule-notice:{notice_id}:{room}");
            let notice = NoticeReply {
                identity: &identity,
                headline,
                attachment: reply.attachment(),
            };
            let result = self.sink.stage_notice(room, notice).await;
            if let Ok(stage) = &result {
                tracing::info!(
                    notice_id,
                    message_ref = %privacylog::pseudonym(&identity),
                    earlier_payload = matches!(stage, NoticeStage::EarlierPayload),
                    "schedule poster notice recorded in reply outbox"
                );
            }
            match result {
                Ok(NoticeStage::EarlierPayload) => {
                    diverged = true;
                    tracing::warn!(
                        notice_id,
                        room = %privacylog::pseudonym(room),
                        "schedule poster notice room kept an earlier payload"
                    );
                }
                Ok(NoticeStage::Recorded) => {}
                Err(error) => {
                    tracing::warn!(
                        notice_id,
                        room = %privacylog::pseudonym(room),
                        error = %error,
                        "schedule poster notice room staging failed"
                    );
                    failures.record(error);
                }
            }
        }
        if let Some(source) = failures.source {
            return Err(HandlerError::NoticeRooms {
                notice_id,
                failed_rooms: failures.count,
                source,
            });
        }
        Ok(diverged)
    }

    async fn skip(&self, notice: &Notice, reason: &str) -> Result<(), HandlerError> {
        self.notices
            .settle_notice(notice, Settlement::skipped())
            .await?;
        tracing::info!(
            notice_id = notice.id,
            kind = notice.kind.into_str(),
            poster_id = notice.poster_id,
            channel_id = notice.channel_id,
            reason,
            "schedule poster notice skipped"
        );
        Ok(())
    }
}

pub fn schedule_notice_headline(
    notice: &Notice,
    name: &str,
    schedule: &PublishedSchedule,
) -> String {
    if notice.kind == NoticeKind::Changed {
        let url = notice.post_url.as_deref().unwrap_or_default();
        return format!("🔄 {name} 일정이 변경되었습니다.\n{url}");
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
