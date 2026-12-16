//! Cross-format conversion tests for Gemini `generateContent` against the
//! other protocols. Cases follow Gemini's documented rules (thought
//! signatures, name-paired function responses, no empty parts) and the
//! failures the reference gateways hit.

#![allow(clippy::unwrap_used)]

use fastllm_protocol::anthropic as a;
use fastllm_protocol::convert::{anthropic as ca, gemini as cg, openai_chat as co};
use fastllm_protocol::gemini as g;
use fastllm_protocol::ir::{Diagnostics, Event, StopReason};
use fastllm_protocol::relay::{Protocol, Usage};
use serde_json::{Value, json};

const BYPASS: &str = "c2tpcF90aG91Z2h0X3NpZ25hdHVyZV92YWxpZGF0b3I=";

#[test]
fn gemini_cache_and_image_edit_options_are_not_silently_converted() {
    let mut req: g::GenerateContentRequest = serde_json::from_value(json!({
        "cache_control": {"mode": "OFF"},
        "contents": [{"parts": [{
            "inlineData": {"mimeType": "image/png", "data": "AAAA"},
            "image_metadata": {"reference_type": "MASK"}
        }]}]
    }))
    .unwrap();
    let canonical = serde_json::to_value(&req).unwrap();
    assert_eq!(canonical["cacheControl"]["mode"], "OFF");
    assert_eq!(
        canonical["contents"][0]["parts"][0]["imageMetadata"]["referenceType"],
        "MASK"
    );
    let mut d = Diagnostics::default();
    let error = cg::decode_request(&req, "gem", false, Protocol::OpenAiChat, &mut d).unwrap_err();
    assert!(error.to_string().contains("cacheControl"));

    req.cache_control = None;
    let error = cg::decode_request(&req, "gem", false, Protocol::OpenAiChat, &mut d).unwrap_err();
    assert!(error.to_string().contains("imageMetadata"));
}

/// Chat client request -> Gemini upstream request.
fn chat_to_gemini(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = co::decode_request(
        &serde_json::from_value(v).unwrap(),
        Protocol::Gemini,
        &mut d,
    )
    .unwrap();
    let out = cg::encode_request(&ir, Protocol::OpenAiChat, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

/// Anthropic client request -> Gemini upstream request.
fn anth_to_gemini(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(
        &serde_json::from_value(v).unwrap(),
        Protocol::Gemini,
        &mut d,
    )
    .unwrap();
    let out = cg::encode_request(&ir, Protocol::Anthropic, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

/// Gemini client request -> Anthropic upstream request.
fn gemini_to_anth(v: Value, stream: bool) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let req: g::GenerateContentRequest = serde_json::from_value(v).unwrap();
    let ir = cg::decode_request(&req, "models/gem", stream, Protocol::Anthropic, &mut d).unwrap();
    let out = ca::encode_request(&ir, "claude-up", Protocol::Gemini, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

/// Gemini client request -> Chat upstream request.
fn gemini_to_chat(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let req: g::GenerateContentRequest = serde_json::from_value(v).unwrap();
    let ir = cg::decode_request(&req, "gem", true, Protocol::OpenAiChat, &mut d).unwrap();
    let out = co::encode_request(&ir, "gpt-up", Protocol::Gemini, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

// ---------------------------------------------------------------------------
// Requests to a Gemini upstream
// ---------------------------------------------------------------------------

#[test]
fn chat_history_to_gemini() {
    let (out, d) = chat_to_gemini(json!({
        "model": "m",
        "max_tokens": 500,
        "temperature": 1,
        "stop": ["END"],
        "messages": [
            {"role": "system", "content": "Be terse."},
            {"role": "user", "content": [
                {"type": "text", "text": "weather?"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
            ]},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "call_A", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}},
                {"id": "call_B", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Berlin\"}"}}
            ]},
            {"role": "tool", "tool_call_id": "call_A", "content": "15C"},
            {"role": "tool", "tool_call_id": "call_B", "content": "{\"temp\": 9}"},
            {"role": "assistant", "content": ""},
            {"role": "user", "content": "thanks"}
        ],
        "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": {"type": "object", "properties": {"city": {"type": ["string", "null"]}}}}}],
        "tool_choice": {"type": "function", "function": {"name": "get_weather"}},
        "response_format": {"type": "json_object"}
    }));
    assert_eq!(out["systemInstruction"]["parts"][0]["text"], "Be terse.");
    assert!(
        out.get("model").is_none(),
        "Gemini takes the model from the URL"
    );
    let c = out["contents"].as_array().unwrap();
    assert_eq!(c.len(), 4, "the empty assistant turn is dropped: {c:#?}");
    assert_eq!(
        c[0]["parts"][1]["inlineData"],
        json!({"mimeType": "image/png", "data": "AAAA"})
    );

    // Only the first call of the step carries the placeholder signature.
    let calls = c[1]["parts"].as_array().unwrap();
    assert_eq!(c[1]["role"], "model");
    assert_eq!(
        calls[0]["functionCall"],
        json!({"name": "get_weather", "args": {"city": "Paris"}, "id": "call_A"})
    );
    assert_eq!(calls[0]["thoughtSignature"], BYPASS);
    assert!(calls[1].get("thoughtSignature").is_none());
    assert!(d.has("thought_signature_placeholder"));

    // Responses carry the call's name and an object payload.
    let results = c[2]["parts"].as_array().unwrap();
    assert_eq!(c[2]["role"], "user");
    assert_eq!(
        results[0]["functionResponse"],
        json!({"name": "get_weather", "response": {"output": "15C"}, "id": "call_A"})
    );
    assert_eq!(
        results[1]["functionResponse"]["response"],
        json!({"temp": 9})
    );

    let gc = &out["generationConfig"];
    assert_eq!(gc["maxOutputTokens"], 500);
    assert_eq!(gc["temperature"], json!(1), "integer stays an integer");
    assert_eq!(gc["stopSequences"], json!(["END"]));
    assert_eq!(gc["responseMimeType"], "application/json");
    // JSON Schema goes through untouched via parametersJsonSchema.
    let decl = &out["tools"][0]["functionDeclarations"][0];
    assert_eq!(
        decl["parametersJsonSchema"]["properties"]["city"]["type"],
        json!(["string", "null"])
    );
    assert!(decl.get("parameters").is_none());
    assert_eq!(
        out["toolConfig"]["functionCallingConfig"],
        json!({"mode": "ANY", "allowedFunctionNames": ["get_weather"]})
    );
}

#[test]
fn anthropic_thinking_to_gemini_drops_foreign_signature() {
    let (out, d) = anth_to_gemini(json!({
        "model": "m",
        "max_tokens": 4096,
        "thinking": {"type": "enabled", "budget_tokens": 2048},
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "let me look", "signature": "EqQB-anthropic"},
                {"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {"q": "x"}}
            ]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "found", "is_error": true}]}
        ],
        "tools": [{"name": "lookup", "input_schema": {"type": "object"}}]
    }));
    let model = out["contents"][1]["parts"].as_array().unwrap();
    assert_eq!(model[0], json!({"text": "let me look", "thought": true}));
    assert_eq!(
        model[1]["thoughtSignature"], BYPASS,
        "foreign signature replaced by placeholder"
    );
    assert!(d.has("thinking_signature_dropped"));
    assert_eq!(
        out["contents"][2]["parts"][0]["functionResponse"]["response"],
        json!({"output": "found", "error": true})
    );
    assert_eq!(
        out["generationConfig"]["thinkingConfig"],
        json!({"includeThoughts": true, "thinkingBudget": 2048})
    );
}

#[test]
fn unanswered_gemini_call_is_dropped_before_upstream() {
    let (out, d) = chat_to_gemini(json!({
        "model": "m",
        "messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{}"}}]},
            {"role": "user", "content": "never mind"}
        ]
    }));
    assert!(d.has("tool_call_unanswered"));
    let c = out["contents"].as_array().unwrap();
    assert!(
        c.iter().all(|m| m["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("functionCall").is_none())),
        "{c:#?}"
    );
    assert!(
        c.iter().all(|m| !m["parts"].as_array().unwrap().is_empty()),
        "no empty parts"
    );
}

#[test]
fn arbitrary_image_urls_are_rejected_for_gemini() {
    let mut d = Diagnostics::default();
    let ir = co::decode_request(
        &serde_json::from_value(
            json!({"model": "m", "messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": "https://example.com/cat.png"}}
            ]}]}),
        )
        .unwrap(),
        Protocol::Gemini,
        &mut d,
    )
    .unwrap();
    let err = cg::encode_request(&ir, Protocol::OpenAiChat, &mut d).unwrap_err();
    assert!(
        err.to_string().contains("Gemini only accepts inline data"),
        "{err}"
    );
}

// ---------------------------------------------------------------------------
// Requests from a Gemini client
// ---------------------------------------------------------------------------

#[test]
fn gemini_client_to_anthropic() {
    let (out, d) = gemini_to_anth(
        json!({
            "systemInstruction": {"parts": [{"text": "Be terse."}]},
            "contents": [
                {"role": "user", "parts": [{"text": "weather?"}]},
                {"role": "model", "parts": [
                    {"functionCall": {"name": "get_weather", "args": {"city": "Paris"}}, "thoughtSignature": "R29vZ2xlU2ln"},
                    {"functionCall": {"name": "get_weather", "args": {"city": "Berlin"}}}
                ]},
                {"role": "user", "parts": [
                    {"functionResponse": {"name": "get_weather", "response": {"temp": 15}}},
                    {"functionResponse": {"name": "get_weather", "response": {"temp": 9}}}
                ]}
            ],
            "tools": [{"functionDeclarations": [{
                "name": "get_weather",
                "parameters": {"type": "OBJECT", "properties": {"city": {"type": "STRING"}}, "required": ["city"]}
            }]}],
            "toolConfig": {"functionCallingConfig": {"mode": "ANY"}},
            "generationConfig": {"maxOutputTokens": 300, "thinkingConfig": {"thinkingBudget": 0}},
            "safetySettings": [{"category": "HARM_CATEGORY_HARASSMENT", "threshold": "BLOCK_NONE"}]
        }),
        false,
    );
    assert_eq!(out["model"], "claude-up");
    assert_eq!(out["system"], "Be terse.");
    assert_eq!(out["max_tokens"], 300);
    assert_eq!(out["tool_choice"], json!({"type": "any"}));
    assert_eq!(
        out["tools"][0]["input_schema"],
        json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
        "OpenAPI subset normalised to JSON Schema"
    );
    // Ids are synthesised and responses paired by name, in order.
    let m = out["messages"].as_array().unwrap();
    let uses: Vec<&Value> = m[1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "tool_use")
        .collect();
    assert_eq!(uses.len(), 2);
    assert_eq!(uses[0]["id"], "call_1");
    assert_eq!(uses[1]["id"], "call_2");
    let results = m[2]["content"].as_array().unwrap();
    assert_eq!(results[0]["tool_use_id"], "call_1");
    assert_eq!(results[1]["tool_use_id"], "call_2");
    assert_eq!(results[1]["content"][0]["text"], "{\"temp\":9}");
    assert!(
        m[1]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["type"] != "thinking"),
        "Google signature must not reach Anthropic: {m:#?}"
    );
    assert!(d.has("safety_settings_dropped"));
}

#[test]
fn gemini_client_streaming_flag_and_thinking_level() {
    let (out, _) = gemini_to_chat(json!({
        "contents": [{"parts": [{"text": "hi"}]}],
        "generationConfig": {"thinkingConfig": {"thinkingLevel": "HIGH"}, "responseJsonSchema": {"type": "object"}}
    }));
    assert_eq!(out["model"], "gpt-up");
    assert_eq!(out["stream"], true, "streaming comes from the URL method");
    assert_eq!(out["reasoning_effort"], "high");
    assert_eq!(out["response_format"]["type"], "json_schema");
    assert_eq!(out["messages"][0], json!({"role": "user", "content": "hi"}));
}

#[test]
fn unconvertible_gemini_requests_are_rejected() {
    for (body, why) in [
        (
            json!({"contents": [], "cachedContent": "cachedContents/1"}),
            "cachedContent",
        ),
        (
            json!({"contents": [], "generationConfig": {"candidateCount": 2}}),
            "candidateCount",
        ),
        (
            json!({"contents": [], "tools": [{"googleSearch": {}}]}),
            "googleSearch",
        ),
        (
            json!({"contents": [{"role": "model", "parts": [{"executableCode": {"language": "PYTHON", "code": "1"}}]}]}),
            "code execution",
        ),
    ] {
        let req: g::GenerateContentRequest = serde_json::from_value(body).unwrap();
        let err = cg::decode_request(
            &req,
            "gem",
            false,
            Protocol::Anthropic,
            &mut Diagnostics::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains(why), "{why}: {err}");
    }
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

fn gemini_response() -> g::GenerateContentResponse {
    serde_json::from_value(json!({
        "candidates": [{
            "content": {"role": "model", "parts": [
                {"text": "planning", "thought": true},
                {"text": "Checking."},
                {"functionCall": {"name": "get_weather", "args": {"city": "Paris"}}, "thoughtSignature": "R29vZ2xlU2ln"}
            ]},
            "finishReason": "STOP",
            "index": 0
        }],
        "usageMetadata": {"promptTokenCount": 100, "cachedContentTokenCount": 40, "candidatesTokenCount": 20, "thoughtsTokenCount": 7, "totalTokenCount": 127},
        "modelVersion": "gemini-up",
        "responseId": "resp_1"
    }))
    .unwrap()
}

#[test]
fn gemini_upstream_to_anthropic_client_keeps_signature_in_envelope() {
    let mut d = Diagnostics::default();
    let ir = cg::decode_response(&gemini_response(), &mut d);
    assert_eq!(
        ir.stop,
        StopReason::ToolUse,
        "STOP with a call means tool use"
    );
    assert_eq!(
        ir.usage,
        Usage {
            input: 60,
            cache_read: 40,
            cache_write: 0,
            output: 20,
            reasoning: 7,
            ..Usage::default()
        }
    );
    let out = serde_json::to_value(ca::encode_response(&ir, "claude-client", &mut d)).unwrap();
    assert_eq!(out["stop_reason"], "tool_use");
    let blocks = out["content"].as_array().unwrap();
    let sigs: Vec<&str> = blocks
        .iter()
        .filter_map(|b| b["signature"].as_str())
        .collect();
    assert!(
        sigs.contains(&"fastllm-reasoning-v1:google:R29vZ2xlU2ln"),
        "Google signature wrapped for the client: {blocks:#?}"
    );
    assert_eq!(
        blocks.iter().find(|b| b["type"] == "tool_use").unwrap()["id"],
        "call_1"
    );

    // The client replays the history; the envelope unwraps back to Google's
    // own signature on the way to a Gemini upstream.
    let replay: a::MessagesRequest = serde_json::from_value(json!({
        "model": "m",
        "max_tokens": 100,
        "messages": [
            {"role": "user", "content": "weather?"},
            {"role": "assistant", "content": blocks},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "call_1", "content": "15C"}]}
        ]
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(&replay, Protocol::Gemini, &mut d).unwrap();
    let up = serde_json::to_value(cg::encode_request(&ir, Protocol::Anthropic, &mut d).unwrap())
        .unwrap();
    let parts = up["contents"][1]["parts"].as_array().unwrap();
    let call = parts
        .iter()
        .find(|p| p.get("functionCall").is_some())
        .unwrap();
    assert_eq!(call["thoughtSignature"], "R29vZ2xlU2ln", "{parts:#?}");
    assert!(!d.has("thought_signature_placeholder"));
}

#[test]
fn chat_upstream_to_gemini_client() {
    let chat: fastllm_protocol::openai_chat::ChatCompletionResponse = serde_json::from_value(json!({
        "id": "chatcmpl-1", "object": "chat.completion", "created": 1, "model": "gpt-up",
        "choices": [{"index": 0, "finish_reason": "length", "message": {"role": "assistant", "content": "Hel",
            "tool_calls": [{"id": "call_9", "type": "function", "function": {"name": "f", "arguments": "{\"a\":1}"}}]}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let ir = co::decode_response(&chat, &mut d);
    let out = serde_json::to_value(cg::encode_response(&ir, "gem-client", &mut d)).unwrap();
    let c = &out["candidates"][0];
    assert_eq!(c["finishReason"], "MAX_TOKENS");
    assert_eq!(c["content"]["parts"][0], json!({"text": "Hel"}));
    assert_eq!(
        c["content"]["parts"][1]["functionCall"],
        json!({"name": "f", "args": {"a": 1}, "id": "call_9"})
    );
    assert_eq!(out["modelVersion"], "gem-client");
    assert_eq!(
        out["usageMetadata"],
        json!({"promptTokenCount": 10, "candidatesTokenCount": 3, "totalTokenCount": 13})
    );
}

#[test]
fn prompt_blocked_maps_to_content_filter() {
    let resp: g::GenerateContentResponse =
        serde_json::from_value(json!({"promptFeedback": {"blockReason": "SAFETY"}})).unwrap();
    let ir = cg::decode_response(&resp, &mut Diagnostics::default());
    assert_eq!(ir.stop, StopReason::ContentFilter);
    assert!(ir.content.is_empty());
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

fn gemini_chunks() -> Vec<g::GenerateContentResponse> {
    [
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "hm", "thought": true}]}, "index": 0}], "responseId": "r1", "modelVersion": "gemini-up"}),
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "...", "thought": true}]}, "index": 0}]}),
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "Hel"}]}, "index": 0}]}),
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "lo"}]}, "index": 0}]}),
        json!({"candidates": [{"content": {"role": "model", "parts": [
            {"functionCall": {"name": "f", "args": {"a": 1}}, "thoughtSignature": "U2ln"},
            {"functionCall": {"name": "g", "args": {}}}
        ]}, "finishReason": "STOP", "index": 0}],
        "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "thoughtsTokenCount": 2, "totalTokenCount": 17}}),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect()
}

fn decode_gemini_stream() -> Vec<Event> {
    let mut d = Diagnostics::default();
    let mut dec = cg::StreamDecoder::default();
    let mut events: Vec<Event> = gemini_chunks()
        .iter()
        .flat_map(|c| dec.decode(c, &mut d))
        .collect();
    events.extend(dec.finish());
    events
}

#[test]
fn gemini_stream_infers_blocks_from_part_kinds() {
    let events = decode_gemini_stream();
    // Every opened block is closed exactly once, in order, and indexes
    // only grow.
    let mut open: Option<u32> = None;
    let mut last = None;
    for e in &events {
        let idx = match e {
            Event::TextDelta { index, .. }
            | Event::ThinkingDelta { index, .. }
            | Event::ThinkingSignature { index, .. }
            | Event::ToolCallStart { index, .. }
            | Event::ToolArgumentsDelta { index, .. } => Some(*index),
            Event::BlockEnd { index } => {
                assert_eq!(open.take(), Some(*index), "{events:#?}");
                None
            }
            _ => None,
        };
        if let Some(i) = idx {
            if open.is_none() {
                assert!(last.is_none_or(|l| i > l), "index reused: {events:#?}");
                last = Some(i);
                open = Some(i);
            }
            assert_eq!(open, Some(i), "event outside its block: {events:#?}");
        }
    }
    assert!(open.is_none());
    let thinking: String = events
        .iter()
        .filter_map(|e| {
            if let Event::ThinkingDelta { text, .. } = e {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(thinking, "hm...");
    let calls: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|e| {
            if let Event::ToolCallStart { id, name, .. } = e {
                Some((id.as_str(), name.as_str()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(calls, [("call_1", "f"), ("call_2", "g")]);
    assert!(matches!(
        events.last(),
        Some(Event::Stop(StopReason::ToolUse))
    ));
    assert!(events.contains(&Event::Usage(Usage {
        input: 10,
        cache_read: 0,
        cache_write: 0,
        output: 5,
        reasoning: 2,
        ..Usage::default()
    })));
}

#[test]
fn gemini_stream_to_anthropic_client() {
    let mut d = Diagnostics::default();
    let mut enc = ca::StreamEncoder::new("claude-client");
    let mut out: Vec<Value> = Vec::new();
    for e in decode_gemini_stream() {
        out.extend(
            enc.encode(e, &mut d)
                .iter()
                .map(|e| serde_json::to_value(e).unwrap()),
        );
    }
    out.extend(
        enc.finish()
            .iter()
            .map(|e| serde_json::to_value(e).unwrap()),
    );
    let sigs: Vec<&str> = out
        .iter()
        .filter(|e| e["delta"]["type"] == "signature_delta")
        .filter_map(|e| e["delta"]["signature"].as_str())
        .collect();
    assert!(
        sigs.contains(&"fastllm-reasoning-v1:google:U2ln"),
        "{out:#?}"
    );
    let tool_args: String = out
        .iter()
        .filter(|e| e["delta"]["type"] == "input_json_delta")
        .filter_map(|e| e["delta"]["partial_json"].as_str())
        .collect();
    assert_eq!(tool_args, "{\"a\":1}{}");
    let stop = out.iter().find(|e| e["type"] == "message_delta").unwrap();
    assert_eq!(stop["delta"]["stop_reason"], "tool_use");
    assert_eq!(out.last().unwrap()["type"], "message_stop");
}

#[test]
fn anthropic_stream_to_gemini_client() {
    let anth: Vec<a::StreamEvent> = [
        json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-up", "content": [], "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": 12, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "ok"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "EqAnth"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"a\":"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "1}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null}, "usage": {"output_tokens": 9}}),
        json!({"type": "message_stop"}),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect();
    let mut d = Diagnostics::default();
    let mut dec = ca::StreamDecoder::default();
    let mut enc = cg::StreamEncoder::new("gem-client");
    let mut chunks: Vec<Value> = Vec::new();
    for ev in &anth {
        for e in dec.decode(ev, &mut d) {
            chunks.extend(
                enc.encode(e, &mut d)
                    .iter()
                    .map(|c| serde_json::to_value(c).unwrap()),
            );
        }
    }
    chunks.extend(
        enc.finish()
            .iter()
            .map(|c| serde_json::to_value(c).unwrap()),
    );

    let parts: Vec<&Value> = chunks
        .iter()
        .flat_map(|c| c["candidates"][0]["content"]["parts"].as_array().unwrap())
        .collect();
    assert_eq!(*parts[0], json!({"text": "ok", "thought": true}));
    assert_eq!(
        parts[1]["functionCall"],
        json!({"name": "f", "args": {"a": 1}, "id": "toolu_1"}),
        "call sent whole, once its arguments are complete"
    );
    assert_eq!(
        parts[1]["thoughtSignature"], "fastllm-reasoning-v1:anthropic:EqAnth",
        "foreign signature replayable by the client"
    );
    let last = chunks.last().unwrap();
    assert_eq!(last["candidates"][0]["finishReason"], "STOP");
    assert_eq!(last["usageMetadata"]["promptTokenCount"], 12);
    assert_eq!(last["usageMetadata"]["candidatesTokenCount"], 9);
    assert!(chunks.iter().all(|c| c["modelVersion"] == "gem-client"));
}

#[test]
fn empty_upstream_stream_still_produces_a_final_gemini_chunk() {
    let mut enc = cg::StreamEncoder::new("gem");
    let out = enc.finish();
    assert_eq!(out.len(), 1);
    assert!(enc.finish().is_empty(), "finish is idempotent");
    let v = serde_json::to_value(&out[0]).unwrap();
    assert_eq!(v["candidates"][0]["finishReason"], "STOP");
}

#[test]
fn gemini_client_replaying_placeholder_does_not_forge_a_signature() {
    // A Gemini client replays the placeholder the gateway sent upstream on
    // an earlier turn; it must not turn into a "Google" signature.
    let req: g::GenerateContentRequest = serde_json::from_value(json!({"contents": [
        {"role": "user", "parts": [{"text": "go"}]},
        {"role": "model", "parts": [{"functionCall": {"name": "f", "args": {}}, "thoughtSignature": BYPASS}]},
        {"role": "user", "parts": [{"functionResponse": {"name": "f", "response": {"ok": true}}}]}
    ]}))
    .unwrap();
    let ir = cg::decode_request(
        &req,
        "gem",
        false,
        Protocol::Anthropic,
        &mut Diagnostics::default(),
    )
    .unwrap();
    assert!(
        ir.messages[1]
            .content
            .iter()
            .all(|p| !matches!(p, fastllm_protocol::ir::Part::Thinking { .. })),
        "{:#?}",
        ir.messages[1]
    );
}

#[test]
fn user_turn_thoughts_are_not_sent_to_gemini() {
    // Only model turns may carry thought parts.
    let mut d = Diagnostics::default();
    let req: g::GenerateContentRequest = serde_json::from_value(json!({"contents": [
        {"role": "user", "parts": [{"text": "musing", "thought": true}, {"text": "hi"}]}
    ]}))
    .unwrap();
    let ir = cg::decode_request(&req, "gem", false, Protocol::Gemini, &mut d).unwrap();
    let out =
        serde_json::to_value(cg::encode_request(&ir, Protocol::Gemini, &mut d).unwrap()).unwrap();
    assert_eq!(out["contents"][0]["parts"], json!([{"text": "hi"}]));
}

#[test]
fn tool_use_prompt_tokens_count_as_input() {
    let resp: g::GenerateContentResponse = serde_json::from_value(json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": "x"}]}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 10, "toolUsePromptTokenCount": 5, "candidatesTokenCount": 1}
    }))
    .unwrap();
    assert_eq!(
        cg::decode_response(&resp, &mut Diagnostics::default())
            .usage
            .input,
        15
    );
}

#[test]
fn nullable_openapi_schema_becomes_json_schema_union() {
    let (out, _) = gemini_to_anth(
        json!({
            "contents": [{"parts": [{"text": "hi"}]}],
            "tools": [{"functionDeclarations": [{"name": "f", "parameters": {"type": "OBJECT", "properties": {"n": {"type": "INTEGER", "nullable": true}}}}]}]
        }),
        false,
    );
    assert_eq!(
        out["tools"][0]["input_schema"]["properties"]["n"],
        json!({"type": ["integer", "null"]})
    );
}
