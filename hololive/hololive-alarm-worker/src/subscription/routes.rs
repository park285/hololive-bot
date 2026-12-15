use std::sync::Arc;

use hololive_shared::contracts::alarm::Envelope;
use hololive_shared::contracts::alarm::subscription::{
    ADVANCE_PATH, AdvanceMinutes, BODY_LIMIT, CLEAR_PATH, COUNT_PATH, ClearRoom, Cleared,
    ENTRIES_PATH, ENTRY_PAGE_PATH, Entry, EntryCount, EntryPage, EntryPageRequest, LiveRooms,
    ROOM_NAME_PATH, RoomName, RoomSubscription, SUBSCRIBE_PATH, Subscribe, Subscribed,
    TargetMinutes, UNSUBSCRIBE_PATH, Unsubscribe, Unsubscribed, live_rooms_target,
    room_view_target,
};
use hololive_shared::httpserver::{Extra, Handler, Payload, Reply, ReplyFuture, Route, json};
use http::request::Parts;
use http::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::watch;

use super::{Invalid, Removal, RoomLabel, Store, StoreError, Subscription, channel_id, room_id};
use hololive_shared::alarmtiming::Targets;

pub struct Subscriptions {
    store: Store,
    advance: watch::Sender<Targets>,
}

enum Call {
    Command(Command),
    Query(Query),
}

enum Command {
    Subscribe,
    Unsubscribe,
    Clear,
    Advance,
    NameRoom,
}

enum Query {
    Entries,
    EntryPage,
    Count,
    RoomView(String),
    LiveRooms(String),
}

impl Call {
    fn route(parts: &Parts) -> Option<Self> {
        let path = parts.uri.path();
        Query::route(&parts.method, path)
            .map(Self::Query)
            .or_else(|| Command::route(&parts.method, path).map(Self::Command))
    }
}

impl Command {
    fn route(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::POST, SUBSCRIBE_PATH) => Some(Self::Subscribe),
            (&Method::POST, UNSUBSCRIBE_PATH) => Some(Self::Unsubscribe),
            (&Method::POST, CLEAR_PATH) => Some(Self::Clear),
            (&Method::PUT, ADVANCE_PATH) => Some(Self::Advance),
            (&Method::PUT, ROOM_NAME_PATH) => Some(Self::NameRoom),
            _ => None,
        }
    }
}

impl Query {
    fn route(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::GET, ENTRIES_PATH) => Some(Self::Entries),
            (&Method::POST, ENTRY_PAGE_PATH) => Some(Self::EntryPage),
            (&Method::GET, COUNT_PATH) => Some(Self::Count),
            (&Method::GET, _) => room_view_target(path)
                .map(Self::RoomView)
                .or_else(|| live_rooms_target(path).map(Self::LiveRooms)),
            _ => None,
        }
    }
}

enum Failure {
    Malformed,
    Invalid(Invalid),
    Store(StoreError),
}

impl From<Invalid> for Failure {
    fn from(invalid: Invalid) -> Self {
        Self::Invalid(invalid)
    }
}

impl From<StoreError> for Failure {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl Subscriptions {
    pub const fn new(store: Store, advance: watch::Sender<Targets>) -> Self {
        Self { store, advance }
    }

    async fn subscribe(&self, payload: &Payload) -> Result<Subscribed, Failure> {
        let subscription = Subscription::parse(&decode::<Subscribe>(payload)?)?;
        let added = self.store.subscribe(&subscription).await?;
        Ok(Subscribed { added })
    }

    async fn unsubscribe(&self, payload: &Payload) -> Result<Unsubscribed, Failure> {
        let removal = Removal::parse(&decode::<Unsubscribe>(payload)?)?;
        let removed = self.store.unsubscribe(&removal).await?;
        Ok(Unsubscribed { removed })
    }

    async fn clear(&self, payload: &Payload) -> Result<Cleared, Failure> {
        let room = room_id(&decode::<ClearRoom>(payload)?.room_id)?;
        let deleted = self.store.clear_room(&room).await?;
        Ok(Cleared { deleted })
    }

    fn advance(&self, payload: &Payload) -> Result<TargetMinutes, Failure> {
        let AdvanceMinutes { minutes } = decode(payload)?;
        let targets = Targets::from_advance(minutes).ok_or(Invalid::AdvanceMinutes)?;
        let target_minutes = targets.as_slice().to_vec();
        self.advance.send_replace(targets);
        Ok(TargetMinutes { target_minutes })
    }

    async fn name_room(&self, payload: &Payload) -> Result<RoomName, Failure> {
        let label = RoomLabel::parse(&decode::<RoomName>(payload)?)?;
        self.store.name_room(&label).await?;
        Ok(label.into_wire())
    }

    async fn live_rooms(&self, channel: &str) -> Result<LiveRooms, Failure> {
        let room_ids = self.store.live_rooms(&channel_id(channel)?).await?;
        Ok(LiveRooms { room_ids })
    }

    async fn entries(&self) -> Result<Vec<Entry>, Failure> {
        Ok(self.store.entries().await?)
    }

    async fn entry_page(&self, payload: &Payload) -> Result<EntryPage, Failure> {
        let request = decode::<EntryPageRequest>(payload)?;
        if !request.valid() {
            return Err(Failure::Malformed);
        }
        Ok(self.store.entry_page(&request).await?)
    }

    async fn count(&self) -> Result<EntryCount, Failure> {
        let count = self.store.count().await?;
        Ok(EntryCount { count })
    }

    async fn room_view(&self, room: &str) -> Result<Vec<RoomSubscription>, Failure> {
        Ok(self.store.room_view(&room_id(room)?).await?)
    }

    async fn command(&self, command: Command, payload: &Payload) -> Reply {
        match command {
            Command::Subscribe => reply(self.subscribe(payload).await),
            Command::Unsubscribe => reply(self.unsubscribe(payload).await),
            Command::Clear => reply(self.clear(payload).await),
            Command::Advance => reply(self.advance(payload)),
            Command::NameRoom => reply(self.name_room(payload).await),
        }
    }

    async fn query(&self, query: Query, payload: &Payload) -> Reply {
        match query {
            Query::Entries => reply(self.entries().await),
            Query::EntryPage => reply(self.entry_page(payload).await),
            Query::Count => reply(self.count().await),
            Query::RoomView(room) => reply(self.room_view(&room).await),
            Query::LiveRooms(channel) => reply(self.live_rooms(&channel).await),
        }
    }

    async fn respond(&self, call: Call, payload: Payload) -> Reply {
        match call {
            Call::Command(command) => self.command(command, &payload).await,
            Call::Query(query) => self.query(query, &payload).await,
        }
    }
}

pub fn routes(subscriptions: Arc<Subscriptions>) -> Extra {
    Arc::new(move |parts: &Parts| -> Option<Route> {
        let call = Call::route(parts)?;
        Some(Route::new(handler(Arc::clone(&subscriptions), call)).with_body_limit(BODY_LIMIT))
    })
}

fn handler(subscriptions: Arc<Subscriptions>, call: Call) -> Handler {
    Box::new(move |payload| -> ReplyFuture {
        Box::pin(async move { subscriptions.respond(call, payload).await })
    })
}

fn decode<T: DeserializeOwned>(payload: &Payload) -> Result<T, Failure> {
    match payload {
        Payload::Read(body) => serde_json::from_slice(body).map_err(|_| Failure::Malformed),
        Payload::TooLarge => Err(Failure::Malformed),
        Payload::Failed => {
            tracing::warn!("alarm subscription request body read failed");
            Err(Failure::Malformed)
        }
    }
}

fn reply<T: Serialize>(result: Result<T, Failure>) -> Reply {
    match result {
        Ok(data) => json(StatusCode::OK, &Envelope::ok(data)),
        Err(Failure::Malformed) => json(
            StatusCode::BAD_REQUEST,
            &Envelope::failure("invalid_request", "malformed alarm request body"),
        ),
        Err(Failure::Invalid(invalid)) => json(
            StatusCode::BAD_REQUEST,
            &Envelope::failure("invalid_request", &invalid.to_string()),
        ),
        Err(Failure::Store(error)) => {
            tracing::warn!(%error, "alarm subscription store unavailable");
            json(
                StatusCode::SERVICE_UNAVAILABLE,
                &Envelope::failure("alarm_store_unavailable", "alarm subscriptions unavailable"),
            )
        }
    }
}
