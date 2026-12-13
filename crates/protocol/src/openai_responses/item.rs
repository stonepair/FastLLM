//! Conversation items: the elements of `input` (request) and `output`
//! (response), plus their content parts.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::common::{Extra, Nullable};
use crate::open_enum;
use crate::openai_chat::ImageDetail;

/// Element of `input`.
///
/// `type` is optional for messages (`{"role":"user","content":"hi"}` is
/// valid), so this cannot be an internally tagged enum: a message is
/// recognised by its `role`, everything else by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputItem {
    /// Any message: easy-input, input or output message.
    Message(Message),
    /// Every other item; unknown types land in [`Item::Other`].
    Item(Item),
}

/// Element of `output`, and items echoed back in `input` by clients that
/// replay a previous response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    Message(Message),
    FunctionCall(FunctionCall),
    FunctionCallOutput(FunctionCallOutput),
    CustomToolCall(CustomToolCall),
    CustomToolCallOutput(FunctionCallOutput),
    /// Model reasoning. `encrypted_content` must be sent back unchanged to
    /// continue a stateless multi-turn conversation.
    Reasoning(ReasoningItem),
    /// Hosted-tool calls and outputs (`web_search_call`, `mcp_call`,
    /// `code_interpreter_call`, `shell_call`, …), `item_reference`,
    /// compaction items and future types, kept as raw JSON.
    #[serde(untagged)]
    Other(Value),
}

/// Message item. One struct covers the spec's three message schemas
/// (`EasyInputMessage`, `InputMessage`, `OutputMessage`), which differ only
/// in which roles, content shapes and bookkeeping fields they allow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// `"message"`; optional on input.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub role: Role,
    pub content: MessageContent,
    /// Present on output messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Message author.
    pub enum Role {
        User = "user",
        Assistant = "assistant",
        System = "system",
        Developer = "developer",
    }
}

open_enum! {
    /// Item lifecycle status.
    pub enum ItemStatus {
        InProgress = "in_progress",
        Completed = "completed",
        Incomplete = "incomplete",
    }
}

/// Message content: shorthand string or array of parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

/// Content part, discriminated by `type`. Input and output parts share one
/// enum so that replayed output messages parse without conversion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    InputText {
        text: String,
        #[serde(flatten)]
        extra: Extra,
    },
    InputImage {
        /// HTTP(S) URL or `data:` URL.
        #[serde(default, skip_serializing_if = "Nullable::is_absent")]
        image_url: Nullable<String>,
        #[serde(default, skip_serializing_if = "Nullable::is_absent")]
        file_id: Nullable<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ImageDetail>,
        #[serde(flatten)]
        extra: Extra,
    },
    InputFile {
        #[serde(default, skip_serializing_if = "Nullable::is_absent")]
        file_id: Nullable<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_data: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
        #[serde(flatten)]
        extra: Extra,
    },
    OutputText {
        text: String,
        /// Citations (URL, file, container), kept opaque.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        annotations: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        logprobs: Option<Vec<Value>>,
        #[serde(flatten)]
        extra: Extra,
    },
    Refusal {
        refusal: String,
        #[serde(flatten)]
        extra: Extra,
    },
    /// Raw reasoning text (open-weight / third-party reasoning models).
    ReasoningText {
        text: String,
        #[serde(flatten)]
        extra: Extra,
    },
    #[serde(untagged)]
    Other(Value),
}

// ---------------------------------------------------------------------------
// Tool calls
// ---------------------------------------------------------------------------

/// `function_call` item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    /// Links the call to its `function_call_output`.
    pub call_id: String,
    pub name: String,
    /// JSON text as produced by the model; may be invalid JSON.
    pub arguments: String,
    /// Item id (`fc_…`), distinct from `call_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `custom_tool_call` item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomToolCall {
    pub call_id: String,
    pub name: String,
    pub input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `function_call_output` / `custom_tool_call_output` item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCallOutput {
    /// Required in practice; `null` is allowed by the spec for
    /// server-populated items.
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub call_id: Nullable<String>,
    pub output: ToolOutput,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub id: Nullable<String>,
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub status: Nullable<ItemStatus>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Tool output: a string or an array of content parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolOutput {
    Text(String),
    Parts(Vec<ContentPart>),
}

// ---------------------------------------------------------------------------
// Reasoning
// ---------------------------------------------------------------------------

/// `reasoning` item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReasoningItem {
    pub id: String,
    #[serde(default)]
    pub summary: Vec<SummaryText>,
    /// Raw reasoning text, when the model exposes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<ContentPart>>,
    /// Opaque state for stateless continuation (`include:
    /// ["reasoning.encrypted_content"]`).
    #[serde(default, skip_serializing_if = "Nullable::is_absent")]
    pub encrypted_content: Nullable<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// One part of a reasoning summary (`type: "summary_text"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummaryText {
    #[serde(rename = "type", default = "summary_text")]
    pub kind: String,
    pub text: String,
    #[serde(flatten)]
    pub extra: Extra,
}

fn summary_text() -> String {
    "summary_text".to_owned()
}
