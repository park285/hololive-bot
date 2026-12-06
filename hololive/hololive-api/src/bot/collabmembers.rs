use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use hololive_shared::member;
use hololive_shared::postgres::{self, Pool, Querier, Statement};

use crate::officialidentity::Directory;

#[cfg(test)]
mod tests;

const OFFICIAL_COLLABO_TALENT_NAMES: Statement = Statement::asset(include_str!(
    "collabmembers/queries/official_collabo_talent_names.sql"
));

#[derive(Debug)]
pub enum Error {
    Query(postgres::Error),
    Members(member::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(_) => f.write_str("query official collab members"),
            Self::Members(_) => f.write_str("resolve collab members"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(source) => Some(source),
            Self::Members(source) => Some(source),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Video {
    pub id: String,
    pub host_channel_id: String,
}

#[derive(Clone, Debug)]
pub struct Reader {
    pool: Pool,
    directory: Arc<Directory>,
}

impl Reader {
    pub const fn new(pool: Pool, directory: Arc<Directory>) -> Self {
        Self { pool, directory }
    }

    pub async fn display_names(
        &self,
        videos: &[Video],
        deadline: Instant,
    ) -> Result<HashMap<String, Vec<String>>, Error> {
        let hosts: BTreeMap<&str, &str> = videos
            .iter()
            .map(|video| (video.id.trim(), video.host_channel_id.as_str()))
            .filter(|(id, _)| !id.is_empty())
            .collect();
        if hosts.is_empty() {
            return Ok(HashMap::new());
        }
        let official = self
            .official_names(hosts.keys().copied().collect(), deadline)
            .await?;
        if official.is_empty() {
            return Ok(HashMap::new());
        }
        let roster = self.directory.roster().await.map_err(Error::Members)?;
        Ok(official
            .into_iter()
            .filter_map(|(video_id, names)| {
                let host = hosts.get(video_id.as_str()).copied().unwrap_or_default();
                let labels = roster.collab_names(&names, host);
                (!labels.is_empty()).then_some((video_id, labels))
            })
            .collect())
    }

    async fn official_names(
        &self,
        video_ids: Vec<&str>,
        deadline: Instant,
    ) -> Result<Vec<(String, Vec<String>)>, Error> {
        let lease = self
            .pool
            .acquire_until(deadline)
            .await
            .map_err(Error::Query)?;
        let rows = lease
            .query(&OFFICIAL_COLLABO_TALENT_NAMES, &[&video_ids])
            .await
            .map_err(Error::Query)?;
        rows.iter()
            .map(|row| {
                let video_id: String = row.try_get(0)?;
                let names: Vec<String> = row.try_get(1)?;
                Ok((video_id, names))
            })
            .filter(|row| !matches!(row, Ok((_, names)) if names.is_empty()))
            .collect::<Result<_, _>>()
            .map_err(|source| Error::Query(postgres::Error::Db(source)))
    }
}
