use std::collections::HashSet;

use llm::gemini::DecodeError;
use llm::gemini::generate::{Chunk, UsageMetadata};
use llm::sse::{Decoder, LimitError, Limits};

use super::error::VertexError;

pub(super) const LIMITS: Limits = Limits {
    event_bytes: 16 << 20,
    stream_bytes: 64 << 20,
};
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
    pub cached: i32,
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

pub(super) struct Streamed {
    model: String,
    response: Response,
    feedback: bool,
    seen_tokens: HashSet<String>,
    hops: usize,
    hop_usage: Option<UsageMetadata>,
    spent: Usage,
}

impl Streamed {
    pub(crate) fn new(model: &str) -> Self {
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

    pub(crate) fn spent(&self) -> Usage {
        self.spent.clone()
    }

    pub(crate) fn close_hop(&mut self) {
        let Some(hop) = self.hop_usage.take() else {
            return;
        };
        let prompt = hop.prompt_token_count.unwrap_or_default();
        let cached = hop.cached_content_token_count.unwrap_or_default();
        let tool_use_prompt = hop.tool_use_prompt_token_count.unwrap_or_default();
        let candidates = hop.candidates_token_count.unwrap_or_default();
        let thoughts = hop.thoughts_token_count.unwrap_or_default();
        self.spent.model.clone_from(&self.model);
        self.spent.prompt = self.spent.prompt.saturating_add(prompt);
        self.spent.cached = self.spent.cached.saturating_add(cached);
        self.spent.tool_use_prompt = self.spent.tool_use_prompt.saturating_add(tool_use_prompt);
        self.spent.thoughts = self.spent.thoughts.saturating_add(thoughts);
        self.spent.output = self.spent.output.saturating_add(candidates);
        let total = self.response.usage.get_or_insert_default();
        total.prompt = total.prompt.saturating_add(prompt);
        total.cached = total.cached.saturating_add(cached);
        total.candidates = total.candidates.saturating_add(candidates);
        total.thoughts = total.thoughts.saturating_add(thoughts);
    }

    fn merge(&mut self, chunk: Chunk) {
        if let Some(usage) = chunk.usage_metadata {
            match &mut self.hop_usage {
                Some(current) => current.merge_counts(&usage),
                None => self.hop_usage = Some(usage),
            }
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
                .flatten()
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

    pub(crate) fn continuation(&mut self) -> Option<String> {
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

    pub(crate) fn finish(mut self) -> Result<Response, VertexError> {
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

const fn over_limit(error: LimitError) -> VertexError {
    match error {
        LimitError::Event(_) => VertexError::InvalidChunk,
        LimitError::Stream(_) => VertexError::TooLarge,
    }
}

fn undecodable(error: DecodeError) -> VertexError {
    match error {
        DecodeError::Api(error) => VertexError::Api(error),
        DecodeError::Syntax | DecodeError::Shape | DecodeError::Field => VertexError::InvalidChunk,
    }
}

pub(super) async fn read(
    mut response: reqwest::Response,
    streamed: &mut Streamed,
) -> Result<(), VertexError> {
    let mut decoder = Decoder::new(LIMITS);
    let mut open = true;
    while open {
        if let Some(chunk) = response.chunk().await.map_err(VertexError::from_reqwest)? {
            decoder.feed(&chunk).map_err(over_limit)?;
        } else {
            decoder.finish();
            open = false;
        }
        while let Some(event) = decoder.next_event().map_err(over_limit)? {
            if let Some(chunk) = Chunk::from_event(event).map_err(undecodable)? {
                streamed.merge(chunk);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub model: String,
    pub prompt: i32,
    pub cached: i32,
    pub tool_use_prompt: i32,
    pub thoughts: i32,
    pub output: i32,
}

impl Usage {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}
