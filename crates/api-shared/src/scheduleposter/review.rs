use hololive_db::postgres::{Querier, Row, ToSql, TxOptions};
use time::{Date, OffsetDateTime};

use super::pg::Columns;
use super::sql::{
    CONFIRM, DELETE_ROWS, EXPIRE_CANDIDATE, EXPIRE_PENDING, GET, HAND_OVER_UNREVIEWED,
    INSERT_CANDIDATES, INSERT_COMMUNITY_CANDIDATES, INSERT_MANUAL, INSERT_THUMBNAIL_CANDIDATES,
    LIST, LIST_WEEK, LOCK_CHANNEL_CONFIRM, LOCK_UNREVIEWED_CANDIDATE, PURGE, REJECT,
    REQUEST_REVIEW, REQUEST_ROWS, SUMMARY, UNREVIEWED_CANDIDATES, UPDATE_WEEK, WEEK_COVERAGE,
    list_limit,
};
use super::types::{
    AutoConfirm, Candidate, ChangeTarget, CommunityScan, ManualUpload, Poster, ReviewCandidate,
    ReviewRequestReason, ReviewStatus, Reviewer, Summary, ThumbnailCandidate, Week,
};
use super::{
    connection::{Store, begin, finish},
    error::{Error, db},
};

type Params<'a> = Vec<&'a (dyn ToSql + Sync)>;

impl Store {
    pub async fn insert_candidates(
        &self,
        candidates: &[Candidate],
        auto_review: bool,
    ) -> Result<u64, Error> {
        if candidates.is_empty() {
            return Ok(0);
        }
        let ids: Vec<i64> = candidates.iter().map(|c| c.id).collect();
        let channels: Vec<&str> = candidates.iter().map(|c| c.channel_id.as_str()).collect();
        let users: Vec<&str> = candidates.iter().map(|c| c.x_user_id.as_str()).collect();
        let posts: Vec<&str> = candidates.iter().map(|c| c.post_url.as_str()).collect();
        let images: Vec<&str> = candidates.iter().map(|c| c.image_url.as_str()).collect();
        let posted = candidates.iter().map(|c| c.posted_at).collect::<Vec<_>>();
        let excerpts: Vec<&str> = candidates.iter().map(|c| c.text_excerpt.as_str()).collect();
        self.lease()
            .await?
            .execute(
                &INSERT_CANDIDATES,
                &[
                    &ids,
                    &channels,
                    &users,
                    &posts,
                    &images,
                    &posted,
                    &excerpts,
                    &auto_review,
                ],
            )
            .await
            .map_err(db("insert schedule poster candidates"))
    }

    pub async fn insert_community_candidates(
        &self,
        scan: &CommunityScan,
        auto_review: bool,
    ) -> Result<u64, Error> {
        if scan.channel_ids.is_empty() {
            return Ok(0);
        }
        self.lease()
            .await?
            .execute(
                &INSERT_COMMUNITY_CANDIDATES,
                &[
                    &scan.channel_ids,
                    &scan.since,
                    &scan.text_pattern,
                    &auto_review,
                ],
            )
            .await
            .map_err(db("insert schedule poster community candidates"))
    }

    pub async fn insert_thumbnail_candidates(
        &self,
        candidates: &[ThumbnailCandidate],
        auto_review: bool,
    ) -> Result<u64, Error> {
        if candidates.is_empty() {
            return Ok(0);
        }
        let channels: Vec<&str> = candidates.iter().map(|c| c.channel_id.as_str()).collect();
        let videos: Vec<&str> = candidates.iter().map(|c| c.video_id.as_str()).collect();
        let data: Vec<&[u8]> = candidates.iter().map(|c| c.image.data.as_slice()).collect();
        let mimes: Vec<&str> = candidates.iter().map(|c| c.image.mime.into_str()).collect();
        let posted = candidates.iter().map(|c| c.posted_at).collect::<Vec<_>>();
        self.lease()
            .await?
            .execute(
                &INSERT_THUMBNAIL_CANDIDATES,
                &[&channels, &videos, &data, &mimes, &posted, &auto_review],
            )
            .await
            .map_err(db("insert schedule poster thumbnail candidates"))
    }

    pub async fn insert_manual(&self, upload: &ManualUpload) -> Result<(i64, bool), Error> {
        const ACTION: &str = "insert manual schedule poster";
        let row = self
            .lease()
            .await?
            .query_one(
                &INSERT_MANUAL,
                &[
                    &upload.channel_id,
                    &upload.post_url,
                    &upload.image.data,
                    &upload.image.mime.into_str(),
                ],
            )
            .await
            .map_err(db(ACTION))?;
        let columns = Columns::new(&row, ACTION);
        let id: Option<i64> = columns.get(0)?;
        Ok((id.ok_or(Error::UnknownMember)?, columns.get(1)?))
    }

    pub async fn unreviewed_candidates(&self, limit: i64) -> Result<Vec<ReviewCandidate>, Error> {
        const ACTION: &str = "list unreviewed schedule poster candidates";
        let rows = self
            .lease()
            .await?
            .query(&UNREVIEWED_CANDIDATES, &[&list_limit(limit)])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| {
                let columns = Columns::new(row, ACTION);
                Ok(ReviewCandidate {
                    id: columns.get(0)?,
                    channel_id: columns.get(1)?,
                    image_url: columns.get(2)?,
                    image_sha256: columns.get(3)?,
                    posted_at: columns.get(4)?,
                    revision: columns.get(5)?,
                })
            })
            .collect()
    }

    pub async fn request_review(
        &self,
        id: i64,
        reason: ReviewRequestReason,
    ) -> Result<bool, Error> {
        let affected = self
            .lease()
            .await?
            .execute(&REQUEST_REVIEW, &[&id, &reason.into_str()])
            .await
            .map_err(db("request schedule poster review"))?;
        Ok(affected == 1)
    }

    pub async fn hand_over_unreviewed(
        &self,
        created_before: OffsetDateTime,
        reason: ReviewRequestReason,
    ) -> Result<u64, Error> {
        self.lease()
            .await?
            .execute(
                &HAND_OVER_UNREVIEWED,
                &[&created_before, &reason.into_str()],
            )
            .await
            .map_err(db("hand over unreviewed schedule posters"))
    }

    pub async fn auto_confirm(
        &self,
        id: i64,
        expected_revision: i64,
        week: Week,
    ) -> Result<AutoConfirm, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = auto_confirm(&tx, id, expected_revision, week).await;
        finish(tx, result).await
    }

    pub async fn expire_pending(&self, before: OffsetDateTime) -> Result<u64, Error> {
        self.lease()
            .await?
            .execute(&EXPIRE_PENDING, &[&before])
            .await
            .map_err(db("expire schedule poster candidates"))
    }

    pub async fn purge(&self, before: Date, limit: i64) -> Result<u64, Error> {
        self.lease()
            .await?
            .execute(&PURGE, &[&before, &limit])
            .await
            .map_err(db("purge schedule posters"))
    }

    pub async fn summary(&self) -> Result<Summary, Error> {
        const ACTION: &str = "load schedule poster summary";
        let row = self
            .lease()
            .await?
            .query_one(&SUMMARY, &[])
            .await
            .map_err(db(ACTION))?;
        let columns = Columns::new(&row, ACTION);
        Ok(Summary {
            pending_count: columns.get(0)?,
            latest_candidate_id: columns.get(1)?,
        })
    }

    pub async fn list(&self, status: ReviewStatus, limit: i64) -> Result<Vec<Poster>, Error> {
        let rows = self
            .lease()
            .await?
            .query(&LIST, &[&status.into_str(), &list_limit(limit)])
            .await
            .map_err(db("list schedule posters"))?;
        rows.iter().map(poster).collect()
    }

    pub async fn list_week(&self, week_start: Date, limit: i64) -> Result<Vec<Poster>, Error> {
        let rows = self
            .lease()
            .await?
            .query(&LIST_WEEK, &[&week_start, &list_limit(limit)])
            .await
            .map_err(db("list schedule posters by week"))?;
        rows.iter().map(poster).collect()
    }

    pub async fn get(&self, id: i64) -> Result<Poster, Error> {
        let row = self
            .lease()
            .await?
            .query_opt(&GET, &[&id])
            .await
            .map_err(db("get schedule poster"))?;
        row.as_ref().map_or(Err(Error::NotFound), poster)
    }

    pub async fn confirm(&self, id: i64, expected_revision: i64, week: Week) -> Result<i64, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = async {
            lock_channel(&tx, id).await?;
            let reviewer = Reviewer::Admin.into_str();
            change_week(&tx, &CONFIRM, id, expected_revision, week, &[&reviewer]).await
        }
        .await;
        finish(tx, result).await
    }

    pub async fn update_week(
        &self,
        id: i64,
        expected_revision: i64,
        week: Week,
    ) -> Result<i64, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = async {
            let channel = lock_channel(&tx, id).await?;
            let revision = change_week(&tx, &UPDATE_WEEK, id, expected_revision, week, &[]).await?;
            delete_rows(&tx, id).await?;
            Ok((channel, revision))
        }
        .await;
        let (channel, revision) = finish(tx, result).await?;
        self.notify(ChangeTarget::channel(channel));
        Ok(revision)
    }

    pub async fn auto_reject(&self, id: i64, expected_revision: i64) -> Result<i64, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = async {
            lock_channel(&tx, id).await?;
            lock_unreviewed(&tx, id).await?;
            reject(&tx, id, expected_revision, Reviewer::Auto).await
        }
        .await;
        finish(tx, result).await
    }

    pub async fn reject(&self, id: i64, expected_revision: i64) -> Result<i64, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = async {
            let channel = lock_channel(&tx, id).await?;
            Ok((
                channel,
                reject(&tx, id, expected_revision, Reviewer::Admin).await?,
            ))
        }
        .await;
        let (channel, revision) = finish(tx, result).await?;
        self.notify(ChangeTarget::channel(channel));
        Ok(revision)
    }

    pub async fn request_rows(&self, id: i64, expected_revision: i64) -> Result<i64, Error> {
        let lease = self.lease().await?;
        mutate(
            &lease,
            "request schedule poster rows",
            &REQUEST_ROWS,
            id,
            expected_revision,
            &[],
        )
        .await
    }
}

async fn auto_confirm(
    tx: &impl Querier,
    id: i64,
    expected_revision: i64,
    week: Week,
) -> Result<AutoConfirm, Error> {
    const ACTION: &str = "load confirmed schedule poster weeks";
    lock_channel(tx, id).await?;
    lock_unreviewed(tx, id).await?;
    let row = tx
        .query_one(&WEEK_COVERAGE, &[&id, &week.start(), &week.end()])
        .await
        .map_err(db(ACTION))?;
    let columns = Columns::new(&row, ACTION);
    let (same, overlapping): (bool, bool) = (columns.get(0)?, columns.get(1)?);
    if same {
        let revision = mutate(
            tx,
            "expire schedule poster",
            &EXPIRE_CANDIDATE,
            id,
            expected_revision,
            &[],
        )
        .await?;
        return Ok(AutoConfirm::Expired { revision });
    }
    if overlapping {
        return Ok(AutoConfirm::Overlapping);
    }
    let reviewer = Reviewer::Auto.into_str();
    let revision = change_week(tx, &CONFIRM, id, expected_revision, week, &[&reviewer]).await?;
    Ok(AutoConfirm::Confirmed { revision })
}

pub(super) async fn lock_channel(tx: &impl Querier, id: i64) -> Result<String, Error> {
    const ACTION: &str = "lock schedule poster channel";
    let row = tx
        .query_opt(&LOCK_CHANNEL_CONFIRM, &[&id])
        .await
        .map_err(db(ACTION))?;
    row.map_or_else(
        || Ok(String::new()),
        |row| Columns::new(&row, ACTION).get(0),
    )
}

async fn lock_unreviewed(tx: &impl Querier, id: i64) -> Result<(), Error> {
    const ACTION: &str = "lock schedule poster candidate";
    let row = tx
        .query_opt(&LOCK_UNREVIEWED_CANDIDATE, &[&id])
        .await
        .map_err(db(ACTION))?;
    match row
        .map(|row| Columns::new(&row, ACTION).get::<bool>(0))
        .transpose()?
    {
        Some(false) => Err(Error::InvalidState),
        _ => Ok(()),
    }
}

async fn change_week(
    tx: &impl Querier,
    statement: &hololive_db::postgres::Statement,
    id: i64,
    expected_revision: i64,
    week: Week,
    extra: &[&(dyn ToSql + Sync)],
) -> Result<i64, Error> {
    const ACTION: &str = "update schedule poster";
    let (start, end) = (week.start(), week.end());
    let mut params: Params<'_> = vec![&id, &expected_revision, &start, &end];
    params.extend_from_slice(extra);
    let row = tx.query_one(statement, &params).await.map_err(db(ACTION))?;
    let columns = Columns::new(&row, ACTION);
    let current: Option<i64> = columns.get(0)?;
    let changeable: Option<bool> = columns.get(1)?;
    let near_post: Option<bool> = columns.get(2)?;
    let updated: Option<i64> = columns.get(3)?;
    match mutation_outcome(current, updated, expected_revision) {
        Err(Error::InvalidState) if changeable == Some(true) && near_post == Some(false) => {
            Err(Error::InvalidWeek)
        }
        outcome => outcome,
    }
}

async fn reject(
    tx: &impl Querier,
    id: i64,
    expected_revision: i64,
    reviewer: Reviewer,
) -> Result<i64, Error> {
    let reviewer = reviewer.into_str();
    let revision = mutate(
        tx,
        "update schedule poster",
        &REJECT,
        id,
        expected_revision,
        &[&reviewer],
    )
    .await?;
    delete_rows(tx, id).await?;
    Ok(revision)
}

pub(super) async fn delete_rows(tx: &impl Querier, id: i64) -> Result<(), Error> {
    tx.execute(&DELETE_ROWS, &[&id])
        .await
        .map_err(db("delete schedule poster rows"))?;
    Ok(())
}

pub(super) async fn mutate(
    querier: &impl Querier,
    action: &'static str,
    statement: &hololive_db::postgres::Statement,
    id: i64,
    expected_revision: i64,
    extra: &[&(dyn ToSql + Sync)],
) -> Result<i64, Error> {
    let mut params: Params<'_> = vec![&id, &expected_revision];
    params.extend_from_slice(extra);
    let row = querier
        .query_one(statement, &params)
        .await
        .map_err(db(action))?;
    let columns = Columns::new(&row, action);
    mutation_outcome(columns.get(0)?, columns.get(1)?, expected_revision)
}

pub(super) fn poster(row: &Row) -> Result<Poster, Error> {
    const ACTION: &str = "scan schedule poster";
    let c = Columns::new(row, ACTION);
    let week = match (c.get(8)?, c.get(9)?) {
        (Some(start), Some(end)) => Some(Week::new(start, end)?),
        _ => None,
    };
    let optional = |index| -> Result<Option<String>, Error> {
        let text: String = c.get(index)?;
        Ok((!text.is_empty()).then_some(text))
    };
    Ok(Poster {
        candidate: Candidate {
            id: c.get(0)?,
            channel_id: c.get(1)?,
            x_user_id: c.get(2)?,
            post_url: c.get(3)?,
            image_url: c.get(4)?,
            posted_at: c.get(5)?,
            text_excerpt: c.get(6)?,
        },
        review_status: c.parsed(7)?,
        week,
        reviewed_at: c.get(10)?,
        revision: c.get(11)?,
        created_at: c.get(12)?,
        updated_at: c.get(13)?,
        reviewed_by: optional(14)?
            .map(|text| {
                text.parse().map_err(|_| Error::Corrupt {
                    what: ACTION,
                    value: text,
                })
            })
            .transpose()?,
        review_request_reason: optional(15)?
            .map(|text| {
                text.parse().map_err(|_| Error::Corrupt {
                    what: ACTION,
                    value: text,
                })
            })
            .transpose()?,
        rows_status: c.parsed(16)?,
        rows_error: c.get(17)?,
        rows_extracted_at: c.get(18)?,
        rows_count: c.get(19)?,
    })
}

pub(super) const fn mutation_outcome(
    current: Option<i64>,
    updated: Option<i64>,
    expected_revision: i64,
) -> Result<i64, Error> {
    match (current, updated) {
        (None, _) => Err(Error::NotFound),
        (_, Some(updated)) => Ok(updated),
        (Some(current), None) if current != expected_revision => Err(Error::RevisionConflict),
        _ => Err(Error::InvalidState),
    }
}
