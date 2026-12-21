//! Same-format relay helpers.
//!
//! When the client and the upstream speak the same protocol, the gateway
//! must not parse and re-serialize the whole body: that costs several
//! times more CPU than necessary and copies large payloads such as base64
//! images. This module provides the minimal operations the relay path
//! needs instead:
//!
//! - [`RequestView`]: borrow only the routing fields (model, stream, …)
//!   out of a request body.
//! - [`rewrite_top_level`]: replace or insert a few top-level fields while
//!   copying every other field's bytes verbatim.
//! - [`Usage`] extraction from a complete response or from individual SSE
//!   events, so streamed responses can be billed while their bytes pass
//!   through untouched.
//!
//! Everything here works on bytes and `serde_json::value::RawValue`; the
//! full wire types in the sibling modules remain the reference for what
//! these fields mean.

mod rewrite;
mod stream;
mod usage;
mod view;

pub use rewrite::{edit_top_level, rewrite_top_level, stream_options_with_usage};
pub use stream::{StreamStart, stream_event_content_bytes, stream_event_start};
pub use usage::{Usage, response_usage, stream_client_web_fetch, stream_event_usage};
pub use view::{
    GenerationConfigView, MetadataView, PaidTools, RequestView, ServiceTier, SpeedTier, ToolView,
};

/// Wire protocols the gateway can relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// `POST /v1/chat/completions`.
    OpenAiChat,
    /// `POST /v1/responses`.
    OpenAiResponses,
    /// `POST /v1/messages`.
    Anthropic,
    /// `POST /v1beta/models/{model}:generateContent` / `:streamGenerateContent`.
    Gemini,
    /// `POST /v1/embeddings`.
    OpenAiEmbeddings,
    /// `POST /v1/rerank`.
    Rerank,
}

impl Protocol {
    /// Every protocol, in a stable order.
    pub const ALL: [Self; 6] = [
        Self::OpenAiChat,
        Self::OpenAiResponses,
        Self::Anthropic,
        Self::Gemini,
        Self::OpenAiEmbeddings,
        Self::Rerank,
    ];

    /// JSON-only endpoints with no conversation protocol conversion.
    pub fn is_non_conversation(self) -> bool {
        matches!(self, Self::OpenAiEmbeddings | Self::Rerank)
    }

    /// Parses the name produced by [`as_str`](Self::as_str).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == name)
    }

    /// Stable lowercase name, used in configuration, storage and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::OpenAiEmbeddings => "openai_embeddings",
            Self::Rerank => "rerank",
        }
    }
}
