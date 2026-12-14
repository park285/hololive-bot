use std::time::Duration;

use hololive_shared::postgres::{Json, Querier};

use super::apply::post_url;
use super::pg::Columns;
use super::sql::{CLAIM_NOTICE, INSERT_NOTICE, NOTICE_CHANGE_POSTS, SETTLE_NOTICE};
use super::types::{Notice, NoticeKind, NoticeStatus, Settlement};
use super::{CardRequest, Error, NoticeCard, Store, begin, db, finish, read_only};

pub(super) async fn insert_notice(
    tx: &impl Querier,
    kind: NoticeKind,
    poster_id: i64,
    post_id: Option<i64>,
) -> Result<(), Error> {
    let action = match kind {
        NoticeKind::Published => "insert published notice",
        NoticeKind::Changed => "insert changed notice",
    };
    tx.execute(&INSERT_NOTICE, &[&kind.as_str(), &poster_id, &post_id])
        .await
        .map_err(db(action))?;
    Ok(())
}

impl Store {
    pub async fn notice_card(
        &self,
        notice: &Notice,
        request: &CardRequest,
    ) -> Result<Option<NoticeCard>, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = async {
            let row = tx
                .query_one(&NOTICE_CHANGE_POSTS, &[&notice.id, &notice.claimed_at])
                .await
                .map_err(db("list schedule poster notice change posts"))?;
            let mut changed_posts: Vec<i64> = Columns::new(&row, "load notice card").get(0)?;
            let card = super::rows::card_rows(
                &tx,
                &super::sql::NOTICE_ROWS,
                &[
                    &request.channel_id,
                    &request.on,
                    &request.member_id,
                    &hololive_render::schedulecard::Template::Classic.as_str(),
                    &notice.poster_id,
                ],
            )
            .await?;
            let Some(card) = card else {
                return Ok(None);
            };
            if changed_posts.iter().any(|&id| id >= super::WEEKLY_POST_MIN) {
                let past = super::posts::past_weekly_posts(&card.schedule, notice.claimed_at);
                changed_posts.retain(|id| !past.contains(id));
            }
            let revision = tx
                .query_one(
                    &super::sql::NOTICE_REVISIONS,
                    &[&notice.poster_id, &card.schedule.extracted_at],
                )
                .await
                .map_err(db("load notice content revisions"))?;
            Ok(Some(NoticeCard {
                card,
                changed_posts,
                revisions: Columns::new(&revision, "load notice content revisions").get(0)?,
            }))
        }
        .await;
        finish(tx, result).await
    }

    pub async fn claim_notice(&self, lease: Duration) -> Result<Option<Notice>, Error> {
        const ACTION: &str = "claim schedule poster notice";
        let row = self
            .lease()
            .await?
            .query_opt(&CLAIM_NOTICE, &[&lease.as_secs_f64()])
            .await
            .map_err(db(ACTION))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let c = Columns::new(&row, ACTION);
        let post_id: i64 = c.get(4)?;
        let post_head: String = c.get(8)?;
        let post_id = (post_id != 0).then_some(post_id);
        Ok(Some(Notice {
            id: c.get(0)?,
            kind: c.parsed(1)?,
            poster_id: c.get(2)?,
            channel_id: c.get(3)?,
            post_id,
            post_url: post_id.map(|id| post_url(id, &post_head)),
            created_at: c.get(5)?,
            claimed_at: c.get(6)?,
            lease_until: c.get(7)?,
        }))
    }

    pub async fn notice_change_posts(&self, notice: &Notice) -> Result<Vec<i64>, Error> {
        const ACTION: &str = "list schedule poster notice change posts";
        let row = self
            .lease()
            .await?
            .query_one(&NOTICE_CHANGE_POSTS, &[&notice.id, &notice.claimed_at])
            .await
            .map_err(db(ACTION))?;
        Columns::new(&row, ACTION).get(0)
    }

    pub async fn settle_notice(
        &self,
        notice: &Notice,
        settlement: Settlement,
    ) -> Result<(), Error> {
        let Settlement {
            status,
            rooms,
            absorb_siblings,
            rendered_extraction,
            rendered_posts,
            rendered_revisions,
        } = settlement;
        let revision_parameter = rendered_revisions.as_ref().map(Json);
        let sent_rooms = (status == NoticeStatus::Sent).then_some(rooms);
        let settled = self
            .lease()
            .await?
            .query_opt(
                &SETTLE_NOTICE,
                &[
                    &notice.id,
                    &status.as_str(),
                    &sent_rooms,
                    &notice.channel_id,
                    &notice.poster_id,
                    &notice.claimed_at,
                    &notice.lease_until,
                    &absorb_siblings,
                    &rendered_extraction,
                    &rendered_posts,
                    &revision_parameter,
                ],
            )
            .await
            .map_err(db("settle schedule poster notice"))?;
        if settled.is_none() {
            return Err(Error::LeaseLost);
        }
        Ok(())
    }
}
