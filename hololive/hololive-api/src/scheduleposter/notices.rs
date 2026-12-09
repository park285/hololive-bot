use std::time::Duration;

use hololive_shared::postgres::Querier;

use super::apply::post_url;
use super::pg::Columns;
use super::sql::{CLAIM_NOTICE, INSERT_NOTICE, NOTICE_CHANGE_POSTS, SETTLE_NOTICE};
use super::types::{Notice, NoticeKind, NoticeStatus, Settlement};
use super::{Error, Store, db};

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
        } = settlement;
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
