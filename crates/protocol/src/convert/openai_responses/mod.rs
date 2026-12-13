//! OpenAI Responses ↔ IR.

mod request;
mod response;
mod stream;

pub use request::{decode_request, encode_request};
pub use response::{decode_response, encode_response};
pub use stream::{StreamDecoder, StreamEncoder};

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::common::Nullable;
use crate::convert::util::{
    check_tool_name, data_url, openai_tool_id, unwrap_reasoning, wrap_reasoning,
};
use crate::ir::{
    Arguments, Diagnostics, Effort, Event, FunctionTool, Media, Message, Opaque, OutputFormat,
    Part, Reasoning, Request, Response, Role, Sampling, StopReason, ToolCall, ToolChoice,
    ToolResult, Unconvertible, Vendor,
};
use crate::openai_chat::{ImageDetail, ReasoningEffort, ToolChoiceMode};
use crate::openai_responses as r;
use crate::relay::{Protocol, ServiceTier, SpeedTier, Usage};

const ME: Protocol = Protocol::OpenAiResponses;

// ---------------------------------------------------------------------------
// Reasoning items and the cross-vendor envelope
// ---------------------------------------------------------------------------

/// A reasoning item as a Thinking or RedactedThinking part.
fn decode_reasoning(rs: &r::ReasoningItem) -> Option<Part> {
    let text: String = rs
        .summary
        .iter()
        .map(|s| s.text.as_str())
        .chain(rs.content.iter().flatten().filter_map(|c| match c {
            r::ContentPart::ReasoningText { text, .. } => Some(text.as_str()),
            _ => None,
        }))
        .collect::<Vec<_>>()
        .join("\n");
    let signature = match rs.encrypted_content.as_ref() {
        None => None,
        Some(e) => unwrap_reasoning(e).unwrap_or_else(|| {
            Some(Opaque {
                vendor: Vendor::OpenAi,
                data: e.clone(),
            })
        }),
    };
    match (text.is_empty(), signature) {
        (true, None) => None,
        (true, Some(sig)) => Some(Part::RedactedThinking(sig)),
        (false, signature) => Some(Part::Thinking { text, signature }),
    }
}

/// A Thinking / RedactedThinking part as a reasoning item. Another vendor's
/// signature travels in the gateway envelope; OpenAI's own stays as-is.
fn encode_reasoning(id: String, text: &str, signature: Option<&Opaque>) -> r::ReasoningItem {
    r::ReasoningItem {
        id,
        summary: if text.is_empty() {
            Vec::new()
        } else {
            vec![r::SummaryText {
                kind: "summary_text".into(),
                text: text.to_owned(),
                extra: Map::new(),
            }]
        },
        content: None,
        encrypted_content: match signature {
            None => Nullable::Absent,
            Some(o) if o.vendor == Vendor::OpenAi => Nullable::Value(o.data.clone()),
            Some(o) => Nullable::Value(wrap_reasoning(Some(o))),
        },
        status: None,
        extra: Map::new(),
    }
}
