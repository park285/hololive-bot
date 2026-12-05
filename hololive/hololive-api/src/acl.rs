use std::collections::BTreeSet;
use std::fmt;
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Lease, Pool, Querier, Statement};
use tokio::sync::Mutex;

mod settings;
#[cfg(test)]
mod tests;

pub use settings::Settings;

const CREATE_ROOM: Statement = Statement::asset(include_str!("acl/queries/create_room.sql"));
const CREATE_SETTING: Statement = Statement::asset(include_str!("acl/queries/create_setting.sql"));
const DELETE_ROOM: Statement = Statement::asset(include_str!("acl/queries/delete_room.sql"));
const GET_SETTING: Statement = Statement::asset(include_str!("acl/queries/get_setting.sql"));
const LIST_ROOMS: Statement = Statement::asset(include_str!("acl/queries/list_rooms.sql"));
const UPSERT_SETTING: Statement = Statement::asset(include_str!("acl/queries/upsert_setting.sql"));

const KEY_ENABLED: &str = "enabled";
const KEY_MODE: &str = "mode";
const STORE_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Whitelist,
    Blacklist,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Whitelist => "whitelist",
            Self::Blacklist => "blacklist",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "whitelist" => Some(Self::Whitelist),
            "blacklist" => Some(Self::Blacklist),
            _ => None,
        }
    }

    fn stored(value: &str) -> Option<Self> {
        match value {
            "whitelist" => Some(Self::Whitelist),
            "blacklist" => Some(Self::Blacklist),
            _ => None,
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug)]
pub enum Error {
    InvalidRoom,
    ModeChanged,
    InvalidDefaultRooms {
        invalid: usize,
        total: usize,
    },
    InvalidStoredEnabled(String),
    InvalidStoredMode(String),
    InvalidStoredRoom {
        list_type: String,
    },
    Db {
        action: &'static str,
        source: postgres::Error,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRoom => f.write_str("ACL room must be a canonical signed 64-bit chat ID"),
            Self::ModeChanged => {
                f.write_str("ACL mode differs from the mode the room change expected")
            }
            Self::InvalidDefaultRooms { invalid, total } => write!(
                f,
                "{invalid} of {total} default rooms: ACL room must be a canonical signed 64-bit chat ID"
            ),
            Self::InvalidStoredEnabled(value) => {
                write!(f, "invalid ACL enabled setting: {value:?}")
            }
            Self::InvalidStoredMode(value) => write!(f, "invalid ACL mode setting: {value:?}"),
            Self::InvalidStoredRoom { list_type } => {
                write!(f, "invalid stored ACL room (list_type {list_type:?})")
            }
            Self::Db { action, .. } => f.write_str(action),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db { source, .. } => Some(source),
            _ => None,
        }
    }
}

const fn db(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { action, source }
}

pub fn is_chat_id(room: &str) -> bool {
    room.parse::<i64>().is_ok_and(|id| id.to_string() == room)
}

fn normalized_rooms(rooms: &[String]) -> BTreeSet<String> {
    rooms
        .iter()
        .map(|room| room.trim())
        .filter(|room| !room.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub enabled: bool,
    pub mode: Mode,
    pub rooms: Vec<String>,
}

#[derive(Debug)]
struct State {
    enabled: bool,
    mode: Mode,
    whitelist: BTreeSet<String>,
    blacklist: BTreeSet<String>,
}

impl State {
    const fn rooms(&self, mode: Mode) -> &BTreeSet<String> {
        match mode {
            Mode::Whitelist => &self.whitelist,
            Mode::Blacklist => &self.blacklist,
        }
    }

    const fn rooms_mut(&mut self, mode: Mode) -> &mut BTreeSet<String> {
        match mode {
            Mode::Whitelist => &mut self.whitelist,
            Mode::Blacklist => &mut self.blacklist,
        }
    }

    fn allows(&self, chat_id: &str) -> bool {
        if !self.enabled {
            return true;
        }
        let listed = !chat_id.is_empty() && self.rooms(self.mode).contains(chat_id);
        match self.mode {
            Mode::Whitelist => listed,
            Mode::Blacklist => !listed,
        }
    }
}

#[derive(Debug)]
pub struct Acl {
    pool: Pool,
    mutation: Mutex<()>,
    state: RwLock<State>,
}

impl Acl {
    pub async fn load(pool: Pool, defaults: &Settings) -> Result<Self, Error> {
        let rooms = normalized_rooms(&defaults.rooms);
        let invalid = rooms.iter().filter(|room| !is_chat_id(room)).count();
        if invalid > 0 {
            return Err(Error::InvalidDefaultRooms {
                invalid,
                total: rooms.len(),
            });
        }
        let lease = lease(&pool).await?;
        let state = initial_state(&lease, defaults, &rooms).await?;
        drop(lease);
        tracing::info!(
            enabled = state.enabled,
            mode = state.mode.as_str(),
            whitelist_rooms = state.whitelist.len(),
            blacklist_rooms = state.blacklist.len(),
            "ACL service initialized"
        );
        Ok(Self {
            pool,
            mutation: Mutex::new(()),
            state: RwLock::new(state),
        })
    }

    pub fn is_room_allowed(&self, chat_id: &str) -> bool {
        self.read().allows(chat_id.trim())
    }

    pub fn status(&self) -> Status {
        let state = self.read();
        Status {
            enabled: state.enabled,
            mode: state.mode,
            rooms: state.rooms(state.mode).iter().cloned().collect(),
        }
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<(), Error> {
        let _serial = self.mutation.lock().await;
        if self.read().enabled == enabled {
            return Ok(());
        }
        let value = if enabled { "true" } else { "false" };
        lease(&self.pool)
            .await?
            .execute(&UPSERT_SETTING, &[&KEY_ENABLED, &value])
            .await
            .map_err(db("save ACL enabled setting"))?;
        self.write().enabled = enabled;
        tracing::info!(enabled, "ACL enabled status updated");
        Ok(())
    }

    pub async fn set_mode(&self, mode: Mode) -> Result<(), Error> {
        let _serial = self.mutation.lock().await;
        if self.read().mode == mode {
            return Ok(());
        }
        lease(&self.pool)
            .await?
            .execute(&UPSERT_SETTING, &[&KEY_MODE, &mode.as_str()])
            .await
            .map_err(db("save ACL mode setting"))?;
        self.write().mode = mode;
        tracing::info!(mode = mode.as_str(), "ACL mode updated");
        Ok(())
    }

    pub async fn add_room(&self, expected: Mode, room: &str) -> Result<bool, Error> {
        let _serial = self.mutation.lock().await;
        let room = room.trim();
        if !is_chat_id(room) {
            return Err(Error::InvalidRoom);
        }
        let mode = self.current(expected)?;
        if self.read().rooms(mode).contains(room) {
            return Ok(false);
        }
        let created = lease(&self.pool)
            .await?
            .execute(&CREATE_ROOM, &[&room, &mode.as_str()])
            .await
            .map_err(db("add room to database"))?
            == 1;
        self.write().rooms_mut(mode).insert(room.to_owned());
        if created {
            tracing::info!(room, list_type = mode.as_str(), "Room added to ACL list");
        }
        Ok(created)
    }

    pub async fn remove_room(&self, expected: Mode, room: &str) -> Result<bool, Error> {
        let _serial = self.mutation.lock().await;
        let room = room.trim();
        if !is_chat_id(room) {
            return Err(Error::InvalidRoom);
        }
        let mode = self.current(expected)?;
        let deleted = lease(&self.pool)
            .await?
            .execute(&DELETE_ROOM, &[&room, &mode.as_str()])
            .await
            .map_err(db("remove room from database"))?
            > 0;
        let in_memory = self.write().rooms_mut(mode).remove(room);
        if !in_memory && !deleted {
            return Ok(false);
        }
        tracing::info!(
            room,
            list_type = mode.as_str(),
            "Room removed from ACL list"
        );
        Ok(true)
    }

    fn current(&self, expected: Mode) -> Result<Mode, Error> {
        let mode = self.read().mode;
        if mode == expected {
            Ok(mode)
        } else {
            Err(Error::ModeChanged)
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn lease(pool: &Pool) -> Result<Lease, Error> {
    pool.acquire_until(Instant::now() + STORE_DEADLINE)
        .await
        .map_err(db("acquire ACL database connection"))
}

async fn initial_state(
    lease: &Lease,
    defaults: &Settings,
    rooms: &BTreeSet<String>,
) -> Result<State, Error> {
    let (enabled, first) = load_enabled(lease, defaults.enabled).await?;
    let mode = load_mode(lease, defaults.mode).await?;
    let mut state = State {
        enabled,
        mode,
        whitelist: BTreeSet::new(),
        blacklist: BTreeSet::new(),
    };
    let stored = stored_rooms(lease).await?;
    let empty = stored.is_empty();
    for (room, list) in stored {
        state.rooms_mut(list).insert(room);
    }
    if first && empty {
        for room in rooms {
            lease
                .execute(&CREATE_ROOM, &[room, &mode.as_str()])
                .await
                .map_err(db("initialize ACL room"))?;
            state.rooms_mut(mode).insert(room.clone());
        }
    }
    Ok(state)
}

async fn setting(lease: &Lease, key: &str) -> Result<Option<String>, Error> {
    let row = lease
        .query_opt(&GET_SETTING, &[&key])
        .await
        .map_err(db("load ACL setting"))?;
    row.map(|row| {
        row.try_get::<_, Option<String>>(0)
            .map(Option::unwrap_or_default)
            .map_err(|error| db("load ACL setting")(postgres::Error::Db(error)))
    })
    .transpose()
}

async fn load_enabled(lease: &Lease, default: bool) -> Result<(bool, bool), Error> {
    let Some(value) = setting(lease, KEY_ENABLED).await? else {
        let stored = if default { "true" } else { "false" };
        lease
            .execute(&CREATE_SETTING, &[&KEY_ENABLED, &stored])
            .await
            .map_err(db("initialize ACL enabled setting"))?;
        return Ok((default, true));
    };
    match value.trim().to_lowercase().as_str() {
        "true" => Ok((true, false)),
        "false" => Ok((false, false)),
        _ => Err(Error::InvalidStoredEnabled(value)),
    }
}

async fn load_mode(lease: &Lease, default: Mode) -> Result<Mode, Error> {
    let Some(value) = setting(lease, KEY_MODE).await? else {
        lease
            .execute(&CREATE_SETTING, &[&KEY_MODE, &default.as_str()])
            .await
            .map_err(db("initialize ACL mode setting"))?;
        return Ok(default);
    };
    Mode::parse(&value).ok_or(Error::InvalidStoredMode(value))
}

async fn stored_rooms(lease: &Lease) -> Result<Vec<(String, Mode)>, Error> {
    let rows = lease
        .query(&LIST_ROOMS, &[])
        .await
        .map_err(db("load ACL rooms"))?;
    rows.iter()
        .map(|row| {
            let room: String = row
                .try_get(0)
                .map_err(|error| db("load ACL rooms")(postgres::Error::Db(error)))?;
            let list_type: String = row
                .try_get(1)
                .map_err(|error| db("load ACL rooms")(postgres::Error::Db(error)))?;
            match Mode::stored(&list_type) {
                Some(mode) if is_chat_id(&room) => Ok((room, mode)),
                _ => Err(Error::InvalidStoredRoom { list_type }),
            }
        })
        .collect()
}
