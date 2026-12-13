//! OpenAI Chat responses: complete (non-streaming) bodies, decoded into IR and
//! encoded for the client.

use super::*;

// ---------------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------------

/// Decodes an upstream Chat Completions response into IR (first choice).
pub fn decode_response(resp: &o::ChatCompletionResponse, d: &mut Diagnostics) -> Response {
    if resp.choices.len() > 1 {
        d.push(
            "extra_choices_dropped",
            "choices",
            "only the first choice is converted",
        );
    }
    let mut content = Vec::new();
    let mut stop = StopReason::EndTurn;
    if let Some(c) = resp.choices.first() {
        if let Some(r) = c
            .message
            .reasoning_content
            .as_ref()
            .filter(|r| !r.is_empty())
        {
            content.push(Part::Thinking {
                text: r.clone(),
                signature: None,
            });
        }
        if let Some(t) = c.message.content.as_ref().filter(|t| !t.is_empty()) {
            content.push(Part::Text(t.clone()));
        }
        if let Some(r) = c.message.refusal.as_ref().filter(|r| !r.is_empty()) {
            content.push(Part::Text(r.clone()));
        }
        for tc in c.message.tool_calls.as_ref().into_iter().flatten() {
            if let o::ToolCall::Function { id, function, .. } = tc {
                content.push(Part::ToolCall(ToolCall {
                    id: id.clone(),
                    name: function.name.clone(),
                    arguments: Arguments::Text(function.arguments.clone()),
                }));
            }
        }
        stop = stop_from(c.finish_reason.as_ref());
    }
    Response {
        id: resp.id.clone(),
        model: resp.model.clone(),
        content,
        stop,
        usage: resp
            .usage
            .as_ref()
            .map(|u| usage_from(u, resp.service_tier.as_ref().map(String::as_str)))
            .unwrap_or_default(),
    }
}

pub(super) fn stop_from(r: Option<&o::FinishReason>) -> StopReason {
    match r {
        Some(o::FinishReason::Stop) | None => StopReason::EndTurn,
        Some(o::FinishReason::Length) => StopReason::MaxTokens,
        Some(o::FinishReason::ToolCalls | o::FinishReason::FunctionCall) => StopReason::ToolUse,
        Some(o::FinishReason::ContentFilter) => StopReason::ContentFilter,
        Some(o::FinishReason::Other(v)) => StopReason::Other(v.clone()),
    }
}

pub(super) fn stop_to(s: &StopReason) -> o::FinishReason {
    match s {
        StopReason::EndTurn | StopReason::StopSequence | StopReason::Other(_) => {
            o::FinishReason::Stop
        }
        StopReason::MaxTokens => o::FinishReason::Length,
        StopReason::ToolUse => o::FinishReason::ToolCalls,
        StopReason::ContentFilter => o::FinishReason::ContentFilter,
    }
}

/// `service_tier` sits next to `usage` in the response or chunk.
pub(super) fn usage_from(u: &o::Usage, service_tier: Option<&str>) -> Usage {
    let cached = u
        .prompt_tokens_details
        .as_ref()
        .and_then(|x| x.cached_tokens.as_ref().copied())
        .unwrap_or(0);
    let written = u
        .prompt_tokens_details
        .as_ref()
        .and_then(|x| x.cache_write_tokens.as_ref().copied())
        .unwrap_or(0);
    let reasoning = u
        .completion_tokens_details
        .as_ref()
        .and_then(|x| x.reasoning_tokens.as_ref().copied())
        .unwrap_or(0);
    Usage {
        input: u.prompt_tokens.saturating_sub(cached + written),
        cache_read: cached,
        cache_write: written,
        // Chat Completions has no TTL breakdown.
        cache_write_long: 0,
        output: u.completion_tokens.saturating_sub(reasoning),
        reasoning,
        speed_tier: SpeedTier {
            service_tier: service_tier.and_then(ServiceTier::from_wire),
            fast: None,
        },
        ..Usage::default()
    }
}

pub(super) fn usage_to(u: &Usage) -> o::Usage {
    o::Usage {
        prompt_tokens: u.total_input(),
        completion_tokens: u.total_output(),
        total_tokens: u.total_input() + u.total_output(),
        prompt_tokens_details: Nullable::Value(o::PromptTokensDetails {
            cached_tokens: Nullable::Value(u.cache_read),
            cache_write_tokens: if u.cache_write > 0 {
                Nullable::Value(u.cache_write)
            } else {
                Nullable::Absent
            },
            ..o::PromptTokensDetails::default()
        }),
        completion_tokens_details: Nullable::Value(o::CompletionTokensDetails {
            reasoning_tokens: Nullable::Value(u.reasoning),
            ..o::CompletionTokensDetails::default()
        }),
        extra: Map::new(),
    }
}

/// Encodes an IR response for a Chat Completions client.
pub fn encode_response(
    ir: &Response,
    client_model: &str,
    created: i64,
    d: &mut Diagnostics,
) -> o::ChatCompletionResponse {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    for (i, p) in ir.content.iter().enumerate() {
        match p {
            Part::Text(t) => text.push_str(t),
            Part::Thinking { text: t, .. } => reasoning.push_str(t),
            Part::ToolCall(c) => calls.push(o::ToolCall::Function {
                id: openai_tool_id(&c.id),
                function: o::FunctionCall {
                    name: c.name.clone(),
                    arguments: c.arguments.to_text(),
                    extra: Map::new(),
                },
                extra: Map::new(),
            }),
            Part::RedactedThinking(_) => d.push(
                "thinking_signature_dropped",
                format!("content[{i}]"),
                "encrypted reasoning was dropped",
            ),
            _ => {}
        }
    }
    o::ChatCompletionResponse {
        id: chat_id(&ir.id),
        object: "chat.completion".into(),
        created,
        model: client_model.to_owned(),
        choices: vec![o::Choice {
            index: 0,
            message: o::ResponseMessage {
                role: "assistant".into(),
                content: if text.is_empty() && !calls.is_empty() {
                    Nullable::Null
                } else {
                    Nullable::Value(text)
                },
                refusal: Nullable::Null,
                tool_calls: if calls.is_empty() {
                    Nullable::Absent
                } else {
                    Nullable::Value(calls)
                },
                reasoning_content: if reasoning.is_empty() {
                    Nullable::Absent
                } else {
                    Nullable::Value(reasoning)
                },
                extra: Map::new(),
            },
            finish_reason: Nullable::Value(stop_to(&ir.stop)),
            logprobs: Nullable::Null,
            extra: Map::new(),
        }],
        usage: Nullable::Value(usage_to(&ir.usage)),
        system_fingerprint: Nullable::Absent,
        service_tier: Nullable::Absent,
        extra: Map::new(),
    }
}

pub(super) fn chat_id(id: &str) -> String {
    if id.starts_with("chatcmpl-") {
        id.to_owned()
    } else {
        format!("chatcmpl-{id}")
    }
}
