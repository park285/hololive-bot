use std::collections::{HashMap, HashSet};

use hololive_shared::postgres::{Json, Querier, Row as PgRow, Statement, ToSql, TxOptions};
use serde::Serialize;
use time::OffsetDateTime;

use super::apply::{MAX_POST_CHARS, validate_changes};
use super::notices::insert_notice;
use super::pg::Columns;
use super::rows::iso_date;
use super::sql::{
    DELETE_CHANGES, GET, INSERT_CHANGES, INSERT_POSTS, OTHER_PUBLISHED_CHANGES, PENDING_POSTS,
    POSTER_POST_CHANGES, POSTER_POSTS, PUBLISHED_CHANGES, PURGE_POSTS, RECORD_DECISION,
    RECORD_MATCH, REQUEUE_LATER_POSTS, RESTORE_POST, REVOKE_POST,
};
use super::types::{
    Change, ChangeTarget, MatchResult, Matched, NoticeKind, Post, PostDecision, PostStatus,
    PosterPost, PublishedSchedule, ReviewStatus, RowStatus, Term,
};
use super::{Error, Store, begin, db, finish, list_limit, read_only};

const MAX_ACTIONABLE_POSTER_POSTS: i64 = 200;
const MAX_OTHER_POSTER_POSTS: i64 = 50;

#[derive(Clone, Copy)]
pub struct PostSources {
    pub include_x: bool,
    pub include_weekly: bool,
}

#[derive(Debug)]
pub struct WeeklyPost {
    pub id: i64,
    pub body: String,
    pub text: String,
    pub starts_at: OffsetDateTime,
    pub korean: super::Korean,
}

pub(super) fn past_weekly_posts(schedule: &PublishedSchedule, now: OffsetDateTime) -> Vec<i64> {
    if !schedule
        .changes
        .iter()
        .any(|change| change.post_id >= super::WEEKLY_POST_MIN)
    {
        return Vec::new();
    }
    schedule
        .slots()
        .into_iter()
        .filter(|slot| slot.row.jst_start().is_some_and(|start| start <= now))
        .flat_map(|slot| slot.steps)
        .map(|step| step.change.post_id)
        .filter(|&id| id >= super::WEEKLY_POST_MIN)
        .collect()
}

fn validate_posts(posts: &[Post]) -> Result<(), String> {
    let mut seen = HashSet::with_capacity(posts.len());
    for (index, post) in posts.iter().enumerate() {
        let number = index + 1;
        let count = post.body.chars().count();
        if post.id <= 0 {
            return Err(format!(
                "post {number}: id must be positive, got {}",
                post.id
            ));
        }
        if !seen.insert(post.id) {
            return Err(format!("post {number}: duplicate id {}", post.id));
        }
        if !(1..=MAX_POST_CHARS).contains(&count) {
            return Err(format!(
                "post {number}: body must be 1..{MAX_POST_CHARS} characters, got {count}"
            ));
        }
        if post.body.contains('\0') {
            return Err(format!(
                "post {number}: body must be valid UTF-8 without NUL"
            ));
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct ChangeRecord<'a> {
    item: i32,
    kind: &'static str,
    reason: &'a str,
    slot: i32,
    target_post_id: i64,
    target_item: i32,
    day: Option<String>,
    start_time: Option<&'a str>,
    status: &'static str,
    source_text: &'a str,
    title_ko: &'a str,
    with_ko: &'a [String],
    place_ko: &'a str,
    tags_ko: &'a [String],
    note_ko: &'a str,
    terms: &'a [Term],
    doubt_ko: &'a str,
    warnings: &'a [String],
}

impl<'a> ChangeRecord<'a> {
    fn new(change: &'a Change) -> Self {
        Self {
            item: change.item,
            kind: change.kind.as_str(),
            reason: &change.reason,
            slot: change.slot,
            target_post_id: change.target_post_id,
            target_item: change.target_item,
            day: change.day.map(iso_date),
            start_time: change.start.as_deref(),
            status: change.status.map_or("", RowStatus::as_str),
            source_text: &change.text,
            title_ko: &change.title_ko,
            with_ko: &change.with_ko,
            place_ko: &change.place_ko,
            tags_ko: &change.tags_ko,
            note_ko: &change.note_ko,
            terms: &change.terms,
            doubt_ko: &change.doubt_ko,
            warnings: &change.warnings,
        }
    }
}

fn encode_changes(post_id: i64, result: &MatchResult) -> Result<Option<serde_json::Value>, Error> {
    let invalid =
        |detail: String| Error::Invalid(format!("record schedule poster match: {detail}"));
    if !matches!(result.status, PostStatus::Matched | PostStatus::MatchFailed) {
        return Err(invalid(format!(
            "status \"{}\" is not a match result",
            result.status
        )));
    }
    if result.status == PostStatus::MatchFailed && !result.changes.is_empty() {
        return Err(invalid("failed match cannot carry changes".to_owned()));
    }
    validate_changes(&result.changes)?;
    if result.changes.is_empty() {
        return Ok(None);
    }
    if let Some((index, change)) = result
        .changes
        .iter()
        .enumerate()
        .find(|(_, c)| c.post_id != post_id)
    {
        return Err(invalid(format!(
            "change {} belongs to post {}, not {post_id}",
            index + 1,
            change.post_id
        )));
    }
    let records: Vec<ChangeRecord<'_>> = result.changes.iter().map(ChangeRecord::new).collect();
    serde_json::to_value(&records)
        .map(Some)
        .map_err(|_| invalid("encode changes".to_owned()))
}

fn pending_post(row: &PgRow) -> Result<Post, Error> {
    const ACTION: &str = "list pending schedule poster posts";
    let c = Columns::new(row, ACTION);
    let kind: String = c.get(4)?;
    let kind = if kind.is_empty() {
        None
    } else {
        Some(kind.parse().map_err(|_| Error::Corrupt {
            what: ACTION,
            value: kind,
        })?)
    };
    let matched = match (
        c.get::<Option<i64>>(6)?,
        c.get::<Option<OffsetDateTime>>(7)?,
    ) {
        (Some(poster_id), Some(rows_at)) => Some(Matched { poster_id, rows_at }),
        _ => None,
    };
    Ok(Post {
        id: c.get(0)?,
        posted_at: c.get(1)?,
        body: c.get(2)?,
        status: c.parsed(3)?,
        kind,
        created_at: c.get(5)?,
        matched,
    })
}

fn change_status(c: &Columns<'_>, index: usize) -> Result<Option<RowStatus>, Error> {
    let text: String = c.get(index)?;
    if text.is_empty() {
        return Ok(None);
    }
    text.parse().map(Some).map_err(|_| Error::Corrupt {
        what: "load changes",
        value: text,
    })
}

type Target = (i32, i64, i32);

fn change_target(c: &Columns<'_>, offset: usize) -> Result<Target, Error> {
    Ok((c.small(offset)?, c.get(offset + 1)?, c.small(offset + 2)?))
}

fn published_change(row: &PgRow) -> Result<Change, Error> {
    let c = Columns::new(row, "load changes");
    let mut change = Change::new(c.get(0)?, c.small(1)?, c.parsed(4)?);
    change.posted_at = Some(c.get(2)?);
    change.recorded_at = Some(c.get(3)?);
    (change.slot, change.target_post_id, change.target_item) = change_target(&c, 5)?;
    change.day = c.get(8)?;
    change.start = c.get(9)?;
    change.status = change_status(&c, 10)?;
    change.text = c.get(11)?;
    change.title_ko = c.get(12)?;
    change.with_ko = c.get::<Option<Vec<String>>>(13)?.unwrap_or_default();
    change.place_ko = c.get(14)?;
    change.tags_ko = c.get::<Option<Vec<String>>>(15)?.unwrap_or_default();
    change.note_ko = c.get(16)?;
    change.edited_at = c.get(17)?;
    Ok(change)
}

pub(super) async fn published_changes(
    tx: &impl Querier,
    poster_id: i64,
    extracted_at: OffsetDateTime,
) -> Result<Vec<Change>, Error> {
    let mut changes = published_changes_batch(tx, &[(poster_id, extracted_at)]).await?;
    Ok(changes.pop().unwrap_or_default())
}

fn collect_changes_by_position(rows: &[PgRow], count: usize) -> Result<Vec<Vec<Change>>, Error> {
    let mut changes = vec![Vec::new(); count];
    for row in rows {
        let position = Columns::new(row, "load changes").position(18, changes.len())?;
        changes[position].push(published_change(row)?);
    }
    Ok(changes)
}

pub(super) async fn published_changes_batch(
    tx: &impl Querier,
    versions: &[(i64, OffsetDateTime)],
) -> Result<Vec<Vec<Change>>, Error> {
    if versions.is_empty() {
        return Ok(Vec::new());
    }
    let (ids, timestamps): (Vec<_>, Vec<_>) = versions.iter().copied().unzip();
    let rows = tx
        .query(&PUBLISHED_CHANGES, &[&ids, &timestamps])
        .await
        .map_err(db("load changes"))?;
    collect_changes_by_position(&rows, versions.len())
}

pub(super) async fn other_published_changes_batch(
    tx: &impl Querier,
    versions: &[(i64, OffsetDateTime)],
) -> Result<Vec<Vec<Change>>, Error> {
    if versions.is_empty() {
        return Ok(Vec::new());
    }
    let (ids, timestamps): (Vec<_>, Vec<_>) = versions.iter().copied().unzip();
    let rows = tx
        .query(
            &OTHER_PUBLISHED_CHANGES,
            &[
                &ids,
                &timestamps,
                &super::WEEKLY_POST_MIN,
                &super::WEEKLY_POST_HEAD,
                &super::OFFICIAL_POST_HEAD,
                &super::PROPAGATED_POST_HEAD,
                &super::PROPAGATED_POST_MARKER,
            ],
        )
        .await
        .map_err(db("load changes"))?;
    collect_changes_by_position(&rows, versions.len())
}

fn poster_post_change(row: &PgRow) -> Result<Change, Error> {
    let c = Columns::new(row, "load post changes");
    let mut change = Change::new(c.get(0)?, c.small(1)?, c.parsed(2)?);
    change.reason = c.get(3)?;
    (change.slot, change.target_post_id, change.target_item) = change_target(&c, 4)?;
    change.day = c.get(7)?;
    change.start = c.get(8)?;
    change.status = change_status(&c, 9)?;
    change.text = c.get(10)?;
    change.title_ko = c.get(11)?;
    Ok(change)
}

fn poster_post(row: &PgRow) -> Result<PosterPost, Error> {
    let c = Columns::new(row, "load posts");
    Ok(PosterPost {
        id: c.get(0)?,
        posted_at: c.get(1)?,
        text_excerpt: c.get(2)?,
        status: c.parsed(3)?,
        reason: c.get(4)?,
        current: c.get(5)?,
        revocable: c.get(6)?,
        restorable: c.get(7)?,
        changes: Vec::new(),
    })
}

async fn poster_posts(tx: &impl Querier, poster_id: i64) -> Result<Vec<PosterPost>, Error> {
    if tx
        .query_opt(&GET, &[&poster_id])
        .await
        .map_err(db("load poster"))?
        .is_none()
    {
        return Err(Error::NotFound);
    }
    let rows = tx
        .query(
            &POSTER_POSTS,
            &[
                &poster_id,
                &MAX_ACTIONABLE_POSTER_POSTS,
                &MAX_OTHER_POSTER_POSTS,
            ],
        )
        .await
        .map_err(db("load posts"))?;
    let mut posts: Vec<PosterPost> = rows.iter().map(poster_post).collect::<Result<_, _>>()?;
    let current: HashMap<i64, usize> = posts
        .iter()
        .enumerate()
        .filter(|(_, post)| post.current)
        .map(|(index, post)| (post.id, index))
        .collect();
    if current.is_empty() {
        return Ok(posts);
    }
    let ids: Vec<i64> = posts
        .iter()
        .filter(|post| post.current)
        .map(|post| post.id)
        .collect();
    let rows = tx
        .query(&POSTER_POST_CHANGES, &[&poster_id, &ids])
        .await
        .map_err(db("load post changes"))?;
    for row in &rows {
        let change = poster_post_change(row)?;
        if let Some(post) = current
            .get(&change.post_id)
            .and_then(|index| posts.get_mut(*index))
        {
            post.changes.push(change);
        }
    }
    Ok(posts)
}

async fn set_post_state(
    tx: &impl Querier,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<String, Error> {
    const ACTION: &str = "set post state";
    let row = tx.query_one(statement, params).await.map_err(db(ACTION))?;
    let c = Columns::new(&row, ACTION);
    let review: Option<String> = c.get(0)?;
    let status: Option<String> = c.get(1)?;
    let changed: bool = c.get(2)?;
    let Some(review) = review else {
        return Err(Error::NotFound);
    };
    if review != ReviewStatus::Confirmed.as_str() {
        return Err(Error::InvalidState);
    }
    if status.is_none() {
        return Err(Error::NotFound);
    }
    if !changed {
        return Err(Error::InvalidState);
    }
    Ok(c.get::<Option<String>>(3)?.unwrap_or_default())
}

async fn revoke(tx: &impl Querier, poster_id: i64, post_id: i64) -> Result<String, Error> {
    let channel_id = set_post_state(
        tx,
        &REVOKE_POST,
        &[
            &poster_id,
            &post_id,
            &super::WEEKLY_POST_MIN,
            &super::WEEKLY_POST_HEAD,
        ],
    )
    .await?;
    tx.execute(&DELETE_CHANGES, &[&post_id, &poster_id])
        .await
        .map_err(db("delete changes"))?;
    Ok(channel_id)
}

struct MatchRecord<'a> {
    schedule: &'a PublishedSchedule,
    post: &'a Post,
    result: &'a MatchResult,
    payload: Option<serde_json::Value>,
}

async fn mark_matched(
    tx: &impl Querier,
    record: &MatchRecord<'_>,
) -> Result<Option<String>, Error> {
    const ACTION: &str = "mark post matched";
    let MatchRecord {
        schedule,
        post,
        result,
        ..
    } = record;
    let read_poster = post.matched.map(|matched| matched.poster_id);
    let read_rows_at = post.matched.map(|matched| matched.rows_at);
    let row = tx
        .query_opt(
            &RECORD_MATCH,
            &[
                &post.id,
                &schedule.poster_id,
                &schedule.extracted_at,
                &result.status.as_str(),
                &result.reason,
                &post.status.as_str(),
                &read_poster,
                &read_rows_at,
                &post.body,
            ],
        )
        .await
        .map_err(db(ACTION))?;
    row.map(|row| Columns::new(&row, ACTION).get(0)).transpose()
}

async fn replace_changes(tx: &impl Querier, record: &MatchRecord<'_>) -> Result<(), Error> {
    let (post_id, poster_id) = (record.post.id, record.schedule.poster_id);
    tx.execute(&DELETE_CHANGES, &[&post_id, &poster_id])
        .await
        .map_err(db("delete changes"))?;
    if let Some(payload) = &record.payload {
        tx.execute(&INSERT_CHANGES, &[&post_id, &poster_id, &Json(payload)])
            .await
            .map_err(db("insert changes"))?;
    }
    if !record
        .result
        .changes
        .iter()
        .any(|change| change.kind.applied())
    {
        return Ok(());
    }
    tx.execute(
        &REQUEUE_LATER_POSTS,
        &[&post_id, &poster_id, &record.schedule.extracted_at],
    )
    .await
    .map_err(db("requeue later posts"))?;
    if record.result.status == PostStatus::Matched {
        insert_notice(tx, NoticeKind::Changed, poster_id, Some(post_id)).await?;
    }
    Ok(())
}

async fn record_match(
    tx: &impl Querier,
    record: &MatchRecord<'_>,
) -> Result<Option<String>, Error> {
    let Some(channel_id) = mark_matched(tx, record).await? else {
        return Ok(None);
    };
    replace_changes(tx, record).await?;
    Ok(Some(channel_id))
}

impl Store {
    pub(crate) async fn sync_weekly_posts(
        &self,
        schedule: &PublishedSchedule,
        now: OffsetDateTime,
        posts: &[WeeklyPost],
    ) -> Result<i64, Error> {
        const ACTION: &str = "synchronize weekly schedule collaborations";
        let (ids, bodies): (Vec<i64>, Vec<&str>) = posts
            .iter()
            .filter(|post| post.starts_at > now)
            .map(|post| (post.id, post.body.as_str()))
            .unzip();
        let past = past_weekly_posts(schedule, now);
        let row = self
            .lease()
            .await?
            .query_one(
                &super::sql::SYNC_WEEKLY_POSTS,
                &[
                    &schedule.poster_id,
                    &schedule.extracted_at,
                    &ids,
                    &bodies,
                    &now,
                    &past,
                    &super::WEEKLY_POST_HEAD,
                    &super::WEEKLY_POST_MIN,
                ],
            )
            .await
            .map_err(db(ACTION))?;
        let columns = Columns::new(&row, ACTION);
        let count = columns.get(0)?;
        if count > 0 {
            self.notify(ChangeTarget::channel(columns.get(1)?));
        }
        Ok(count)
    }

    pub async fn insert_posts(&self, poster_id: i64, posts: &[Post]) -> Result<i64, Error> {
        const ACTION: &str = "insert schedule poster posts";
        validate_posts(posts).map_err(|detail| Error::Invalid(format!("{ACTION}: {detail}")))?;
        if posts.is_empty() {
            return Ok(0);
        }
        let ids: Vec<i64> = posts.iter().map(|post| post.id).collect();
        let posted = posts.iter().map(|post| post.posted_at).collect::<Vec<_>>();
        let bodies: Vec<&str> = posts.iter().map(|post| post.body.as_str()).collect();
        let row = self
            .lease()
            .await?
            .query_one(&INSERT_POSTS, &[&poster_id, &ids, &posted, &bodies])
            .await
            .map_err(db(ACTION))?;
        Columns::new(&row, ACTION).get(0)
    }

    pub async fn pending_posts(
        &self,
        schedule: &PublishedSchedule,
        limit: i64,
    ) -> Result<Vec<Post>, Error> {
        self.pending_posts_filtered(
            schedule,
            limit,
            PostSources {
                include_x: true,
                include_weekly: true,
            },
        )
        .await
    }

    pub async fn pending_official_posts(
        &self,
        schedule: &PublishedSchedule,
        limit: i64,
    ) -> Result<Vec<Post>, Error> {
        self.pending_posts_filtered(
            schedule,
            limit,
            PostSources {
                include_x: false,
                include_weekly: false,
            },
        )
        .await
    }

    pub(crate) async fn pending_posts_filtered(
        &self,
        schedule: &PublishedSchedule,
        limit: i64,
        sources: PostSources,
    ) -> Result<Vec<Post>, Error> {
        let extracted_at = schedule.extracted_at;
        let rows = self
            .lease()
            .await?
            .query(
                &PENDING_POSTS,
                &[
                    &schedule.poster_id,
                    &extracted_at,
                    &list_limit(limit),
                    &sources.include_x,
                    &super::OFFICIAL_POST_HEAD,
                    &super::WEEKLY_POST_MIN,
                    &super::WEEKLY_POST_HEAD,
                    &sources.include_weekly,
                ],
            )
            .await
            .map_err(db("list pending schedule poster posts"))?;
        rows.iter().map(pending_post).collect()
    }

    pub async fn record_decision(
        &self,
        channel_id: &str,
        post_id: i64,
        decision: &PostDecision,
    ) -> Result<bool, Error> {
        if !matches!(
            decision.status,
            PostStatus::NotRelevant | PostStatus::JudgeFailed | PostStatus::Relevant
        ) {
            return Err(Error::Invalid(format!(
                "record schedule poster decision: status \"{}\" is not a decision",
                decision.status
            )));
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "schedule_info is stored in a real column"
        )]
        let info = decision.answer.map(|answer| answer.schedule_info as f32);
        let kind = decision.answer.map(|answer| answer.kind.as_str());
        let status = decision.status.as_str();
        let affected = self
            .lease()
            .await?
            .execute(
                &RECORD_DECISION,
                &[
                    &post_id,
                    &channel_id,
                    &status,
                    &decision.reason,
                    &info,
                    &kind,
                ],
            )
            .await
            .map_err(db("record schedule poster decision"))?;
        Ok(affected == 1)
    }

    pub async fn record_match(
        &self,
        schedule: &PublishedSchedule,
        post: &Post,
        result: &MatchResult,
    ) -> Result<bool, Error> {
        let payload = encode_changes(post.id, result)?;
        let record = MatchRecord {
            schedule,
            post,
            result,
            payload,
        };
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let outcome = record_match(&tx, &record).await;
        let Some(channel_id) = finish(tx, outcome).await? else {
            return Ok(false);
        };
        self.notify(ChangeTarget::channel(channel_id));
        Ok(true)
    }

    pub async fn purge_posts(&self, before: OffsetDateTime, limit: i64) -> Result<u64, Error> {
        self.lease()
            .await?
            .execute(&PURGE_POSTS, &[&before, &limit])
            .await
            .map_err(db("purge schedule poster posts"))
    }

    pub async fn revoke_post(&self, poster_id: i64, post_id: i64) -> Result<(), Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = revoke(&tx, poster_id, post_id).await;
        let channel_id = finish(tx, result).await?;
        self.notify(ChangeTarget::channel(channel_id));
        Ok(())
    }

    pub async fn restore_post(&self, poster_id: i64, post_id: i64) -> Result<(), Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = set_post_state(&tx, &RESTORE_POST, &[&poster_id, &post_id]).await;
        let channel_id = finish(tx, result).await?;
        self.notify(ChangeTarget::channel(channel_id));
        Ok(())
    }

    pub async fn poster_posts(&self, poster_id: i64) -> Result<Vec<PosterPost>, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = poster_posts(&tx, poster_id).await;
        finish(tx, result).await
    }
}
