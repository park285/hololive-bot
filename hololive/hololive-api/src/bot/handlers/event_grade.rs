use hololive_shared::contracts::alarm::{
    EventGradeRequest, EventGradeResponse, EventType, GradeRegion, Window,
};
use time::OffsetDateTime;
use time::macros::offset;

use super::error::HandlerError;
use super::ports::EventGradeRegistrar;
use super::reply::{DispatchContext, ReplySink};
use crate::bot::command::EventGrade;

const USAGE: &str = "사용법: !이벤트등급 <점수> [jp|us|global] (기본: jp)";
const UNAVAILABLE: &str = "현재 이벤트 등급 알림을 등록할 수 없습니다.";
const UNCONFIRMED: &str =
    "등록 결과를 확인하지 못했습니다. 같은 이벤트에서 다시 입력하면 점수만 안전하게 갱신됩니다.";

pub struct EventGradeHandler<E> {
    registrar: Option<E>,
}

impl<E: EventGradeRegistrar> EventGradeHandler<E> {
    pub const fn new(registrar: Option<E>) -> Self {
        Self { registrar }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: Option<EventGrade>,
    ) -> Result<(), HandlerError> {
        let message = self.response_text(ctx, params).await;
        ctx.send_message(&message).await?;
        Ok(())
    }

    async fn response_text<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: Option<EventGrade>,
    ) -> String {
        let Some(params) = params.filter(|item| item.score > 0) else {
            return USAGE.to_owned();
        };
        let Some(registrar) = &self.registrar else {
            return UNAVAILABLE.to_owned();
        };
        let request = EventGradeRequest {
            room_id: ctx.cmd.room.clone(),
            user_id: ctx.cmd.user_id.clone(),
            region: params.region,
            score: params.score,
        };
        match registrar.register(&request).await {
            Ok(EventGradeResponse::Registered { region, window }) if region == params.region => {
                format_registered(region, params.score, window, ctx.now)
            }
            Ok(EventGradeResponse::Unavailable { region }) if region == params.region => {
                UNAVAILABLE.to_owned()
            }
            Ok(other) => {
                tracing::warn!(requested = ?params.region, response = ?other, "event grade registration answered another region");
                UNCONFIRMED.to_owned()
            }
            Err(error) => {
                tracing::warn!(error = %error, "event grade registration failed");
                UNCONFIRMED.to_owned()
            }
        }
    }
}

fn format_registered(
    region: GradeRegion,
    score: i64,
    window: Window,
    now: OffsetDateTime,
) -> String {
    let kind = match window.event_type {
        EventType::Relay => "릴레이 마라톤",
        EventType::Normal => "일반 마라톤",
    };
    let region_name = match region {
        GradeRegion::Jp => "JP",
        GradeRegion::Us => "US",
        GradeRegion::As => "Global",
    };
    let ends_at = window.ends_at.get();
    let reveals_at = window.reveals_at.get();
    let remaining = round_seconds((ends_at - now).max(time::Duration::ZERO));
    format!(
        "{region_name} {kind}에 {score}점을 등록했습니다. 종료까지 {remaining} (종료 {} KST), 등급 공개 {} KST 이후 이 방으로 알려드립니다.",
        format_kst(ends_at),
        format_kst(reveals_at),
    )
}

fn format_kst(at: OffsetDateTime) -> String {
    let local = at.to_offset(offset!(+9));
    format!(
        "{:02}-{:02} {:02}:{:02}",
        u8::from(local.month()),
        local.day(),
        local.hour(),
        local.minute(),
    )
}

fn round_seconds(duration: time::Duration) -> String {
    let subsec = i64::from(duration.subsec_nanoseconds() >= 500_000_000);
    let total = (duration.whole_seconds() + subsec).max(0);
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}h{minutes}m{seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m{seconds}s")
    } else {
        format!("{seconds}s")
    }
}
