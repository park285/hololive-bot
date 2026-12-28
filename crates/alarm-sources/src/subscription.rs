use std::sync::LazyLock;
use std::time::{Duration, Instant};

use hololive_db::postgres::{self, FromSql, Lease, Pool, Querier, Row, Statement, Template};
use hololive_model::contracts::alarm::subscription::{
    Entry, EntryCursor, EntryPage, EntryPageRequest, MAX_CHANNEL_ID_LENGTH, RoomName,
    RoomSubscription, Subscribe, Unsubscribe,
};
use hololive_model::contracts::alarm::{
    AlarmKind, MAX_ROOM_ID_LENGTH, RoomNameError, normalize_room_name,
};
use hololive_shared::mekparkhost;
use thiserror::Error;

mod routes;
#[cfg(test)]
mod tests;

pub use routes::{Subscriptions, routes};

const SUBSCRIBE: Statement = Statement::asset(include_str!("subscription/queries/subscribe.sql"));
const UNSUBSCRIBE: Statement =
    Statement::asset(include_str!("subscription/queries/unsubscribe.sql"));
const CLEAR_ROOM: Statement = Statement::asset(include_str!("subscription/queries/clear_room.sql"));
const ROOM_VIEW: Statement = Statement::asset(include_str!("subscription/queries/room_view.sql"));
const ENTRY_VIEW: Template = Template::asset(include_str!("subscription/queries/entries.sql"));
static ENTRIES: LazyLock<Statement> = LazyLock::new(|| {
    ENTRY_VIEW.fill(
        "/* fragment:room_pairs */",
        &Template::asset(include_str!("subscription/queries/room_pairs.sql")),
    )
});
static ENTRIES_AFTER: LazyLock<Statement> = LazyLock::new(|| {
    ENTRY_VIEW.fill(
        "/* fragment:room_pairs */",
        &Template::asset(include_str!("subscription/queries/room_pairs_after.sql")),
    )
});
const COUNT: Statement = Statement::asset(include_str!("subscription/queries/count.sql"));
const NAME_ROOM: Statement = Statement::asset(include_str!("subscription/queries/name_room.sql"));
const UNNAME_ROOM: Statement =
    Statement::asset(include_str!("subscription/queries/unname_room.sql"));
const LIVE_ROOMS: Statement = Statement::asset(include_str!("subscription/queries/live_rooms.sql"));

const STORE_DEADLINE: Duration = Duration::from_secs(10);
const USER_ID_CHARS: usize = 64;
const ROOM_NAME_CHARS: usize = 255;
const USER_NAME_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum Invalid {
    #[error("room_id must be 1 to {MAX_ROOM_ID_LENGTH} characters")]
    RoomId,
    #[error("channel_id must be 1 to {MAX_CHANNEL_ID_LENGTH} characters")]
    ChannelId,
    #[error("host_id is not a subscription host of channel_id")]
    HostId,
    #[error("alarm type {} cannot be subscribed", .0.into_str())]
    Kind(AlarmKind),
    #[error("user_id must be at most {USER_ID_CHARS} characters")]
    UserId,
    #[error("room_name must be at most {ROOM_NAME_CHARS} characters")]
    RoomName,
    #[error("user_name must be at most {USER_NAME_CHARS} characters")]
    UserName,
    #[error("minutes must be 1 to 1440")]
    AdvanceMinutes,
}

impl From<RoomNameError> for Invalid {
    fn from(error: RoomNameError) -> Self {
        match error {
            RoomNameError::RoomIdRequired | RoomNameError::RoomIdTooLong => Self::RoomId,
            RoomNameError::RoomNameTooLong => Self::RoomName,
        }
    }
}

fn bounded(value: &str, max: usize, invalid: Invalid) -> Result<String, Invalid> {
    let value = value.trim();
    if value.chars().count() > max {
        return Err(invalid);
    }
    Ok(value.to_owned())
}

fn required(value: &str, max: usize, invalid: Invalid) -> Result<String, Invalid> {
    let value = bounded(value, max, invalid)?;
    if value.is_empty() {
        return Err(invalid);
    }
    Ok(value)
}

pub fn room_id(value: &str) -> Result<String, Invalid> {
    required(value, MAX_ROOM_ID_LENGTH, Invalid::RoomId)
}

pub fn channel_id(value: &str) -> Result<String, Invalid> {
    required(value, MAX_CHANNEL_ID_LENGTH, Invalid::ChannelId)
}

fn kinds(requested: &[AlarmKind]) -> Result<Vec<&'static str>, Invalid> {
    if let Some(kind) = requested.iter().copied().find(|kind| !kind.subscribable()) {
        return Err(Invalid::Kind(kind));
    }
    let mut kinds = if requested.is_empty() {
        AlarmKind::SUBSCRIBABLE.to_vec()
    } else {
        requested.to_vec()
    };
    kinds.sort_unstable();
    kinds.dedup();
    Ok(kinds.into_iter().map(|value| value.into_str()).collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    room: String,
    channel: String,
    host: String,
}

impl Target {
    fn parse(room: &str, channel: &str, host: &str) -> Result<Self, Invalid> {
        let channel = channel_id(channel)?;
        let host = host.trim();
        if !host.is_empty() && mekparkhost::subscription_host(&channel, host).is_none() {
            return Err(Invalid::HostId);
        }
        Ok(Self {
            room: room_id(room)?,
            channel,
            host: host.to_owned(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    target: Target,
    kinds: Vec<&'static str>,
    user_id: String,
    room_name: String,
    user_name: String,
}

impl Subscription {
    pub fn parse(request: &Subscribe) -> Result<Self, Invalid> {
        Ok(Self {
            target: Target::parse(&request.room_id, &request.channel_id, &request.host_id)?,
            kinds: kinds(&request.alarm_types)?,
            user_id: bounded(&request.user_id, USER_ID_CHARS, Invalid::UserId)?,
            room_name: bounded(&request.room_name, ROOM_NAME_CHARS, Invalid::RoomName)?,
            user_name: bounded(&request.user_name, USER_NAME_CHARS, Invalid::UserName)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removal {
    target: Target,
    kinds: Vec<&'static str>,
}

impl Removal {
    pub fn parse(request: &Unsubscribe) -> Result<Self, Invalid> {
        Ok(Self {
            target: Target::parse(&request.room_id, &request.channel_id, &request.host_id)?,
            kinds: kinds(&request.alarm_types)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomLabel {
    room_id: String,
    name: String,
}

impl RoomLabel {
    pub fn parse(request: &RoomName) -> Result<Self, Invalid> {
        let (room_id, name) = normalize_room_name(&request.room_id, &request.room_name)?;
        Ok(Self {
            room_id: room_id.to_owned(),
            name: name.to_owned(),
        })
    }

    pub fn into_wire(self) -> RoomName {
        RoomName {
            room_id: self.room_id,
            room_name: self.name,
        }
    }
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("alarm subscriptions: {0}")]
    Db(#[from] postgres::Error),
    #[error("alarm subscriptions: unknown alarm type {0:?}")]
    Kind(String),
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, StoreError> {
    row.try_get(index)
        .map_err(|error| StoreError::Db(postgres::Error::Db(error)))
}

fn parse_kinds(labels: Vec<String>) -> Result<Vec<AlarmKind>, StoreError> {
    labels
        .into_iter()
        .map(|label| label.parse().map_err(|_| StoreError::Kind(label)))
        .collect()
}

#[derive(Clone, Debug)]
pub struct Store {
    pool: Pool,
    deadline: Duration,
}

impl Store {
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            deadline: STORE_DEADLINE,
        }
    }

    async fn lease(&self) -> Result<Lease, StoreError> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + self.deadline)
            .await?)
    }

    pub async fn subscribe(&self, subscription: &Subscription) -> Result<bool, StoreError> {
        let target = &subscription.target;
        let row = self
            .lease()
            .await?
            .query_one(
                &SUBSCRIBE,
                &[
                    &target.room,
                    &subscription.user_id,
                    &target.channel,
                    &subscription.room_name,
                    &subscription.user_name,
                    &subscription.kinds,
                    &target.host,
                ],
            )
            .await?;
        column(&row, 0)
    }

    pub async fn unsubscribe(&self, removal: &Removal) -> Result<bool, StoreError> {
        let target = &removal.target;
        let row = self
            .lease()
            .await?
            .query_one(
                &UNSUBSCRIBE,
                &[&target.room, &target.channel, &target.host, &removal.kinds],
            )
            .await?;
        column(&row, 0)
    }

    pub async fn clear_room(&self, room_id: &str) -> Result<u64, StoreError> {
        Ok(self
            .lease()
            .await?
            .execute(&CLEAR_ROOM, &[&room_id])
            .await?)
    }

    pub async fn room_view(&self, room_id: &str) -> Result<Vec<RoomSubscription>, StoreError> {
        let rows = self.lease().await?.query(&ROOM_VIEW, &[&room_id]).await?;
        rows.iter()
            .map(|row| {
                let channel_id: String = column(row, 0)?;
                let host_id: String = column(row, 1)?;
                let member_name = mekparkhost::subscription_host(&channel_id, &host_id)
                    .map_or_else(|| column(row, 3), |host| Ok(host.display_name))?;
                Ok(RoomSubscription {
                    alarm_types: parse_kinds(column(row, 2)?)?,
                    channel_id,
                    host_id,
                    member_name,
                })
            })
            .collect()
    }

    pub async fn entries(&self) -> Result<Vec<Entry>, StoreError> {
        self.entry_rows(None, None).await
    }

    async fn entry_rows(
        &self,
        limit: Option<i64>,
        after: Option<&EntryCursor>,
    ) -> Result<Vec<Entry>, StoreError> {
        let lease = self.lease().await?;
        let rows = match after {
            Some(key) => {
                lease
                    .query(&ENTRIES_AFTER, &[&limit, &key.room_id, &key.channel_id])
                    .await?
            }
            None => lease.query(&ENTRIES, &[&limit]).await?,
        };
        rows.iter()
            .map(|row| {
                Ok(Entry {
                    room_id: column(row, 0)?,
                    room_name: column(row, 1)?,
                    channel_id: column(row, 2)?,
                    member_name: column(row, 3)?,
                })
            })
            .collect()
    }

    async fn entry_page(&self, request: &EntryPageRequest) -> Result<EntryPage, StoreError> {
        let mut entries = self
            .entry_rows(Some(i64::from(request.limit) + 1), request.after.as_ref())
            .await?;
        let next = if entries.len() > usize::from(request.limit) {
            entries.pop();
            entries.last().map(|last| EntryCursor {
                room_id: last.room_id.clone(),
                channel_id: last.channel_id.clone(),
            })
        } else {
            None
        };
        Ok(EntryPage { entries, next })
    }

    pub async fn count(&self) -> Result<u64, StoreError> {
        let row = self.lease().await?.query_one(&COUNT, &[]).await?;
        let count: i64 = column(&row, 0)?;
        Ok(u64::try_from(count).expect("count(*) is never negative"))
    }

    pub async fn name_room(&self, label: &RoomLabel) -> Result<(), StoreError> {
        let lease = self.lease().await?;
        if label.name.is_empty() {
            lease.execute(&UNNAME_ROOM, &[&label.room_id]).await?;
        } else {
            lease
                .execute(&NAME_ROOM, &[&label.room_id, &label.name])
                .await?;
        }
        Ok(())
    }

    pub async fn live_rooms(&self, channel_id: &str) -> Result<Vec<String>, StoreError> {
        let rows = self
            .lease()
            .await?
            .query(&LIVE_ROOMS, &[&channel_id])
            .await?;
        rows.iter().map(|row| column(row, 0)).collect()
    }
}
