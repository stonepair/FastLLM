//! `POST /v1/chat/completions` request body.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::common::{Extra, Nullable};
use crate::open_enum;

/// Chat Completions request.
///
/// Fields the gateway reads for routing, billing or format conversion are
/// typed. Everything else (`seed`, `logit_bias`, `prediction`, vendor
/// extensions such as `top_k` or `enable_thinking`, …) stays in [`extra`]
/// and is forwarded unchanged.
///
/// [`extra`]: ChatCompletionRequest::extra
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<StreamOptions>,

    /// Legacy output limit; still the only one many compatible upstreams accept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Output limit including reasoning tokens (o-series and newer models).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Stop>,
    /// Number of choices; billing multiplies output by this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<ServiceTier>,

    /// End-user identifier, used for per-user rate limiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,

    #[serde(flatten)]
    pub extra: Extra,
}

impl ChatCompletionRequest {
    /// Whether the client asked for a streamed response.
    pub fn is_stream(&self) -> bool {
        self.stream.unwrap_or(false)
    }

    /// Effective output token limit, preferring the newer field.
    pub fn output_token_limit(&self) -> Option<u32> {
        self.max_completion_tokens.or(self.max_tokens)
    }
}

/// `stream_options` object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamOptions {
    /// Ask the upstream to send a final chunk carrying `usage`. The gateway
    /// forces this on when relaying so it can bill streamed responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_usage: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `stop`: a single sequence or a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Stop {
    One(String),
    Many(Vec<String>),
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// One entry of `messages`, discriminated by `role`.
///
/// Unknown roles are kept as raw JSON in [`Message::Other`]. They pass
/// through same-format relays unchanged; converters to other formats must
/// reject or drop them explicitly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    System(SystemMessage),
    /// Replaces `system` for o1 and newer models.
    Developer(SystemMessage),
    User(UserMessage),
    Assistant(AssistantMessage),
    Tool(ToolMessage),
    /// Deprecated predecessor of `tool`.
    Function(FunctionMessage),
    #[serde(untagged)]
    Other(Value),
}

/// `system` and `developer` messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemMessage {
    pub content: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `user` message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub content: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `assistant` message (conversation history sent back by the client).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantMessage {
    /// `null` when the turn consists only of tool calls. Absent and `null`
    /// are kept distinct because some upstreams reject one or the other.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub content: Nullable<Content>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub refusal: Nullable<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub tool_calls: Nullable<Vec<ToolCall>>,
    /// Deprecated single function call.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub function_call: Nullable<FunctionCall>,
    /// Reasoning text from a previous turn. Not part of the OpenAI spec, but
    /// DeepSeek, Qwen, vLLM and others use it, and it is required to round-trip
    /// Anthropic thinking through Chat Completions.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub reasoning_content: Nullable<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `tool` message carrying a tool result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolMessage {
    pub content: Content,
    pub tool_call_id: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Deprecated `function` message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionMessage {
    #[serde(default)]
    pub content: Option<String>,
    pub name: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Message content: a plain string or an array of parts.
///
/// The original shape is preserved; converting a string to a one-element
/// array breaks some upstreams and changes prompt-cache keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Parts(Vec<ContentPart>),
}

impl Content {
    /// Concatenated text of all text parts, for token estimation.
    pub fn text(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
        }
    }
}

/// One element of an array `content`, discriminated by `type`.
///
/// Part types the gateway does not model, and known types whose payload does
/// not match, are kept as raw JSON in [`ContentPart::Other`] so new
/// modalities pass through unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
        #[serde(flatten)]
        extra: Extra,
    },
    ImageUrl {
        image_url: ImageUrl,
        #[serde(flatten)]
        extra: Extra,
    },
    InputAudio {
        input_audio: InputAudio,
        #[serde(flatten)]
        extra: Extra,
    },
    File {
        file: FileRef,
        #[serde(flatten)]
        extra: Extra,
    },
    Refusal {
        refusal: String,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

/// `image_url` part payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageUrl {
    /// HTTP(S) URL or `data:` URL.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<ImageDetail>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Image fidelity hint.
    pub enum ImageDetail {
        Auto = "auto",
        Low = "low",
        High = "high",
        /// Full resolution, no downscaling.
        Original = "original",
    }
}

/// `input_audio` part payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputAudio {
    /// Base64-encoded audio.
    pub data: String,
    pub format: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `file` part payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    /// Base64 `data:` URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

/// Entry of `tools`, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Tool {
    Function {
        function: FunctionDefinition,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Free-form input tool (text or grammar constrained).
    Custom {
        custom: CustomToolDefinition,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Any future tool type, kept as raw JSON.
    #[serde(untagged)]
    Other(Value),
}

/// Custom tool definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomToolDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Input format (`text` or `grammar`), kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Function tool definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema, kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `tool_choice`: a mode string or an object naming a specific tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolChoice {
    Mode(ToolChoiceMode),
    Object(ToolChoiceObject),
    /// Object form not known to this version, kept as raw JSON.
    Other(Value),
}

/// Object form of `tool_choice`, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoiceObject {
    /// Force a specific function tool.
    Function {
        function: NamedTool,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Force a specific custom tool.
    Custom {
        custom: NamedTool,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Restrict the model to a subset of `tools`.
    AllowedTools {
        /// `{mode, tools}`, kept opaque.
        allowed_tools: Value,
        #[serde(flatten)]
        extra: Extra,
    },
}

/// `{"name": ...}` inside a named `tool_choice`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedTool {
    pub name: String,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// String form of `tool_choice`.
    pub enum ToolChoiceMode {
        None = "none",
        Auto = "auto",
        Required = "required",
    }
}

/// Tool call emitted by the assistant, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCall {
    Function {
        id: String,
        function: FunctionCall,
        #[serde(flatten)]
        extra: Extra,
    },
    Custom {
        id: String,
        custom: CustomToolCall,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Any future call type, kept as raw JSON.
    #[serde(untagged)]
    Other(Value),
}

impl ToolCall {
    /// The call id, when the call type is known.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Function { id, .. } | Self::Custom { id, .. } => Some(id),
            Self::Other(_) => None,
        }
    }
}

/// Custom tool name and free-form input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomToolCall {
    pub name: String,
    pub input: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Function name and JSON-encoded arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON text exactly as produced by the model; may be invalid JSON.
    pub arguments: String,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// Output controls
// ---------------------------------------------------------------------------

/// `response_format`, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    Text {
        #[serde(flatten)]
        extra: Extra,
    },
    JsonObject {
        #[serde(flatten)]
        extra: Extra,
    },
    JsonSchema {
        json_schema: JsonSchemaFormat,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

/// `json_schema` payload of `response_format`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonSchemaFormat {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `reasoning_effort`.
    pub enum ReasoningEffort {
        None = "none",
        Minimal = "minimal",
        Low = "low",
        Medium = "medium",
        High = "high",
        Xhigh = "xhigh",
        Max = "max",
    }
}

open_enum! {
    /// `service_tier`; affects price on OpenAI.
    pub enum ServiceTier {
        Auto = "auto",
        Default = "default",
        Flex = "flex",
        Scale = "scale",
        Priority = "priority",
        Fast = "fast",
    }
}
