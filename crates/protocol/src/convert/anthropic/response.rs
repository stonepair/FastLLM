//! Anthropic Messages responses: complete (non-streaming) bodies, decoded into IR and
//! encoded for the client.

use super::request::{Audience, IdMap, encode_part};
use super::*;

// ---------------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------------

/// Decodes an upstream Anthropic response into IR.
pub fn decode_response(resp: &a::MessagesResponse, d: &mut Diagnostics) -> Response {
    let mut content = Vec::new();
    for (i, b) in resp.content.iter().enumerate() {
        match b {
            a::ContentBlock::Text(t) => content.push(Part::Text(t.text.clone())),
            a::ContentBlock::ToolUse(t) => content.push(Part::ToolCall(ToolCall {
                id: t.id.clone(),
                name: t.name.clone(),
                arguments: Arguments::Json(t.input.clone()),
            })),
            a::ContentBlock::Thinking(t) => content.push(Part::Thinking {
                text: t.thinking.clone(),
                signature: Some(Opaque {
                    vendor: Vendor::Anthropic,
                    data: t.signature.clone(),
                }),
            }),
            a::ContentBlock::RedactedThinking(r) => content.push(Part::RedactedThinking(Opaque {
                vendor: Vendor::Anthropic,
                data: r.data.clone(),
            })),
            _ => d.push(
                "response_block_dropped",
                format!("content[{i}]"),
                "block type has no portable form",
            ),
        }
    }
    Response {
        id: resp.id.clone(),
        model: resp.model.clone(),
        content,
        stop: stop_from(resp.stop_reason.as_ref()),
        usage: usage_from(&resp.usage),
    }
}

pub(super) fn stop_from(r: Option<&a::StopReason>) -> StopReason {
    match r {
        Some(a::StopReason::EndTurn) | None => StopReason::EndTurn,
        Some(a::StopReason::MaxTokens | a::StopReason::ModelContextWindowExceeded) => {
            StopReason::MaxTokens
        }
        Some(a::StopReason::StopSequence) => StopReason::StopSequence,
        Some(a::StopReason::ToolUse) => StopReason::ToolUse,
        Some(a::StopReason::Refusal) => StopReason::ContentFilter,
        Some(other) => StopReason::Other(other.as_str().to_owned()),
    }
}

pub(super) fn stop_to(s: &StopReason) -> a::StopReason {
    match s {
        StopReason::EndTurn | StopReason::Other(_) => a::StopReason::EndTurn,
        StopReason::MaxTokens => a::StopReason::MaxTokens,
        StopReason::StopSequence => a::StopReason::StopSequence,
        StopReason::ToolUse => a::StopReason::ToolUse,
        StopReason::ContentFilter => a::StopReason::Refusal,
    }
}

pub(super) fn usage_from(u: &a::Usage) -> Usage {
    let reasoning = u
        .output_tokens_details
        .as_ref()
        .map_or(0, |d| d.thinking_tokens);
    let cache_write = u.cache_creation_input_tokens.as_ref().copied().unwrap_or(0);
    Usage {
        input: u.input_tokens,
        cache_read: u.cache_read_input_tokens.as_ref().copied().unwrap_or(0),
        cache_write,
        cache_write_long: u
            .cache_creation
            .as_ref()
            .map_or(0, |c| c.ephemeral_1h_input_tokens)
            .min(cache_write),
        output: u.output_tokens.saturating_sub(reasoning),
        reasoning,
        speed_tier: SpeedTier {
            service_tier: None,
            fast: u.speed.as_ref().map(|s| *s == a::Speed::Fast),
        },
        ..Usage::default()
    }
}

fn usage_to(u: &Usage) -> a::Usage {
    a::Usage {
        input_tokens: u.input,
        output_tokens: u.total_output(),
        cache_creation_input_tokens: if u.cache_write > 0 {
            Nullable::Value(u.cache_write)
        } else {
            Nullable::Absent
        },
        cache_read_input_tokens: if u.cache_read > 0 {
            Nullable::Value(u.cache_read)
        } else {
            Nullable::Absent
        },
        server_tool_use: server_tool_usage(u),
        ..a::Usage::default()
    }
}

pub(super) fn server_tool_usage(usage: &Usage) -> Nullable<a::ServerToolUsage> {
    if usage.web_searches == 0 && usage.web_fetches == 0 {
        Nullable::Absent
    } else {
        Nullable::Value(a::ServerToolUsage {
            web_search_requests: usage.web_searches,
            web_fetch_requests: usage.web_fetches,
            ..a::ServerToolUsage::default()
        })
    }
}

/// Encodes an IR response for an Anthropic client. `client_model` is the
/// model name the client asked for.
pub fn encode_response(
    ir: &Response,
    client_model: &str,
    d: &mut Diagnostics,
) -> a::MessagesResponse {
    let mut content = Vec::new();
    let mut ids = IdMap::default();
    for (i, p) in ir.content.iter().enumerate() {
        // Only response-side parts reach here; images or results cannot.
        if let Ok(Some(b)) = encode_part(
            p,
            &format!("content[{i}]"),
            &mut ids,
            Protocol::OpenAiChat,
            Audience::Client,
            d,
        ) {
            content.push(b);
        }
    }
    a::MessagesResponse {
        id: anthropic_message_id(&ir.id),
        kind: "message".into(),
        role: "assistant".into(),
        model: client_model.to_owned(),
        content,
        stop_reason: Nullable::Value(stop_to(&ir.stop)),
        stop_sequence: Nullable::Null,
        stop_details: Nullable::Absent,
        usage: usage_to(&ir.usage),
        extra: Map::new(),
    }
}

pub(super) fn anthropic_message_id(id: &str) -> String {
    if id.starts_with("msg_") {
        id.to_owned()
    } else {
        format!("msg_{id}")
    }
}
