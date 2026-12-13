//! DeepSeek adapter, exercised through the real converters the server uses.

#![allow(clippy::unwrap_used)]

use fastllm_protocol::convert::{anthropic as ca, openai_chat as co};
use fastllm_protocol::ir::{Diagnostics, Event, Opaque, Part, Vendor};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use serde_json::{Value, json};

const DS: Provider = Provider::DeepSeek;

/// Chat client -> DeepSeek Anthropic endpoint, as the server does it.
fn chat_to_ds_anthropic(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let mut ir = co::decode_request(
        &serde_json::from_value(v).unwrap(),
        Protocol::Anthropic,
        &mut d,
    )
    .unwrap();
    DS.prepare_request(&mut ir, Protocol::Anthropic, &mut d);
    let mut req = ca::encode_request(&ir, "deepseek-v4-pro", Protocol::OpenAiChat, &mut d).unwrap();
    DS.patch_anthropic(&mut req, &ir, &mut d);
    (serde_json::to_value(req).unwrap(), d)
}

/// Anthropic client -> DeepSeek Chat endpoint.
fn anth_to_ds_chat(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let mut ir = ca::decode_request(
        &serde_json::from_value(v).unwrap(),
        Protocol::OpenAiChat,
        &mut d,
    )
    .unwrap();
    DS.prepare_request(&mut ir, Protocol::OpenAiChat, &mut d);
    let mut req = co::encode_request(&ir, "deepseek-v4-pro", Protocol::Anthropic, &mut d).unwrap();
    DS.patch_chat(&mut req, &ir, &mut d);
    (serde_json::to_value(req).unwrap(), d)
}

#[test]
fn forced_tool_choice_is_relaxed_in_thinking_mode() {
    let tools =
        json!([{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}]);
    for choice in [
        json!("required"),
        json!({"type": "function", "function": {"name": "f"}}),
    ] {
        let (out, d) = chat_to_ds_anthropic(json!({
            "model": "m", "messages": [{"role": "user", "content": "go"}],
            "tools": tools, "tool_choice": choice, "reasoning_effort": "high"
        }));
        assert_eq!(out["tool_choice"]["type"], "auto", "{choice}");
        assert!(d.has("tool_choice_relaxed"));
    }
    // Thinking is DeepSeek's default, so a request without reasoning
    // settings is relaxed too; only explicit disabling keeps the choice.
    let (out, _) = chat_to_ds_anthropic(json!({
        "model": "m", "messages": [{"role": "user", "content": "go"}],
        "tools": tools, "tool_choice": "required"
    }));
    assert_eq!(out["tool_choice"]["type"], "auto");
    let (out, d) = chat_to_ds_anthropic(json!({
        "model": "m", "messages": [{"role": "user", "content": "go"}],
        "tools": tools, "tool_choice": "required", "reasoning_effort": "none"
    }));
    assert_eq!(out["tool_choice"]["type"], "any");
    assert!(!d.has("tool_choice_relaxed"));
}

#[test]
fn effort_uses_deepseek_levels() {
    for (client, want) in [
        ("low", "low"),
        ("medium", "high"),
        ("high", "high"),
        ("xhigh", "max"),
    ] {
        let (out, _) = chat_to_ds_anthropic(json!({
            "model": "m", "messages": [{"role": "user", "content": "hi"}], "reasoning_effort": client
        }));
        assert_eq!(
            out["output_config"]["effort"], want,
            "anthropic endpoint, {client}"
        );
    }
    // Chat endpoint: max instead of OpenAI's xhigh, which DeepSeek serves
    // as high.
    let (out, _) = anth_to_ds_chat(json!({
        "model": "m", "max_tokens": 64000,
        "thinking": {"type": "enabled", "budget_tokens": 40000},
        "messages": [{"role": "user", "content": "hi"}]
    }));
    assert_eq!(
        out["reasoning_effort"], "high",
        "budget mapped through DeepSeek's levels"
    );
    let (out, _) = anth_to_ds_chat(json!({
        "model": "m", "max_tokens": 100, "output_config": {"effort": "max"},
        "messages": [{"role": "user", "content": "hi"}]
    }));
    assert_eq!(out["reasoning_effort"], "max");
}

#[test]
fn disabling_thinking_on_chat_uses_the_thinking_switch() {
    let (out, _) = anth_to_ds_chat(json!({
        "model": "m", "max_tokens": 100, "thinking": {"type": "disabled"},
        "messages": [{"role": "user", "content": "hi"}]
    }));
    assert_eq!(out["thinking"], json!({"type": "disabled"}));
    assert!(out.get("reasoning_effort").is_none(), "{out}");
}

#[test]
fn signatures_are_kept_apart_from_anthropics() {
    // A DeepSeek Anthropic-endpoint response: its signature is DeepSeek's.
    let resp: fastllm_protocol::anthropic::MessagesResponse = serde_json::from_value(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "deepseek-v4-pro",
        "content": [{"type": "thinking", "thinking": "hm", "signature": "ds-sig"}, {"type": "text", "text": "ok"}],
        "stop_reason": "end_turn", "stop_sequence": null, "usage": {"input_tokens": 1, "output_tokens": 1}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let mut ir = ca::decode_response(&resp, &mut d);
    DS.retag_response(&mut ir, Protocol::Anthropic);
    assert!(matches!(
        &ir.content[0],
        Part::Thinking { signature: Some(Opaque { vendor: Vendor::DeepSeek, data }), .. } if data == "ds-sig"
    ));
    // An Anthropic client gets it in the envelope, not as a bare signature
    // a real Claude would reject.
    let out = serde_json::to_value(ca::encode_response(&ir, "claude-client", &mut d)).unwrap();
    let sig = out["content"][0]["signature"].as_str().unwrap().to_owned();
    assert_eq!(sig, "fastllm-reasoning-v1:deepseek:ds-sig");

    // Replayed to DeepSeek: its own signature goes back bare, Claude's is
    // dropped, redacted thinking is removed.
    let (out, d) = {
        let mut d = Diagnostics::default();
        let req: fastllm_protocol::anthropic::MessagesRequest = serde_json::from_value(json!({
            "model": "m", "max_tokens": 100,
            "messages": [
                {"role": "user", "content": "q1"},
                {"role": "assistant", "content": [{"type": "thinking", "thinking": "hm", "signature": sig}, {"type": "text", "text": "a1"}]},
                {"role": "user", "content": "q2"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "claude", "signature": "EqClaude"},
                    {"type": "redacted_thinking", "data": "EncClaude"},
                    {"type": "text", "text": "a2"}
                ]},
                {"role": "user", "content": "q3"}
            ]
        }))
        .unwrap();
        let mut ir = ca::decode_request(&req, Protocol::Anthropic, &mut d).unwrap();
        DS.prepare_request(&mut ir, Protocol::Anthropic, &mut d);
        let mut wire =
            ca::encode_request(&ir, "deepseek-v4-pro", Protocol::Anthropic, &mut d).unwrap();
        DS.patch_anthropic(&mut wire, &ir, &mut d);
        (serde_json::to_value(wire).unwrap(), d)
    };
    let m = out["messages"].as_array().unwrap();
    assert_eq!(
        m[1]["content"][0],
        json!({"type": "thinking", "thinking": "hm", "signature": "ds-sig"})
    );
    let second = m[3]["content"].as_array().unwrap();
    assert!(
        second.iter().all(|b| b["type"] != "redacted_thinking"),
        "{second:#?}"
    );
    assert!(
        second
            .iter()
            .all(|b| b.get("signature").is_none_or(|s| s != "EqClaude")),
        "Claude's signature never reaches DeepSeek: {second:#?}"
    );
    assert!(d.has("thinking_signature_dropped"));
}

#[test]
fn stream_signatures_are_retagged() {
    let mut ev = Event::ThinkingSignature {
        index: 0,
        signature: Opaque {
            vendor: Vendor::Anthropic,
            data: "s".into(),
        },
    };
    DS.retag_event(&mut ev, Protocol::OpenAiChat);
    assert!(
        matches!(&ev, Event::ThinkingSignature { signature, .. } if signature.vendor == Vendor::Anthropic),
        "chat endpoint untouched"
    );
    DS.retag_event(&mut ev, Protocol::Anthropic);
    assert!(
        matches!(&ev, Event::ThinkingSignature { signature, .. } if signature.vendor == Vendor::DeepSeek)
    );
}

#[test]
fn generic_provider_changes_nothing() {
    let v = json!({"model": "m", "messages": [{"role": "user", "content": "go"}],
        "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}],
        "tool_choice": "required", "reasoning_effort": "xhigh"});
    let mut d = Diagnostics::default();
    let mut ir = co::decode_request(
        &serde_json::from_value(v).unwrap(),
        Protocol::Anthropic,
        &mut d,
    )
    .unwrap();
    let before = ir.clone();
    Provider::Generic.prepare_request(&mut ir, Protocol::Anthropic, &mut d);
    assert_eq!(ir, before);
    let mut req = ca::encode_request(&ir, "claude", Protocol::OpenAiChat, &mut d).unwrap();
    let encoded = serde_json::to_value(&req).unwrap();
    Provider::Generic.patch_anthropic(&mut req, &ir, &mut d);
    assert_eq!(serde_json::to_value(&req).unwrap(), encoded);
}

#[test]
fn only_the_anthropic_endpoint_is_retagged() {
    // Converters tag by protocol, so an Anthropic tag on a Chat-endpoint
    // response would be some other relay's value; leave it alone.
    let mut resp = fastllm_protocol::ir::Response {
        id: String::new(),
        model: String::new(),
        content: vec![Part::RedactedThinking(Opaque {
            vendor: Vendor::Anthropic,
            data: "x".into(),
        })],
        stop: fastllm_protocol::ir::StopReason::EndTurn,
        usage: Default::default(),
    };
    DS.retag_response(&mut resp, Protocol::OpenAiChat);
    assert!(matches!(&resp.content[0], Part::RedactedThinking(o) if o.vendor == Vendor::Anthropic));
    DS.retag_response(&mut resp, Protocol::Anthropic);
    assert!(matches!(&resp.content[0], Part::RedactedThinking(o) if o.vendor == Vendor::DeepSeek));
}
