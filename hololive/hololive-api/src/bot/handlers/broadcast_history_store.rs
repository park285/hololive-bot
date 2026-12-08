use std::sync::LazyLock;
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Pool, Querier, Row, Statement, Template};
use time::OffsetDateTime;

use crate::bot::broadcasttype::{
    Decision, Signals, Type, VideoInput, classify_video, normalize_topic_id, topic_matches,
};

pub const DEFAULT_HISTORY_LIMIT: usize = 8;
pub const MAX_HISTORY_LIMIT: usize = 20;
pub const MAX_HISTORY_QUERY_LIMIT: usize = 50;
pub const HISTORY_PAGE_SIZE: usize = 100;
pub const MAX_HISTORY_PAGES: usize = 5;
pub const MAX_HISTORY_SCANNED_ROWS: usize = (HISTORY_PAGE_SIZE + 1) * MAX_HISTORY_PAGES;
pub const HISTORY_QUERY_BUDGET: Duration = Duration::from_secs(2);
pub const MAX_HISTORY_DAYS: i64 = 365;

const PAGE_TEMPLATE: &str = include_str!("queries/broadcast_history_list_page_template.sql");
static ALL_CHANNELS_PAGE: LazyLock<Statement> = LazyLock::new(|| {
    Template::asset(PAGE_TEMPLATE).fill(
        "/* fragment:channel_predicate */",
        &Template::asset("$1::text = ''"),
    )
});
static SINGLE_CHANNEL_PAGE: LazyLock<Statement> = LazyLock::new(|| {
    Template::asset(PAGE_TEMPLATE).fill(
        "/* fragment:channel_predicate */",
        &Template::asset("s.channel_id = $1"),
    )
});
static MULTI_CHANNEL_PAGE: LazyLock<Statement> = LazyLock::new(|| {
    Template::asset(PAGE_TEMPLATE).fill(
        "/* fragment:channel_predicate */",
        &Template::asset("s.channel_id = ANY($1::text[])"),
    )
});
const GET_ENDED_BROADCAST: Statement =
    Statement::asset(include_str!("queries/get_ended_broadcast.sql"));

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastHistoryQuery {
    pub channel_ids: Vec<String>,
    pub broadcast_type: Option<Type>,
    pub topic_id: String,
    pub since: Option<OffsetDateTime>,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedBroadcast {
    pub video_id: String,
    pub channel_id: String,
    pub member_name: String,
    pub title: String,
    pub topic_id: String,
    pub thumbnail_url: String,
    pub broadcast_type: Type,
    pub scheduled_start_time: Option<OffsetDateTime>,
    pub started_at: Option<OffsetDateTime>,
    pub ended_at: Option<OffsetDateTime>,
    pub last_seen_at: OffsetDateTime,
    pub lifecycle_origin: String,
    pub last_live_positive_at: Option<OffsetDateTime>,
    pub times_source: String,
    pub finalization_outcome: Option<String>,
    pub finalization_reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastHistoryResult {
    pub entries: Vec<EndedBroadcast>,
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum BroadcastHistoryStoreError {
    #[error("query broadcast history: {0}")]
    Query(#[source] postgres::Error),
    #[error("decode broadcast history row: {0}")]
    Decode(#[source] postgres::Error),
    #[error("broadcast history scan budget exceeded: {0} rows")]
    ScanBudgetExceeded(usize),
}

#[derive(Clone, Debug)]
pub struct PgBroadcastHistoryStore {
    pool: Pool,
    query_budget: Duration,
}

impl PgBroadcastHistoryStore {
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            query_budget: HISTORY_QUERY_BUDGET,
        }
    }

    #[cfg(test)]
    pub(super) const fn with_budget(pool: Pool, query_budget: Duration) -> Self {
        Self { pool, query_budget }
    }

    pub async fn list_ended_broadcasts(
        &self,
        query: &BroadcastHistoryQuery,
    ) -> Result<BroadcastHistoryResult, BroadcastHistoryStoreError> {
        let limit = clamp_query_limit(query.limit);
        let since = query
            .since
            .unwrap_or_else(|| OffsetDateTime::now_utc() - time::Duration::days(MAX_HISTORY_DAYS));
        let deadline = Instant::now() + self.query_budget;
        let mut collector = Collector::new(query, since, limit, deadline);
        let outcome = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            collector.collect(&self.pool),
        )
        .await;
        let partial = collector.pages > 0;
        match outcome {
            Ok(Ok(())) => Ok(collector.result),
            Ok(Err(error)) if partial && is_budget_timeout(&error, deadline) => {
                collector.result.truncated = true;
                Ok(collector.result)
            }
            Ok(Err(error)) => Err(error),
            Err(_) if partial => {
                collector.result.truncated = true;
                Ok(collector.result)
            }
            Err(_) => Err(BroadcastHistoryStoreError::Query(
                postgres::Error::DeadlineExceeded,
            )),
        }
    }

    pub async fn get_ended_broadcast(
        &self,
        video_id: &str,
    ) -> Result<Option<EndedBroadcast>, BroadcastHistoryStoreError> {
        let video_id = video_id.trim();
        if video_id.is_empty() {
            return Ok(None);
        }
        let deadline = Instant::now() + self.query_budget;
        let tokio_deadline = tokio::time::Instant::from_std(deadline);
        tokio::time::timeout_at(tokio_deadline, async {
            let lease = self
                .pool
                .acquire_until(deadline)
                .await
                .map_err(BroadcastHistoryStoreError::Query)?;
            let row = lease
                .query_opt(&GET_ENDED_BROADCAST, &[&video_id])
                .await
                .map_err(BroadcastHistoryStoreError::Query)?;
            row.as_ref().map(decode_broadcast_row).transpose()
        })
        .await
        .map_err(|_| BroadcastHistoryStoreError::Query(postgres::Error::DeadlineExceeded))?
    }
}

struct Collector<'a> {
    query: &'a BroadcastHistoryQuery,
    topic_filter: String,
    since: OffsetDateTime,
    limit: usize,
    page_size: usize,
    deadline: Instant,
    result: BroadcastHistoryResult,
    cursor_at: Option<OffsetDateTime>,
    cursor_video_id: String,
    pages: usize,
    scanned_rows: usize,
}

impl<'a> Collector<'a> {
    fn new(
        query: &'a BroadcastHistoryQuery,
        since: OffsetDateTime,
        limit: usize,
        deadline: Instant,
    ) -> Self {
        let page_size = if query.broadcast_type.is_none() && query.topic_id.is_empty() {
            limit
        } else {
            HISTORY_PAGE_SIZE
        };
        Self {
            query,
            topic_filter: sql_topic_filter(&query.topic_id),
            since,
            limit,
            page_size,
            deadline,
            result: BroadcastHistoryResult {
                entries: Vec::with_capacity(limit),
                truncated: false,
            },
            cursor_at: None,
            cursor_video_id: String::new(),
            pages: 0,
            scanned_rows: 0,
        }
    }

    async fn collect(&mut self, pool: &Pool) -> Result<(), BroadcastHistoryStoreError> {
        let lease = pool
            .acquire_until(self.deadline)
            .await
            .map_err(BroadcastHistoryStoreError::Query)?;
        while self.result.entries.len() < self.limit {
            if self.collect_next_page(&lease).await? {
                break;
            }
        }
        Ok(())
    }

    async fn collect_next_page(
        &mut self,
        lease: &impl Querier,
    ) -> Result<bool, BroadcastHistoryStoreError> {
        let mut page = self.fetch_page(lease).await?;
        self.pages += 1;
        self.scanned_rows += page.len();
        if self.scanned_rows > MAX_HISTORY_SCANNED_ROWS {
            return Err(BroadcastHistoryStoreError::ScanBudgetExceeded(
                self.scanned_rows,
            ));
        }
        if page.is_empty() {
            return Ok(true);
        }
        let has_more = page.len() > self.page_size;
        page.truncate(self.page_size);
        let next_cursor = page
            .last()
            .map(|last| (sort_time(last), last.video_id.clone()));
        self.append_matches(page);
        if self.result.entries.len() >= self.limit || !has_more {
            return Ok(true);
        }
        if self.pages >= MAX_HISTORY_PAGES || self.scanned_rows >= MAX_HISTORY_SCANNED_ROWS {
            self.result.truncated = true;
            return Ok(true);
        }
        if let Some((cursor_at, video_id)) = next_cursor {
            self.cursor_at = Some(cursor_at);
            self.cursor_video_id = video_id;
        }
        Ok(false)
    }

    async fn fetch_page(
        &self,
        lease: &impl Querier,
    ) -> Result<Vec<EndedBroadcast>, BroadcastHistoryStoreError> {
        let page_limit = i64::try_from(self.page_size + 1).unwrap_or(i64::MAX);
        let since = Some(self.since);
        let rows = query_page_rows(
            lease,
            &self.query.channel_ids,
            &[
                &since,
                &self.cursor_at,
                &self.cursor_video_id,
                &self.topic_filter,
                &page_limit,
            ],
        )
        .await?;
        rows.iter().map(decode_broadcast_row).collect()
    }

    fn append_matches(&mut self, page: Vec<EndedBroadcast>) {
        for entry in page {
            if !entry_matches(self.query, &entry) {
                continue;
            }
            self.result.entries.push(entry);
            if self.result.entries.len() >= self.limit {
                break;
            }
        }
    }
}

fn is_budget_timeout(error: &BroadcastHistoryStoreError, deadline: Instant) -> bool {
    matches!(
        error,
        BroadcastHistoryStoreError::Query(
            postgres::Error::AcquireTimeout | postgres::Error::DeadlineExceeded
        )
    ) && Instant::now() >= deadline
}

async fn query_page_rows(
    lease: &impl Querier,
    channel_ids: &[String],
    tail_params: &[&(dyn postgres::ToSql + Sync)],
) -> Result<Vec<Row>, BroadcastHistoryStoreError> {
    let all = "";
    let mut params: Vec<&(dyn postgres::ToSql + Sync)> = Vec::with_capacity(1 + tail_params.len());
    let (statement, first): (&Statement, &(dyn postgres::ToSql + Sync)) = match channel_ids {
        [] => (&ALL_CHANNELS_PAGE, &all),
        [single] => (&SINGLE_CHANNEL_PAGE, single),
        _ => (&MULTI_CHANNEL_PAGE, &channel_ids),
    };
    params.push(first);
    params.extend_from_slice(tail_params);
    lease
        .query(statement, &params)
        .await
        .map_err(BroadcastHistoryStoreError::Query)
}

pub fn clamp_history_limit(limit: usize) -> usize {
    if limit == 0 {
        DEFAULT_HISTORY_LIMIT
    } else {
        limit.min(MAX_HISTORY_LIMIT)
    }
}

fn clamp_query_limit(limit: usize) -> usize {
    if limit == 0 {
        DEFAULT_HISTORY_LIMIT
    } else {
        limit.min(MAX_HISTORY_QUERY_LIMIT)
    }
}

pub(super) fn sql_topic_filter(topic_id: &str) -> String {
    let normalized = normalize_topic_id(topic_id);
    if normalized.is_empty() || normalized.contains(',') || !normalized.is_ascii() {
        return String::new();
    }
    normalized
}

fn entry_matches(query: &BroadcastHistoryQuery, entry: &EndedBroadcast) -> bool {
    if !query.topic_id.is_empty() && !topic_matches(&entry.topic_id, &query.topic_id) {
        return false;
    }
    query
        .broadcast_type
        .is_none_or(|wanted| entry.broadcast_type == wanted)
}

pub(super) fn sort_time(entry: &EndedBroadcast) -> OffsetDateTime {
    entry
        .ended_at
        .or(entry.started_at)
        .or(entry.scheduled_start_time)
        .unwrap_or(entry.last_seen_at)
}

fn decode_broadcast_row(row: &Row) -> Result<EndedBroadcast, BroadcastHistoryStoreError> {
    let video_id: String = col(row, 0)?;
    let channel_id: String = col(row, 1)?;
    let topic_id: String = col(row, 4)?;
    let title: String = col(row, 3)?;
    let decision_type: Option<String> = col(row, 15)?;
    let decision_confidence: Option<f64> = col(row, 16)?;
    let player_members_only: bool = col(row, 17)?;
    let signals = Signals {
        player_members_only,
        decision: decision_type
            .zip(decision_confidence)
            .and_then(|(kind, confidence)| {
                Some(Decision {
                    kind: Type::from_code(&kind)?,
                    confidence,
                })
            }),
    };
    let classification = classify_video(
        VideoInput {
            video_id: &video_id,
            channel_id: &channel_id,
            topic_id: &topic_id,
            title: &title,
        },
        signals,
    );
    Ok(EndedBroadcast {
        video_id,
        channel_id,
        member_name: col(row, 2)?,
        title,
        topic_id,
        thumbnail_url: col(row, 5)?,
        broadcast_type: classification.kind,
        scheduled_start_time: col(row, 6)?,
        started_at: col(row, 7)?,
        ended_at: col(row, 8)?,
        last_seen_at: col(row, 9)?,
        lifecycle_origin: col(row, 10)?,
        last_live_positive_at: col(row, 11)?,
        times_source: col(row, 12)?,
        finalization_outcome: col(row, 13)?,
        finalization_reason: col(row, 14)?,
    })
}

fn col<'a, T: postgres::FromSql<'a>>(
    row: &'a Row,
    index: usize,
) -> Result<T, BroadcastHistoryStoreError> {
    row.try_get(index)
        .map_err(|source| BroadcastHistoryStoreError::Decode(postgres::Error::Db(source)))
}
