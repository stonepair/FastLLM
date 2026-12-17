//! Round-trip tests for the Anthropic Messages wire types.
//!
//! Every fixture must survive `JSON -> typed -> JSON` unchanged (compared as
//! `serde_json::Value`). Fixtures under `official/` come from the Anthropic
//! SDK (spec examples and recorded SSE streams) via `cargo xtask
//! extract-examples`; the others are hand-written for shapes the official
//! material does not cover. Also exercise the official Rust SDK's JSON types
//! on these payloads to catch SDK compatibility changes.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use anthropic::types::messages::{
    Message as SdkMessage, MessageCreateParams, MessageStreamEvent as SdkStreamEvent,
};
use fastllm_protocol::anthropic::{
    BlockDelta, CacheControl, CacheTtl, Content, ContentBlock, Effort, ErrorResponse, ErrorType,
    ImageSource, Message, MessagesRequest, MessagesResponse, ServiceTier, Speed, StopReason,
    StreamEvent, System, SystemBlock, ThinkingConfig, Tool, ToolChoice, UsageServiceTier,
};
use fastllm_protocol::common::Nullable;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/anthropic")
}

fn load(name: &str) -> String {
    std::fs::read_to_string(dir().join(name)).unwrap()
}

fn round_trip<T: DeserializeOwned + Serialize>(name: &str, json: &str) -> Result<T, String> {
    let original: Value =
        serde_json::from_str(json).map_err(|e| format!("{name}: invalid JSON: {e}"))?;
    let typed: T =
        serde_json::from_str(json).map_err(|e| format!("{name}: does not parse: {e}"))?;
    let back = serde_json::to_value(&typed).unwrap();
    if back != original {
        return Err(format!(
            "{name}: round trip changed the payload\n--- original\n{}\n--- after\n{}",
            serde_json::to_string_pretty(&original).unwrap(),
            serde_json::to_string_pretty(&back).unwrap()
        ));
    }
    Ok(typed)
}

#[track_caller]
fn assert_round_trip<T: DeserializeOwned + Serialize>(name: &str) -> T {
    round_trip(name, &load(name)).unwrap_or_else(|e| panic!("{e}"))
}

fn round_trip_event(name: &str, json: &str) -> Result<StreamEvent, String> {
    let event = round_trip(name, json)?;
    round_trip::<SdkStreamEvent>(&format!("Rust SDK {name}"), json)?;
    Ok(event)
}

fn events(name: &str) -> Vec<StreamEvent> {
    load(name)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            round_trip_event(&format!("{name}:{}", i + 1), l).unwrap_or_else(|e| panic!("{e}"))
        })
        .collect()
}

#[test]
fn official_fixtures_round_trip() {
    let official = dir().join("official");
    let mut paths: Vec<_> = std::fs::read_dir(&official)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    assert!(
        !paths.is_empty(),
        "no fixtures; run `cargo xtask extract-examples`"
    );

    let mut failures = Vec::new();
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(path).unwrap();
        let result = if name.ends_with(".events.jsonl") {
            text.lines()
                .filter(|l| !l.trim().is_empty())
                .enumerate()
                .try_for_each(|(i, l)| round_trip_event(&format!("{name}:{}", i + 1), l).map(drop))
        } else if name.ends_with(".response.json") {
            round_trip::<MessagesResponse>(&name, &text)
                .and_then(|_| round_trip::<SdkMessage>(&format!("Rust SDK {name}"), &text))
                .map(drop)
        } else {
            round_trip::<MessagesRequest>(&name, &text)
                .and_then(|_| round_trip::<MessageCreateParams>(&format!("Rust SDK {name}"), &text))
                .map(drop)
        };
        if let Err(e) = result {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} fixtures failed:\n\n{}",
        failures.len(),
        paths.len(),
        failures.join("\n\n")
    );
}

#[test]
fn sdk_create_params_leave_stream_to_the_client_method() {
    let mut original: Value = serde_json::from_str(&load("request_full.json")).unwrap();
    let params: MessageCreateParams = serde_json::from_value(original.clone()).unwrap();
    let fields = original.as_object_mut().unwrap();
    assert_eq!(fields.remove("stream"), Some(Value::Bool(true)));
    assert_eq!(serde_json::to_value(&params).unwrap(), original);

    original.as_object_mut().unwrap().remove("max_tokens");
    assert!(serde_json::from_value::<MessageCreateParams>(original).is_err());
}

#[test]
fn request_full() {
    let req: MessagesRequest = assert_round_trip("request_full.json");
    assert!(req.is_stream());
    assert_eq!(req.max_tokens, Some(4096));
    assert_eq!(req.speed, Some(Speed::Fast));
    assert_eq!(req.service_tier, Some(ServiceTier::Auto));
    assert_eq!(
        req.metadata.as_ref().and_then(|m| m.user_id.as_deref()),
        Some("user-123")
    );
    assert_eq!(
        req.output_config.as_ref().and_then(|o| o.effort.clone()),
        Some(Effort::High)
    );
    // Removed from the spec but still sent by clients: typed, not lost.
    assert_eq!(
        req.temperature
            .as_ref()
            .and_then(serde_json::Number::as_f64),
        Some(0.2)
    );
    assert_eq!(req.top_k, Some(40));
    // Platform parameters stay in `extra`.
    assert!(req.extra.contains_key("container") && req.extra.contains_key("inference_geo"));

    let Some(System::Blocks(system)) = &req.system else {
        panic!("expected system blocks")
    };
    let SystemBlock::Text(t) = &system[0] else {
        panic!("expected text")
    };
    assert!(matches!(
        &t.cache_control,
        Some(CacheControl::Ephemeral {
            ttl: Some(CacheTtl::OneHour),
            ..
        })
    ));

    let Message::User(user) = &req.messages[0] else {
        panic!("expected user")
    };
    let Content::Blocks(blocks) = &user.content else {
        panic!("expected blocks")
    };
    let sources: Vec<_> = blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Image(i) => Some(&i.source),
            _ => None,
        })
        .collect();
    assert!(matches!(sources[0], ImageSource::Base64 { .. }));
    assert!(matches!(sources[1], ImageSource::Url { .. }));
    assert!(matches!(sources[2], ImageSource::File { .. }));
    assert!(matches!(blocks[4], ContentBlock::Document(_)));

    let Message::Assistant(asst) = &req.messages[1] else {
        panic!("expected assistant")
    };
    let Content::Blocks(blocks) = &asst.content else {
        panic!("expected blocks")
    };
    let ContentBlock::Thinking(th) = &blocks[0] else {
        panic!("expected thinking")
    };
    assert!(
        th.signature.starts_with("EqQB"),
        "signature preserved verbatim"
    );
    assert!(matches!(blocks[1], ContentBlock::RedactedThinking(_)));
    let ContentBlock::ToolUse(tu) = &blocks[3] else {
        panic!("expected tool_use")
    };
    assert_eq!(tu.input["city"], "Paris");
    assert!(tu.extra.contains_key("caller"));

    let Message::User(results) = &req.messages[2] else {
        panic!("expected user")
    };
    let Content::Blocks(blocks) = &results.content else {
        panic!("expected blocks")
    };
    let ContentBlock::ToolResult(r) = &blocks[1] else {
        panic!("expected tool_result")
    };
    assert_eq!(r.is_error, Some(true));
    assert!(
        matches!(blocks[2], ContentBlock::Other(_)),
        "server tool results pass through"
    );

    // Prefill: a final assistant turn with string content.
    assert!(
        matches!(&req.messages[3], Message::Assistant(m) if m.content == Content::Text("The answer is (".into()))
    );

    let tools = req.tools.as_deref().unwrap();
    assert!(matches!(&tools[0], Tool::Custom(t) if t.kind.is_none() && t.strict == Some(true)));
    assert!(matches!(&tools[1], Tool::Custom(t) if t.kind.as_deref() == Some("custom")));
    assert!(
        matches!(&tools[2], Tool::Other(_)),
        "server tools pass through"
    );

    assert!(matches!(
        req.tool_choice,
        Some(ToolChoice::Auto {
            disable_parallel_tool_use: Some(true),
            ..
        })
    ));
    assert!(matches!(
        req.thinking,
        Some(ThinkingConfig::Enabled {
            budget_tokens: 2048,
            ..
        })
    ));
}

#[test]
fn request_unknown_shapes_are_preserved() {
    assert_round_trip::<MessageCreateParams>("request_unknown_shapes.json");
    let req: MessagesRequest = assert_round_trip("request_unknown_shapes.json");
    assert!(matches!(req.system, Some(System::Text(_))));
    let Message::User(u) = &req.messages[0] else {
        panic!("expected user")
    };
    let Content::Blocks(blocks) = &u.content else {
        panic!("expected blocks")
    };
    assert!(matches!(blocks[0], ContentBlock::Other(_)));
    assert!(matches!(blocks[1], ContentBlock::Text(_)));
    assert!(matches!(req.messages[1], Message::Other(_)));
    assert!(matches!(req.tool_choice, Some(ToolChoice::Other(_))));
    assert!(matches!(req.thinking, Some(ThinkingConfig::Other(_))));
    assert_eq!(req.service_tier, Some(ServiceTier::Other("turbo".into())));
    assert_eq!(
        req.output_config.unwrap().effort,
        Some(Effort::Other("ludicrous".into()))
    );
    assert!(req.extra.contains_key("brand_new_param"));
}

#[test]
fn response_usage_carries_billing_detail() {
    assert_round_trip::<SdkMessage>("response_thinking_tool_use.json");
    let resp: MessagesResponse = assert_round_trip("response_thinking_tool_use.json");
    assert_eq!(resp.stop_reason, Nullable::Value(StopReason::ToolUse));
    assert_eq!(resp.stop_sequence, Nullable::Null);
    let u = &resp.usage;
    assert_eq!((u.input_tokens, u.output_tokens), (100, 50));
    assert_eq!(u.cache_creation_input_tokens, Nullable::Value(1200));
    assert_eq!(u.cache_read_input_tokens, Nullable::Value(3400));
    let cc = u.cache_creation.as_ref().unwrap();
    assert_eq!(
        (cc.ephemeral_5m_input_tokens, cc.ephemeral_1h_input_tokens),
        (200, 1000)
    );
    assert_eq!(
        u.output_tokens_details.as_ref().unwrap().thinking_tokens,
        30
    );
    assert_eq!(u.server_tool_use.as_ref().unwrap().web_search_requests, 2);
    assert_eq!(u.service_tier, Nullable::Value(UsageServiceTier::Priority));
    assert!(u.extra.contains_key("inference_geo"));
}

#[test]
fn stream_thinking_and_errors() {
    let ev = events("stream_thinking.jsonl");
    assert!(
        matches!(&ev[0], StreamEvent::MessageStart { message, .. } if message.stop_reason == Nullable::Null)
    );
    assert!(matches!(
        &ev[1],
        StreamEvent::ContentBlockStart {
            content_block: ContentBlock::Thinking(_),
            ..
        }
    ));
    assert!(matches!(
        &ev[2],
        StreamEvent::ContentBlockDelta {
            delta: BlockDelta::ThinkingDelta { .. },
            ..
        }
    ));
    assert!(matches!(
        &ev[3],
        StreamEvent::ContentBlockDelta {
            delta: BlockDelta::SignatureDelta { .. },
            ..
        }
    ));
    assert!(matches!(
        &ev[9],
        StreamEvent::ContentBlockDelta {
            delta: BlockDelta::CitationsDelta { .. },
            ..
        }
    ));
    let StreamEvent::MessageDelta { usage: Some(u), .. } = &ev[11] else {
        panic!("expected message_delta")
    };
    assert_eq!(u.output_tokens, 42);
    assert_eq!(u.input_tokens, Nullable::Absent);
    let StreamEvent::MessageDelta { delta, .. } = &ev[12] else {
        panic!("expected message_delta")
    };
    assert_eq!(
        delta.stop_reason,
        Nullable::Value(StopReason::Other("brand_new_reason".into()))
    );
    let StreamEvent::Error { error, .. } = &ev[13] else {
        panic!("expected error event")
    };
    assert_eq!(error.kind, ErrorType::OverloadedError);
}

#[test]
fn sdk_recordings_cover_ping_and_unknown_events() {
    let ev = events("official/sdk_unknown_events.events.jsonl");
    assert!(ev.iter().any(|e| matches!(e, StreamEvent::Ping { .. })));
    assert!(
        ev.iter()
            .any(|e| matches!(e, StreamEvent::Other(v) if v["type"] == "future_event"))
    );

    // `message_delta.usage` with only `output_tokens`: the other counters
    // stay absent rather than becoming 0 or null.
    let ev = events("official/sdk_message_delta_omitted_usage.events.jsonl");
    let usage = ev
        .iter()
        .find_map(|e| match e {
            StreamEvent::MessageDelta { usage: Some(u), .. } => Some(u),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.output_tokens, 8);
    assert_eq!(usage.input_tokens, Nullable::Absent);
    assert_eq!(usage.cache_read_input_tokens, Nullable::Absent);
}

#[test]
fn errors() {
    let e: ErrorResponse = assert_round_trip("error.json");
    assert_eq!(e.error.kind, ErrorType::RateLimitError);
    assert_eq!(
        e.request_id.as_deref(),
        Some("req_011CSHoEeqs5C35K2UUqR7Fy")
    );

    let e: ErrorResponse = assert_round_trip("error_unknown_type.json");
    assert_eq!(
        e.error.kind,
        ErrorType::Other("quota_exhausted_error".into())
    );
    assert!(e.error.extra.contains_key("details"));
    assert_eq!(e.request_id, Nullable::Null);
}
