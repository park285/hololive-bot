use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::postgres::{self, FromSql, Lease, Pool, Querier, Row, Statement};
use crate::secret::Secret;

mod cipher;
mod key;
#[cfg(test)]
mod tests;

pub use cipher::{Cipher, SealError};
pub use key::KeyError;

const STATUS: Statement = Statement::asset(include_str!("xspaces/queries/status.sql"));
const SNAPSHOT: Statement = Statement::asset(include_str!("xspaces/queries/snapshot.sql"));
const SUBMIT: Statement = Statement::asset(include_str!("xspaces/queries/submit.sql"));
const PROMOTE: Statement = Statement::asset(include_str!("xspaces/queries/promote.sql"));
const REJECT: Statement = Statement::asset(include_str!("xspaces/queries/reject.sql"));
const OBSERVE: Statement = Statement::asset(include_str!("xspaces/queries/observe.sql"));
const CANDIDATE_FAILURE: Statement =
    Statement::asset(include_str!("xspaces/queries/candidate_failure.sql"));

const STORE_DEADLINE: Duration = Duration::from_secs(10);
const COOKIE_CHARS: std::ops::RangeInclusive<usize> = 16..=512;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawCookies")]
pub struct Cookies {
    auth_token: Secret,
    csrf_token: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCookies {
    auth_token: String,
    ct0: String,
}

#[derive(Serialize)]
struct WireCookies<'a> {
    auth_token: &'a str,
    ct0: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidCookies;

impl Cookies {
    pub fn new(auth_token: Secret, csrf_token: Secret) -> Result<Self, InvalidCookies> {
        if cookie(auth_token.expose()) && cookie(csrf_token.expose()) {
            Ok(Self {
                auth_token,
                csrf_token,
            })
        } else {
            Err(InvalidCookies)
        }
    }
}

impl Serialize for Cookies {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        WireCookies {
            auth_token: self.auth_token.expose(),
            ct0: self.csrf_token.expose(),
        }
        .serialize(serializer)
    }
}

impl TryFrom<RawCookies> for Cookies {
    type Error = InvalidCookies;

    fn try_from(raw: RawCookies) -> Result<Self, InvalidCookies> {
        Self::new(Secret::new(raw.auth_token), Secret::new(raw.ct0))
    }
}

impl fmt::Display for InvalidCookies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid X session cookies")
    }
}

impl std::error::Error for InvalidCookies {}

fn cookie(value: &str) -> bool {
    COOKIE_CHARS.contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    Authentication,
    AuthenticationPending,
    ApiError,
    RateLimited,
    Upstream,
    InvalidResponse,
    UnexpectedUser,
    InvalidTargets,
    InvalidCookies,
    ForbiddenEndpoint,
    ForbiddenCredentials,
    Redirect,
    ResponseTooLarge,
    CollectorFailed,
    Timeout,
}

impl ErrorCode {
    pub const ALL: [Self; 15] = [
        Self::Authentication,
        Self::AuthenticationPending,
        Self::ApiError,
        Self::RateLimited,
        Self::Upstream,
        Self::InvalidResponse,
        Self::UnexpectedUser,
        Self::InvalidTargets,
        Self::InvalidCookies,
        Self::ForbiddenEndpoint,
        Self::ForbiddenCredentials,
        Self::Redirect,
        Self::ResponseTooLarge,
        Self::CollectorFailed,
        Self::Timeout,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentication => "authentication",
            Self::AuthenticationPending => "authentication_pending",
            Self::ApiError => "api_error",
            Self::RateLimited => "rate_limited",
            Self::Upstream => "upstream",
            Self::InvalidResponse => "invalid_response",
            Self::UnexpectedUser => "unexpected_user",
            Self::InvalidTargets => "invalid_targets",
            Self::InvalidCookies => "invalid_cookies",
            Self::ForbiddenEndpoint => "forbidden_endpoint",
            Self::ForbiddenCredentials => "forbidden_credentials",
            Self::Redirect => "redirect",
            Self::ResponseTooLarge => "response_too_large",
            Self::CollectorFailed => "collector_failed",
            Self::Timeout => "timeout",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.as_str() == text)
    }

    const fn state(failure: Option<Self>) -> &'static str {
        match failure {
            None => "connected",
            Some(Self::Authentication) => "auth_required",
            Some(Self::RateLimited) => "rate_limited",
            Some(_) => "error",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub revision: i64,
    pub active_revision: i64,
    pub active: Option<Cookies>,
    pub candidate: Option<Cookies>,
    pub next_check_at: Option<SystemTime>,
    pub state: String,
    pub last_error: String,
}

#[derive(Debug)]
pub enum Error {
    Query(postgres::Error),
    Seal(SealError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(_) => f.write_str("query X session"),
            Self::Seal(_) => f.write_str("seal X session"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(source) => Some(source),
            Self::Seal(source) => Some(source),
        }
    }
}

impl From<postgres::Error> for Error {
    fn from(error: postgres::Error) -> Self {
        Self::Query(error)
    }
}

impl From<SealError> for Error {
    fn from(error: SealError) -> Self {
        Self::Seal(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub available: bool,
    pub revision: String,
    pub state: String,
    pub candidate_state: String,
    pub last_error: String,
    pub candidate_error: String,
    pub last_checked_at: Option<OffsetDateTime>,
    pub last_success_at: Option<OffsetDateTime>,
    pub next_check_at: Option<OffsetDateTime>,
}

impl Status {
    pub fn disabled() -> Self {
        Self {
            available: false,
            state: "disabled".to_owned(),
            ..Self::unconfigured()
        }
    }

    fn unconfigured() -> Self {
        Self {
            available: true,
            revision: "0".to_owned(),
            state: "unconfigured".to_owned(),
            candidate_state: "idle".to_owned(),
            last_error: String::new(),
            candidate_error: String::new(),
            last_checked_at: None,
            last_success_at: None,
            next_check_at: None,
        }
    }
}

pub fn parse_revision(expected: &str) -> Option<i64> {
    expected
        .parse::<i64>()
        .ok()
        .filter(|revision| *revision >= 0 && revision.to_string() == expected)
}

pub struct Sessions {
    pool: Pool,
    cipher: Cipher,
}

impl Sessions {
    pub const fn new(pool: Pool, cipher: Cipher) -> Self {
        Self { pool, cipher }
    }

    pub fn load(pool: Pool, key_file: &Path) -> Result<Self, KeyError> {
        let key = key::read(key_file)?;
        Ok(Self::new(pool, Cipher::new(key.as_slice())?))
    }

    pub async fn submit(&self, cookies: &Cookies, expected_revision: i64) -> Result<bool, Error> {
        let sealed = self.cipher.seal(cookies)?;
        let lease = self.lease().await?;
        Ok(lease
            .execute(&SUBMIT, &[&sealed, &expected_revision])
            .await?
            == 1)
    }

    pub async fn status(&self) -> Result<Status, Error> {
        let Some(row) = self.lease().await?.query_opt(&STATUS, &[]).await? else {
            return Ok(Status::unconfigured());
        };
        Ok(Status {
            revision: column(&row, 0)?,
            state: column(&row, 1)?,
            candidate_state: column(&row, 2)?,
            last_error: column(&row, 3)?,
            candidate_error: column(&row, 4)?,
            last_checked_at: column(&row, 5)?,
            last_success_at: column(&row, 6)?,
            next_check_at: column(&row, 7)?,
            ..Status::unconfigured()
        })
    }

    pub async fn snapshot(&self) -> Result<Snapshot, Error> {
        let row = self.lease().await?.query_opt(&SNAPSHOT, &[]).await?;
        row.map_or_else(|| Ok(Snapshot::default()), |row| self.decode(&row))
    }

    pub async fn promote(&self, revision: i64) -> Result<bool, Error> {
        self.resolve(&PROMOTE, revision, "").await
    }

    pub async fn reject(&self, revision: i64) -> Result<bool, Error> {
        self.resolve(&REJECT, revision, ErrorCode::Authentication.as_str())
            .await
    }

    pub async fn observe(
        &self,
        active_revision: i64,
        failure: Option<ErrorCode>,
        next_check_at: SystemTime,
    ) -> Result<bool, Error> {
        let code = failure.map_or("", ErrorCode::as_str);
        let succeeded = failure.is_none();
        let params: [&(dyn postgres::ToSql + Sync); 5] = [
            &active_revision,
            &ErrorCode::state(failure),
            &code,
            &next_check_at,
            &succeeded,
        ];
        Ok(self.lease().await?.execute(&OBSERVE, &params).await? == 1)
    }

    pub async fn candidate_failure(
        &self,
        revision: i64,
        code: ErrorCode,
        next_check_at: SystemTime,
    ) -> Result<(), Error> {
        let lease = self.lease().await?;
        lease
            .execute(
                &CANDIDATE_FAILURE,
                &[&revision, &code.as_str(), &next_check_at],
            )
            .await?;
        Ok(())
    }

    async fn resolve(
        &self,
        statement: &Statement,
        revision: i64,
        error: &str,
    ) -> Result<bool, Error> {
        let lease = self.lease().await?;
        Ok(lease.execute(statement, &[&revision, &error]).await? == 1)
    }

    async fn lease(&self) -> Result<Lease, Error> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + STORE_DEADLINE)
            .await?)
    }

    fn decode(&self, row: &Row) -> Result<Snapshot, Error> {
        Ok(Snapshot {
            revision: column(row, 0)?,
            active_revision: column(row, 1)?,
            active: self.open(row, 2)?,
            candidate: self.open(row, 3)?,
            next_check_at: column(row, 4)?,
            state: column(row, 5)?,
            last_error: column(row, 6)?,
        })
    }

    fn open(&self, row: &Row, index: usize) -> Result<Option<Cookies>, Error> {
        column::<Option<&[u8]>>(row, index)?
            .filter(|sealed| !sealed.is_empty())
            .map(|sealed| self.cipher.open(sealed))
            .transpose()
            .map_err(Error::Seal)
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|error| Error::Query(postgres::Error::Db(error)))
}
