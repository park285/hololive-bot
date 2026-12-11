use kakaotalk_bot::model::limits::{MAX_OUTPUTS, SIMPLE_TEXT_MAX_CHARS};
use kakaotalk_bot::model::{KeyError, LimitError, SimpleText, TokenError};
use kakaotalk_bot::{
    ApiError, BotGroupKey, BotToken, Client, ClientBuildError, Component, NotSentError, Outputs,
    RejectionKind, SendReceipt, SkillResponse,
};

#[cfg(test)]
mod tests;

pub const ROOM_PREFIX: &str = "kakao:";
const DELIVERED_PREFIX: &str = "kakao-official:delivered:";
const ABSENT_PREFIX: &str = "kakao-official:absent:";
const TRUNCATED_MARKER: &str = "\n(이하 생략)";
const ZERO_WIDTH_SPACE: char = '\u{200b}';
const FOLD_MARKER: &str = "\u{200b}\u{200b}";
const SEE_MORE_VISIBLE_CHARS: usize = 500;

pub fn room_id(group_key: &str) -> String {
    format!("{ROOM_PREFIX}{group_key}")
}

pub fn is_room(room_id: &str) -> bool {
    room_id.starts_with(ROOM_PREFIX)
}

pub fn group_key(room_id: &str) -> Result<BotGroupKey, SendError> {
    let key = room_id
        .strip_prefix(ROOM_PREFIX)
        .ok_or(SendError::NotOfficialRoom)?;
    BotGroupKey::new(key).map_err(SendError::InvalidRoom)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receipt {
    Delivered,
    BotNotInRoom,
}

impl Receipt {
    pub fn request_id(self, client_request_id: &str) -> String {
        let prefix = match self {
            Self::Delivered => DELIVERED_PREFIX,
            Self::BotNotInRoom => ABSENT_PREFIX,
        };
        format!("{prefix}{client_request_id}")
    }

    pub fn parse(request_id: &str) -> Option<Self> {
        if request_id.starts_with(DELIVERED_PREFIX) {
            Some(Self::Delivered)
        } else if request_id.starts_with(ABSENT_PREFIX) {
            Some(Self::BotNotInRoom)
        } else {
            None
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("kakao official sender is not configured")]
    Unconfigured,
    #[error("room is not a kakao official room")]
    NotOfficialRoom,
    #[error("kakao official room has an invalid bot group key: {0}")]
    InvalidRoom(#[source] KeyError),
    #[error("build kakao official message: {0}")]
    Build(#[from] LimitError),
    #[error("kakao official card body is unreadable: {0}")]
    Card(#[source] serde_json::Error),
    #[error("kakao official send: {0}")]
    Api(#[from] ApiError),
    #[error("kakao official send delivered {} of {} messages", .0.sent, .0.total)]
    Incomplete(SendReceipt),
}

impl SendError {
    pub const fn outcome_unknown(&self) -> bool {
        matches!(self, Self::Api(ApiError::OutcomeUnknown(_)))
    }

    pub const fn not_sent(&self) -> bool {
        matches!(self, Self::Api(ApiError::NotSent(NotSentError::Connect(_))))
    }

    pub const fn rejection(&self) -> Option<RejectionKind> {
        match self {
            Self::Api(ApiError::Rejected(rejected)) => Some(rejected.kind),
            _ => None,
        }
    }

    pub const fn http_status(&self) -> Option<u16> {
        match self {
            Self::Api(ApiError::Rejected(rejected)) => Some(rejected.status.as_u16()),
            _ => None,
        }
    }

    pub const fn retryable(&self) -> bool {
        self.not_sent() || matches!(self.rejection(), Some(kind) if kind.is_transient())
    }

    pub const fn quota_exceeded(&self) -> bool {
        matches!(self.rejection(), Some(RejectionKind::QuotaExceeded))
    }

    pub const fn auth_failed(&self) -> bool {
        matches!(self, Self::Unconfigured)
            || matches!(
                self.rejection(),
                Some(RejectionKind::Unauthorized | RejectionKind::InvalidBot)
            )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("parse kakao bot token: {0}")]
    Token(#[from] TokenError),
    #[error("build kakao official client: {0}")]
    Client(#[from] ClientBuildError),
}

#[derive(Clone, Debug)]
pub struct Sender {
    client: Client,
}

impl Sender {
    pub fn connect(token: &str) -> Result<Option<Self>, ConnectError> {
        let token = token.trim();
        if token.is_empty() {
            return Ok(None);
        }
        let client = Client::new(BotToken::new(token)?)?;
        Ok(Some(Self::from_client(client)))
    }

    pub const fn from_client(client: Client) -> Self {
        Self { client }
    }

    pub async fn send(
        &self,
        room_id: &str,
        text: &str,
        client_request_id: &str,
    ) -> Result<String, SendError> {
        let key = group_key(room_id)?;
        self.deliver(&key, &text_response(text)?, client_request_id)
            .await
    }

    pub async fn send_card(
        &self,
        room_id: &str,
        body: &str,
        client_request_id: &str,
    ) -> Result<String, SendError> {
        let key = group_key(room_id)?;
        let response: SkillResponse = serde_json::from_str(body).map_err(SendError::Card)?;
        self.deliver(&key, &response, client_request_id).await
    }

    async fn deliver(
        &self,
        key: &BotGroupKey,
        response: &SkillResponse,
        client_request_id: &str,
    ) -> Result<String, SendError> {
        match self.client.send_message(key, response).await {
            Ok(receipt) if receipt.is_complete() && receipt.sent > 0 => {
                Ok(Receipt::Delivered.request_id(client_request_id))
            }
            Ok(receipt) => Err(SendError::Incomplete(receipt)),
            Err(ApiError::Rejected(rejected)) if rejected.kind == RejectionKind::BotNotInRoom => {
                Ok(Receipt::BotNotInRoom.request_id(client_request_id))
            }
            Err(error) => Err(error.into()),
        }
    }
}

pub fn text_response(text: &str) -> Result<SkillResponse, LimitError> {
    let mut out = Vec::new();
    push_text(&mut out, text);
    cap_outputs(&mut out);
    Ok(SkillResponse::new(Outputs::try_from_vec(out)?))
}

pub fn cap_outputs(out: &mut Vec<Component>) {
    if out.len() <= MAX_OUTPUTS {
        return;
    }
    out.truncate(MAX_OUTPUTS);
    if let Some(Component::SimpleText(last)) = out.last_mut() {
        last.text = with_marker(&last.text);
    }
}

pub fn push_text(out: &mut Vec<Component>, text: &str) {
    let Some((head, body)) = text.split_once(FOLD_MARKER) else {
        push_bubbles(out, without_zero_width(text).trim());
        return;
    };
    let head = without_zero_width(head);
    let body = without_zero_width(body);
    let (head, body) = (head.trim(), body.trim());
    let head_chars = head.chars().count();
    if head.is_empty() || body.is_empty() || head_chars >= SEE_MORE_VISIBLE_CHARS {
        push_bubbles(out, format!("{head}\n{body}").trim());
        return;
    }
    let padding = SEE_MORE_VISIBLE_CHARS - head_chars;
    let (shown, rest) = split_at_limit(body, SIMPLE_TEXT_MAX_CHARS - SEE_MORE_VISIBLE_CHARS - 1);
    let mut folded =
        String::with_capacity(head.len() + padding * ZERO_WIDTH_SPACE.len_utf8() + shown.len() + 1);
    folded.push_str(head);
    folded.extend(std::iter::repeat_n(ZERO_WIDTH_SPACE, padding));
    folded.push('\n');
    folded.push_str(shown.trim_end());
    out.push(Component::SimpleText(SimpleText::new(folded)));
    push_bubbles(out, rest.trim());
}

fn push_bubbles(out: &mut Vec<Component>, mut text: &str) {
    while !text.is_empty() && out.len() <= MAX_OUTPUTS {
        let (head, rest) = split_at_limit(text, SIMPLE_TEXT_MAX_CHARS);
        let head = head.trim_end();
        if !head.is_empty() {
            out.push(Component::SimpleText(SimpleText::new(head)));
        }
        text = rest.trim_start();
    }
}

fn without_zero_width(text: &str) -> String {
    text.chars().filter(|ch| *ch != ZERO_WIDTH_SPACE).collect()
}

fn split_at_limit(text: &str, limit: usize) -> (&str, &str) {
    let Some((end, _)) = text.char_indices().nth(limit) else {
        return (text, "");
    };
    let cut = text[..end]
        .rfind('\n')
        .filter(|index| *index > 0)
        .unwrap_or(end);
    text.split_at(cut)
}

fn with_marker(text: &str) -> String {
    let keep = SIMPLE_TEXT_MAX_CHARS - TRUNCATED_MARKER.chars().count();
    let end = text
        .char_indices()
        .nth(keep)
        .map_or(text.len(), |(index, _)| index);
    format!("{}{TRUNCATED_MARKER}", text[..end].trim_end())
}
