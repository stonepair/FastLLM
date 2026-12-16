//! Cross-format conversion tests for phase one: Anthropic ↔ OpenAI Chat.
//!
//! Each test converts with the real wire types on both sides, so a failure
//! points at a semantic loss, not a JSON formatting difference.

#![allow(clippy::unwrap_used)]

use fastllm_protocol::anthropic as a;
use fastllm_protocol::convert::{anthropic as ca, openai_chat as co};
use fastllm_protocol::ir::{
    Diagnostics, Event, Message, Opaque, Part, Request, Role, StopReason, Vendor,
};
use fastllm_protocol::openai_chat as o;
use fastllm_protocol::relay::{Protocol, Usage};
use serde_json::{Value, json};

fn anth_req(v: Value) -> a::MessagesRequest {
    serde_json::from_value(v).unwrap()
}

fn chat_req(v: Value) -> o::ChatCompletionRequest {
    serde_json::from_value(v).unwrap()
}

/// Anthropic client request -> OpenAI Chat upstream request, as JSON.
fn anth_to_chat(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(&anth_req(v), Protocol::OpenAiChat, &mut d).unwrap();
    let out = co::encode_request(&ir, "upstream-model", Protocol::Anthropic, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

/// OpenAI Chat client request -> Anthropic upstream request, as JSON.
fn chat_to_anth(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = co::decode_request(&chat_req(v), Protocol::Anthropic, &mut d).unwrap();
    let out = ca::encode_request(&ir, "claude-up", Protocol::OpenAiChat, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[test]
fn anthropic_tool_conversation_to_chat() {
    let (out, d) = anth_to_chat(json!({
        "model": "claude-x",
        "max_tokens": 1024,
        "system": [{"type": "text", "text": "Be terse.", "cache_control": {"type": "ephemeral"}}],
        "messages": [
            {"role": "user", "content": "Weather in Paris and Berlin?"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "Checking."},
                {"type": "tool_use", "id": "toolu_A", "name": "get_weather", "input": {"city": "Paris"}},
                {"type": "tool_use", "id": "toolu_B", "name": "get_weather", "input": {"city": "Berlin"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_A", "content": "15C"},
                {"type": "tool_result", "tool_use_id": "toolu_B", "content": [{"type": "text", "text": "9C"}], "is_error": false},
                {"type": "text", "text": "Which is warmer?"}
            ]}
        ],
        "tools": [{"name": "get_weather", "description": "Weather", "input_schema": {"type": "object"}}],
        "tool_choice": {"type": "any", "disable_parallel_tool_use": true},
        "stop_sequences": ["END"],
        "temperature": 1,
        "metadata": {"user_id": "u-1"},
        "stream": true
    }));
    assert_eq!(out["model"], "upstream-model");
    assert_eq!(
        out["messages"][0],
        json!({"role": "system", "content": "Be terse."})
    );
    assert_eq!(
        out["messages"][1],
        json!({"role": "user", "content": "Weather in Paris and Berlin?"})
    );
    let asst = &out["messages"][2];
    assert_eq!(asst["content"], "Checking.");
    assert_eq!(asst["tool_calls"][0]["id"], "toolu_A");
    assert_eq!(
        asst["tool_calls"][0]["function"]["arguments"],
        r#"{"city":"Paris"}"#
    );
    assert_eq!(asst["tool_calls"][1]["id"], "toolu_B");
    // Each tool_result becomes its own `tool` message, before the user text.
    assert_eq!(
        out["messages"][3],
        json!({"role": "tool", "tool_call_id": "toolu_A", "content": "15C"})
    );
    assert_eq!(
        out["messages"][4],
        json!({"role": "tool", "tool_call_id": "toolu_B", "content": "9C"})
    );
    assert_eq!(
        out["messages"][5],
        json!({"role": "user", "content": "Which is warmer?"})
    );
    assert_eq!(out["tool_choice"], "required");
    assert_eq!(out["parallel_tool_calls"], false);
    assert_eq!(out["stop"], "END");
    assert_eq!(out["temperature"], 1, "integer form preserved");
    assert_eq!(out["user"], "u-1");
    assert_eq!(
        out["stream_options"]["include_usage"], true,
        "streams must report usage for billing"
    );
    assert!(d.has("cache_control_dropped"));
}

#[test]
fn anthropic_tool_result_status_preserves_failure_and_rejects_running() {
    let mut req = json!({
        "model": "claude-x",
        "max_tokens": 100,
        "messages": [
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "status": "failed", "content": "offline"}
            ]}
        ]
    });
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(&anth_req(req.clone()), Protocol::OpenAiChat, &mut d).unwrap();
    assert!(ir.messages.iter().flat_map(|m| &m.content).any(|part| {
        matches!(part, Part::ToolResult(result) if result.call_id == "toolu_1" && result.is_error)
    }));

    req["messages"][1]["content"][0]["status"] = json!("running");
    let error = ca::decode_request(&anth_req(req), Protocol::OpenAiChat, &mut d).unwrap_err();
    assert!(error.to_string().contains("status `running`"));
}

#[test]
fn chat_tool_conversation_to_anthropic() {
    let (out, d) = chat_to_anth(json!({
        "model": "gpt-x",
        "messages": [
            {"role": "system", "content": "Be terse."},
            {"role": "user", "content": [
                {"type": "text", "text": "What is this?"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBOR"}}
            ]},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "call.1", "type": "function", "function": {"name": "lookup", "arguments": "{\"q\":\"cat\"}"}},
                {"id": "call.2", "type": "function", "function": {"name": "lookup", "arguments": "{\"q\":"}}
            ]},
            {"role": "tool", "tool_call_id": "call.1", "content": "a cat"},
            {"role": "tool", "tool_call_id": "call.2", "content": "error: bad args"},
            {"role": "developer", "content": "Answer in French."}
        ],
        "tools": [{"type": "function", "function": {"name": "lookup", "parameters": {"type": "object"}}}],
        "tool_choice": {"type": "function", "function": {"name": "lookup"}},
        "max_completion_tokens": 500
    }));
    assert_eq!(out["model"], "claude-up");
    assert_eq!(out["max_tokens"], 500);
    assert_eq!(
        out["system"], "Be terse.\n\nAnswer in French.",
        "mid-conversation developer message folded"
    );
    let user = &out["messages"][0]["content"];
    assert_eq!(
        user[1]["source"],
        json!({"type": "base64", "media_type": "image/png", "data": "iVBOR"}),
        "data URL -> base64 source"
    );
    let asst = &out["messages"][1];
    assert_eq!(asst["role"], "assistant");
    assert_eq!(
        asst["content"][0]["id"], "call_1",
        "`.` is not valid in Anthropic ids"
    );
    assert_eq!(asst["content"][0]["input"], json!({"q": "cat"}));
    assert_eq!(
        asst["content"][1]["input"],
        json!({"_raw": "{\"q\":"}),
        "broken JSON is wrapped, not rejected"
    );
    // Both tool messages land in ONE user message, ids rewritten consistently.
    let results = &out["messages"][2];
    assert_eq!(results["role"], "user");
    assert_eq!(results["content"][0]["tool_use_id"], "call_1");
    assert_eq!(results["content"][1]["tool_use_id"], "call_2");
    assert_eq!(out["messages"].as_array().unwrap().len(), 3);
    assert_eq!(
        out["tool_choice"],
        json!({"type": "tool", "name": "lookup"})
    );
    assert!(d.has("tool_call_id_rewritten"));
    assert!(d.has("tool_arguments_not_json"));
    assert!(d.has("system_message_folded"));
}

#[test]
fn thinking_signatures_stay_with_their_vendor() {
    // Anthropic history with signed thinking, sent to an OpenAI upstream.
    let anth = json!({
        "model": "claude-x", "max_tokens": 4000,
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "Let me think.", "signature": "SIG"},
                {"type": "redacted_thinking", "data": "ENC"},
                {"type": "text", "text": "Hello"}
            ]},
            {"role": "user", "content": "again"}
        ],
        "thinking": {"type": "enabled", "budget_tokens": 2048}
    });
    let (out, d) = anth_to_chat(anth.clone());
    assert_eq!(
        out["messages"][1]["reasoning_content"], "Let me think.",
        "readable reasoning carried over"
    );
    assert!(
        !out.to_string().contains("SIG") && !out.to_string().contains("ENC"),
        "opaque data never leaves its vendor"
    );
    assert!(d.has("thinking_signature_dropped"));
    assert_eq!(out["reasoning_effort"], "medium", "budget 2048 -> medium");

    // OpenAI reasoning_content sent to Anthropic: unsigned, so dropped.
    let (out, d) = chat_to_anth(json!({
        "model": "m", "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "Hello", "reasoning_content": "foreign thoughts"},
            {"role": "user", "content": "again"}
        ]
    }));
    assert!(
        !out.to_string().contains("foreign thoughts"),
        "Anthropic rejects unsigned thinking blocks"
    );
    assert!(d.has("thinking_dropped"));
}

#[test]
fn reasoning_and_max_tokens_to_anthropic() {
    let (out, d) = chat_to_anth(json!({
        "model": "m", "messages": [{"role": "user", "content": "x"}],
        "reasoning_effort": "high", "max_tokens": 1000, "temperature": 0.5
    }));
    assert_eq!(
        out["thinking"],
        json!({"type": "enabled", "budget_tokens": 24576})
    );
    assert_eq!(out["max_tokens"], 24576 + 1024, "raised above the budget");
    assert!(
        out.get("temperature").is_none(),
        "not allowed with thinking"
    );
    assert!(d.has("max_tokens_raised") && d.has("sampling_dropped_with_thinking"));

    let (out, d) =
        chat_to_anth(json!({"model": "m", "messages": [{"role": "user", "content": "x"}]}));
    assert_eq!(out["max_tokens"], 8192, "Anthropic requires max_tokens");
    assert!(d.has("max_tokens_defaulted"));
}

#[test]
fn structured_output_both_ways() {
    let (out, _) = chat_to_anth(json!({
        "model": "m", "messages": [{"role": "user", "content": "x"}],
        "response_format": {"type": "json_schema", "json_schema": {"name": "w", "schema": {"type": "object", "required": ["a"]}}}
    }));
    assert_eq!(
        out["output_config"]["format"],
        json!({"type": "json_schema", "schema": {"type": "object", "required": ["a"]}})
    );
    let (out, _) = anth_to_chat(json!({
        "model": "m", "max_tokens": 10, "messages": [{"role": "user", "content": "x"}],
        "output_config": {"format": {"type": "json_schema", "schema": {"type": "object"}}}
    }));
    assert_eq!(out["response_format"]["type"], "json_schema");
    assert_eq!(
        out["response_format"]["json_schema"]["schema"],
        json!({"type": "object"})
    );
}

#[test]
fn unconvertible_requests_are_rejected_with_a_reason() {
    let anth_cases = [
        (
            "server tool",
            json!({"model":"m","max_tokens":1,"messages":[],"tools":[{"type":"web_search_20250305","name":"web_search"}]}),
        ),
        (
            "bad tool name",
            json!({"model":"m","max_tokens":1,"messages":[],"tools":[{"name":"has space","input_schema":{}}]}),
        ),
        (
            "server tool result",
            json!({"model":"m","max_tokens":1,"messages":[{"role":"user","content":[{"type":"web_search_tool_result","tool_use_id":"s","content":[]}]}]}),
        ),
    ];
    for (what, v) in anth_cases {
        let err = ca::decode_request(
            &anth_req(v),
            Protocol::OpenAiChat,
            &mut Diagnostics::default(),
        )
        .unwrap_err();
        assert!(!err.reason.is_empty(), "{what}");
    }
    let chat_cases = [
        ("n > 1", json!({"model":"m","messages":[],"n":2})),
        (
            "audio input",
            json!({"model":"m","messages":[{"role":"user","content":[{"type":"input_audio","input_audio":{"data":"x","format":"wav"}}]}]}),
        ),
        (
            "custom tool",
            json!({"model":"m","messages":[],"tools":[{"type":"custom","custom":{"name":"x"}}]}),
        ),
        (
            "audio output",
            json!({"model":"m","messages":[],"audio":{"voice":"alloy"}}),
        ),
    ];
    for (what, v) in chat_cases {
        let err = co::decode_request(
            &chat_req(v),
            Protocol::Anthropic,
            &mut Diagnostics::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("openai_chat") && err.to_string().contains("anthropic"),
            "{what}: {err}"
        );
    }
    // Another vendor's file id cannot be sent to Anthropic.
    let mut d = Diagnostics::default();
    let ir = co::decode_request(
        &chat_req(json!({"model":"m","messages":[{"role":"user","content":[{"type":"file","file":{"file_id":"file-abc"}}]}]})),
        Protocol::Anthropic,
        &mut d,
    )
    .unwrap();
    assert!(ca::encode_request(&ir, "m", Protocol::OpenAiChat, &mut d).is_err());
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

#[test]
fn chat_response_to_anthropic_client() {
    let resp: o::ChatCompletionResponse = serde_json::from_value(json!({
        "id": "chatcmpl-1", "object": "chat.completion", "created": 1, "model": "gpt-real",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": "Let me check.", "reasoning_content": "thinking",
            "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}}]
        }}],
        "usage": {"prompt_tokens": 100, "completion_tokens": 50,
                  "prompt_tokens_details": {"cached_tokens": 30}, "completion_tokens_details": {"reasoning_tokens": 20}}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let ir = co::decode_response(&resp, &mut d);
    let out = serde_json::to_value(ca::encode_response(&ir, "claude-alias", &mut d)).unwrap();
    assert_eq!(
        out["model"], "claude-alias",
        "client sees the model it asked for"
    );
    assert_eq!(out["stop_reason"], "tool_use");
    // Unsigned upstream reasoning is shown as a thinking block whose
    // signature is a gateway envelope, so it survives the client's replay.
    assert_eq!(out["content"][0]["type"], "thinking");
    assert_eq!(out["content"][0]["thinking"], "thinking");
    assert_eq!(out["content"][0]["signature"], "fastllm-reasoning-v1:none");
    assert_eq!(out["content"][1]["text"], "Let me check.");
    assert_eq!(out["content"][2]["type"], "tool_use");
    assert_eq!(out["content"][2]["input"], json!({"city": "Paris"}));
    // OpenAI: 100 prompt incl. 30 cached; Anthropic: input excludes cache.
    assert_eq!(out["usage"]["input_tokens"], 70);
    assert_eq!(out["usage"]["cache_read_input_tokens"], 30);
    assert_eq!(
        out["usage"]["output_tokens"], 50,
        "reasoning counted as output"
    );
}

#[test]
fn anthropic_response_to_chat_client() {
    let resp: a::MessagesResponse = serde_json::from_value(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-real",
        "content": [
            {"type": "thinking", "thinking": "hmm", "signature": "SIG"},
            {"type": "text", "text": "Answer."},
            {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {"a": 1}}
        ],
        "stop_reason": "tool_use", "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 90, "cache_creation_input_tokens": 3}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let ir = ca::decode_response(&resp, &mut d);
    assert_eq!(
        ir.usage,
        Usage {
            input: 10,
            cache_read: 90,
            cache_write: 3,
            output: 5,
            reasoning: 0,
            ..Usage::default()
        }
    );
    let out = serde_json::to_value(co::encode_response(&ir, "gpt-alias", 42, &mut d)).unwrap();
    let msg = &out["choices"][0]["message"];
    assert_eq!(msg["content"], "Answer.");
    assert_eq!(msg["reasoning_content"], "hmm");
    assert_eq!(msg["tool_calls"][0]["function"]["arguments"], r#"{"a":1}"#);
    assert_eq!(out["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        out["usage"]["prompt_tokens"], 103,
        "OpenAI prompt total includes cache read and write"
    );
    assert_eq!(out["usage"]["prompt_tokens_details"]["cached_tokens"], 90);
    assert!(!out.to_string().contains("SIG"));
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

fn chat_chunks(lines: &[Value]) -> Vec<o::ChatCompletionChunk> {
    lines
        .iter()
        .map(|v| serde_json::from_value(v.clone()).unwrap())
        .collect()
}

/// Upstream Chat chunks -> Anthropic client events.
fn chat_stream_to_anthropic(chunks: &[o::ChatCompletionChunk]) -> Vec<Value> {
    let mut d = Diagnostics::default();
    let mut dec = co::StreamDecoder::default();
    let mut enc = ca::StreamEncoder::new("claude-alias");
    let mut out = Vec::new();
    for c in chunks {
        for ev in dec.decode(c, &mut d) {
            out.extend(enc.encode(ev, &mut d));
        }
    }
    for ev in dec.finish() {
        out.extend(enc.encode(ev, &mut d));
    }
    out.extend(enc.finish());
    out.into_iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect()
}

#[test]
fn chat_stream_to_anthropic_events() {
    let chunks = chat_chunks(&[
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"think"},"finish_reason":null}]}),
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{"content":"Hel"},"finish_reason":null}]}),
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{"content":"lo"},"finish_reason":null}]}),
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"f","arguments":""}}]},"finish_reason":null}]}),
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\":"}}]},"finish_reason":null}]}),
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]},"finish_reason":null}]}),
        json!({"id":"c1","model":"gpt","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"id":"c1","model":"gpt","choices":[],"usage":{"prompt_tokens":20,"completion_tokens":7}}),
    ]);
    let ev = chat_stream_to_anthropic(&chunks);
    let types: Vec<&str> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        [
            "message_start",
            // thinking: delta, then the replayable signature, then stop
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            // text
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            // tool
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
        ]
    );
    assert_eq!(ev[0]["message"]["model"], "claude-alias");
    assert_eq!(ev[1]["content_block"]["type"], "thinking");
    assert_eq!(
        ev[3]["delta"],
        json!({"type": "signature_delta", "signature": "fastllm-reasoning-v1:none"}),
        "unsigned upstream reasoning gets a gateway envelope the client can replay"
    );
    assert_eq!(ev[5]["index"], 1);
    assert_eq!(ev[6]["delta"], json!({"type": "text_delta", "text": "Hel"}));
    assert_eq!(
        ev[9]["content_block"],
        json!({"type": "tool_use", "id": "call_1", "name": "f", "input": {}})
    );
    assert_eq!(
        ev[11]["delta"],
        json!({"type": "input_json_delta", "partial_json": "1}"})
    );
    assert_eq!(ev[13]["delta"]["stop_reason"], "tool_use");
    assert_eq!(ev[13]["usage"]["output_tokens"], 7);
    assert_eq!(ev[13]["usage"]["input_tokens"], 20);
    // Every event parses as a valid Anthropic stream event.
    for e in &ev {
        let _: a::StreamEvent = serde_json::from_value(e.clone()).unwrap();
    }
}

#[test]
fn anthropic_stream_to_chat_chunks() {
    let events: Vec<a::StreamEvent> = [
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":12,"output_tokens":1,"cache_read_input_tokens":8}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"ping"}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"f","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":9}}),
        json!({"type":"message_stop"}),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect();

    let mut d = Diagnostics::default();
    let mut dec = ca::StreamDecoder::default();
    let mut enc = co::StreamEncoder::new("gpt-alias", 7);
    let mut chunks = Vec::new();
    for e in &events {
        for ev in dec.decode(e, &mut d) {
            chunks.extend(enc.encode(ev, &mut d));
        }
    }
    chunks.extend(enc.finish());
    let v: Vec<Value> = chunks
        .iter()
        .map(|c| serde_json::to_value(c).unwrap())
        .collect();

    assert_eq!(v[0]["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(v[0]["choices"][0]["delta"]["reasoning_content"], "hmm");
    assert_eq!(v[0]["model"], "gpt-alias");
    assert_eq!(v[1]["choices"][0]["delta"]["content"], "Hi");
    assert_eq!(
        v[2]["choices"][0]["delta"]["tool_calls"][0]["id"],
        "toolu_1"
    );
    assert_eq!(
        v[2]["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
        "f"
    );
    assert_eq!(
        v[3]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
        "{\"a\":1}"
    );
    let fin = &v[v.len() - 2];
    assert_eq!(fin["choices"][0]["finish_reason"], "tool_calls");
    let usage = &v[v.len() - 1];
    assert!(
        usage["choices"].as_array().unwrap().is_empty(),
        "usage-only final chunk"
    );
    assert_eq!(
        usage["usage"]["prompt_tokens"], 20,
        "12 uncached + 8 cache read"
    );
    assert_eq!(usage["usage"]["completion_tokens"], 9);
    assert!(!v.iter().any(|c| c.to_string().contains("SIG")));
    assert!(d.has("thinking_signature_dropped"));
}

#[test]
fn ir_round_trip_keeps_anthropic_signature() {
    // Anthropic -> IR -> Anthropic keeps the signature: same vendor.
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(
        &anth_req(json!({"model":"m","max_tokens":5000,"messages":[
            {"role":"user","content":"hi"},
            {"role":"assistant","content":[{"type":"thinking","thinking":"t","signature":"SIG"}]}
        ],"thinking":{"type":"enabled","budget_tokens":2048}})),
        Protocol::Anthropic,
        &mut d,
    )
    .unwrap();
    assert!(
        matches!(&ir.messages[1].content[0], Part::Thinking { signature: Some(s), .. } if s.data == "SIG")
    );
    let out =
        serde_json::to_value(ca::encode_request(&ir, "m", Protocol::Anthropic, &mut d).unwrap())
            .unwrap();
    assert_eq!(
        out["messages"][1]["content"][0],
        json!({"type": "thinking", "thinking": "t", "signature": "SIG"})
    );
    assert_eq!(out["thinking"]["budget_tokens"], 2048);
}

#[test]
fn stream_error_event_is_forwarded() {
    let mut d = Diagnostics::default();
    let mut dec = ca::StreamDecoder::default();
    let ev: a::StreamEvent = serde_json::from_value(
        json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
    )
    .unwrap();
    assert_eq!(
        dec.decode(&ev, &mut d),
        vec![Event::Error {
            message: "Overloaded".into()
        }]
    );
    let mut enc = ca::StreamEncoder::new("m");
    let out = enc.encode(Event::Stop(StopReason::MaxTokens), &mut d);
    assert!(out.is_empty());
    let tail: Vec<Value> = enc
        .finish()
        .into_iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert_eq!(
        tail[0]["type"], "message_start",
        "a stream with no content still starts properly"
    );
    assert_eq!(tail[1]["delta"]["stop_reason"], "max_tokens");
}

#[test]
fn adjacent_same_role_turns_are_merged_for_anthropic() {
    // IR built directly: two user turns in a row (e.g. a tool result turn
    // followed by a text turn from another source protocol).
    let ir = Request {
        model: "m".into(),
        messages: vec![
            Message {
                role: Role::User,
                content: vec![Part::Text("a".into())],
            },
            Message {
                role: Role::User,
                content: vec![Part::Text("b".into())],
            },
            Message {
                role: Role::Assistant,
                content: vec![Part::Text("c".into())],
            },
        ],
        ..Request::default()
    };
    let out = serde_json::to_value(
        ca::encode_request(&ir, "m", Protocol::OpenAiChat, &mut Diagnostics::default()).unwrap(),
    )
    .unwrap();
    let msgs = out["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2, "Anthropic requires alternating roles");
    assert_eq!(msgs[0]["content"].as_array().unwrap().len(), 2);
}

#[test]
fn foreign_signed_reasoning_is_not_replayed_to_anthropic() {
    // Reasoning signed by another vendor (e.g. Gemini thoughtSignature).
    let ir = Request {
        model: "m".into(),
        messages: vec![
            Message {
                role: Role::User,
                content: vec![Part::Text("hi".into())],
            },
            Message {
                role: Role::Assistant,
                content: vec![
                    Part::Thinking {
                        text: "t".into(),
                        signature: Some(Opaque {
                            vendor: Vendor::Google,
                            data: "GSIG".into(),
                        }),
                    },
                    Part::RedactedThinking(Opaque {
                        vendor: Vendor::OpenAi,
                        data: "OENC".into(),
                    }),
                    Part::Text("ok".into()),
                ],
            },
        ],
        ..Request::default()
    };
    let mut d = Diagnostics::default();
    let out = serde_json::to_value(ca::encode_request(&ir, "m", Protocol::Gemini, &mut d).unwrap())
        .unwrap();
    let s = out.to_string();
    assert!(!s.contains("GSIG") && !s.contains("OENC"), "{s}");
    assert_eq!(
        out["messages"][1]["content"],
        json!([{"type": "text", "text": "ok"}])
    );
    assert!(d.has("thinking_dropped") && d.has("thinking_signature_dropped"));
}

#[test]
fn deepseek_reasoning_survives_an_anthropic_client_round_trip() {
    // Turn 1: Chat upstream (DeepSeek-style) answers with reasoning + a call.
    let resp: o::ChatCompletionResponse = serde_json::from_value(json!({
        "id": "c", "object": "chat.completion", "created": 1, "model": "deepseek",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": null, "reasoning_content": "need the tool",
            "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "f", "arguments": "{}"}}]
        }}]
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let to_client = serde_json::to_value(ca::encode_response(
        &co::decode_response(&resp, &mut d),
        "m",
        &mut d,
    ))
    .unwrap();

    // Turn 2: the Anthropic client replays those blocks verbatim with a result.
    let (out, _) = anth_to_chat(json!({
        "model": "m", "max_tokens": 100,
        "messages": [
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": to_client["content"]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "call_1", "content": "ok"}]}
        ]
    }));
    let asst = &out["messages"][1];
    assert_eq!(
        asst["reasoning_content"], "need the tool",
        "DeepSeek requires it back on tool-call turns"
    );
    assert_eq!(asst["tool_calls"][0]["id"], "call_1");
    assert!(
        !out.to_string().contains("fastllm-reasoning"),
        "the envelope never reaches an upstream"
    );
}

#[test]
fn gateway_envelope_is_never_sent_to_anthropic() {
    // A client replays an envelope-signed block to an Anthropic upstream:
    // Anthropic would reject the signature, so the block is dropped.
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(
        &anth_req(json!({"model":"m","max_tokens":100,"messages":[
            {"role":"user","content":"hi"},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"t","signature":"fastllm-reasoning-v1:none"},
                {"type":"text","text":"ok"}
            ]},
            {"role":"user","content":"again"}
        ]})),
        Protocol::Anthropic,
        &mut d,
    )
    .unwrap();
    let out =
        serde_json::to_value(ca::encode_request(&ir, "m", Protocol::Anthropic, &mut d).unwrap())
            .unwrap();
    assert!(!out.to_string().contains("fastllm-reasoning"));
    assert_eq!(
        out["messages"][1]["content"],
        json!([{"type": "text", "text": "ok"}])
    );
}
