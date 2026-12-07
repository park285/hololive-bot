use std::sync::Arc;

use bytes::Bytes;
use hololive_shared::contracts::alarm::CelebrationKind;
use hololive_shared::member::{self, CalendarEntry};
use time::OffsetDateTime;
use time::macros::offset;

use super::error::HandlerError;
use super::metrics::{FallbackCommand, FallbackMetrics, FallbackReason};
use super::ports::{CalendarImageRenderer, CelebrationFinder};
use super::reply::{DispatchContext, ImageOptions, ReplySink};
use crate::bot::command::Calendar;
use crate::bot::formatter;
use crate::bot::messaging::ErrorKey;
use crate::bot::render::calendar::CalendarMonth;

const CALENDAR_CARD_CONTENT_TYPE: &str = "image/jpeg";

pub struct CalendarHandler<F, C> {
    finder: F,
    renderer: C,
    metrics: Arc<FallbackMetrics>,
}

impl<F: CelebrationFinder, C: CalendarImageRenderer> CalendarHandler<F, C> {
    pub const fn new(finder: F, renderer: C, metrics: Arc<FallbackMetrics>) -> Self {
        Self {
            finder,
            renderer,
            metrics,
        }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        params: Calendar,
    ) -> Result<(), HandlerError> {
        let month = target_month_year(params, ctx.now);
        let entries = match self
            .finder
            .celebrations_in_month(month.month, month.year)
            .await
        {
            Ok(entries) => entries,
            Err(error) => {
                tracing::error!(month = month.month, year = month.year, error = %error, "calendar query failed");
                ctx.send_error(ErrorKey::CalendarQueryFailed).await?;
                return Ok(());
            }
        };
        if self.try_send_images(ctx, month, &entries).await? {
            return Ok(());
        }
        let formatted: Vec<formatter::CalendarEntry<'_>> = entries
            .iter()
            .map(|entry| formatter::CalendarEntry {
                member: &entry.member,
                day: u8::try_from(entry.day).unwrap_or(0),
                kind: match entry.kind {
                    member::CelebrationKind::Birthday => CelebrationKind::Birthday,
                    member::CelebrationKind::Anniversary => CelebrationKind::Anniversary,
                },
                ordinal: i64::from(entry.ordinal),
            })
            .collect();
        let message = ctx
            .reply()
            .calendar(month.month, month.year, &formatted)
            .await;
        ctx.send_message(&message).await?;
        Ok(())
    }

    async fn try_send_images<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        month: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> Result<bool, HandlerError> {
        let pages = match self.renderer.render_calendar(month, entries).await {
            Ok(pages) if valid_pages(&pages) => pages,
            Ok(_) => {
                self.metrics
                    .observe(FallbackCommand::Calendar, FallbackReason::RenderFailed);
                tracing::warn!("calendar image render failed, falling back to text");
                return Ok(false);
            }
            Err(error) => {
                self.metrics
                    .observe(FallbackCommand::Calendar, FallbackReason::RenderFailed);
                tracing::warn!(error = %error, "calendar image render failed, falling back to text");
                return Ok(false);
            }
        };
        let options = ImageOptions {
            content_type: (pages.len() == 1).then_some(CALENDAR_CARD_CONTENT_TYPE),
            reply_identity: None,
        };
        if let Err(error) = ctx.send_images(&pages, options).await {
            if error.is_outcome_unknown() {
                self.metrics
                    .observe(FallbackCommand::Calendar, FallbackReason::OutcomeUnknown);
                tracing::warn!(error = %error, "calendar image outcome unknown, suppressing text fallback");
                return Err(HandlerError::ReplyOutcomeUnknown(error));
            }
            self.metrics
                .observe(FallbackCommand::Calendar, FallbackReason::SendFailed);
            tracing::warn!(error = %error, "calendar image send failed, falling back to text");
            return Ok(false);
        }
        Ok(true)
    }
}

fn valid_pages(pages: &[Bytes]) -> bool {
    !pages.is_empty() && pages.iter().all(|page| !page.is_empty())
}

fn target_month_year(params: Calendar, now: OffsetDateTime) -> CalendarMonth {
    let kst = now.to_offset(offset!(+9));
    if let Some(month) = params.month
        && (1..=12).contains(&month)
    {
        return CalendarMonth {
            year: kst.year(),
            month,
        };
    }
    if params.month_offset != 0 {
        let current = kst.year() * 12 + (i32::from(u8::from(kst.month())) - 1);
        let shifted = current + i32::from(params.month_offset);
        return CalendarMonth {
            year: shifted.div_euclid(12),
            month: u8::try_from(shifted.rem_euclid(12) + 1).unwrap_or(1),
        };
    }
    CalendarMonth {
        year: kst.year(),
        month: u8::from(kst.month()),
    }
}
