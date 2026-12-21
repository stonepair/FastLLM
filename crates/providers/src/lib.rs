//! Upstream provider adapters.
//!
//! An upstream has a *protocol* (the wire format it speaks) and a
//! *provider* (who runs it). Converters only know protocols; a provider
//! adapter corrects for how one vendor's compatible API differs from the
//! original, for example DeepSeek's Anthropic endpoint rejecting a forced
//! tool choice in thinking mode.
//!
//! Adapters act only on converted requests. A same-protocol passthrough
//! forwards the client's bytes unchanged: the client is then talking to
//! the vendor's API directly and owns its quirks.
//!
//! Where a request goes and how it authenticates is in [`upstream`]: the
//! cloud platforms (Azure, Bedrock, Vertex AI) differ there, not in their
//! wire format.
//!
//! Hooks, in request order:
//! 1. [`Provider::prepare_request`] on the IR, before the upstream encoder.
//! 2. [`Provider::patch_chat`] / [`Provider::patch_anthropic`] on the
//!    encoded wire request.
//! 3. [`Provider::retag_response`] / [`Provider::retag_event`] on what the
//!    upstream returned, so opaque values carry the right [`Vendor`].
//!
//! [`Vendor`]: fastllm_protocol::ir::Vendor

mod deepseek;
pub mod upstream;

use fastllm_protocol::anthropic as a;
use fastllm_protocol::ir::{Diagnostics, Event, Request, Response};
use fastllm_protocol::openai_chat as o;
use fastllm_protocol::relay::Protocol;

/// Who runs an upstream. `Generic` applies no vendor rules: the original
/// vendor of the upstream's protocol, or any compatible API without known
/// differences.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Provider {
    #[default]
    Generic,
    DeepSeek,
    /// Another fastllm gateway. It accepts every protocol natively, so
    /// requests are always forwarded in the client's own protocol and the
    /// gateway nearest the vendor does any conversion, once.
    Fastllm,
    /// Azure OpenAI and Claude in Microsoft Foundry, through the v1 API.
    Azure,
    /// Amazon Bedrock's Anthropic Messages and OpenAI-compatible APIs.
    Bedrock,
    /// Google Vertex AI: Gemini, Claude and the OpenAI-compatible endpoint.
    Vertex,
    /// TokenSpeed uses bearer authentication for every supported protocol.
    TokenSpeed,
}

impl Provider {
    pub const ALL: [Self; 7] = [
        Self::Generic,
        Self::DeepSeek,
        Self::Fastllm,
        Self::Azure,
        Self::Bedrock,
        Self::Vertex,
        Self::TokenSpeed,
    ];

    /// Stable name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::DeepSeek => "deepseek",
            Self::Fastllm => "fastllm",
            Self::Azure => "azure",
            Self::Bedrock => "bedrock",
            Self::Vertex => "vertex",
            Self::TokenSpeed => "tokenspeed",
        }
    }

    /// Parses [`as_str`](Self::as_str).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == name)
    }

    /// Protocols the provider serves. An upstream with another protocol is
    /// a configuration error.
    pub fn protocols(self) -> &'static [Protocol] {
        match self {
            Self::Generic | Self::Fastllm => &Protocol::ALL,
            Self::DeepSeek => &[Protocol::OpenAiChat, Protocol::Anthropic],
            Self::Azure | Self::Bedrock | Self::TokenSpeed => &[
                Protocol::OpenAiChat,
                Protocol::OpenAiResponses,
                Protocol::Anthropic,
            ],
            Self::Vertex => &[Protocol::OpenAiChat, Protocol::Anthropic, Protocol::Gemini],
        }
    }

    /// Whether one upstream of this provider accepts every protocol at once,
    /// rather than only the upstream's configured one. Routing then offers
    /// the upstream to clients of every protocol without conversion.
    pub fn speaks_all_protocols(self) -> bool {
        matches!(self, Self::Fastllm)
    }

    /// Adjusts a request before it is encoded for an upstream speaking
    /// `upstream`.
    pub fn prepare_request(self, ir: &mut Request, upstream: Protocol, d: &mut Diagnostics) {
        match self {
            Self::Generic
            | Self::Fastllm
            | Self::Azure
            | Self::Bedrock
            | Self::Vertex
            | Self::TokenSpeed => {}
            Self::DeepSeek => deepseek::prepare_request(ir, upstream, d),
        }
    }

    /// Adjusts an encoded Chat Completions request.
    pub fn patch_chat(self, req: &mut o::ChatCompletionRequest, ir: &Request, d: &mut Diagnostics) {
        match self {
            Self::Generic
            | Self::Fastllm
            | Self::Azure
            | Self::Bedrock
            | Self::Vertex
            | Self::TokenSpeed => {}
            Self::DeepSeek => deepseek::patch_chat(req, ir, d),
        }
    }

    /// Adjusts an encoded Anthropic Messages request.
    pub fn patch_anthropic(self, req: &mut a::MessagesRequest, ir: &Request, d: &mut Diagnostics) {
        match self {
            Self::Generic
            | Self::Fastllm
            | Self::Azure
            | Self::Bedrock
            | Self::Vertex
            | Self::TokenSpeed => {}
            Self::DeepSeek => deepseek::patch_anthropic(req, ir, d),
        }
    }

    /// Fixes vendor tags in a decoded upstream response.
    pub fn retag_response(self, resp: &mut Response, upstream: Protocol) {
        match self {
            Self::Generic
            | Self::Fastllm
            | Self::Azure
            | Self::Bedrock
            | Self::Vertex
            | Self::TokenSpeed => {}
            Self::DeepSeek => deepseek::retag_response(resp, upstream),
        }
    }

    /// Fixes vendor tags in a decoded upstream stream event.
    pub fn retag_event(self, ev: &mut Event, upstream: Protocol) {
        match self {
            Self::Generic
            | Self::Fastllm
            | Self::Azure
            | Self::Bedrock
            | Self::Vertex
            | Self::TokenSpeed => {}
            Self::DeepSeek => deepseek::retag_event(ev, upstream),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for p in Provider::ALL {
            assert_eq!(Provider::from_name(p.as_str()), Some(p));
        }
        assert_eq!(Provider::from_name("openai"), None);
    }
}
