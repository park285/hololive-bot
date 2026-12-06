use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use hololive_shared::failure::Failure;
use serde::Deserialize;
use tokio::time::Instant;

use super::extracted::{PrintedPeriod, decode_period};
use super::requests;
use super::vertex::{Call, Usage, Vertex, VertexError};
use crate::gemini::{self, Content, Feedback, Input, Question, Request};
use crate::scheduleposter::{Image, PostAnswer, PostKind};

#[cfg(test)]
mod tests;

pub(super) const PERIOD_MODEL: &str = "gemini-4-hydrogen";
const REVIEW_TIMEOUT: Duration = Duration::from_mins(2);
pub(super) const QUESTION_SCHEDULE: &str = "is_schedule";
pub(super) const QUESTION_ONE_WEEK: &str = "one_week";
pub(super) const QUESTION_ONE_STREAMER: &str = "one_streamer";
const POST_KINDS: [(PostKind, &str); 5] = [
    (
        PostKind::Announce,
        "Announces the date, start time, or planned content of a specific upcoming stream or collaboration, including stream alerts or waiting-room link posts that state a scheduled start time.",
    ),
    (
        PostKind::Change,
        "Changes the start time, date, content, or tentative status of a previously planned stream.",
    ),
    (
        PostKind::Cancel,
        "Cancels, postpones, or announces a day off from streaming.",
    ),
    (
        PostKind::Weekly,
        "Presents a weekly schedule covering multiple days.",
    ),
    (
        PostKind::Other,
        "Anything outside these categories, including greetings, going-live-right-now link drops without a scheduled start time, merch or video promotions, and casual chat.",
    ),
];

#[derive(Debug)]
pub(super) enum JudgeError {
    Unjudgeable(Failure),
    Unavailable(Failure),
    Other(Failure),
}

impl JudgeError {
    pub(super) const fn unjudgeable(&self) -> bool {
        matches!(self, Self::Unjudgeable(_))
    }

    pub(super) const fn unavailable(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }
}

impl fmt::Display for JudgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unjudgeable(_) => f.write_str("schedule poster candidate cannot be judged"),
            Self::Unavailable(_) => f.write_str("schedule poster auto review is unavailable"),
            Self::Other(failure) => failure.fmt(f),
        }
    }
}

impl std::error::Error for JudgeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unjudgeable(failure) | Self::Unavailable(failure) => Some(failure),
            Self::Other(failure) => failure.source(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Scores {
    pub schedule: f64,
    pub one_week: f64,
    pub one_streamer: f64,
}

impl Scores {
    pub(super) const fn lowest(&self) -> f64 {
        self.schedule.min(self.one_week).min(self.one_streamer)
    }
}

#[derive(Debug)]
pub(super) enum ClassifyError {
    Blocked(Failure),
    BadAnswer(Failure),
    ServiceFailed(gemini::Error),
    Unknown(gemini::Error),
}

impl fmt::Display for ClassifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(_) => f.write_str("schedule poster post failed: blocked"),
            Self::BadAnswer(_) => f.write_str("schedule poster post failed: bad_answer"),
            Self::ServiceFailed(_) => {
                f.write_str("schedule poster change detection service failed: classify post")
            }
            Self::Unknown(_) => {
                f.write_str("schedule poster change outcome is unknown: classify post")
            }
        }
    }
}

impl std::error::Error for ClassifyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Blocked(failure) | Self::BadAnswer(failure) => Some(failure),
            Self::ServiceFailed(error) | Self::Unknown(error) => Some(error),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NoulAnswer {
    noul: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ChoiceAnswer {
    choice: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PostAnswers {
    schedule_info: NoulAnswer,
    kind: ChoiceAnswer,
}

fn poster_questions(request: Request) -> Request {
    request
        .question(
            QUESTION_SCHEDULE,
            Question::noul(
                "Is this image a streaming schedule: a graphic that lists planned live streams by day, with stream times or titles?",
                "A graphic whose main content is a list or table of upcoming streams, each tied to a day or date, with times, titles, or 'off' days.",
                "A thumbnail for one stream or video, fan art, a merchandise, concert, or event announcement, a diary or message card, or any image without a day-by-day stream list.",
            ),
        )
        .question(
            QUESTION_ONE_STREAMER,
            Question::noul(
                "Is the schedule in this image for one streamer's own channel?",
                "The schedule belongs to a single streamer; collab streams may appear as entries on that streamer's schedule.",
                "The schedule lists streams for a group or unit of several members together, or the image shows no schedule at all.",
            ),
        )
        .question(
            QUESTION_ONE_WEEK,
            Question::noul(
                "Does the schedule in this image cover one week, about seven consecutive days?",
                "The days shown span roughly one week, such as Monday to Sunday or seven consecutive dates.",
                "The image shows a whole month calendar, a single day, a multi-day event timetable, or no schedule at all.",
            ),
        )
}

pub(super) fn poster_request(image: &Image) -> Request {
    poster_questions(Request::new(Input::Contents(vec![Content::Image {
        mime: image.mime.as_str().to_owned(),
        data: image.data.clone(),
        resolution: None,
    }])))
}

pub(super) fn post_request(body: &str) -> Request {
    Request::new(Input::Text(body.to_owned()))
        .question(
            "schedule_info",
            Question::noul(
                "The input is a social media post written by a VTuber. Does this post contain schedule information about an upcoming stream, collaboration, or event (such as its date, start time, planned content, time change, postponement, cancellation, day off, or undecided status)?",
                "States a future or today's upcoming stream schedule, start time, planned topic, time change, postponement, cancellation, day off, or tentative plan.",
                "Greetings, thanks, already-started or going-live-right-now link drops without schedule info, merch or VOD/Shorts promotions, or casual chat.",
            ),
        )
        .question(
            "kind",
            Question::Choice {
                instructions: "The input is a social media post written by a VTuber. What kind of stream schedule message is this post?".to_owned(),
                criteria: POST_KINDS
                    .iter()
                    .map(|(kind, description)| (kind.as_str().to_owned(), (*description).to_owned()))
                    .collect(),
            },
        )
}

const fn api_failure(code: i64, configuration: bool, failure: Failure) -> JudgeError {
    match code {
        401 | 403 | 404 | 429 | 503 => JudgeError::Unavailable(failure),
        400 if configuration => JudgeError::Unavailable(failure),
        400 => JudgeError::Unjudgeable(failure),
        _ => JudgeError::Other(failure),
    }
}

fn decision_failure(error: gemini::Error) -> JudgeError {
    if let Some(status) = error.status() {
        let configuration = status.configuration_failure();
        return api_failure(
            i64::from(status.http_status()),
            configuration,
            Failure::wrap("judge schedule poster", error),
        );
    }
    match error {
        gemini::Error::InvalidResponse => {
            JudgeError::Unjudgeable(Failure::wrap("judge schedule poster", error))
        }
        gemini::Error::Transport(transport) if !transport.timed_out() => {
            JudgeError::Unavailable(Failure::wrap("judge schedule poster", error))
        }
        other => JudgeError::Other(Failure::wrap("judge schedule poster", other)),
    }
}

fn period_failure(error: VertexError) -> JudgeError {
    if let Some(code) = error.api_code() {
        let configuration =
            matches!(&error, VertexError::Api(api) if api.status == "FAILED_PRECONDITION");
        return api_failure(
            code,
            configuration,
            Failure::new(format!("read poster period: HTTP {code}")),
        );
    }
    if error.unreachable() {
        return JudgeError::Unavailable(Failure::wrap("read poster period", error));
    }
    JudgeError::Other(Failure::wrap("read poster period", error))
}

fn classify_failure(error: gemini::Error) -> ClassifyError {
    let error = match error {
        gemini::Error::Transport(transport) if !transport.timed_out() => {
            gemini::Error::Unavailable(gemini::Cause::Transport(transport))
        }
        other => other,
    };
    if error
        .status()
        .is_some_and(gemini::StatusError::safety_blocked)
    {
        return ClassifyError::Blocked(Failure::wrap("classify post", error));
    }
    match error {
        gemini::Error::Rejected(_) | gemini::Error::Unavailable(_) => {
            ClassifyError::ServiceFailed(error)
        }
        gemini::Error::InvalidResponse => {
            ClassifyError::BadAnswer(Failure::wrap("classify post", error))
        }
        other => ClassifyError::Unknown(other),
    }
}

pub(super) type Judged<T, E> = (Result<T, E>, Usage);

#[derive(Clone, Debug)]
pub(super) struct Judge {
    decisions: gemini::Client,
    vertex: Vertex,
}

fn decision_usage(tokens: i32) -> Usage {
    Usage {
        model: gemini::MODEL.to_owned(),
        prompt: tokens,
        ..Usage::default()
    }
}

impl Judge {
    pub(super) const fn new(decisions: gemini::Client, vertex: Vertex) -> Self {
        Self { decisions, vertex }
    }

    pub(super) async fn judge(&self, image: &Image) -> Judged<Scores, JudgeError> {
        let decoded = match self
            .decisions
            .create::<BTreeMap<String, NoulAnswer>, Feedback>(&poster_request(image))
            .await
        {
            Ok(decoded) => decoded,
            Err(error) => return (Err(decision_failure(error)), Usage::default()),
        };
        let spent = decision_usage(decoded.usage.total_input_tokens);
        if decoded.prompt_feedback.blocked() {
            return (
                Err(JudgeError::Unjudgeable(Failure::new("input blocked"))),
                spent,
            );
        }
        let answer = |key: &str| {
            decoded
                .answers
                .get(key)
                .and_then(|answer| answer.noul)
                .ok_or_else(|| {
                    JudgeError::Unjudgeable(Failure::new(format!(
                        "decision response has no {key} answer"
                    )))
                })
        };
        let scores = (|| {
            Ok(Scores {
                schedule: answer(QUESTION_SCHEDULE)?,
                one_week: answer(QUESTION_ONE_WEEK)?,
                one_streamer: answer(QUESTION_ONE_STREAMER)?,
            })
        })();
        (scores, spent)
    }

    pub(super) async fn read_period(&self, image: &Image) -> Judged<PrintedPeriod, JudgeError> {
        let request = requests::period_request(image);
        let (response, spent) = self
            .vertex
            .generate(&Call {
                model: PERIOD_MODEL,
                contents: &request.0,
                config: &request.1,
                timeout: None,
                deadline: Some(Instant::now() + REVIEW_TIMEOUT),
            })
            .await;
        let period = response.map_err(period_failure).and_then(|response| {
            let text = response.content().ok_or_else(|| {
                JudgeError::Unjudgeable(Failure::new(format!(
                    "period response has no candidate ({})",
                    response.empty_reason()
                )))
            })?;
            decode_period(&text)
                .ok_or_else(|| JudgeError::Unjudgeable(Failure::new("decode poster period")))
        });
        (period, spent)
    }

    pub(super) async fn classify_post(&self, body: &str) -> Judged<PostAnswer, ClassifyError> {
        let decoded = match self
            .decisions
            .create::<PostAnswers, Feedback>(&post_request(body))
            .await
        {
            Ok(decoded) => decoded,
            Err(error) => return (Err(classify_failure(error)), Usage::default()),
        };
        let spent = decision_usage(decoded.usage.total_input_tokens);
        if decoded.prompt_feedback.blocked() {
            return (
                Err(ClassifyError::Blocked(Failure::new(
                    "post decision input blocked",
                ))),
                spent,
            );
        }
        let answers = decoded.answers;
        let kind = answers.kind.choice.as_deref().and_then(PostKind::parse);
        let answer = match (answers.schedule_info.noul, kind) {
            (Some(score), Some(kind)) if (0.0..=1.0).contains(&score) => Ok(PostAnswer {
                schedule_info: score,
                kind,
            }),
            _ => Err(ClassifyError::BadAnswer(Failure::new(
                "post decision answer is missing or out of range",
            ))),
        };
        (answer, spent)
    }
}
