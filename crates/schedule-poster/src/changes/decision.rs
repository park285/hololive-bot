use hololive_api_shared::scheduleposter::{
    Post, PostAnswer, PostDecision, PostKind, PostStatus, PublishedSchedule,
};
use hololive_shared::failure::Failure;

use super::super::config::Target;
use super::super::judge::ClassifyError;
use super::super::rows::log_usage;
use super::super::service::Shared;
use super::split_post_photo;
use super::streams::is_official_guest_post;
use super::{
    Case, ChangeError, ChangesLoop, JudgeKey, PostOutcome, REASON_BAD_ANSWER, REASON_BLOCKED,
    STAGE_CHANGE_DECISION, give_up_at, log_post_failure,
};

pub(super) fn decision(
    answer: PostAnswer,
    schedule_info_min: f64,
    has_poster_photo: bool,
) -> PostDecision {
    let related = match answer.kind {
        PostKind::Weekly => has_poster_photo,
        PostKind::Other => false,
        PostKind::Announce | PostKind::Change | PostKind::Cancel => true,
    };
    let status = if answer.schedule_info >= schedule_info_min && related {
        PostStatus::Relevant
    } else {
        PostStatus::NotRelevant
    };
    PostDecision {
        status,
        reason: String::new(),
        answer: Some(answer),
    }
}

fn classify_error(error: ClassifyError) -> ChangeError {
    match error {
        ClassifyError::Blocked(_) => ChangeError::Fault {
            reason: REASON_BLOCKED,
            source: Some(Box::new(error)),
        },
        ClassifyError::BadAnswer(_) => ChangeError::Fault {
            reason: REASON_BAD_ANSWER,
            source: Some(Box::new(error)),
        },
        ClassifyError::ServiceFailed(_) => {
            ChangeError::ServiceFailed(Failure::wrap("classify post", error))
        }
        ClassifyError::Unknown(_) => {
            ChangeError::OutcomeUnknown(Failure::wrap("classify post", error))
        }
    }
}

impl Shared {
    pub(super) async fn prepare_post(
        &self,
        state: &mut ChangesLoop,
        target: &Target,
        schedule: &PublishedSchedule,
        post: &mut Post,
    ) -> Result<PostOutcome, ChangeError> {
        match post.status {
            PostStatus::Unjudged => {
                let decision = self
                    .decide_post(
                        state,
                        &Case {
                            target,
                            schedule,
                            post,
                        },
                    )
                    .await?;
                Ok(self.settle_decision(schedule.poster_id, post, decision))
            }
            PostStatus::Relevant
            | PostStatus::Matched
            | PostStatus::MatchFailed
            | PostStatus::NotRelevant
            | PostStatus::JudgeFailed
            | PostStatus::Revoked => Ok(PostOutcome::Match),
        }
    }

    async fn decide_post(
        &self,
        state: &mut ChangesLoop,
        case: &Case<'_>,
    ) -> Result<Option<PostDecision>, ChangeError> {
        let Some(judge) = &self.judge else {
            return Ok(None);
        };
        let key = JudgeKey {
            channel_id: case.target.channel_id.clone(),
            post_id: case.post.id,
        };
        let decision = if is_official_guest_post(case.post) {
            PostDecision {
                status: PostStatus::Relevant,
                reason: String::new(),
                answer: Some(PostAnswer {
                    schedule_info: 1.0,
                    kind: PostKind::Announce,
                }),
            }
        } else {
            let first_tried = *state
                .judging
                .entry(key.clone())
                .or_insert_with(|| self.now());
            let (body, photo) = split_post_photo(&case.post.body);
            let (answer, spent) = judge.classify_post(&body).await;
            log_usage(case.schedule.poster_id, STAGE_CHANGE_DECISION, &spent);
            match answer {
                Ok(answer) => decision(
                    answer,
                    self.config.translation.rows.decide.schedule_info_min,
                    photo.is_some(),
                ),
                Err(error) => {
                    let error = classify_error(error);
                    let deadline = give_up_at(case.post.created_at.max(first_tried));
                    let Some(reason) = self.closing_reason(&error, deadline) else {
                        return Err(error);
                    };
                    log_post_failure(case, PostStatus::JudgeFailed, reason, &error);
                    PostDecision {
                        status: PostStatus::JudgeFailed,
                        reason: reason.to_owned(),
                        answer: None,
                    }
                }
            }
        };
        let recorded = self
            .store
            .record_decision(&case.target.channel_id, case.post.id, &decision)
            .await
            .map_err(|e| ChangeError::failed("record schedule poster post decision", e))?;
        state.judging.remove(&key);
        Ok(recorded.then_some(decision))
    }

    fn settle_decision(
        &self,
        poster_id: i64,
        post: &mut Post,
        decision: Option<PostDecision>,
    ) -> PostOutcome {
        let Some(decision) = decision else {
            return PostOutcome::Stop;
        };
        post.status = decision.status;
        post.kind = decision.answer.map(|answer| answer.kind);
        self.metrics.post(decision.status);
        tracing::info!(
            post_id = post.id,
            poster_id,
            status = decision.status.into_str(),
            schedule_info = decision.answer.map_or(0.0, |answer| answer.schedule_info),
            kind = post.kind.map_or("", |value| value.into_str()),
            reason = decision.reason,
            "Schedule poster post judged"
        );
        if decision.status == PostStatus::Relevant {
            return PostOutcome::Match;
        }
        PostOutcome::Next
    }
}
