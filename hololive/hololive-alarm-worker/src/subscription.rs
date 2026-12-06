use std::fmt;
use std::time::{Duration, Instant};

use hololive_shared::contracts::alarm::subscription::{
    Entry, RoomName, RoomSubscription, Subscribe, Unsubscribe,
};
use hololive_shared::contracts::alarm::{AlarmKind, RoomNameError, normalize_room_name};
use hololive_shared::mekparkhost;
use hololive_shared::postgres::{self, FromSql, Lease, Pool, Querier, Row, Statement};

mod routes;
#[cfg(test)]
mod tests;

pub use routes::{Subscriptions, routes};

const SUBSCRIBE: Statement = Statement::asset(include_str!("subscription/queries/subscribe.sql"));
const UNSUBSCRIBE: Statement =
    Statement::asset(include_str!("subscription/queries/unsubscribe.sql"));
const CLEAR_ROOM: Statement = Statement::asset(include_str!("subscription/queries/clear_room.sql"));
const ROOM_VIEW: Statement = Statement::asset(include_str!("subscription/queries/room_view.sql"));
const ENTRIES: Statement = Statement::asset(include_str!("subscription/queries/entries.sql"));
const COUNT: Statement = Statement::asset(include_str!("subscription/queries/count.sql"));
const NAME_ROOM: Statement = Statement::asset(include_str!("subscription/queries/name_room.sql"));
const UNNAME_ROOM: Statement =
    Statement::asset(include_str!("subscription/queries/unname_room.sql"));
const LIVE_ROOMS: Statement = Statement::asset(include_str!("subscription/queries/live_rooms.sql"));

const STORE_DEADLINE: Duration = Duration::from_secs(10);
const ROOM_ID_CHARS: usize = 100;
const CHANNEL_ID_CHARS: usize = 64;
const USER_ID_CHARS: usize = 64;
const ROOM_NAME_CHARS: usize = 255;
const USER_NAME_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    RoomId,
    ChannelId,
    HostId,
    Kind(AlarmKind),
    UserId,
    RoomName,
    UserName,
    AdvanceMinutes,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RoomId => write!(f, "room_id must be 1 to {ROOM_ID_CHARS} characters"),
            Self::ChannelId => write!(f, "channel_id must be 1 to {CHANNEL_ID_CHARS} characters"),
            Self::HostId => f.write_str("host_id is not a subscription host of channel_id"),
            Self::Kind(kind) => write!(f, "alarm type {} cannot be subscribed", kind.label()),
            Self::UserId => write!(f, "user_id must be at most {USER_ID_CHARS} characters"),
            Self::RoomName => write!(f, "room_name must be at most {ROOM_NAME_CHARS} characters"),
            Self::UserName => write!(f, "user_name must be at most {USER_NAME_CHARS} characters"),
            Self::AdvanceMinutes => f.write_str("minutes must be 1 to 1440"),
        }
    }
}

impl std::error::Error for Invalid {}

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
    required(value, ROOM_ID_CHARS, Invalid::RoomId)
}

pub fn channel_id(value: &str) -> Result<String, Invalid> {
    required(value, CHANNEL_ID_CHARS, Invalid::ChannelId)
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
    Ok(kinds.into_iter().map(AlarmKind::label).collect())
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

#[derive(Debug)]
pub enum StoreError {
    Db(postgres::Error),
    Kind(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(error) => write!(f, "alarm subscriptions: {error}"),
            Self::Kind(label) => write!(f, "alarm subscriptions: unknown alarm type {label:?}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(error) => Some(error),
            Self::Kind(_) => None,
        }
    }
}

impl From<postgres::Error> for StoreError {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, StoreError> {
    row.try_get(index)
        .map_err(|error| StoreError::Db(postgres::Error::Db(error)))
}

fn parse_kinds(labels: Vec<String>) -> Result<Vec<AlarmKind>, StoreError> {
    labels
        .into_iter()
        .map(|label| AlarmKind::parse(&label).ok_or(StoreError::Kind(label)))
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
        let rows = self.lease().await?.query(&ENTRIES, &[]).await?;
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
