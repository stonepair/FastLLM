//! Round-trip tests for the OpenAI Responses wire types.
//!
//! Fixtures under `official/` come from the OpenAI spec via `cargo xtask
//! extract-examples` (operation examples plus one example per stream event
//! type); the others are hand-written for stateless replay, custom tools and
//! unknown shapes.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use fastllm_protocol::common::Nullable;
use fastllm_protocol::openai_chat::{ReasoningEffort, ToolChoiceMode};
use fastllm_protocol::openai_responses::{
    ContentPart, Input, InputItem, Item, MessageContent, ReasoningSummary, Response,
    ResponseStatus, ResponsesRequest, Role, ServiceTier, StreamEvent, Tool, ToolChoice,
    ToolChoiceObject, ToolOutput,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openai_responses")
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

fn events(name: &str) -> Vec<StreamEvent> {
    load(name)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| round_trip(&format!("{name}:{}", i + 1), l).unwrap_or_else(|e| panic!("{e}")))
        .collect()
}

#[test]
fn official_fixtures_round_trip() {
    let mut paths: Vec<_> = std::fs::read_dir(dir().join("official"))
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
                .try_for_each(|(i, l)| {
                    round_trip::<StreamEvent>(&format!("{name}:{}", i + 1), l).map(drop)
                })
        } else if name.ends_with(".response.json") {
            round_trip::<Response>(&name, &text).map(drop)
        } else {
            round_trip::<ResponsesRequest>(&name, &text).map(drop)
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
fn every_core_event_type_is_typed() {
    // The spec's per-event examples: everything except hosted-tool, audio
    // and compaction events must land in a typed variant.
    for ev in events("official/event_examples.events.jsonl") {
        if let StreamEvent::Other(v) = &ev {
            let t = v["type"].as_str().unwrap();
            let hosted = [
                "audio",
                "code_interpreter_call",
                "compaction",
                "file_search_call",
                "image_generation_call",
                "mcp_",
                "shell_call",
                "web_search_call",
            ];
            assert!(
                hosted
                    .iter()
                    .any(|h| t.starts_with(&format!("response.{h}"))),
                "core event fell into Other: {t}"
            );
        }
    }
}

#[test]
fn request_replay() {
    let req: ResponsesRequest = assert_round_trip("request_replay.json");
    assert!(req.is_stream() && !req.is_stateful());
    assert_eq!(req.service_tier, Some(ServiceTier::Ultrafast));
    assert_eq!(req.store, Some(false));
    assert!(req.extra.contains_key("include"));
    let reasoning = req.reasoning.as_ref().unwrap();
    assert_eq!(reasoning.effort, Nullable::Value(ReasoningEffort::High));
    assert_eq!(reasoning.summary, Nullable::Value(ReasoningSummary::Auto));

    let Some(Input::Items(items)) = &req.input else {
        panic!("expected items")
    };
    // Messages without `type` are recognised by role.
    assert!(matches!(&items[0], InputItem::Message(m) if m.role == Role::User && m.kind.is_none()));
    assert!(matches!(&items[1], InputItem::Message(m) if m.role == Role::Developer));
    let InputItem::Item(Item::Reasoning(r)) = &items[2] else {
        panic!("expected reasoning")
    };
    assert_eq!(r.encrypted_content.as_deref(), Some("gAAAAABo-opaque-blob"));
    assert_eq!(r.summary[0].text, "Need to call the weather tool.");
    let InputItem::Item(Item::FunctionCall(fc)) = &items[3] else {
        panic!("expected function_call")
    };
    assert_eq!(
        (fc.call_id.as_str(), fc.id.as_deref()),
        ("call_01", Some("fc_01"))
    );
    assert!(
        matches!(&items[4], InputItem::Item(Item::FunctionCallOutput(o)) if matches!(o.output, ToolOutput::Text(_)))
    );
    assert!(matches!(&items[5], InputItem::Item(Item::CustomToolCall(c)) if c.input == "SELECT 1"));
    assert!(
        matches!(&items[6], InputItem::Item(Item::CustomToolCallOutput(o)) if matches!(o.output, ToolOutput::Parts(_)))
    );
    // Replayed output message.
    let InputItem::Message(m) = &items[7] else {
        panic!("expected assistant message")
    };
    assert_eq!(
        (m.role.clone(), m.id.as_deref()),
        (Role::Assistant, Some("msg_01"))
    );
    assert!(
        matches!(&m.content, MessageContent::Parts(p) if matches!(p[0], ContentPart::OutputText { .. }))
    );
    let InputItem::Message(m) = &items[8] else {
        panic!("expected user message")
    };
    let MessageContent::Parts(parts) = &m.content else {
        panic!("expected parts")
    };
    assert!(matches!(parts[0], ContentPart::InputImage { .. }));
    assert!(matches!(parts[1], ContentPart::InputFile { .. }));
    // Item references and hosted-tool calls pass through as raw JSON.
    assert!(matches!(&items[9], InputItem::Item(Item::Other(v)) if v["type"] == "item_reference"));
    assert!(
        matches!(&items[10], InputItem::Item(Item::Other(v)) if v["type"] == "web_search_call")
    );

    let tools = req.tools.as_deref().unwrap();
    assert!(matches!(&tools[0], Tool::Function(f) if f.name == "get_weather"));
    assert!(matches!(&tools[1], Tool::Custom(c) if c.name == "sql"));
    assert!(matches!(&tools[2], Tool::Other(_)));
    assert!(
        matches!(&req.tool_choice, Some(ToolChoice::Object(ToolChoiceObject::Function { name, .. })) if name == "get_weather")
    );
}

#[test]
fn request_stateful() {
    let req: ResponsesRequest = assert_round_trip("request_stateful.json");
    assert!(req.is_stateful());
    assert!(matches!(req.input, Some(Input::Text(_))));
    assert_eq!(
        req.tool_choice,
        Some(ToolChoice::Mode(ToolChoiceMode::Auto))
    );
    assert_eq!(req.service_tier, Some(ServiceTier::Other("turbo".into())));
    assert_eq!(
        req.reasoning.unwrap().effort,
        Nullable::Value(ReasoningEffort::Other("ludicrous".into()))
    );
}

#[test]
fn request_unknown_shapes_are_preserved() {
    let req: ResponsesRequest = assert_round_trip("request_unknown_shapes.json");
    assert!(
        req.is_stateful(),
        "conversation counts as server-side state"
    );
    let Some(Input::Items(items)) = &req.input else {
        panic!("expected items")
    };
    assert!(matches!(&items[0], InputItem::Item(Item::Other(_))));
    assert!(matches!(&items[1], InputItem::Message(m) if m.role == Role::Other("critic".into())));
    let InputItem::Message(m) = &items[2] else {
        panic!("expected message")
    };
    assert!(
        matches!(&m.content, MessageContent::Parts(p) if matches!(p[0], ContentPart::Other(_)))
    );
    assert!(matches!(req.tools.as_deref(), Some([Tool::Other(_)])));
    assert!(matches!(
        req.tool_choice,
        Some(ToolChoice::Object(ToolChoiceObject::Other(_)))
    ));
    assert!(req.extra.contains_key("brand_new_param"));
}

#[test]
fn official_response_has_usage() {
    let resp: Response = assert_round_trip("official/reasoning.response.json");
    assert_eq!(resp.status, Some(ResponseStatus::Completed));
    let usage = resp.usage.as_ref().unwrap();
    assert!(usage.total_tokens >= usage.input_tokens);
    assert!(
        usage
            .output_tokens_details
            .as_ref()
            .is_some_and(|d| d.reasoning_tokens > 0)
    );
    // The request's reasoning config is echoed back.
    assert!(
        resp.reasoning
            .as_ref()
            .is_some_and(|r| r.effort.as_ref().is_some())
    );
}

#[test]
fn official_stream_ends_with_usage() {
    let ev = events("official/streaming.events.jsonl");
    assert!(matches!(ev.first(), Some(StreamEvent::Created(_))));
    let Some(StreamEvent::Completed(done)) = ev.last() else {
        panic!("expected response.completed last")
    };
    assert!(done.response.usage.as_ref().is_some());
    assert!(
        ev.iter()
            .any(|e| matches!(e, StreamEvent::OutputTextDelta(_)))
    );
}

#[test]
fn stream_tool_calls_and_unknown_events() {
    let ev = events("stream_tool_calls.jsonl");
    assert!(
        matches!(&ev[0], StreamEvent::OutputItemAdded(e) if matches!(e.item, Item::FunctionCall(_)))
    );
    assert!(
        matches!(&ev[1], StreamEvent::FunctionCallArgumentsDelta(d) if d.delta == "{\"city\":")
    );
    assert!(matches!(&ev[2], StreamEvent::FunctionCallArgumentsDone(_)));
    assert!(matches!(&ev[3], StreamEvent::CustomToolCallInputDelta(_)));
    assert!(matches!(&ev[4], StreamEvent::CustomToolCallInputDone(d) if d.input == "SELECT 1"));
    assert!(matches!(&ev[5], StreamEvent::ReasoningSummaryTextDelta(_)));
    assert!(
        matches!(&ev[6], StreamEvent::Other(_)),
        "hosted-tool progress passes through"
    );
    assert!(
        matches!(&ev[7], StreamEvent::Other(_)),
        "unknown event passes through"
    );
    let StreamEvent::Error(e) = &ev[8] else {
        panic!("expected error event")
    };
    assert_eq!(e.code.as_deref(), Some("server_error"));
    assert_eq!(e.param, Nullable::Null);
}
