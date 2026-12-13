//! Round-trip tests for the OpenAI Chat Completions wire types.
//!
//! Every fixture must survive `JSON -> typed -> JSON` without losing or
//! altering anything. Comparison is on `serde_json::Value`, so key order
//! and whitespace do not matter but every field and value does.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use fastllm_protocol::common::Nullable;
use fastllm_protocol::openai_chat::{
    ChatCompletionChunk, ChatCompletionRequest, ChatCompletionResponse, Content, ContentPart,
    FinishReason, Message, ReasoningEffort, ServiceTier, Tool, ToolChoice, ToolChoiceMode,
    ToolChoiceObject,
};
use fastllm_protocol::openai_chat::{ToolCall, Usage};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/openai_chat")
        .join(name)
}

fn load(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap()
}

/// Parses `json` as `T`, re-serializes it and asserts the result is
/// semantically identical to the input.
#[track_caller]
fn assert_round_trip<T: DeserializeOwned + Serialize>(json: &str) -> T {
    let original: Value = serde_json::from_str(json).unwrap();
    let typed: T = serde_json::from_str(json).unwrap();
    let back = serde_json::to_value(&typed).unwrap();
    assert_eq!(
        back,
        original,
        "round trip changed the payload\n--- original\n{}\n--- after\n{}",
        serde_json::to_string_pretty(&original).unwrap(),
        serde_json::to_string_pretty(&back).unwrap(),
    );
    typed
}

#[test]
fn request_basic() {
    let req: ChatCompletionRequest = assert_round_trip(&load("request_basic.json"));
    assert_eq!(req.model, "gpt-4o");
    assert!(!req.is_stream());
    assert!(
        matches!(&req.messages[0], Message::System(m) if m.content == Content::Text("You are a helpful assistant.".into()))
    );
}

#[test]
fn request_full() {
    let req: ChatCompletionRequest = assert_round_trip(&load("request_full.json"));
    assert!(req.is_stream());
    assert_eq!(req.output_token_limit(), Some(1024));
    assert_eq!(req.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(req.service_tier, Some(ServiceTier::Flex));
    // Untyped parameters land in `extra`.
    for key in ["seed", "logit_bias", "metadata"] {
        assert!(req.extra.contains_key(key), "missing extra field {key}");
    }

    let Message::User(user) = &req.messages[1] else {
        panic!("expected user message")
    };
    let Content::Parts(parts) = &user.content else {
        panic!("expected parts")
    };
    assert!(matches!(parts[0], ContentPart::Text { .. }));
    assert!(matches!(parts[1], ContentPart::ImageUrl { .. }));
    assert!(matches!(parts[2], ContentPart::InputAudio { .. }));
    assert!(matches!(parts[3], ContentPart::File { .. }));

    let Message::Assistant(tool_turn) = &req.messages[2] else {
        panic!("expected assistant")
    };
    assert_eq!(tool_turn.content, Nullable::Null);
    let ToolCall::Function { function, .. } = &tool_turn.tool_calls.as_ref().unwrap()[0] else {
        panic!("expected function tool call")
    };
    assert_eq!(function.name, "get_weather");
    let ToolCall::Custom { custom, .. } = &tool_turn.tool_calls.as_ref().unwrap()[1] else {
        panic!("expected custom tool call")
    };
    assert_eq!(custom.input, "SELECT 1");

    assert!(matches!(
        req.tools.as_deref(),
        Some([Tool::Function { .. }])
    ));
    assert!(matches!(
        &req.tool_choice,
        Some(ToolChoice::Object(ToolChoiceObject::Function { function, .. })) if function.name == "get_weather"
    ));
}

#[test]
fn request_vendor_extensions_are_preserved() {
    let req: ChatCompletionRequest = assert_round_trip(&load("request_vendor_extensions.json"));

    // Unknown enum values do not fail and are kept verbatim.
    assert_eq!(req.service_tier, Some(ServiceTier::Other("turbo".into())));
    assert_eq!(
        req.reasoning_effort,
        Some(ReasoningEffort::Other("ultra".into()))
    );
    assert_eq!(
        req.tool_choice,
        Some(ToolChoice::Mode(ToolChoiceMode::Required))
    );

    // Vendor parameters stay in `extra`.
    for key in [
        "top_k",
        "enable_thinking",
        "thinking",
        "chat_template_kwargs",
    ] {
        assert!(req.extra.contains_key(key), "missing extra field {key}");
    }

    // `reasoning_content` is typed; other unknown message fields go to `extra`.
    let Message::Assistant(a) = &req.messages[1] else {
        panic!("expected assistant")
    };
    assert_eq!(a.reasoning_content.as_deref(), Some("2 plus 2 is 4."));
    assert!(a.extra.contains_key("prefix"));

    // Unknown fields on known content parts (Anthropic-style cache_control).
    let Message::User(u) = &req.messages[2] else {
        panic!("expected user")
    };
    let Content::Parts(parts) = &u.content else {
        panic!("expected parts")
    };
    let ContentPart::Text { extra, .. } = &parts[0] else {
        panic!("expected text part")
    };
    assert!(extra.contains_key("cache_control"));
}

#[test]
fn request_unknown_shapes_fall_back_to_raw_json() {
    let req: ChatCompletionRequest = assert_round_trip(&load("request_unknown_shapes.json"));

    assert!(matches!(req.messages[0], Message::Other(_)));
    let Message::User(u) = &req.messages[1] else {
        panic!("expected user")
    };
    let Content::Parts(parts) = &u.content else {
        panic!("expected parts")
    };
    assert!(matches!(parts[0], ContentPart::Other(_)));
    assert!(matches!(parts[1], ContentPart::Text { .. }));

    let tools = req.tools.as_deref().unwrap();
    assert!(matches!(tools[0], Tool::Custom { .. }));
    assert!(
        matches!(tools[1], Tool::Other(_)),
        "unknown tool type kept as raw JSON"
    );
}

#[test]
fn response_basic() {
    let resp: ChatCompletionResponse = assert_round_trip(&load("response_basic.json"));
    let choice = &resp.choices[0];
    assert_eq!(choice.finish_reason, Nullable::Value(FinishReason::Stop));
    assert_eq!(
        choice.message.content.as_deref(),
        Some("Hello! How can I help?")
    );
    // Explicit `refusal: null` is reproduced, not dropped.
    assert_eq!(choice.message.refusal, Nullable::Null);
    let usage = resp.usage.into_option().unwrap();
    assert_eq!((usage.prompt_tokens, usage.completion_tokens), (19, 10));
}

#[test]
fn response_tool_calls_with_reasoning() {
    let resp: ChatCompletionResponse = assert_round_trip(&load("response_tool_calls.json"));
    let msg = &resp.choices[0].message;
    assert_eq!(msg.content, Nullable::Null);
    assert_eq!(
        msg.reasoning_content.as_deref(),
        Some("The user wants weather data.")
    );
    // Truncated arguments are kept as-is, not validated.
    let ToolCall::Function { function, .. } = &msg.tool_calls.as_ref().unwrap()[1] else {
        panic!("expected function tool call")
    };
    assert_eq!(function.arguments, "{\"city\":\"Ber");
    // DeepSeek cache counters are preserved in `extra`.
    assert!(
        resp.usage
            .into_option()
            .unwrap()
            .extra
            .contains_key("prompt_cache_hit_tokens")
    );
}

#[test]
fn usage_tolerates_null_counters() {
    let u: Usage = serde_json::from_str(r#"{"prompt_tokens":null,"completion_tokens":3}"#).unwrap();
    assert_eq!(
        (u.prompt_tokens, u.completion_tokens, u.total_tokens),
        (0, 3, 0)
    );
}

#[test]
fn request_null_parameters_are_normalized_to_absent() {
    // Documented, intentional lossy case: see the `common` module docs.
    let req: ChatCompletionRequest =
        serde_json::from_str(r#"{"model":"m","messages":[],"temperature":null,"tools":null}"#)
            .unwrap();
    let back = serde_json::to_value(&req).unwrap();
    assert_eq!(back, serde_json::json!({"model":"m","messages":[]}));
}

#[test]
fn stream_chunks() {
    let chunks: Vec<ChatCompletionChunk> = load("stream_chunks.jsonl")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(assert_round_trip::<ChatCompletionChunk>)
        .collect();

    // First chunk: role announced, usage explicitly null.
    assert_eq!(
        chunks[0].choices[0].delta.role.as_deref(),
        Some("assistant")
    );
    assert_eq!(chunks[0].choices[0].delta.refusal, Nullable::Null);
    assert_eq!(chunks[0].usage, Nullable::Null);
    // A chunk that omits `usage` entirely stays omitted.
    assert_eq!(chunks[2].usage, Nullable::Absent);

    assert_eq!(
        chunks[2].choices[0].delta.reasoning_content.as_deref(),
        Some("thinking...")
    );
    assert!(chunks[3].choices[0].delta.extra.contains_key("reasoning"));

    let tc = &chunks[4].choices[0].delta.tool_calls.as_ref().unwrap()[0];
    assert_eq!(tc.id.as_deref(), Some("call_1"));
    let tc = &chunks[5].choices[0].delta.tool_calls.as_ref().unwrap()[0];
    assert_eq!(
        tc.id,
        Nullable::Absent,
        "continuation fragments carry no id"
    );

    assert_eq!(
        chunks[6].choices[0].finish_reason,
        Nullable::Value(FinishReason::ToolCalls)
    );

    // Usage-only chunk.
    assert!(chunks[7].choices.is_empty());
    assert_eq!(chunks[7].usage.as_ref().map(|u| u.total_tokens), Some(29));

    // Non-standard finish reason from a compatible upstream.
    assert_eq!(
        chunks[8].choices[0].finish_reason,
        Nullable::Value(FinishReason::Other("sensitive_word".into()))
    );
}
