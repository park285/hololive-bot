use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use hololive_shared::contracts::alarm::{
    EVENT_GRADE_BODY_LIMIT, EVENT_GRADE_PATH, Envelope, EventGradeRequest, EventGradeResponse,
    EventType, Window,
};
use hololive_shared::httpserver::{Extra, Handler, Payload, Reply, ReplyFuture, Route, json};
use hololive_shared::postgres::{self, Pool, Querier, Row, Statement};
use hololive_shared::rfc3339::Timestamp;
use http::request::Parts;
use http::{Method, StatusCode};
use time::OffsetDateTime;

#[cfg(test)]
mod tests;

const REGISTER: Statement = Statement::asset(include_str!("eventgrade/queries/register.sql"));
const REGISTER_DEADLINE: Duration = Duration::from_secs(10);

pub type RegisterFuture<'a> =
    Pin<Box<dyn Future<Output = Result<EventGradeResponse, RegisterError>> + Send + 'a>>;

pub trait Register: Send + Sync {
    fn register(&self, request: EventGradeRequest) -> RegisterFuture<'_>;
}

#[derive(Debug)]
pub enum RegisterError {
    Db(postgres::Error),
    EventType(String),
    OutOfRange,
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(error) => write!(f, "persist grade request: {error}"),
            Self::EventType(text) => write!(f, "persist grade request: event type {text:?}"),
            Self::OutOfRange => f.write_str("persist grade request: time outside RFC 3339 range"),
        }
    }
}

impl std::error::Error for RegisterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(error) => Some(error),
            Self::EventType(_) | Self::OutOfRange => None,
        }
    }
}

pub struct Repository {
    pool: Pool,
    deadline: Duration,
}

impl Repository {
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            deadline: REGISTER_DEADLINE,
        }
    }

    async fn persist(&self, request: &EventGradeRequest) -> Result<Option<Row>, postgres::Error> {
        let deadline = Instant::now() + self.deadline;
        let mut lease = until(deadline, Box::pin(self.pool.acquire())).await?;
        lease.set_deadline(deadline);
        lease
            .query_opt(
                &REGISTER,
                &[
                    &request.region.code(),
                    &request.room_id,
                    &request.user_id,
                    &request.score,
                ],
            )
            .await
    }
}

async fn until<T>(
    deadline: Instant,
    acquire: impl Future<Output = Result<T, postgres::Error>>,
) -> Result<T, postgres::Error> {
    tokio::time::timeout_at(deadline.into(), acquire)
        .await
        .unwrap_or(Err(postgres::Error::DeadlineExceeded))
}

impl Register for Repository {
    fn register(&self, request: EventGradeRequest) -> RegisterFuture<'_> {
        Box::pin(async move {
            let region = request.region;
            let row = self.persist(&request).await.map_err(RegisterError::Db)?;
            Ok(match row {
                Some(row) => EventGradeResponse::Registered {
                    region,
                    window: window(&row)?,
                },
                None => EventGradeResponse::Unavailable { region },
            })
        })
    }
}

fn window(row: &Row) -> Result<Window, RegisterError> {
    let event_type: String = row
        .try_get(0)
        .map_err(|error| RegisterError::Db(postgres::Error::Db(error)))?;
    Ok(Window {
        event_type: EventType::parse(&event_type).ok_or(RegisterError::EventType(event_type))?,
        ends_at: instant(row, 1)?,
        reveals_at: instant(row, 2)?,
    })
}

fn instant(row: &Row, index: usize) -> Result<Timestamp, RegisterError> {
    let at: SystemTime = row
        .try_get(index)
        .map_err(|error| RegisterError::Db(postgres::Error::Db(error)))?;
    Timestamp::new(OffsetDateTime::from(at))
        .map(Timestamp::utc)
        .ok_or(RegisterError::OutOfRange)
}

pub fn routes(grades: Arc<dyn Register>) -> Extra {
    Arc::new(move |parts: &Parts| -> Option<Route> {
        (parts.method == Method::POST && parts.uri.path() == EVENT_GRADE_PATH).then(|| {
            Route::new(handler(Arc::clone(&grades))).with_body_limit(EVENT_GRADE_BODY_LIMIT)
        })
    })
}

fn handler(grades: Arc<dyn Register>) -> Handler {
    Box::new(move |payload| -> ReplyFuture { Box::pin(respond(grades, payload)) })
}

fn decode(payload: &Payload) -> Option<EventGradeRequest> {
    match payload {
        Payload::Read(body) => EventGradeRequest::decode(body),
        Payload::TooLarge => None,
        Payload::Failed => {
            tracing::warn!("event grade request body read failed");
            None
        }
    }
}

async fn respond(grades: Arc<dyn Register>, payload: Payload) -> Reply {
    let Some(request) = decode(&payload) else {
        return json(
            StatusCode::BAD_REQUEST,
            &Envelope::failure("invalid_event_grade", "invalid event grade request"),
        );
    };
    match grades.register(request).await {
        Ok(response) => json(StatusCode::OK, &Envelope::ok(response)),
        Err(error) => {
            tracing::warn!(%error, "event grade registration failed");
            json(
                StatusCode::SERVICE_UNAVAILABLE,
                &Envelope::failure("event_grade_unavailable", "registration unavailable"),
            )
        }
    }
}
