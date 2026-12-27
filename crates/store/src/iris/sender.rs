use std::str::FromStr;
use std::sync::Arc;

use hololive_shared::failure::render;
use hololive_shared::kakaobot;
use iris_client::{
    Client, Error, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN, ReplyAcceptedResponse,
    ReplyStatusSnapshot, TextOptions,
};

use crate::kakaoroom::{Catalog, RoomLister};
use crate::kakaosender;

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown iris route")]
pub struct ParseRouteError;

impl FromStr for Route {
    type Err = ParseRouteError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "text" => Ok(Self::Text),
            "richtext" => Ok(Self::RichText),
            _ => Err(ParseRouteError),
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

#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("iris send message: {}", render(.0))]
    Iris(#[from] Error),
    #[error("iris reply admission outcome unknown: admission response is not queued")]
    NotQueued,
    #[error("iris reply admission outcome unknown: admission response has no request id")]
    NoRequestId,
    #[error(transparent)]
    Kakao(#[from] kakaosender::SendError),
}

impl SendError {
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::NotQueued | Self::NoRequestId => Outcome::OutcomeUnknown,
            Self::Kakao(error) if error.outcome_unknown() => Outcome::OutcomeUnknown,
            Self::Iris(error)
                if error.http_error_code()
                    == Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN) =>
            {
                Outcome::OutcomeUnknown
            }
            Self::Iris(error) if !error.is_not_sent() && error.is_transport() => {
                Outcome::TransportAmbiguous
            }
            Self::Iris(_) | Self::Kakao(_) => Outcome::Failed,
        }
    }

    pub fn reissuable(&self) -> bool {
        self.outcome() == Outcome::Failed
            && matches!(self, Self::Iris(error) if error.is_pre_handoff_client_request_id_conflict())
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
    kakao: Option<kakaosender::Sender>,
}

impl<L: RoomLister> Sender<L> {
    pub const fn new(client: Client, markdown_rooms: Option<Arc<Catalog<L>>>) -> Self {
        Self {
            client,
            markdown_rooms,
            kakao: None,
        }
    }

    #[must_use]
    pub fn with_kakao(mut self, kakao: Option<kakaosender::Sender>) -> Self {
        self.kakao = kakao;
        self
    }

    pub async fn prepare(&self, room_id: &str, plain: &str, rich_text: &str) -> Prepared {
        let markdown = match &self.markdown_rooms {
            Some(rooms) if !kakaobot::is_room(room_id) => rooms.open_chat(room_id).await,
            Some(_) | None => false,
        };
        Prepared::new(markdown, plain, rich_text)
    }

    pub async fn send(
        &self,
        room_id: &str,
        prepared: &Prepared,
        client_request_id: &str,
    ) -> Result<String, SendError> {
        if kakaobot::is_room(room_id) {
            return Ok(self
                .kakao()?
                .send(room_id, &prepared.body, client_request_id)
                .await?);
        }
        let options = TextOptions::new().with_client_request_id(client_request_id);
        let body = prepared.body.as_str();
        let accepted = match prepared.route {
            Route::Text => self.client.send_message(room_id, body, &options).await?,
            Route::RichText => self.client.send_rich_text(room_id, body, &options).await?,
        };
        admitted_request_id(&accepted)
    }

    pub async fn send_kakao_card(
        &self,
        room_id: &str,
        body: &str,
        client_request_id: &str,
    ) -> Result<String, SendError> {
        Ok(self
            .kakao()?
            .send_card(room_id, body, client_request_id)
            .await?)
    }

    fn kakao(&self) -> Result<&kakaosender::Sender, kakaosender::SendError> {
        self.kakao
            .as_ref()
            .ok_or(kakaosender::SendError::Unconfigured)
    }

    pub async fn reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, Error> {
        self.client.get_reply_status(request_id).await
    }
}
