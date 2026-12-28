use hololive_api_shared::scheduleposter::{
    AutoConfirm, Error as StoreError, Image, ReviewCandidate, ReviewRequestReason, Week,
};
use hololive_shared::failure::{Failure, render};
use time::Date;

use super::dates::posted_date;
use super::extracted::PrintedPeriod;
use super::judge::{Judge, JudgeError, Scores};
use super::rows::log_usage;
use super::service::{ImageError, Shared};

#[cfg(test)]
mod tests;

const REVIEW_BATCH: i64 = 20;
const REJECT_BELOW: f64 = 0.5;
pub const CONFIRM_FROM: f64 = 0.8;
const SINGLE_CHANNEL_FROM: f64 = 0.95;
const YEAR_MISMATCH_FROM: f64 = 0.8;
pub const STAGE_DECISION: &str = "decision";
pub const STAGE_PERIOD: &str = "period";
const CONFIRM_ACTION: &str = "confirm auto reviewed schedule poster";

pub const fn can_read_period(scores: Scores) -> bool {
    scores.lowest() >= CONFIRM_FROM
        && scores.one_streamer >= SINGLE_CHANNEL_FROM
        && scores.year_mismatch < YEAR_MISMATCH_FROM
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Confirmed,
    Rejected,
    Duplicate,
    Requested,
    Superseded,
}

impl Outcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
            Self::Duplicate => "duplicate",
            Self::Requested => "review_requested",
            Self::Superseded => "superseded",
        }
    }
}

type Reviewed = Result<(), (Failure, bool)>;

type Request = (ReviewRequestReason, Option<String>);

impl Shared {
    pub(super) async fn auto_review(&self) -> Result<(), Failure> {
        let Some(judge) = &self.judge else {
            return Ok(());
        };
        let candidates = self
            .store
            .unreviewed_candidates(REVIEW_BATCH)
            .await
            .map_err(|e| Failure::wrap("load unreviewed schedule poster candidates", e))?;
        let mut errors = Vec::new();
        for item in &candidates {
            let Err((error, unavailable)) = self.review_one(judge, item).await else {
                continue;
            };
            errors.push(Failure::wrap(
                format!("auto review schedule poster {}", item.id),
                error,
            ));
            if unavailable {
                break;
            }
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }

    async fn review_one(&self, judge: &Judge, item: &ReviewCandidate) -> Reviewed {
        match self
            .poster_image(item.id, &item.image_url, &item.image_sha256)
            .await
        {
            Ok(image) => self.review_image(judge, item, &image).await,
            Err(ImageError::Changed) => {
                let request = (
                    ReviewRequestReason::ImageChanged,
                    Some(render(&ImageError::Changed)),
                );
                self.request_review(item, Scores::default(), request).await
            }
            Err(error) => Err((Failure::wrap("poster image", error), false)),
        }
    }

    async fn review_image(&self, judge: &Judge, item: &ReviewCandidate, image: &Image) -> Reviewed {
        let (scores, spent) = judge.judge(image, posted_date(item.posted_at)).await;
        log_usage(item.id, STAGE_DECISION, &spent);
        match scores {
            Ok(scores) => self.review_scores(judge, item, image, scores).await,
            Err(error) => {
                self.unjudged(
                    item,
                    Scores::default(),
                    ReviewRequestReason::Unjudgeable,
                    error,
                )
                .await
            }
        }
    }

    async fn review_scores(
        &self,
        judge: &Judge,
        item: &ReviewCandidate,
        image: &Image,
        scores: Scores,
    ) -> Reviewed {
        if scores.schedule < REJECT_BELOW {
            let result = self
                .store
                .auto_reject(item.id, item.revision)
                .await
                .map(|_| Outcome::Rejected);
            return settle(
                item,
                scores,
                result,
                "reject auto reviewed schedule poster",
                None,
            );
        }
        if !can_read_period(scores) {
            return self
                .request_review(item, scores, (ReviewRequestReason::Uncertain, None))
                .await;
        }
        let (period, spent) = judge.read_period(image).await;
        log_usage(item.id, STAGE_PERIOD, &spent);
        match period {
            Ok(period) => self.review_period(item, scores, &period).await,
            Err(error) => {
                self.unjudged(item, scores, ReviewRequestReason::PeriodUnread, error)
                    .await
            }
        }
    }

    async fn review_period(
        &self,
        item: &ReviewCandidate,
        scores: Scores,
        period: &PrintedPeriod,
    ) -> Reviewed {
        match period.week(posted_date(item.posted_at)) {
            Ok(week) => self.confirm(item, scores, week).await,
            Err(reason) => {
                let request = (
                    ReviewRequestReason::PeriodUnread,
                    Some(format!("printed period {period}: {reason}")),
                );
                self.request_review(item, scores, request).await
            }
        }
    }

    async fn unjudged(
        &self,
        item: &ReviewCandidate,
        scores: Scores,
        reason: ReviewRequestReason,
        error: JudgeError,
    ) -> Reviewed {
        if error.unjudgeable() {
            return self
                .request_review(item, scores, (reason, Some(render(&error))))
                .await;
        }
        let unavailable = error.unavailable();
        Err((Failure::wrap("judge schedule poster", error), unavailable))
    }

    async fn confirm(
        &self,
        item: &ReviewCandidate,
        scores: Scores,
        (start, end): (Date, Date),
    ) -> Reviewed {
        let week = match Week::new(start, end) {
            Ok(week) => week,
            Err(error) => {
                return self
                    .request_review(
                        item,
                        scores,
                        (ReviewRequestReason::WeekRejected, Some(render(&error))),
                    )
                    .await;
            }
        };
        match self.store.auto_confirm(item.id, item.revision, week).await {
            Err(StoreError::InvalidWeek) => {
                let request = (
                    ReviewRequestReason::WeekRejected,
                    Some(render(&StoreError::InvalidWeek)),
                );
                self.request_review(item, scores, request).await
            }
            Ok(AutoConfirm::Overlapping) => {
                let request = (
                    ReviewRequestReason::WeekOverlapping,
                    Some(format!("a confirmed poster overlaps {start}..{end}")),
                );
                self.request_review(item, scores, request).await
            }
            Ok(AutoConfirm::Expired { .. }) => settle(
                item,
                scores,
                Ok(Outcome::Duplicate),
                "expire duplicate schedule poster",
                Some(week),
            ),
            Ok(AutoConfirm::Confirmed { .. }) => settle(
                item,
                scores,
                Ok(Outcome::Confirmed),
                CONFIRM_ACTION,
                Some(week),
            ),
            Err(error) => settle(item, scores, Err(error), CONFIRM_ACTION, Some(week)),
        }
    }

    async fn request_review(
        &self,
        item: &ReviewCandidate,
        scores: Scores,
        (reason, detail): Request,
    ) -> Reviewed {
        let requested = self
            .store
            .request_review(item.id, reason)
            .await
            .map_err(|e| (Failure::wrap("request schedule poster review", e), false))?;
        let outcome = if requested {
            Outcome::Requested
        } else {
            Outcome::Superseded
        };
        tracing::info!(
            poster_id = item.id,
            outcome = outcome.as_str(),
            is_schedule = scores.schedule,
            one_week = scores.one_week,
            one_streamer = scores.one_streamer,
            year_mismatch = scores.year_mismatch,
            request_reason = reason.into_str(),
            reason = detail,
            "Schedule poster auto reviewed"
        );
        Ok(())
    }
}

fn settle(
    item: &ReviewCandidate,
    scores: Scores,
    result: Result<Outcome, StoreError>,
    action: &'static str,
    week: Option<Week>,
) -> Reviewed {
    match result {
        Ok(outcome) => {
            log_review(item.id, outcome, scores, None, week);
            Ok(())
        }
        Err(
            error
            @ (StoreError::RevisionConflict | StoreError::InvalidState | StoreError::NotFound),
        ) => {
            log_review(
                item.id,
                Outcome::Superseded,
                scores,
                Some(&render(&error)),
                None,
            );
            Ok(())
        }
        Err(error) => Err((Failure::wrap(action, error), false)),
    }
}

fn log_review(
    poster_id: i64,
    outcome: Outcome,
    scores: Scores,
    reason: Option<&str>,
    week: Option<Week>,
) {
    tracing::info!(
        poster_id,
        outcome = outcome.as_str(),
        is_schedule = scores.schedule,
        one_week = scores.one_week,
        one_streamer = scores.one_streamer,
        year_mismatch = scores.year_mismatch,
        week_start = week.map(|w| w.start().to_string()),
        week_end = week.map(|w| w.end().to_string()),
        reason,
        "Schedule poster auto reviewed"
    );
}
