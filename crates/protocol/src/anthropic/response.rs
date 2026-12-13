//! `POST /v1/messages` responses: the message object, usage, stream events
//! and errors.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::request::ContentBlock;
use crate::common::{Extra, Nullable};
use crate::open_enum;

/// Non-streaming response; also the `message` of `message_start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessagesResponse {
    pub id: String,
    /// Always `"message"`.
    #[serde(rename = "type", default = "type_message")]
    pub kind: String,
    #[serde(default = "role_assistant")]
    pub role: String,
    pub model: String,
    pub content: Vec<ContentBlock>,
    /// `null` in `message_start`, set on completion.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub stop_reason: Nullable<StopReason>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub stop_sequence: Nullable<String>,
    /// Details for `refusal` stops, kept opaque.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub stop_details: Nullable<Value>,
    pub usage: Usage,
    #[serde(flatten)]
    pub extra: Extra,
}

fn type_message() -> String {
    "message".to_owned()
}

fn role_assistant() -> String {
    "assistant".to_owned()
}

open_enum! {
    /// Why the model stopped.
    pub enum StopReason {
        EndTurn = "end_turn",
        MaxTokens = "max_tokens",
        StopSequence = "stop_sequence",
        ToolUse = "tool_use",
        /// A server tool loop was paused; resend to continue.
        PauseTurn = "pause_turn",
        Refusal = "refusal",
        ModelContextWindowExceeded = "model_context_window_exceeded",
    }
}

// ---------------------------------------------------------------------------
// Usage
// ---------------------------------------------------------------------------

/// Token usage of a message.
///
/// `input_tokens` excludes cached tokens: total prompt size is
/// `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`.
/// Cache writes are split by TTL in `cache_creation` because the 1-hour
/// tier is billed higher than the 5-minute tier.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub cache_creation_input_tokens: Nullable<u64>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub cache_read_input_tokens: Nullable<u64>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub cache_creation: Nullable<CacheCreation>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub output_tokens_details: Nullable<OutputTokensDetails>,
    /// Billable server-tool invocations (web search, web fetch).
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub server_tool_use: Nullable<ServerToolUsage>,
    /// Tier actually used; affects price.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub service_tier: Nullable<UsageServiceTier>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub speed: Nullable<super::request::Speed>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Cache-write tokens split by TTL.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheCreation {
    #[serde(default)]
    pub ephemeral_5m_input_tokens: u64,
    #[serde(default)]
    pub ephemeral_1h_input_tokens: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Breakdown of `output_tokens`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OutputTokensDetails {
    #[serde(default)]
    pub thinking_tokens: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Server-tool request counts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerToolUsage {
    #[serde(default)]
    pub web_search_requests: u64,
    #[serde(default)]
    pub web_fetch_requests: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `usage.service_tier`.
    pub enum UsageServiceTier {
        Standard = "standard",
        Priority = "priority",
        Batch = "batch",
    }
}

/// Usage in `message_delta`: cumulative totals for the whole message.
/// `input_tokens` and cache counters may be absent or `null`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeltaUsage {
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub input_tokens: Nullable<u64>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub cache_creation_input_tokens: Nullable<u64>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub cache_read_input_tokens: Nullable<u64>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub output_tokens_details: Nullable<OutputTokensDetails>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub server_tool_use: Nullable<ServerToolUsage>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

/// One `data:` payload of a streamed response, discriminated by `type`.
///
/// The SSE `event:` line repeats `type` and is handled by the SSE layer.
/// Unknown event types are kept as raw JSON; the SDK's own test recordings
/// include such events and clients are expected to ignore them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    MessageStart {
        /// Boxed: far larger than every other event, and events are
        /// allocated per SSE line on the streaming hot path.
        message: Box<MessagesResponse>,
        #[serde(flatten)]
        extra: Extra,
    },
    ContentBlockStart {
        index: u32,
        content_block: ContentBlock,
        #[serde(flatten)]
        extra: Extra,
    },
    ContentBlockDelta {
        index: u32,
        delta: BlockDelta,
        #[serde(flatten)]
        extra: Extra,
    },
    ContentBlockStop {
        index: u32,
        #[serde(flatten)]
        extra: Extra,
    },
    MessageDelta {
        delta: MessageDelta,
        /// Cumulative usage. Some recordings omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<DeltaUsage>,
        #[serde(flatten)]
        extra: Extra,
    },
    MessageStop {
        #[serde(flatten)]
        extra: Extra,
    },
    /// Keep-alive. Not in the OpenAPI spec but sent by the API.
    Ping {
        #[serde(flatten)]
        extra: Extra,
    },
    /// Error after the stream has started (e.g. `overloaded_error`). Not
    /// in the OpenAPI spec but sent by the API.
    Error {
        error: ErrorDetail,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

/// Top-level message changes in `message_delta`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageDelta {
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub stop_reason: Nullable<StopReason>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub stop_sequence: Nullable<String>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub stop_details: Nullable<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Incremental block content, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockDelta {
    TextDelta {
        text: String,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Fragment of a tool-use `input`; concatenate all fragments and parse
    /// at `content_block_stop`.
    InputJsonDelta {
        partial_json: String,
        #[serde(flatten)]
        extra: Extra,
    },
    ThinkingDelta {
        thinking: String,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Signature for the current thinking block, sent once before it stops.
    SignatureDelta {
        signature: String,
        #[serde(flatten)]
        extra: Extra,
    },
    CitationsDelta {
        citation: Value,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Error response body: `{"type":"error","error":{...},"request_id":...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorResponse {
    /// Always `"error"`.
    #[serde(rename = "type", default = "type_error")]
    pub kind: String,
    pub error: ErrorDetail,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub request_id: Nullable<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

fn type_error() -> String {
    "error".to_owned()
}

/// `error` object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    #[serde(rename = "type")]
    pub kind: ErrorType,
    pub message: String,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Error category; determines the HTTP status and retry behaviour.
    pub enum ErrorType {
        InvalidRequestError = "invalid_request_error",
        AuthenticationError = "authentication_error",
        BillingError = "billing_error",
        PermissionError = "permission_error",
        NotFoundError = "not_found_error",
        RateLimitError = "rate_limit_error",
        TimeoutError = "timeout_error",
        ApiError = "api_error",
        OverloadedError = "overloaded_error",
    }
}

/// `POST /v1/messages/count_tokens` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountTokensResponse {
    pub input_tokens: u64,
    #[serde(flatten)]
    pub extra: Extra,
}
