//! `models/{model}:generateContent` / `:streamGenerateContent` /
//! `:countTokens` request bodies.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::common::Extra;
use crate::open_enum;

/// `generateContent` and `streamGenerateContent` request.
///
/// The model is part of the URL path, not the body (`model` in the body is
/// optional and rarely sent). Streaming is selected by the endpoint
/// (`:streamGenerateContent`, usually with `?alt=sse`), not by a field.
///
/// Fields use camelCase on the wire. Unaliased snake_case field names land
/// in [`extra`] and pass through unchanged.
///
/// [`extra`]: GenerateContentRequest::extra
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateContentRequest {
    #[serde(default)]
    pub contents: Vec<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_config: Option<GenerationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_config: Option<ToolConfig>,
    /// Safety filter overrides, kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_settings: Option<Vec<Value>>,
    /// Name of a server-side context cache (`cachedContents/…`). Billed
    /// differently and tied to one project: a gateway cannot route such a
    /// request to another upstream account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_content: Option<String>,
    /// Controls automatic prefix caching for this request.
    #[serde(
        default,
        alias = "cache_control",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_control: Option<RequestCacheControl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<ServiceTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestCacheControl {
    pub mode: RequestCacheMode,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Request-level prefix caching mode.
    pub enum RequestCacheMode {
        Unspecified = "MODE_UNSPECIFIED",
        Off = "OFF",
    }
}

/// `countTokens` request: either bare `contents`, or a full
/// `generateContentRequest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CountTokensRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents: Option<Vec<Content>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate_content_request: Option<GenerateContentRequest>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// Request `serviceTier`; affects price.
    pub enum ServiceTier {
        Unspecified = "unspecified",
        Standard = "standard",
        Flex = "flex",
        Priority = "priority",
    }
}

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

/// A turn: role plus ordered parts. Shared by requests and responses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Content {
    /// `user` or `model`; may be omitted (single-turn requests, system
    /// instruction). Not an enum in the spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<Part>>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Content {
    /// Concatenated text of all non-thought text parts.
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .flatten()
            .filter(|p| p.thought != Some(true))
            .filter_map(|p| p.text.as_deref())
            .collect()
    }
}

/// One piece of content.
///
/// Not a tagged union: the payload fields (`text`, `inlineData`,
/// `functionCall`, `functionResponse`, `fileData`, `executableCode`,
/// `codeExecutionResult`) form a proto `oneof`, so exactly one is set,
/// while `thought`, `thoughtSignature` and metadata can accompany any of
/// them. Part kinds the gateway does not model (`toolCall`,
/// `toolResponse`, media metadata, …) stay in `extra`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_data: Option<Blob>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_data: Option<FileData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_call: Option<FunctionCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_response: Option<FunctionResponse>,
    /// Code produced by the built-in code execution tool, kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_code: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_execution_result: Option<Value>,

    /// The part is a thought summary rather than answer text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought: Option<bool>,
    /// Opaque signature that must be sent back unchanged on the part it
    /// came with; otherwise multi-turn function calling fails
    /// (`MISSING_THOUGHT_SIGNATURE`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
    #[serde(
        default,
        alias = "image_metadata",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_metadata: Option<ImageMetadata>,

    #[serde(flatten)]
    pub extra: Extra,
}

/// The role of an input image in an image edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageMetadata {
    #[serde(
        default,
        alias = "reference_type",
        skip_serializing_if = "Option::is_none"
    )]
    pub reference_type: Option<ImageReferenceType>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    pub enum ImageReferenceType {
        Unspecified = "REFERENCE_TYPE_UNSPECIFIED",
        BaseImage = "BASE_IMAGE",
        Mask = "MASK",
    }
}

/// Inline media bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Blob {
    pub mime_type: String,
    /// Base64.
    pub data: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Reference to uploaded or remote media.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileData {
    pub file_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Model-requested function call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// Arguments as a JSON object (not a JSON string, unlike OpenAI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    /// Call id, set by newer models; echo it in the `functionResponse`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Result of a function call, sent by the client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionResponse {
    pub name: String,
    /// Result as a JSON object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// Generation config
// ---------------------------------------------------------------------------

/// `generationConfig`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_sequences: Option<Vec<String>>,
    /// Number of candidates; billing multiplies output by this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_count: Option<u32>,
    /// `application/json` for JSON mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_mime_type: Option<String>,
    /// JSON Schema for structured output, kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_json_schema: Option<Value>,
    /// OpenAPI-subset schema for structured output (deprecated), kept opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_config: Option<ThinkingConfig>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `generationConfig.thinkingConfig`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingConfig {
    /// Return thought summaries as `thought: true` parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_thoughts: Option<bool>,
    /// Token budget; `0` disables thinking, `-1` lets the model decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_budget: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `thinkingConfig.thinkingLevel`.
    pub enum ThinkingLevel {
        Unspecified = "THINKING_LEVEL_UNSPECIFIED",
        Minimal = "MINIMAL",
        Low = "LOW",
        Medium = "MEDIUM",
        High = "HIGH",
        Xhigh = "XHIGH",
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

/// Entry of `tools`.
///
/// One object may carry several tool kinds at once. Only function
/// declarations are typed; built-in tools (`googleSearch`, `codeExecution`,
/// `urlContext`, `fileSearch`, `computerUse`, `googleMaps`, `mcpServers`, …)
/// stay in `extra`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_declarations: Option<Vec<FunctionDeclaration>>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Function tool definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionDeclaration {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// OpenAPI-subset schema (uppercase types such as `"OBJECT"`), kept
    /// opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
    /// Standard JSON Schema; alternative to `parameters`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters_json_schema: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `toolConfig`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_calling_config: Option<FunctionCallingConfig>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `toolConfig.functionCallingConfig`: Gemini's equivalent of
/// `tool_choice`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionCallingConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<FunctionCallingMode>,
    /// With `ANY`: restrict to these functions (one name = force a tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_function_names: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_enum! {
    /// `functionCallingConfig.mode`.
    pub enum FunctionCallingMode {
        Unspecified = "MODE_UNSPECIFIED",
        Auto = "AUTO",
        /// Must call a function.
        Any = "ANY",
        None = "NONE",
        /// Function calls are schema-validated; text is allowed.
        Validated = "VALIDATED",
    }
}
