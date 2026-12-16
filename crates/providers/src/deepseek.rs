//! DeepSeek: OpenAI Chat at `https://api.deepseek.com`, Anthropic Messages
//! at `https://api.deepseek.com/anthropic`.
//!
//! Sources: <https://api-docs.deepseek.com/guides/thinking_mode> and
//! <https://api-docs.deepseek.com/guides/anthropic_api/> (checked
//! 2026-12-16). Differences handled here:
//!
//! - Thinking is on by default. Effort levels are `low`, `high` and `max`
//!   only (`xhigh` is served as `high`); the Anthropic endpoint ignores
//!   `budget_tokens` and reads `output_config.effort`.
//! - On the Chat endpoint, the explicit `thinking` switch takes precedence
//!   over `reasoning_effort`. The gateway uses it to turn thinking off.
//! - Anthropic endpoint, thinking mode: `tool_choice` `any` with only
//!   client tools and a named tool both return 400, so they are relaxed to
//!   `auto`.
//! - Anthropic endpoint: `redacted_thinking` blocks are not supported.
//! - Thinking signatures from the Anthropic endpoint are DeepSeek's, not
//!   Anthropic's. They are tagged [`Vendor::DeepSeek`] so they are never
//!   replayed to Claude, and Claude's are never sent to DeepSeek.
//!
//! Not handled: with `tools`, DeepSeek requires every earlier turn's
//! reasoning back and returns 400 otherwise. History from a client that
//! does not keep reasoning (a Gemini client dropping thought parts, say)
//! cannot be repaired here.

use fastllm_protocol::anthropic as a;
use fastllm_protocol::ir::{
    Diagnostics, Effort, Event, Opaque, Part, Reasoning, Request, Response, Vendor,
};
use fastllm_protocol::openai_chat as o;
use fastllm_protocol::relay::Protocol;
use serde_json::{Map, json};

/// Signatures DeepSeek issued on its Anthropic endpoint carry this tag in
/// the IR; converters tag them `Anthropic` because of the protocol.
fn is_anthropic_endpoint(upstream: Protocol) -> bool {
    upstream == Protocol::Anthropic
}

pub(crate) fn prepare_request(ir: &mut Request, upstream: Protocol, d: &mut Diagnostics) {
    if !is_anthropic_endpoint(upstream) {
        return;
    }
    // The Anthropic encoder replays only `Anthropic`-tagged signatures.
    // Swap tags so DeepSeek's own go back and Claude's are dropped.
    for (mi, m) in ir.messages.iter_mut().enumerate() {
        m.content.retain_mut(|p| match p {
            Part::Thinking { signature, .. } => {
                if let Some(o) = signature {
                    match o.vendor {
                        Vendor::DeepSeek => o.vendor = Vendor::Anthropic,
                        Vendor::Anthropic => {
                            d.push(
                                "thinking_signature_dropped",
                                format!("messages[{mi}]"),
                                "DeepSeek cannot verify Anthropic's signature",
                            );
                            *signature = None;
                        }
                        Vendor::OpenAi | Vendor::Google => {}
                    }
                }
                true
            }
            Part::RedactedThinking(_) => {
                d.push(
                    "thinking_signature_dropped",
                    format!("messages[{mi}]"),
                    "DeepSeek does not accept redacted_thinking",
                );
                false
            }
            _ => true,
        });
    }
}

/// DeepSeek's effort for an IR reasoning setting. `None` when thinking is
/// off or left to the default.
fn effort(r: &Reasoning) -> Option<&'static str> {
    let e = match r {
        Reasoning::Default | Reasoning::Disabled => return None,
        Reasoning::Effort(e) => *e,
        Reasoning::Budget(b) => Effort::from_budget(*b),
    };
    Some(match e {
        Effort::Low => "low",
        Effort::Medium | Effort::High => "high",
        Effort::Max => "max",
    })
}

pub(crate) fn patch_chat(req: &mut o::ChatCompletionRequest, ir: &Request, _d: &mut Diagnostics) {
    match &ir.reasoning {
        Reasoning::Disabled => {
            req.reasoning_effort = None;
            req.extra
                .insert("thinking".into(), json!({"type": "disabled"}));
        }
        r => {
            if let Some(e) = effort(r) {
                req.reasoning_effort = Some(o::ReasoningEffort::from(e));
            }
        }
    }
}

pub(crate) fn patch_anthropic(req: &mut a::MessagesRequest, ir: &Request, d: &mut Diagnostics) {
    if let Some(e) = effort(&ir.reasoning) {
        // `budget_tokens` is ignored; effort is what DeepSeek reads.
        let cfg = req
            .output_config
            .get_or_insert_with(a::OutputConfig::default);
        cfg.effort = Some(a::Effort::from(e));
    }
    // Thinking is on unless explicitly disabled.
    let thinking = !matches!(ir.reasoning, Reasoning::Disabled);
    if thinking
        && let Some(choice) = &req.tool_choice
        && matches!(
            choice,
            a::ToolChoice::Any { .. } | a::ToolChoice::Tool { .. }
        )
    {
        d.push(
            "tool_choice_relaxed",
            "tool_choice",
            "DeepSeek rejects forced tool choice in thinking mode; using auto",
        );
        req.tool_choice = Some(a::ToolChoice::Auto {
            disable_parallel_tool_use: None,
            extra: Map::new(),
        });
    }
}

fn retag(o: &mut Opaque) {
    if o.vendor == Vendor::Anthropic {
        o.vendor = Vendor::DeepSeek;
    }
}

pub(crate) fn retag_response(resp: &mut Response, upstream: Protocol) {
    if !is_anthropic_endpoint(upstream) {
        return;
    }
    for p in &mut resp.content {
        match p {
            Part::Thinking {
                signature: Some(o), ..
            }
            | Part::RedactedThinking(o) => retag(o),
            _ => {}
        }
    }
}

pub(crate) fn retag_event(ev: &mut Event, upstream: Protocol) {
    if is_anthropic_endpoint(upstream)
        && let Event::ThinkingSignature { signature, .. } = ev
    {
        retag(signature);
    }
}
