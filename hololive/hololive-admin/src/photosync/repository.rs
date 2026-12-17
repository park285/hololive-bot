use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Lease, Pool, Querier, Statement};
use time::OffsetDateTime;

use super::Error;

const NEEDING_SYNC: Statement =
    Statement::asset(include_str!("queries/members_needing_photo_sync.sql"));
const UPDATE_PHOTO: Statement = Statement::asset(include_str!("queries/update_photo.sql"));
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Repository {
    pool: Pool,
}

const fn db(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { action, source }
}

impl Repository {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + TIMEOUT)
            .await
            .map_err(db("acquire photo sync connection"))
    }

    pub async fn needing_sync(&self, stale_before: OffsetDateTime) -> Result<Vec<String>, Error> {
        let action = "get members needing photo sync";
        let rows = self
            .lease()
            .await?
            .query(&NEEDING_SYNC, &[&stale_before])
            .await
            .map_err(db(action))?;
        rows.iter()
            .map(|row| {
                row.try_get(0).map_err(|source| {
                    db("scan channel id needing photo sync")(postgres::Error::Db(source))
                })
            })
            .collect()
    }

    pub async fn update_photo(
        &self,
        channel_id: &str,
        photo_url: &str,
        at: OffsetDateTime,
    ) -> Result<(), Error> {
        self.lease()
            .await?
            .execute(&UPDATE_PHOTO, &[&channel_id, &photo_url, &at])
            .await
            .map(drop)
            .map_err(db("update photo"))
    }
}
