use std::collections::HashSet;

use serde::Deserialize;
use serde_json::Value;

use super::Usage;
use super::error::{ApiError, VertexError};

pub(super) const MAX_EVENT_BYTES: usize = 16 << 20;
pub(super) const MAX_STREAM_BYTES: usize = 64 << 20;
const MAX_CONTINUATION_HOPS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinishReason {
    Unspecified,
    Stop,
    MaxTokens,
    Continuation,
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("empty finish reason")]
pub struct ParseFinishReasonError;

impl FinishReason {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Unspecified => "FINISH_REASON_UNSPECIFIED",
            Self::Stop => "STOP",
            Self::MaxTokens => "MAX_TOKENS",
            Self::Continuation => "CONTINUATION",
            Self::Other(other) => other,
        }
    }

    const fn complete(&self) -> bool {
        matches!(self, Self::Stop)
    }

    const fn terminal(&self) -> bool {
        !matches!(self, Self::Unspecified | Self::Continuation)
    }
}

impl std::str::FromStr for FinishReason {
    type Err = ParseFinishReasonError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "" => Err(ParseFinishReasonError),
            "FINISH_REASON_UNSPECIFIED" => Ok(Self::Unspecified),
            "STOP" => Ok(Self::Stop),
            "MAX_TOKENS" => Ok(Self::MaxTokens),
            "CONTINUATION" => Ok(Self::Continuation),
            other => Ok(Self::Other(other.to_owned())),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    pub texts: Option<Vec<String>>,
    pub finish_reason: Option<FinishReason>,
    continuation_token: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub prompt: i32,
    pub candidates: i32,
    pub thoughts: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub block_reason: Option<String>,
    pub candidate: Option<Candidate>,
    pub usage: Option<Tokens>,
}

impl Response {
    pub(crate) fn content(&self) -> Option<String> {
        self.candidate
            .as_ref()
            .and_then(|candidate| candidate.texts.as_ref())
            .map(|texts| texts.concat())
    }

    pub(crate) fn truncated(&self) -> bool {
        self.candidate
            .as_ref()
            .is_some_and(|candidate| candidate.finish_reason == Some(FinishReason::MaxTokens))
    }

    pub(crate) fn empty_reason(&self) -> String {
        let mut reasons = Vec::new();
        if let Some(reason) = self.block_reason.as_deref().filter(|r| !r.is_empty()) {
            reasons.push(format!("block reason {reason}"));
        }
        if let Some(reason) = self
            .candidate
            .as_ref()
            .and_then(|c| c.finish_reason.as_ref())
        {
            reasons.push(format!("finish reason {}", reason.as_str()));
        }
        if let Some(usage) = self.usage {
            reasons.push(format!(
                "thoughts {} tokens, output {} tokens",
                usage.thoughts, usage.candidates
            ));
        }
        if reasons.is_empty() {
            return "no reason given".to_owned();
        }
        reasons.join("; ")
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChunkPart {
    text: String,
    thought: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChunkContent {
    parts: Vec<ChunkPart>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChunkCandidate {
    content: Option<ChunkContent>,
    finish_reason: String,
    continuation_token: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChunkFeedback {
    block_reason: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChunkUsage {
    #[serde(rename = "promptTokenCount")]
    prompt: i32,
    #[serde(rename = "candidatesTokenCount")]
    candidates: i32,
    #[serde(rename = "thoughtsTokenCount")]
    thoughts: i32,
    #[serde(rename = "toolUsePromptTokenCount")]
    tool_use_prompt: i32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Chunk {
    candidates: Vec<Option<ChunkCandidate>>,
    prompt_feedback: Option<ChunkFeedback>,
    usage_metadata: Option<ChunkUsage>,
}

pub(super) struct Streamed {
    model: String,
    response: Response,
    feedback: bool,
    seen_tokens: HashSet<String>,
    hops: usize,
    hop_usage: Option<ChunkUsage>,
    spent: Usage,
}

impl Streamed {
    pub(super) fn new(model: &str) -> Self {
        Self {
            model: model.to_owned(),
            response: Response::default(),
            feedback: false,
            seen_tokens: HashSet::new(),
            hops: 0,
            hop_usage: None,
            spent: Usage::default(),
        }
    }

    pub(super) fn spent(&self) -> Usage {
        self.spent.clone()
    }

    pub(super) fn close_hop(&mut self) {
        let Some(hop) = self.hop_usage.take() else {
            return;
        };
        self.spent.model.clone_from(&self.model);
        self.spent.prompt += hop.prompt;
        self.spent.tool_use_prompt += hop.tool_use_prompt;
        self.spent.thoughts += hop.thoughts;
        self.spent.output += hop.candidates;
        let total = self.response.usage.get_or_insert_default();
        total.prompt += hop.prompt;
        total.candidates += hop.candidates;
        total.thoughts += hop.thoughts;
    }

    fn merge(&mut self, chunk: Chunk) {
        if let Some(usage) = chunk.usage_metadata {
            self.hop_usage = Some(usage);
        }
        if let Some(feedback) = chunk.prompt_feedback {
            self.feedback = true;
            self.response.block_reason = Some(feedback.block_reason);
        }
        let Some(Some(first)) = chunk.candidates.into_iter().next() else {
            return;
        };
        let merged = self.response.candidate.get_or_insert_default();
        if let Some(content) = first.content {
            let mut texts = content
                .parts
                .into_iter()
                .filter(|part| !part.thought && !part.text.is_empty())
                .map(|part| part.text)
                .peekable();
            if texts.peek().is_some() {
                merged.texts.get_or_insert_default().extend(texts);
            }
        }
        if !first.continuation_token.is_empty() {
            merged.continuation_token = Some(first.continuation_token);
        }
        if let Ok(reason) = first.finish_reason.parse() {
            merged.finish_reason = Some(reason);
        }
    }

    pub(super) fn continuation(&mut self) -> Option<String> {
        if self.feedback || self.hops >= MAX_CONTINUATION_HOPS {
            return None;
        }
        let candidate = self.response.candidate.as_mut()?;
        if candidate.finish_reason != Some(FinishReason::Continuation) {
            return None;
        }
        let token = candidate.continuation_token.clone()?;
        if !self.seen_tokens.insert(token.clone()) {
            return None;
        }
        self.hops += 1;
        candidate.finish_reason = None;
        candidate.continuation_token = None;
        Some(token)
    }

    pub(super) fn finish(mut self) -> Result<Response, VertexError> {
        match &mut self.response.candidate {
            None if !self.feedback => Err(VertexError::Incomplete),
            Some(candidate)
                if !candidate
                    .finish_reason
                    .as_ref()
                    .is_some_and(FinishReason::terminal) =>
            {
                Err(VertexError::Incomplete)
            }
            Some(candidate)
                if !candidate
                    .finish_reason
                    .as_ref()
                    .is_some_and(FinishReason::complete) =>
            {
                candidate.texts = None;
                Ok(self.response)
            }
            _ => Ok(self.response),
        }
    }
}

fn split_event(buffer: &[u8]) -> Option<(usize, usize)> {
    let lf = buffer
        .windows(2)
        .position(|w| w == b"\n\n")
        .map(|index| (index, index + 2));
    let crlf = buffer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|index| (index, index + 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn drop_cr(line: &[u8]) -> &[u8] {
    line.trim_suffix(b"\r")
}

fn handle_event(block: &[u8], streamed: &mut Streamed) -> Result<(), VertexError> {
    let mut data: Option<Vec<u8>> = None;
    for line in block.split(|&b| b == b'\n').map(drop_cr) {
        if line.is_empty() || line.starts_with(b":") {
            continue;
        }
        let (field, value) = line.split_once(|&byte| byte == b':').unwrap_or((line, &[]));
        let value = value.trim_prefix(b" ");
        match field {
            b"data" => {
                let data = data.get_or_insert_default();
                if !data.is_empty() {
                    data.push(b'\n');
                }
                data.extend_from_slice(value);
            }
            b"event" | b"id" | b"retry" => {}
            _ => {
                return Err(serde_json::from_slice::<ErrorEnvelope>(block)
                    .ok()
                    .and_then(|envelope| envelope.error)
                    .map_or(VertexError::InvalidChunk, VertexError::Api));
            }
        }
    }
    let Some(data) = data else {
        return Ok(());
    };
    let raw: Value = serde_json::from_slice(&data).map_err(|_| VertexError::InvalidChunk)?;
    if raw.get("error").is_some_and(|error| !error.is_null())
        && let Ok(ErrorEnvelope { error: Some(error) }) = serde_json::from_value(raw.clone())
    {
        return Err(VertexError::Api(error));
    }
    let chunk: Chunk = serde_json::from_value(raw).map_err(|_| VertexError::InvalidChunk)?;
    streamed.merge(chunk);
    Ok(())
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: Option<ApiError>,
}

pub(super) async fn read(
    mut response: reqwest::Response,
    streamed: &mut Streamed,
) -> Result<(), VertexError> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut received = 0_usize;
    loop {
        while let Some((end, next)) = split_event(&buffer) {
            handle_event(drop_cr(&buffer[..end]), streamed)?;
            buffer.drain(..next);
        }
        match response.chunk().await.map_err(VertexError::from_reqwest)? {
            Some(chunk) => {
                received = received.saturating_add(chunk.len());
                if received > MAX_STREAM_BYTES {
                    return Err(VertexError::TooLarge);
                }
                if buffer.len().saturating_add(chunk.len()) > MAX_EVENT_BYTES {
                    return Err(VertexError::InvalidChunk);
                }
                buffer.extend_from_slice(&chunk);
            }
            None => break,
        }
    }
    handle_event(drop_cr(&buffer), streamed)
}
