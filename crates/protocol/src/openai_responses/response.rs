//! `POST /v1/responses` response object, usage, stream events and errors.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use super::item::{ContentPart, Item, SummaryText};
use super::request::{Reasoning, ServiceTier, TextConfig, Tool, ToolChoice};
use crate::common::{Extra, Nullable};
use crate::open_enum;

/// Response object: the non-streaming body, and the `response` carried by
/// `response.created` / `response.completed` / … stream events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: String,
    /// Always `"response"`.
    #[serde(default = "object_response")]
    pub object: String,
    /// Unix seconds. Kept as a JSON number so integer vs. float is
    /// preserved.
    #[serde(default = "zero")]
    pub created_at: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ResponseStatus>,
    pub model: String,
    #[serde(default)]
    pub output: Vec<Item>,
    /// `null` until the response finishes.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub usage: Nullable<Usage>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub error: Nullable<ResponseError>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub incomplete_details: Nullable<IncompleteDetails>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub previous_response_id: Nullable<String>,
    /// Tier actually used; affects price.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub service_tier: Nullable<ServiceTier>,

    // Echo of request parameters.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub instructions: Nullable<Value>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub max_output_tokens: Nullable<u32>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub temperature: Nullable<Number>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub top_p: Nullable<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub reasoning: Nullable<Reasoning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextConfig>,

    #[serde(flatten)]
    pub extra: Extra,
}

fn zero() -> Number {
    Number::from(0)
}

fn object_response() -> String {
    "response".to_owned()
}

open_enum! {
    /// Response lifecycle status.
    pub enum ResponseStatus {
        Queued = "queued",
        InProgress = "in_progress",
        Completed = "completed",
        Incomplete = "incomplete",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

/// Why a response is `incomplete`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncompleteDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<IncompleteReason>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `incomplete_details.reason`.
    pub enum IncompleteReason {
        MaxOutputTokens = "max_output_tokens",
        MaxMessages = "max_messages",
        ContentFilter = "content_filter",
        Steered = "steered",
        ReasoningDeadlineExceeded = "reasoning_deadline_exceeded",
    }
}

/// `error` of a failed response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseError {
    /// Error code (`server_error`, `rate_limit_exceeded`, …). Kept as a
    /// string: the list is long, grows often, and the gateway only forwards
    /// or logs it.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub code: Nullable<String>,
    pub message: String,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// Usage
// ---------------------------------------------------------------------------

/// Token usage. `input_tokens` includes cached tokens (unlike Anthropic).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens_details: Option<InputTokensDetails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens_details: Option<OutputTokensDetails>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Breakdown of `input_tokens`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InputTokensDetails {
    /// Served from the prompt cache (discounted).
    #[serde(default)]
    pub cached_tokens: u64,
    /// Written to the prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Cache writes split by TTL; billed differently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens_details: Option<CacheWriteTokensDetails>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Cache writes split by TTL.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheWriteTokensDetails {
    #[serde(default)]
    pub ttl_30m_tokens: u64,
    #[serde(default)]
    pub ttl_12h_tokens: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Breakdown of `output_tokens`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OutputTokensDetails {
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

/// One `data:` payload of a streamed response, discriminated by `type`.
///
/// The events needed to rebuild text, refusals, reasoning, function and
/// custom tool calls, and the final usage are typed. Hosted-tool progress
/// events (`response.web_search_call.searching`, `response.mcp_call.*`,
/// `response.image_generation_call.partial_image`, audio, …) and future
/// events are kept as raw JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum StreamEvent {
    // ----- lifecycle: carry the whole response object -----
    #[serde(rename = "response.created")]
    Created(ResponseEvent),
    #[serde(rename = "response.queued")]
    Queued(ResponseEvent),
    #[serde(rename = "response.in_progress")]
    InProgress(ResponseEvent),
    /// Final event on success; `response.usage` is set.
    #[serde(rename = "response.completed")]
    Completed(ResponseEvent),
    #[serde(rename = "response.incomplete")]
    Incomplete(ResponseEvent),
    #[serde(rename = "response.failed")]
    Failed(ResponseEvent),

    // ----- output items -----
    #[serde(rename = "response.output_item.added")]
    OutputItemAdded(OutputItemEvent),
    #[serde(rename = "response.output_item.done")]
    OutputItemDone(OutputItemEvent),
    #[serde(rename = "response.content_part.added")]
    ContentPartAdded(ContentPartEvent),
    #[serde(rename = "response.content_part.done")]
    ContentPartDone(ContentPartEvent),

    // ----- text and refusal -----
    #[serde(rename = "response.output_text.delta")]
    OutputTextDelta(DeltaEvent),
    #[serde(rename = "response.output_text.done")]
    OutputTextDone(TextDoneEvent),
    #[serde(rename = "response.output_text.annotation.added")]
    OutputTextAnnotationAdded(AnnotationEvent),
    #[serde(rename = "response.refusal.delta")]
    RefusalDelta(DeltaEvent),
    #[serde(rename = "response.refusal.done")]
    RefusalDone(RefusalDoneEvent),

    // ----- reasoning -----
    #[serde(rename = "response.reasoning_summary_part.added")]
    ReasoningSummaryPartAdded(SummaryPartEvent),
    #[serde(rename = "response.reasoning_summary_part.done")]
    ReasoningSummaryPartDone(SummaryPartEvent),
    #[serde(rename = "response.reasoning_summary_text.delta")]
    ReasoningSummaryTextDelta(SummaryDeltaEvent),
    #[serde(rename = "response.reasoning_summary_text.done")]
    ReasoningSummaryTextDone(SummaryTextDoneEvent),
    #[serde(rename = "response.reasoning_text.delta")]
    ReasoningTextDelta(DeltaEvent),
    #[serde(rename = "response.reasoning_text.done")]
    ReasoningTextDone(TextDoneEvent),

    // ----- tool calls -----
    #[serde(rename = "response.function_call_arguments.delta")]
    FunctionCallArgumentsDelta(ItemDeltaEvent),
    #[serde(rename = "response.function_call_arguments.done")]
    FunctionCallArgumentsDone(ArgumentsDoneEvent),
    #[serde(rename = "response.custom_tool_call_input.delta")]
    CustomToolCallInputDelta(ItemDeltaEvent),
    #[serde(rename = "response.custom_tool_call_input.done")]
    CustomToolCallInputDone(InputDoneEvent),

    /// Error after the stream has started.
    #[serde(rename = "error")]
    Error(ErrorEvent),

    #[serde(untagged)]
    Other(Value),
}

/// Lifecycle event carrying the response snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseEvent {
    /// Boxed: much larger than every other event payload.
    pub response: Box<Response>,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.output_item.added` / `.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputItemEvent {
    pub output_index: u32,
    pub item: Item,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.content_part.added` / `.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentPartEvent {
    pub item_id: String,
    pub output_index: u32,
    pub content_index: u32,
    pub part: ContentPart,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Incremental text of a content part: output text, refusal, reasoning
/// text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaEvent {
    pub item_id: String,
    pub output_index: u32,
    pub content_index: u32,
    pub delta: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Incremental input of a tool-call item: function arguments or custom
/// tool input. Addressed by item, not by content part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDeltaEvent {
    pub item_id: String,
    pub output_index: u32,
    pub delta: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.output_text.done` / `response.reasoning_text.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextDoneEvent {
    pub item_id: String,
    pub output_index: u32,
    pub content_index: u32,
    pub text: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.refusal.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefusalDoneEvent {
    pub item_id: String,
    pub output_index: u32,
    pub content_index: u32,
    pub refusal: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.output_text.annotation.added`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationEvent {
    pub item_id: String,
    pub output_index: u32,
    pub content_index: u32,
    pub annotation_index: u32,
    /// Citation object, kept opaque.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub annotation: Nullable<Value>,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.reasoning_summary_part.added` / `.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummaryPartEvent {
    pub item_id: String,
    pub output_index: u32,
    pub summary_index: u32,
    pub part: SummaryText,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.reasoning_summary_text.delta`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummaryDeltaEvent {
    pub item_id: String,
    pub output_index: u32,
    pub summary_index: u32,
    pub delta: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.reasoning_summary_text.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummaryTextDoneEvent {
    pub item_id: String,
    pub output_index: u32,
    pub summary_index: u32,
    pub text: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.function_call_arguments.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArgumentsDoneEvent {
    pub item_id: String,
    pub output_index: u32,
    pub arguments: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `response.custom_tool_call_input.done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputDoneEvent {
    pub item_id: String,
    pub output_index: u32,
    pub input: String,
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `error` stream event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorEvent {
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub code: Nullable<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub param: Nullable<String>,
    #[serde(default)]
    pub sequence_number: u64,
    #[serde(flatten)]
    pub extra: Extra,
}
