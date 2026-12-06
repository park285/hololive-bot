use std::fmt;
use std::sync::Arc;

use iris_client::{
    Client, Error, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN, ReplyAcceptedResponse,
    ReplyStatusSnapshot, SendOptions,
};

use crate::failure::render;
use crate::kakaoroom::{Catalog, RoomLister};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Text,
    RichText,
}

impl Route {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::RichText => "richtext",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "richtext" => Some(Self::RichText),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub route: Route,
    pub body: String,
}

impl Prepared {
    pub fn new(markdown: bool, plain: &str, rich_text: &str) -> Self {
        if markdown {
            Self {
                route: Route::RichText,
                body: rich_text.to_owned(),
            }
        } else {
            Self {
                route: Route::Text,
                body: kakaoformat::render(plain),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Failed,
    OutcomeUnknown,
    TransportAmbiguous,
}

#[derive(Debug)]
pub enum SendError {
    Iris(Error),
    NotQueued,
    NoRequestId,
}

impl SendError {
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::NotQueued | Self::NoRequestId => Outcome::OutcomeUnknown,
            Self::Iris(error)
                if error.http_error_code()
                    == Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN) =>
            {
                Outcome::OutcomeUnknown
            }
            Self::Iris(error) if !error.is_not_sent() && error.is_transport() => {
                Outcome::TransportAmbiguous
            }
            Self::Iris(_) => Outcome::Failed,
        }
    }

    pub fn reissuable(&self) -> bool {
        self.outcome() == Outcome::Failed
            && matches!(self, Self::Iris(error) if error.is_pre_handoff_client_request_id_conflict())
    }
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Iris(error) => write!(f, "iris send message: {}", render(error)),
            Self::NotQueued => f.write_str(
                "iris reply admission outcome unknown: admission response is not queued",
            ),
            Self::NoRequestId => f.write_str(
                "iris reply admission outcome unknown: admission response has no request id",
            ),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Iris(error) => Some(error),
            Self::NotQueued | Self::NoRequestId => None,
        }
    }
}

impl From<Error> for SendError {
    fn from(error: Error) -> Self {
        Self::Iris(error)
    }
}

pub fn admitted_request_id(accepted: &ReplyAcceptedResponse) -> Result<String, SendError> {
    if !accepted.success || !accepted.delivery.trim().eq_ignore_ascii_case("queued") {
        return Err(SendError::NotQueued);
    }
    match accepted.request_id.trim() {
        "" => Err(SendError::NoRequestId),
        request_id => Ok(request_id.to_owned()),
    }
}

pub struct Sender<L> {
    client: Client,
    markdown_rooms: Option<Arc<Catalog<L>>>,
}

impl<L: RoomLister> Sender<L> {
    pub const fn new(client: Client, markdown_rooms: Option<Arc<Catalog<L>>>) -> Self {
        Self {
            client,
            markdown_rooms,
        }
    }

    pub async fn prepare(&self, room_id: &str, plain: &str, rich_text: &str) -> Prepared {
        let markdown = match &self.markdown_rooms {
            Some(rooms) => rooms.open_chat(room_id).await,
            None => false,
        };
        Prepared::new(markdown, plain, rich_text)
    }

    pub async fn send(
        &self,
        room_id: &str,
        prepared: &Prepared,
        client_request_id: &str,
    ) -> Result<String, SendError> {
        let options = SendOptions {
            client_request_id: Some(client_request_id.to_owned()),
            ..SendOptions::default()
        };
        let body = prepared.body.as_str();
        let accepted = match prepared.route {
            Route::Text => self.client.send_message(room_id, body, &options).await?,
            Route::RichText => self.client.send_rich_text(room_id, body, &options).await?,
        };
        admitted_request_id(&accepted)
    }

    pub async fn reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, Error> {
        self.client.get_reply_status(request_id).await
    }
}
