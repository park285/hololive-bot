use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

use crate::postgres::{self, Pool, Querier, Row, Statement};

#[cfg(test)]
mod tests;

const LOAD: Statement = Statement::asset(include_str!("messagestrings/queries/load.sql"));
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);

pub const NAMESPACE_ORG: &str = "org";
pub const NAMESPACE_ALARM_TYPE: &str = "alarmtype";
pub const NAMESPACE_MISC: &str = "misc";
pub const NAMESPACE_ERROR: &str = "error";
pub const NAMESPACE_NOTIFY: &str = "notify";
pub const NAMESPACE_CALENDAR: &str = "calendar";
pub const NAMESPACE_TIME_FMT: &str = "timefmt";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub namespace: &'static str,
    pub name: &'static str,
    pub args: usize,
}

impl Key {
    const fn new(namespace: &'static str, name: &'static str, args: usize) -> Self {
        Self {
            namespace,
            name,
            args,
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.namespace, self.name)
    }
}

pub const TIME_FMT_STREAM_TIME_DAYS: Key = Key::new(NAMESPACE_TIME_FMT, "stream_time_days", 2);
pub const TIME_FMT_STREAM_TIME_HOURS_MINUTES: Key =
    Key::new(NAMESPACE_TIME_FMT, "stream_time_hours_minutes", 3);
pub const TIME_FMT_STREAM_TIME_MINUTES: Key =
    Key::new(NAMESPACE_TIME_FMT, "stream_time_minutes", 2);

pub const MISC_VTUBER_FALLBACK: Key = Key::new(NAMESPACE_MISC, "vtuber_fallback", 0);
pub const MISC_TIME_UNKNOWN: Key = Key::new(NAMESPACE_MISC, "time_unknown", 0);
pub const MISC_ALARM_NO_TITLE: Key = Key::new(NAMESPACE_MISC, "alarm_no_title", 0);
pub const MISC_ALARM_NO_STREAM: Key = Key::new(NAMESPACE_MISC, "alarm_no_stream", 0);
pub const MISC_SCHEDULE_POSTER_NOT_FOUND: Key =
    Key::new(NAMESPACE_MISC, "schedule_poster_not_found", 0);

pub const CALENDAR_HEADER_MONTH: Key = Key::new(NAMESPACE_CALENDAR, "header_month", 2);
pub const CALENDAR_SUMMARY: Key = Key::new(NAMESPACE_CALENDAR, "summary", 3);
pub const CALENDAR_EMPTY: Key = Key::new(NAMESPACE_CALENDAR, "empty", 0);
pub const CALENDAR_DAY: Key = Key::new(NAMESPACE_CALENDAR, "day", 2);
pub const CALENDAR_BADGE_BIRTHDAY: Key = Key::new(NAMESPACE_CALENDAR, "badge_birthday", 0);
pub const CALENDAR_BADGE_ANNIVERSARY: Key = Key::new(NAMESPACE_CALENDAR, "badge_anniversary", 1);
pub const CALENDAR_UNKNOWN: Key = Key::new(NAMESPACE_CALENDAR, "unknown", 0);

pub const NOTIFY_GRADUATED_MEMBER_WARNING: Key =
    Key::new(NAMESPACE_NOTIFY, "graduated_member_warning", 0);

pub const ALARM_TYPE_ALL: Key = Key::new(NAMESPACE_ALARM_TYPE, "ALL", 0);

pub const TIME_FMT_KEYS: [Key; 3] = [
    TIME_FMT_STREAM_TIME_DAYS,
    TIME_FMT_STREAM_TIME_HOURS_MINUTES,
    TIME_FMT_STREAM_TIME_MINUTES,
];

pub const CALENDAR_KEYS: [Key; 7] = [
    CALENDAR_HEADER_MONTH,
    CALENDAR_SUMMARY,
    CALENDAR_EMPTY,
    CALENDAR_DAY,
    CALENDAR_BADGE_BIRTHDAY,
    CALENDAR_BADGE_ANNIVERSARY,
    CALENDAR_UNKNOWN,
];

pub const NOTIFY_KEYS: [Key; 1] = [NOTIFY_GRADUATED_MEMBER_WARNING];

#[derive(Clone, Copy, Debug, Default)]
pub struct Requirements<'a> {
    pub keys: &'a [Key],
    pub namespaces: &'a [&'a str],
}

pub const ALARM_WORKER_EGRESS: Requirements<'static> = Requirements {
    keys: &[
        MISC_VTUBER_FALLBACK,
        MISC_ALARM_NO_TITLE,
        MISC_ALARM_NO_STREAM,
    ],
    namespaces: &[],
};

#[derive(Debug)]
pub enum Error {
    Query(postgres::Error),
    Missing(Vec<String>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(_) => f.write_str("load message strings"),
            Self::Missing(missing) => write!(
                f,
                "message strings missing required entries: {}",
                missing.join(", ")
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(error) => Some(error),
            Self::Missing(_) => None,
        }
    }
}

pub type Entry = (String, String, String);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageStrings {
    namespaces: HashMap<String, HashMap<String, String>>,
}

impl MessageStrings {
    pub async fn load(pool: &Pool) -> Result<Self, Error> {
        let lease = pool
            .acquire_until(Instant::now() + LOAD_TIMEOUT)
            .await
            .map_err(Error::Query)?;
        let rows = lease.query(&LOAD, &[]).await.map_err(Error::Query)?;
        rows.iter()
            .map(entry)
            .collect::<Result<Vec<_>, _>>()
            .map(Self::from_entries)
    }

    pub fn from_entries(entries: impl IntoIterator<Item = Entry>) -> Self {
        let mut namespaces: HashMap<String, HashMap<String, String>> = HashMap::new();
        for (namespace, key, value) in entries {
            namespaces.entry(namespace).or_default().insert(key, value);
        }
        Self { namespaces }
    }

    pub fn validate(&self, requirements: &Requirements<'_>) -> Result<(), Error> {
        let keys = requirements
            .keys
            .iter()
            .filter(|key| self.value(key.namespace, key.name).trim().is_empty())
            .map(ToString::to_string);
        let namespaces = requirements
            .namespaces
            .iter()
            .filter(|namespace| self.namespace(namespace).is_none_or(HashMap::is_empty))
            .map(|namespace| format!("{namespace}/*"));
        let missing: Vec<String> = keys.chain(namespaces).collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(Error::Missing(missing))
        }
    }

    pub fn text(&self, key: Key) -> &str {
        self.value(key.namespace, key.name)
    }

    pub fn lookup(&self, namespace: &str, key: &str) -> Option<&str> {
        Some(self.value(namespace, key)).filter(|value| !value.is_empty())
    }

    pub fn namespace(&self, namespace: &str) -> Option<&HashMap<String, String>> {
        self.namespaces.get(namespace)
    }

    fn value(&self, namespace: &str, key: &str) -> &str {
        self.namespaces
            .get(namespace)
            .and_then(|values| values.get(key))
            .map_or("", String::as_str)
    }
}

fn entry(row: &Row) -> Result<Entry, Error> {
    let column = |index| {
        row.try_get::<_, String>(index)
            .map_err(|error| Error::Query(postgres::Error::Db(error)))
    };
    Ok((column(0)?, column(1)?, column(2)?))
}
