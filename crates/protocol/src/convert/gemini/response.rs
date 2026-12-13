//! Gemini responses: complete (non-streaming) bodies, decoded into IR and
//! encoded for the client.

use super::request::{CallIds, decode_part};
use super::*;

// ---------------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------------

/// Decodes an upstream Gemini response into IR (first candidate).
pub fn decode_response(resp: &g::GenerateContentResponse, d: &mut Diagnostics) -> Response {
    let candidates = resp.candidates.as_deref().unwrap_or_default();
    if candidates.len() > 1 {
        d.push(
            "extra_choices_dropped",
            "candidates",
            "only the first candidate is converted",
        );
    }
    let mut ids = CallIds::default();
    let mut content = Vec::new();
    let mut stop = StopReason::EndTurn;
    if let Some(c) = candidates.first() {
        for (i, p) in c
            .content
            .iter()
            .flat_map(|c| c.parts.iter().flatten())
            .enumerate()
        {
            match decode_part(p, &format!("parts[{i}]"), &mut ids, Protocol::OpenAiChat, d) {
                Ok(parts) => content.extend(parts),
                Err(_) => d.push(
                    "response_part_dropped",
                    format!("parts[{i}]"),
                    "part kind has no portable form",
                ),
            }
        }
        stop = stop_from(c.finish_reason.as_ref());
    } else if resp
        .prompt_feedback
        .as_ref()
        .and_then(|f| f.block_reason.as_ref())
        .is_some()
    {
        stop = StopReason::ContentFilter;
    }
    if content.iter().any(|p| matches!(p, Part::ToolCall(_))) && stop == StopReason::EndTurn {
        stop = StopReason::ToolUse;
    }
    Response {
        id: resp.response_id.clone().unwrap_or_default(),
        model: resp.model_version.clone().unwrap_or_default(),
        content,
        stop,
        usage: resp
            .usage_metadata
            .as_ref()
            .map(usage_from)
            .unwrap_or_default(),
    }
}

pub(super) fn stop_from(r: Option<&g::FinishReason>) -> StopReason {
    use g::FinishReason as F;
    match r {
        Some(F::Stop) | None => StopReason::EndTurn,
        Some(F::MaxTokens) => StopReason::MaxTokens,
        Some(
            F::Safety
            | F::Recitation
            | F::Blocklist
            | F::ProhibitedContent
            | F::Spii
            | F::ImageSafety
            | F::ImageProhibitedContent,
        ) => StopReason::ContentFilter,
        Some(other) => StopReason::Other(other.as_str().to_owned()),
    }
}

pub(super) fn stop_to(s: &StopReason, has_calls: bool) -> g::FinishReason {
    match s {
        StopReason::MaxTokens => g::FinishReason::MaxTokens,
        StopReason::ContentFilter => g::FinishReason::Safety,
        // Gemini reports STOP for function-call turns as well.
        _ if has_calls => g::FinishReason::Stop,
        _ => g::FinishReason::Stop,
    }
}

/// Gemini: prompt includes cache reads and tool-use prompt tokens;
/// thoughts are reported separately from candidates.
pub(super) fn usage_from(u: &g::UsageMetadata) -> Usage {
    let cache_read = u.cached_content_token_count.unwrap_or(0);
    let prompt = u.prompt_token_count.unwrap_or(0) + u.tool_use_prompt_token_count.unwrap_or(0);
    Usage {
        input: prompt.saturating_sub(cache_read),
        cache_read,
        cache_write: 0,
        cache_write_long: 0,
        output: u.candidates_token_count.unwrap_or(0),
        reasoning: u.thoughts_token_count.unwrap_or(0),
        speed_tier: SpeedTier {
            service_tier: u
                .service_tier
                .as_ref()
                .and_then(|t| ServiceTier::from_wire(t.as_str())),
            fast: None,
        },
        ..Usage::default()
    }
}

pub(super) fn usage_to(u: &Usage) -> g::UsageMetadata {
    g::UsageMetadata {
        prompt_token_count: Some(u.total_input()),
        candidates_token_count: Some(u.output),
        total_token_count: Some(u.total_input() + u.total_output()),
        cached_content_token_count: (u.cache_read > 0).then_some(u.cache_read),
        thoughts_token_count: (u.reasoning > 0).then_some(u.reasoning),
        ..g::UsageMetadata::default()
    }
}

/// Encodes an IR response for a Gemini client.
pub fn encode_response(
    ir: &Response,
    client_model: &str,
    d: &mut Diagnostics,
) -> g::GenerateContentResponse {
    let mut parts = Vec::new();
    let mut pending: Option<String> = None;
    for p in &ir.content {
        match p {
            Part::Text(t) => parts.push(g::Part {
                text: Some(t.clone()),
                thought_signature: pending.take(),
                ..g::Part::default()
            }),
            Part::Thinking { text, signature } => {
                let sig = client_signature(signature.as_ref());
                if text.is_empty() {
                    pending = sig;
                } else {
                    parts.push(g::Part {
                        text: Some(text.clone()),
                        thought: Some(true),
                        thought_signature: sig,
                        ..g::Part::default()
                    });
                }
            }
            Part::RedactedThinking(o) => pending = client_signature(Some(o)),
            Part::ToolCall(c) => {
                let (args, wrapped) = c.arguments.to_object();
                if wrapped {
                    d.push(
                        "tool_arguments_not_json",
                        "content",
                        "arguments were not a JSON object; wrapped as {\"_raw\": ...}",
                    );
                }
                parts.push(g::Part {
                    function_call: Some(g::FunctionCall {
                        name: c.name.clone(),
                        args: Some(args),
                        id: Some(c.id.clone()),
                        extra: Map::new(),
                    }),
                    thought_signature: pending.take(),
                    ..g::Part::default()
                });
            }
            _ => {}
        }
    }
    let has_calls = parts.iter().any(|p| p.function_call.is_some());
    g::GenerateContentResponse {
        candidates: Some(vec![g::Candidate {
            content: Some(g::Content {
                role: Some("model".into()),
                parts: Some(parts),
                extra: Map::new(),
            }),
            finish_reason: Some(stop_to(&ir.stop, has_calls)),
            index: Some(0),
            finish_message: None,
            extra: Map::new(),
        }]),
        prompt_feedback: None,
        usage_metadata: Some(usage_to(&ir.usage)),
        model_version: Some(client_model.to_owned()),
        response_id: (!ir.id.is_empty()).then(|| ir.id.clone()),
        extra: Map::new(),
    }
}

/// Signature for a Gemini client, which replays `thoughtSignature`
/// verbatim: Google's own as-is, anything else in the gateway envelope.
/// The envelope is not base64 and Gemini would reject it, but it never
/// reaches Gemini: [`decode_part`] unwraps it on the way back.
pub(super) fn client_signature(sig: Option<&Opaque>) -> Option<String> {
    match sig {
        Some(o) if o.vendor == Vendor::Google => Some(o.data.clone()),
        other => Some(wrap_reasoning(other)),
    }
}
