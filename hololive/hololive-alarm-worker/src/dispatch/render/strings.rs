use std::collections::HashMap;
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Pool, Querier, Row, Statement};

use super::Error;

const LOAD: Statement = Statement::asset(include_str!("queries/load_message_strings.sql"));
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);
const NAMESPACE: &str = "misc";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strings {
    pub vtuber_fallback: String,
    pub alarm_no_title: String,
    pub alarm_no_stream: String,
}

impl Strings {
    pub async fn load(pool: &Pool) -> Result<Self, Error> {
        let lease = pool
            .acquire_until(Instant::now() + LOAD_TIMEOUT)
            .await
            .map_err(Error::Query)?;
        let rows = lease.query(&LOAD, &[]).await.map_err(Error::Query)?;
        let mut misc = HashMap::new();
        for row in &rows {
            let (namespace, key, value) = entry(row)?;
            if namespace == NAMESPACE {
                misc.insert(key, value);
            }
        }
        Ok(Self {
            vtuber_fallback: take(&mut misc, "vtuber_fallback")?,
            alarm_no_title: take(&mut misc, "alarm_no_title")?,
            alarm_no_stream: take(&mut misc, "alarm_no_stream")?,
        })
    }
}

type Entry = (String, String, String);

fn entry(row: &Row) -> Result<Entry, Error> {
    let column = |index| {
        row.try_get::<_, String>(index)
            .map_err(|error| Error::Query(postgres::Error::Db(error)))
    };
    Ok((column(0)?, column(1)?, column(2)?))
}

fn take(misc: &mut HashMap<String, String>, key: &'static str) -> Result<String, Error> {
    misc.remove(key).ok_or(Error::MissingString(key))
}
