//! `POST /v1/responses` request body.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use super::item::InputItem;
use crate::common::{Extra, Nullable};
use crate::open_enum;
use crate::openai_chat::ReasoningEffort;

/// Responses API request.
///
/// Typed fields are the ones the gateway reads for routing, billing, rate
/// limiting, conversation state or format conversion. Everything else
/// (`include`, `prompt`, `background`, `context_management`, `truncation`,
/// …) stays in [`extra`].
///
/// [`extra`]: ResponsesRequest::extra
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponsesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Input>,
    /// System/developer message prepended to the input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<Value>,
    /// Upper bound on output tokens, including reasoning tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Number>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
    /// Output format and verbosity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextConfig>,

    /// Server-side conversation state: the upstream holds earlier turns.
    /// A gateway converting to a stateless upstream must store them itself
    /// or reject the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_response_id: Option<String>,
    /// Conversation object id or `{id}`; same caveat as
    /// `previous_response_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<Value>,
    /// Whether the upstream stores the response (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<ServiceTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<String>,
    /// End-user identifier for per-user rate limiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_identifier: Option<String>,
    /// Deprecated predecessor of `safety_identifier` / `prompt_cache_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,

    #[serde(flatten)]
    pub extra: Extra,
}

impl ResponsesRequest {
    /// Whether the client asked for a streamed response.
    pub fn is_stream(&self) -> bool {
        self.stream.unwrap_or(false)
    }

    /// Whether the request depends on conversation state held upstream.
    pub fn is_stateful(&self) -> bool {
        self.previous_response_id.is_some() || self.conversation.is_some()
    }
}

/// `input`: a plain user prompt or a list of items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Input {
    Text(String),
    Items(Vec<InputItem>),
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

/// Entry of `tools`, discriminated by `type`.
///
/// Function and custom tools are typed. Hosted tools (`web_search`,
/// `file_search`, `code_interpreter`, `mcp`, `computer`, `shell`, …) run
/// on OpenAI's side and are kept as raw JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Tool {
    Function(FunctionTool),
    Custom(CustomTool),
    #[serde(untagged)]
    Other(Value),
}

/// Function tool. Unlike Chat Completions the definition is flat (no
/// nested `function` object).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub description: Nullable<String>,
    /// JSON Schema, kept opaque.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub parameters: Nullable<Value>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub strict: Nullable<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Custom (free-form input) tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `text` or `grammar` format, kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `tool_choice`: a mode string or an object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolChoice {
    Mode(crate::openai_chat::ToolChoiceMode),
    Object(ToolChoiceObject),
    Other(Value),
}

/// Object form of `tool_choice`, discriminated by `type`. Forcing a hosted
/// tool (`{"type":"web_search_preview"}`, …) falls into `Other`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoiceObject {
    Function {
        name: String,
        #[serde(flatten)]
        extra: Extra,
    },
    Custom {
        name: String,
        #[serde(flatten)]
        extra: Extra,
    },
    AllowedTools {
        mode: String,
        /// Tool definitions, kept opaque.
        tools: Vec<Value>,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

// ---------------------------------------------------------------------------
// Reasoning and text output
// ---------------------------------------------------------------------------

/// `reasoning` object (shared by request and response).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reasoning {
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub effort: Nullable<ReasoningEffort>,
    /// Whether and how to return a reasoning summary.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub summary: Nullable<ReasoningSummary>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `service_tier`. Superset of the Chat Completions values: Responses
    /// also offers `ultrafast`.
    pub enum ServiceTier {
        Auto = "auto",
        Default = "default",
        Flex = "flex",
        Scale = "scale",
        Priority = "priority",
        Fast = "fast",
        Ultrafast = "ultrafast",
    }
}

open_enum! {
    /// `reasoning.summary`.
    pub enum ReasoningSummary {
        Auto = "auto",
        Concise = "concise",
        Detailed = "detailed",
    }
}

/// `text` object: output format and verbosity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TextConfig {
    /// `text`, `json_object` or `json_schema` (flat, unlike Chat), kept
    /// opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Value>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub verbosity: Nullable<Verbosity>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Output verbosity.
    pub enum Verbosity {
        Low = "low",
        Medium = "medium",
        High = "high",
    }
}
