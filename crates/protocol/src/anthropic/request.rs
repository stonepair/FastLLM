//! `POST /v1/messages` request body.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::common::{Extra, Nullable};
use crate::open_enum;

/// Messages API request.
///
/// Typed fields are the ones the gateway reads for routing, billing, rate
/// limiting or format conversion. Everything else (`container`,
/// `diagnostics`, `inference_geo`, beta parameters, …) stays in [`extra`].
///
/// `temperature`, `top_p` and `top_k` are no longer in the official spec,
/// but models that predate the change still honour them and clients still
/// send them, so they are typed here as extensions.
///
/// [`extra`]: MessagesRequest::extra
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessagesRequest {
    pub model: String,
    pub messages: Vec<Message>,
    /// Required by Anthropic. Optional here so cross-protocol conversion can
    /// apply the destination protocol's rules when a client omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<System>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_sequences: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_config: Option<OutputConfig>,
    /// Applies a cache breakpoint to the last cacheable block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<ServiceTier>,
    /// Affects price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<Speed>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,

    #[serde(flatten)]
    pub extra: Extra,
}

impl MessagesRequest {
    /// Whether the client asked for a streamed response.
    pub fn is_stream(&self) -> bool {
        self.stream.unwrap_or(false)
    }
}

/// `system`: a plain string or an array of text blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum System {
    Text(String),
    Blocks(Vec<SystemBlock>),
}

/// Block of a `system` array; only `text` is defined.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SystemBlock {
    Text(TextBlock),
    #[serde(untagged)]
    Other(Value),
}

/// `metadata` object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    /// Opaque end-user identifier, used for per-user rate limiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Request `service_tier`.
    pub enum ServiceTier {
        Auto = "auto",
        StandardOnly = "standard_only",
    }
}

open_enum! {
    /// Inference speed; `fast` is billed at a premium.
    pub enum Speed {
        Standard = "standard",
        Fast = "fast",
    }
}

// ---------------------------------------------------------------------------
// Messages and content blocks
// ---------------------------------------------------------------------------

/// One entry of `messages`, discriminated by `role`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User(InputMessage),
    Assistant(InputMessage),
    /// Mid-conversation system message.
    System(InputMessage),
    /// Unknown role, kept as raw JSON.
    #[serde(untagged)]
    Other(Value),
}

/// Body of an input message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputMessage {
    pub content: Content,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Message content: shorthand string or array of blocks. The original
/// shape is preserved because it changes the prompt-cache key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

/// Content block, shared by requests (`messages[].content`) and responses
/// (`content`, `content_block_start`), discriminated by `type`.
///
/// Server-tool result blocks (`web_search_tool_result`,
/// `code_execution_tool_result`, …) and future block types are kept as
/// raw JSON in [`ContentBlock::Other`]: the gateway forwards them but never
/// needs to look inside.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text(TextBlock),
    Image(ImageBlock),
    Document(DocumentBlock),
    ToolUse(ToolUseBlock),
    ToolResult(ToolResultBlock),
    /// Extended-thinking output. `signature` must be returned unchanged on
    /// later turns or the request is rejected.
    Thinking(ThinkingBlock),
    RedactedThinking(RedactedThinkingBlock),
    /// Call of an Anthropic-hosted tool (web search, code execution, …).
    ServerToolUse(ToolUseBlock),
    #[serde(untagged)]
    Other(Value),
}

/// `text` block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBlock {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    /// Citation objects, kept opaque. Responses send an explicit `null`.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub citations: Nullable<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `image` block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageBlock {
    pub source: ImageSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Image source, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    Base64 {
        media_type: String,
        data: String,
        #[serde(flatten)]
        extra: Extra,
    },
    Url {
        url: String,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Files API reference.
    File {
        file_id: String,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

/// `document` block (PDF, plain text, or nested content).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentBlock {
    /// Document source (`base64`, `url`, `text`, `content`, `file`), kept
    /// opaque; converted only when targeting another format.
    pub source: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `tool_use` and `server_tool_use` block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolUseBlock {
    pub id: String,
    pub name: String,
    /// Tool input as a JSON object.
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `tool_result` block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultBlock {
    pub tool_use_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolResultStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Whether the tool call stays open or ends after this result.
    pub enum ToolResultStatus {
        Running = "running",
        Completed = "completed",
        Failed = "failed",
    }
}

/// `thinking` block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThinkingBlock {
    pub thinking: String,
    pub signature: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `redacted_thinking` block; `data` is encrypted and opaque.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedactedThinkingBlock {
    pub data: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Prompt-cache breakpoint, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CacheControl {
    Ephemeral {
        /// Cache lifetime; `1h` writes are billed higher than `5m`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl: Option<CacheTtl>,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

open_enum! {
    /// Cache breakpoint lifetime.
    pub enum CacheTtl {
        FiveMinutes = "5m",
        OneHour = "1h",
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

/// Entry of `tools`.
///
/// Client tools (`type` absent or `"custom"`) are typed. Anthropic-hosted
/// tools carry a versioned `type` such as `web_search_20250305` or
/// `bash_20250124`; there are dozens and new versions ship often, so they
/// are kept as raw JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Tool {
    Custom(Box<CustomTool>),
    Other(Value),
}

/// Client-side tool definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomTool {
    /// `"custom"` or absent.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema of the tool input, kept opaque.
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `tool_choice`, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoice {
    Auto {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disable_parallel_tool_use: Option<bool>,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Must use some tool.
    Any {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disable_parallel_tool_use: Option<bool>,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Must use the named tool.
    Tool {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disable_parallel_tool_use: Option<bool>,
        #[serde(flatten)]
        extra: Extra,
    },
    None {
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

// ---------------------------------------------------------------------------
// Thinking and output configuration
// ---------------------------------------------------------------------------

/// `thinking`, discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThinkingConfig {
    /// Manual extended thinking with a token budget.
    Enabled {
        budget_tokens: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<ThinkingDisplay>,
        #[serde(flatten)]
        extra: Extra,
    },
    Disabled {
        #[serde(flatten)]
        extra: Extra,
    },
    /// The model decides when and how much to think.
    Adaptive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<ThinkingDisplay>,
        #[serde(flatten)]
        extra: Extra,
    },
    BetweenTools {
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

open_enum! {
    /// Whether thinking text is returned summarized or omitted.
    pub enum ThinkingDisplay {
        Summarized = "summarized",
        Omitted = "omitted",
    }
}

/// `output_config` object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OutputConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// Structured output format (`{type: "json_schema", schema}`), kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `output_config.effort`.
    pub enum Effort {
        Low = "low",
        Medium = "medium",
        High = "high",
        Xhigh = "xhigh",
        Max = "max",
    }
}
