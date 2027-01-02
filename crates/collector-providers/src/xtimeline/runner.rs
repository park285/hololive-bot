use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::time::{Duration, SystemTime};

use hololive_collector_core::collecterr::chain_text;
use hololive_collector_core::pgrow::column;
use hololive_db::postgres::{self, Json, Pool, Row, Statement, ToSql};
use hololive_model::contracts::xtimeline::Post;
use hololive_shared::rfc3339::Timestamp;
use thiserror::Error;
use time::OffsetDateTime;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use super::client::{Budget, ClientError, REQUEST_TIMEOUT, Timeline};
use super::wire::Page;
use crate::pgquery::{query, query_one};

#[cfg(test)]
mod tests;

const PACING: Pacing = Pacing {
    wake: Spread::new(Duration::from_secs(40), Duration::from_secs(80)),
    refresh: Spread::new(Duration::from_mins(3), Duration::from_mins(5)),
    page_gap: Spread::new(Duration::from_secs(2), Duration::from_secs(6)),
    target_gap: Spread::new(Duration::from_secs(6), Duration::from_secs(25)),
    resume_slack: Spread::new(Duration::from_secs(5), Duration::from_secs(90)),
};
const LEASE: Duration = Duration::from_mins(10);
const PUBLISH_MARGIN: Duration = Duration::from_secs(35);
const SESSION_HOLD: Duration = Duration::from_mins(30);
const SESSION_HOLD_MAX: Duration = Duration::from_hours(6);
const BUDGET_HOLD: Duration = Duration::from_mins(15);
const MIN_HOLD: Duration = Duration::from_mins(1);
const HANDOVER: Duration = Duration::from_mins(1);
const MAX_HOLD: Duration = Duration::from_hours(1);
const ALLOWANCE_WINDOW: Duration = Duration::from_hours(1);
const ALLOWANCE: u32 = 120;
const TARGETS_PER_CYCLE: usize = 20;
const MAX_PAGES: u32 = 20;
const BUDGET_FLOOR: u32 = 50;
const EMPTIED: &str = "timeline_emptied";
const REQUEST_BUDGET: &str = "request_budget";
const LONGEST_SCAN: Duration = REQUEST_TIMEOUT
    .saturating_add(PACING.page_gap.max)
    .saturating_mul(MAX_PAGES)
    .saturating_add(PACING.target_gap.max);
const _: () = assert!(
    LONGEST_SCAN.saturating_add(PUBLISH_MARGIN).as_secs() <= LEASE.as_secs(),
    "a scan must publish before its lease expires"
);

const CLAIM: Statement = Statement::asset(include_str!("queries/claim.sql"));
const PUBLISH: Statement = Statement::asset(include_str!("queries/publish.sql"));
const FAIL: Statement = Statement::asset(include_str!("queries/fail.sql"));

#[derive(Debug, Error)]
pub enum RunError {
    #[error("X timeline collection is unavailable to this database login")]
    Session(#[source] postgres::Error),
    #[error("claim an X timeline target")]
    Claim(#[source] postgres::Error),
    #[error("collect the X timeline of {0}")]
    Collect(String, #[source] ClientError),
    #[error("X returned no entries for the timeline of {0}, which had some")]
    Emptied(String),
    #[error("publish the X timeline of {0}")]
    Publish(String, #[source] postgres::Error),
    #[error("record the X timeline failure of {0}")]
    Fail(String, #[source] postgres::Error),
    #[error("X timeline collection cancelled")]
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spread {
    min: Duration,
    max: Duration,
}

impl Spread {
    const fn new(min: Duration, max: Duration) -> Self {
        Self { min, max }
    }

    fn at(self, roll: u64) -> Duration {
        let width = self.max.saturating_sub(self.min).as_nanos();
        let width = u64::try_from(width).unwrap_or(u64::MAX);
        self.min + Duration::from_nanos(roll % width.saturating_add(1))
    }

    fn pick(self) -> Duration {
        self.at(RandomState::new().hash_one(0_u8))
    }
}

#[derive(Clone, Copy, Debug)]
struct Pacing {
    wake: Spread,
    refresh: Spread,
    page_gap: Spread,
    target_gap: Spread,
    resume_slack: Spread,
}

#[derive(Debug)]
struct Target {
    user_id: String,
    wanted_from: OffsetDateTime,
    covered_from: Option<OffsetDateTime>,
    newest_entry: Option<u64>,
    claimed_at: OffsetDateTime,
}

impl Target {
    fn from_row(row: &Row) -> Result<Self, postgres::Error> {
        let newest: Option<String> = column(row, 3)?;
        Ok(Self {
            user_id: column(row, 0)?,
            wanted_from: column(row, 1)?,
            covered_from: column(row, 2)?,
            newest_entry: newest.and_then(|id| id.parse().ok()),
            claimed_at: column(row, 4)?,
        })
    }

    fn settled(&self) -> bool {
        self.covered_from
            .is_some_and(|covered| covered <= self.wanted_from)
    }
}

#[derive(Debug, Default)]
struct Scan {
    posts: Vec<Post>,
    newest_entry: Option<u64>,
    reach: Option<OffsetDateTime>,
    joined: bool,
    ended: bool,
    page_limited: bool,
    hold: Option<Duration>,
}

impl Scan {
    fn absorb(
        &mut self,
        target: &Target,
        page_limited: bool,
        page: Page,
        budget: Budget,
    ) -> Option<String> {
        self.newest_entry = self.newest_entry.max(page.newest_entry);
        self.posts.extend(page.posts);
        if let Some(at) = page.reach.map(Timestamp::get) {
            self.reach = Some(self.reach.map_or(at, |reach| reach.min(at)));
        }
        self.joined |= target
            .newest_entry
            .zip(page.oldest_entry)
            .is_some_and(|(known, oldest)| oldest <= known);
        self.hold = budget_hold(budget, SystemTime::now());
        if page.entries == 0 || page.bottom.is_none() {
            self.ended = true;
            return None;
        }
        let reached = self.reach.is_some_and(|reach| reach <= target.wanted_from);
        let known = self.joined && (page_limited || target.settled());
        if reached || known || self.hold.is_some() {
            return None;
        }
        page.bottom
    }

    fn covered_from(
        &self,
        target: &Target,
        started: OffsetDateTime,
        end_confirmed: bool,
    ) -> OffsetDateTime {
        let reach = match (self.reach, self.ended && end_confirmed) {
            (Some(reach), false) => reach,
            (Some(reach), true) => reach.min(target.wanted_from),
            (None, true) => target.wanted_from,
            (None, false) => started,
        };
        let covered = match target.covered_from {
            Some(previous) if self.joined => previous.min(reach),
            _ => reach,
        };
        covered.min(started)
    }

    fn unique_posts(&mut self) -> &[Post] {
        let mut seen = HashSet::with_capacity(self.posts.len());
        self.posts.retain(|post| seen.insert(post.id.clone()));
        &self.posts
    }
}

#[derive(Debug)]
struct Account<T> {
    timeline: T,
    resume: Instant,
    rejections: u32,
    window: Instant,
    spent: u32,
}

impl<T> Account<T> {
    const fn new(timeline: T, now: Instant) -> Self {
        Self {
            timeline,
            resume: now,
            rejections: 0,
            window: now,
            spent: 0,
        }
    }

    fn allowance(&mut self, now: Instant) -> u32 {
        if now.duration_since(self.window) >= ALLOWANCE_WINDOW {
            self.window = now;
            self.spent = 0;
        }
        ALLOWANCE.saturating_sub(self.spent)
    }

    fn ready(&mut self, now: Instant) -> bool {
        now >= self.resume && self.allowance(now) > 0
    }

    fn renewal(&self, now: Instant) -> Duration {
        (self.window + ALLOWANCE_WINDOW).saturating_duration_since(now)
    }
}

fn wait_for(reset: Option<SystemTime>, now: SystemTime) -> Duration {
    reset
        .and_then(|reset| reset.duration_since(now).ok())
        .map_or(BUDGET_HOLD, |wait| wait.clamp(MIN_HOLD, MAX_HOLD))
}

fn budget_hold(budget: Budget, now: SystemTime) -> Option<Duration> {
    budget
        .remaining
        .is_some_and(|left| left < BUDGET_FLOOR)
        .then(|| wait_for(budget.reset, now))
}

fn session_hold(rejections: u32) -> Duration {
    let doubled = 1_u32
        .checked_shl(rejections.saturating_sub(1))
        .unwrap_or(u32::MAX);
    SESSION_HOLD.saturating_mul(doubled).min(SESSION_HOLD_MAX)
}

fn millis(span: Duration) -> i32 {
    i32::try_from(span.as_millis()).unwrap_or(i32::MAX)
}

pub async fn verify_session(pool: &Pool) -> Result<(), RunError> {
    let params: [&(dyn ToSql + Sync); 2] = [&0_i32, &millis(LEASE)];
    query(pool, &CLAIM, &params)
        .await
        .map(drop)
        .map_err(RunError::Session)
}

#[derive(Debug)]
pub struct Runner<T> {
    pool: Pool,
    account: Account<T>,
    pacing: Pacing,
    page_limits: HashMap<String, OffsetDateTime>,
    ends: HashMap<String, Option<OffsetDateTime>>,
}

impl<T: Timeline> Runner<T> {
    pub fn new(pool: Pool, timeline: T) -> Self {
        Self {
            pool,
            account: Account::new(timeline, Instant::now()),
            pacing: PACING,
            page_limits: HashMap::new(),
            ends: HashMap::new(),
        }
    }

    pub async fn run(mut self, shutdown: &CancellationToken) {
        while shutdown
            .run_until_cancelled(sleep(self.pacing.wake.pick()))
            .await
            .is_some()
        {
            self.cycle(shutdown).await;
        }
    }

    async fn cycle(&mut self, shutdown: &CancellationToken) {
        for index in 0..TARGETS_PER_CYCLE {
            if !self.account.ready(Instant::now()) {
                return;
            }
            let Some(target) = self.next_target(shutdown, index == 0).await else {
                return;
            };
            match self.collect(&target, shutdown).await {
                Ok(()) => {}
                Err(RunError::Cancelled) => return,
                Err(error) => self.settle_failure(&target, &error).await,
            }
        }
    }

    fn hold(&mut self, hold: Duration, reason: &str) {
        let wait = hold + self.pacing.resume_slack.pick();
        tracing::warn!(
            hold_secs = wait.as_secs(),
            reason,
            "X timeline account is on hold"
        );
        self.account.resume = Instant::now() + wait;
    }

    fn end_confirmed(&mut self, target: &Target, scan: &Scan) -> bool {
        if !scan.ended {
            self.ends.remove(&target.user_id);
            return false;
        }
        self.ends.insert(target.user_id.clone(), scan.reach) == Some(scan.reach)
    }

    async fn next_target(&self, shutdown: &CancellationToken, first: bool) -> Option<Target> {
        let target = match self.claim(shutdown).await {
            Ok(target) => target?,
            Err(RunError::Cancelled) => return None,
            Err(error) => {
                tracing::warn!(error = %chain_text(&error), "X timeline claim failed");
                return None;
            }
        };
        if !first {
            let gap = self.pacing.target_gap.pick();
            shutdown.run_until_cancelled(sleep(gap)).await?;
        }
        Some(target)
    }

    async fn claim(&self, shutdown: &CancellationToken) -> Result<Option<Target>, RunError> {
        let params: [&(dyn ToSql + Sync); 2] = [&1_i32, &millis(LEASE)];
        let rows = shutdown
            .run_until_cancelled(Box::pin(query(&self.pool, &CLAIM, &params)))
            .await
            .ok_or(RunError::Cancelled)?
            .map_err(RunError::Claim)?;
        rows.first()
            .map(Target::from_row)
            .transpose()
            .map_err(RunError::Claim)
    }

    async fn collect(
        &mut self,
        target: &Target,
        shutdown: &CancellationToken,
    ) -> Result<(), RunError> {
        let started = target.claimed_at;
        let mut scan = self.scan(target, shutdown).await?;
        let end_confirmed = self.end_confirmed(target, &scan);
        let covered_from = scan.covered_from(target, started, end_confirmed);
        let newest_entry = scan.newest_entry.map(|id| id.to_string());
        if let Some(hold) = scan.hold {
            self.hold(hold, REQUEST_BUDGET);
        }
        let due_in = millis(self.pacing.refresh.pick());
        let params: [&(dyn ToSql + Sync); 6] = [
            &target.user_id,
            &started,
            &covered_from,
            &newest_entry,
            &due_in,
            &Json(scan.unique_posts()),
        ];
        shutdown
            .run_until_cancelled(Box::pin(query_one(&self.pool, &PUBLISH, &params)))
            .await
            .ok_or(RunError::Cancelled)?
            .map_err(|error| RunError::Publish(target.user_id.clone(), error))?;
        if scan.page_limited {
            self.page_limits
                .insert(target.user_id.clone(), covered_from);
        }
        Ok(())
    }

    async fn scan(
        &mut self,
        target: &Target,
        shutdown: &CancellationToken,
    ) -> Result<Scan, RunError> {
        let limit = self.page_limits.get(&target.user_id).copied();
        let page_limited = target
            .covered_from
            .zip(limit)
            .is_some_and(|(covered, limit)| covered <= limit);
        let mut scan = Scan::default();
        let mut cursor: Option<String> = None;
        for page in 0..MAX_PAGES {
            if page > 0 {
                let gap = self.pacing.page_gap.pick();
                shutdown
                    .run_until_cancelled(sleep(gap))
                    .await
                    .ok_or(RunError::Cancelled)?;
            }
            let account = &mut self.account;
            account.spent = account.spent.saturating_add(1);
            let request = account.timeline.page(&target.user_id, cursor.as_deref());
            let fetched = shutdown
                .run_until_cancelled(request)
                .await
                .ok_or(RunError::Cancelled)?
                .map_err(|error| RunError::Collect(target.user_id.clone(), error))?;
            account.rejections = 0;
            if page == 0 && fetched.page.entries == 0 && target.newest_entry.is_some() {
                if let Some(hold) = budget_hold(fetched.budget, SystemTime::now()) {
                    self.hold(hold, REQUEST_BUDGET);
                }
                return Err(RunError::Emptied(target.user_id.clone()));
            }
            cursor = scan.absorb(target, page_limited, fetched.page, fetched.budget);
            let now = Instant::now();
            if account.allowance(now) == 0 {
                scan.hold = scan.hold.max(Some(account.renewal(now)));
                cursor = None;
            }
            if cursor.is_none() {
                return Ok(scan);
            }
        }
        tracing::warn!(
            x_user_id = %target.user_id,
            pages = MAX_PAGES,
            "X timeline scan stopped at the page limit"
        );
        scan.page_limited = true;
        Ok(scan)
    }

    fn error_hold(&mut self, error: &ClientError) -> Option<Duration> {
        match error {
            ClientError::Rejected { .. } => {
                let account = &mut self.account;
                account.rejections = account.rejections.saturating_add(1);
                Some(session_hold(account.rejections))
            }
            ClientError::RateLimited { reset } => Some(wait_for(*reset, SystemTime::now())),
            ClientError::Secret(_)
            | ClientError::Tls(_)
            | ClientError::Build(_)
            | ClientError::Request
            | ClientError::Timeout
            | ClientError::Transport(_)
            | ClientError::Status(_)
            | ClientError::TooLarge
            | ClientError::Decode(_) => None,
        }
    }

    async fn settle_failure(&mut self, target: &Target, error: &RunError) {
        let (label, hold) = match error {
            RunError::Collect(_, cause) => (cause.label(), self.error_hold(cause)),
            RunError::Emptied(_) => (EMPTIED.to_owned(), None),
            RunError::Session(_)
            | RunError::Claim(_)
            | RunError::Publish(..)
            | RunError::Fail(..)
            | RunError::Cancelled => ("publish".to_owned(), None),
        };
        tracing::warn!(
            x_user_id = %target.user_id,
            reason = %label,
            error = %chain_text(error),
            "X timeline collection failed"
        );
        let due_in = if hold.is_some() {
            HANDOVER
        } else {
            self.pacing.refresh.pick()
        };
        if let Some(hold) = hold {
            self.hold(hold, &label);
        }
        let params: [&(dyn ToSql + Sync); 3] = [&target.user_id, &label, &millis(due_in)];
        if let Err(cause) = query_one(&self.pool, &FAIL, &params).await {
            let error = RunError::Fail(target.user_id.clone(), cause);
            tracing::warn!(error = %chain_text(&error), "X timeline failure was not recorded");
        }
    }
}
