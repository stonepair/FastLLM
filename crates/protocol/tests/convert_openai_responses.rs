//! Cross-format conversion tests for OpenAI Responses against Anthropic and
//! OpenAI Chat. Edge cases follow the ones the reference gateways learned
//! the hard way (tool pairing, reasoning replay, stream item lifecycle).

#![allow(clippy::unwrap_used)]

use fastllm_protocol::anthropic as a;
use fastllm_protocol::convert::{anthropic as ca, openai_chat as co, openai_responses as cr};
use fastllm_protocol::ir::{Diagnostics, Event, StopReason};
use fastllm_protocol::openai_chat as o;
use fastllm_protocol::openai_responses as r;
use fastllm_protocol::relay::{Protocol, Usage};
use serde_json::{Value, json};

fn resp_req(v: Value) -> r::ResponsesRequest {
    serde_json::from_value(v).unwrap()
}

/// Responses client request -> Anthropic upstream request.
fn responses_to_anth(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = cr::decode_request(&resp_req(v), Protocol::Anthropic, &mut d).unwrap();
    let out = ca::encode_request(&ir, "claude-up", Protocol::OpenAiResponses, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

/// Responses client request -> OpenAI Chat upstream request.
fn responses_to_chat(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = cr::decode_request(&resp_req(v), Protocol::OpenAiChat, &mut d).unwrap();
    let out = co::encode_request(&ir, "gpt-up", Protocol::OpenAiResponses, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

/// Anthropic client request -> Responses upstream request.
fn anth_to_responses(v: Value) -> (Value, Diagnostics) {
    let mut d = Diagnostics::default();
    let ir = ca::decode_request(
        &serde_json::from_value(v).unwrap(),
        Protocol::OpenAiResponses,
        &mut d,
    )
    .unwrap();
    let out = cr::encode_request(&ir, "gpt-up", Protocol::Anthropic, &mut d).unwrap();
    (serde_json::to_value(out).unwrap(), d)
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[test]
fn responses_agent_history_to_anthropic() {
    // Typical Codex-style history: instructions, a developer note between
    // a call and its output, parallel calls, and a reasoning item.
    let (out, d) = responses_to_anth(json!({
        "model": "m",
        "instructions": "Be terse.",
        "max_output_tokens": 2000,
        "input": [
            {"role": "user", "content": "weather in Paris and Berlin?"},
            {"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "two lookups"}], "encrypted_content": "gAAAA-openai"},
            {"type": "function_call", "call_id": "call_A", "name": "get_weather", "arguments": "{\"city\":\"Paris\"}"},
            {"type": "function_call", "call_id": "call_B", "name": "get_weather", "arguments": "{\"city\":\"Berlin\"}"},
            {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Use metric."}]},
            {"type": "function_call_output", "call_id": "call_A", "output": "15C"},
            {"type": "function_call_output", "call_id": "call_B", "output": [{"type": "input_text", "text": "9C"}]},
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Paris is warmer."}]},
            {"role": "user", "content": [{"type": "input_text", "text": "thanks"}]}
        ],
        "tools": [{"type": "function", "name": "get_weather", "parameters": {"type": "object"}, "strict": true}],
        "tool_choice": "required"
    }));
    assert_eq!(
        out["system"], "Be terse.\n\nUse metric.",
        "developer note folded into system"
    );
    let m = out["messages"].as_array().unwrap();
    assert_eq!(
        m[0],
        json!({"role": "user", "content": [{"type": "text", "text": "weather in Paris and Berlin?"}]})
    );
    // OpenAI ciphertext cannot go to Anthropic; both calls stay in one turn.
    assert_eq!(m[1]["role"], "assistant");
    let calls: Vec<&str> = m[1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(calls, ["tool_use", "tool_use"]);
    // Both results directly follow, in one user turn, in call order.
    assert_eq!(m[2]["content"][0]["tool_use_id"], "call_A");
    assert_eq!(m[2]["content"][1]["tool_use_id"], "call_B");
    assert_eq!(m[3]["content"][0]["text"], "Paris is warmer.");
    assert_eq!(m[4]["content"][0]["text"], "thanks");
    assert_eq!(out["tool_choice"]["type"], "any");
    assert!(d.has("system_message_folded") && d.has("thinking_dropped"));
}

#[test]
fn pairing_is_repaired_before_reaching_any_upstream() {
    let input = json!([
        {"type": "function_call_output", "call_id": "ghost", "output": "orphan"},
        {"role": "user", "content": "go"},
        {"type": "function_call", "call_id": "call_A", "name": "f", "arguments": "{}"},
        {"type": "function_call", "call_id": "call_B", "name": "f", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "call_A", "output": "a"},
        {"type": "function_call", "call_id": "dangling", "name": "f", "arguments": "{}"}
    ]);
    let req = json!({"model": "m", "input": input, "tools": [{"type": "function", "name": "f", "parameters": {}}]});
    let (anth, d) = responses_to_anth(req.clone());
    let s = anth.to_string();
    assert!(
        !s.contains("ghost") && !s.contains("call_B") && !s.contains("dangling"),
        "{s}"
    );
    assert!(d.has("tool_result_orphaned") && d.has("tool_call_unanswered"));

    let (chat, _) = responses_to_chat(req);
    let msgs = chat["messages"].as_array().unwrap();
    let tool_ids: Vec<&str> = msgs
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["tool_call_id"].as_str().unwrap())
        .collect();
    assert_eq!(tool_ids, ["call_A"]);
    let call_ids: Vec<&str> = msgs
        .iter()
        .flat_map(|m| m["tool_calls"].as_array().into_iter().flatten())
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(call_ids, ["call_A"]);
}

#[test]
fn responses_to_chat_basics() {
    let (out, d) = responses_to_chat(json!({
        "model": "m",
        "input": "hello",
        "instructions": "sys",
        "reasoning": {"effort": "high"},
        "text": {"format": {"type": "json_schema", "name": "w", "schema": {"type": "object"}, "strict": true}},
        "safety_identifier": "u1",
        "stream": true
    }));
    assert_eq!(
        out["messages"][0],
        json!({"role": "system", "content": "sys"})
    );
    assert_eq!(
        out["messages"][1],
        json!({"role": "user", "content": "hello"})
    );
    assert_eq!(out["reasoning_effort"], "high");
    assert_eq!(out["response_format"]["json_schema"]["strict"], true);
    assert_eq!(out["user"], "u1");
    assert_eq!(out["stream_options"]["include_usage"], true);
    assert!(d.is_empty());
}

#[test]
fn anthropic_to_responses_is_stateless_and_keeps_reasoning() {
    let (out, d) = anth_to_responses(json!({
        "model": "m", "max_tokens": 1000,
        "system": "Be terse.",
        "stop_sequences": ["END"],
        "thinking": {"type": "enabled", "budget_tokens": 10000},
        "messages": [
            {"role": "user", "content": [
                {"type": "text", "text": "what is this?"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBOR"}}
            ]},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "plan", "signature": "SIG"},
                {"type": "text", "text": "Checking."},
                {"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {"q": "x"}}
            ]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "found", "is_error": true}]}
        ],
        "tools": [{"name": "lookup", "input_schema": {"type": "object"}}]
    }));
    assert_eq!(out["store"], false, "the gateway owns the history");
    assert_eq!(out["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(out["instructions"], "Be terse.");
    assert_eq!(out["reasoning"]["effort"], "high", "budget 10000 -> high");
    let items = out["input"].as_array().unwrap();
    assert_eq!(
        items[0]["content"][1],
        json!({"type": "input_image", "image_url": "data:image/png;base64,iVBOR", "detail": "auto"})
    );
    // Anthropic's signature rides in an envelope OpenAI will not decrypt;
    // the readable summary still reaches the model.
    assert_eq!(items[1]["type"], "reasoning");
    assert_eq!(items[1]["summary"][0]["text"], "plan");
    assert_eq!(
        items[1]["encrypted_content"],
        "fastllm-reasoning-v1:anthropic:SIG"
    );
    assert_eq!(
        items[2]["content"][0],
        json!({"type": "output_text", "text": "Checking.", "annotations": []})
    );
    assert_eq!(items[3]["type"], "function_call");
    assert_eq!(items[3]["arguments"], r#"{"q":"x"}"#);
    assert_eq!(
        items[4],
        json!({"type": "function_call_output", "call_id": "toolu_1", "output": "found"})
    );
    assert!(d.has("stop_sequences_dropped") && d.has("tool_error_flag_dropped"));
}

#[test]
fn reasoning_envelope_round_trips_through_a_responses_client() {
    // An Anthropic upstream answered a Responses client with signed thinking.
    let upstream: a::MessagesResponse = serde_json::from_value(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude",
        "content": [
            {"type": "thinking", "thinking": "plan", "signature": "SIG+/="},
            {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}
        ],
        "stop_reason": "tool_use", "stop_sequence": null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let to_client = serde_json::to_value(cr::encode_response(
        &ca::decode_response(&upstream, &mut d),
        "m",
        0,
        &mut d,
    ))
    .unwrap();
    assert_eq!(
        to_client["output"][0]["encrypted_content"],
        "fastllm-reasoning-v1:anthropic:SIG+/="
    );

    // The client replays its output items; the Anthropic upstream gets the
    // original signature back, untouched.
    let mut input = vec![json!({"role": "user", "content": "q"})];
    input.extend(to_client["output"].as_array().unwrap().iter().cloned());
    input.push(json!({"type": "function_call_output", "call_id": "toolu_1", "output": "ok"}));
    let (out, _) = responses_to_anth(
        json!({"model": "m", "input": input, "tools": [{"type": "function", "name": "f", "parameters": {}}]}),
    );
    assert_eq!(
        out["messages"][1]["content"][0],
        json!({"type": "thinking", "thinking": "plan", "signature": "SIG+/="})
    );
}

#[test]
fn unconvertible_responses_requests_are_rejected() {
    let cases = [
        (
            "stateful",
            json!({"model": "m", "previous_response_id": "resp_1", "input": "x"}),
        ),
        (
            "conversation",
            json!({"model": "m", "conversation": "conv_1", "input": "x"}),
        ),
        (
            "hosted tool",
            json!({"model": "m", "input": "x", "tools": [{"type": "web_search"}]}),
        ),
        (
            "hosted item",
            json!({"model": "m", "input": [{"type": "web_search_call", "id": "ws_1"}]}),
        ),
        (
            "item reference",
            json!({"model": "m", "input": [{"type": "item_reference", "id": "msg_1"}]}),
        ),
        (
            "custom tool",
            json!({"model": "m", "input": "x", "tools": [{"type": "custom", "name": "sql"}]}),
        ),
        (
            "background",
            json!({"model": "m", "input": "x", "background": true}),
        ),
    ];
    for (what, v) in cases {
        let err = cr::decode_request(
            &resp_req(v),
            Protocol::Anthropic,
            &mut Diagnostics::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("openai_responses"),
            "{what}: {err}"
        );
    }
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

#[test]
fn responses_upstream_to_chat_client() {
    let resp: r::Response = serde_json::from_value(json!({
        "id": "resp_1", "object": "response", "created_at": 1, "status": "completed", "model": "gpt",
        "output": [
            {"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "thought"}]},
            {"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
             "content": [{"type": "output_text", "text": "Hi", "annotations": []}]},
            {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "f", "arguments": "{}", "status": "completed"},
            {"type": "web_search_call", "id": "ws_1", "status": "completed"}
        ],
        "usage": {"input_tokens": 50, "output_tokens": 30, "total_tokens": 80,
                  "input_tokens_details": {"cached_tokens": 20}, "output_tokens_details": {"reasoning_tokens": 10}}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let ir = cr::decode_response(&resp, &mut d);
    assert_eq!(ir.stop, StopReason::ToolUse);
    assert_eq!(
        ir.usage,
        Usage {
            input: 30,
            cache_read: 20,
            cache_write: 0,
            output: 20,
            reasoning: 10,
            ..Usage::default()
        }
    );
    assert!(
        d.has("response_item_dropped"),
        "hosted-tool item has no portable form"
    );
    let out = serde_json::to_value(co::encode_response(&ir, "alias", 9, &mut d)).unwrap();
    let msg = &out["choices"][0]["message"];
    assert_eq!(
        (msg["content"].as_str(), msg["reasoning_content"].as_str()),
        (Some("Hi"), Some("thought"))
    );
    assert_eq!(out["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(out["usage"]["prompt_tokens"], 50);
}

#[test]
fn incomplete_response_maps_to_max_tokens() {
    let resp: r::Response = serde_json::from_value(json!({
        "id": "resp_1", "object": "response", "created_at": 1, "status": "incomplete", "model": "gpt",
        "incomplete_details": {"reason": "max_output_tokens"}, "output": []
    }))
    .unwrap();
    let ir = cr::decode_response(&resp, &mut Diagnostics::default());
    assert_eq!(ir.stop, StopReason::MaxTokens);
    let out = serde_json::to_value(cr::encode_response(
        &ir,
        "m",
        0,
        &mut Diagnostics::default(),
    ))
    .unwrap();
    assert_eq!(out["status"], "incomplete");
    assert_eq!(out["incomplete_details"]["reason"], "max_output_tokens");
}

#[test]
fn anthropic_upstream_to_responses_client() {
    let upstream: a::MessagesResponse = serde_json::from_value(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude",
        "content": [{"type": "text", "text": "Hel"}, {"type": "text", "text": "lo"}],
        "stop_reason": "end_turn", "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 90}
    }))
    .unwrap();
    let mut d = Diagnostics::default();
    let out = serde_json::to_value(cr::encode_response(
        &ca::decode_response(&upstream, &mut d),
        "alias",
        7,
        &mut d,
    ))
    .unwrap();
    assert_eq!(out["object"], "response");
    assert_eq!(out["status"], "completed");
    assert_eq!(out["model"], "alias");
    assert_eq!(
        out["output"].as_array().unwrap().len(),
        1,
        "adjacent text merges into one message"
    );
    assert_eq!(out["output"][0]["content"][0]["text"], "Hello");
    assert_eq!(
        out["usage"]["input_tokens"], 100,
        "Responses input includes cache reads"
    );
    assert_eq!(out["usage"]["input_tokens_details"]["cached_tokens"], 90);
    let _: r::Response = serde_json::from_value(out).unwrap();
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

fn run_to_responses(events: Vec<Event>) -> Vec<Value> {
    let mut d = Diagnostics::default();
    let mut enc = cr::StreamEncoder::new("alias", 5);
    let mut out = Vec::new();
    for e in events {
        out.extend(enc.encode(e, &mut d));
    }
    out.extend(enc.finish());
    out.into_iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect()
}

#[test]
fn responses_stream_item_lifecycle_is_balanced() {
    // Anthropic upstream stream -> Responses client.
    let anth: Vec<a::StreamEvent> = [
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":8,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hel"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lo"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"f","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"1}"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":12}}),
        json!({"type":"message_stop"}),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect();
    let mut d = Diagnostics::default();
    let mut dec = ca::StreamDecoder::default();
    let events: Vec<Event> = anth.iter().flat_map(|e| dec.decode(e, &mut d)).collect();
    let out = run_to_responses(events);

    let types: Vec<&str> = out.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        [
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.reasoning_summary_part.added",
            "response.reasoning_summary_text.delta",
            "response.reasoning_summary_text.done",
            "response.reasoning_summary_part.done",
            "response.output_item.done",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.output_text.done",
            "response.content_part.done",
            "response.output_item.done",
            "response.output_item.added",
            "response.function_call_arguments.delta",
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
            "response.output_item.done",
            "response.completed",
        ]
    );
    // sequence_number strictly increases from 0.
    let seqs: Vec<u64> = out
        .iter()
        .map(|e| e["sequence_number"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (0..seqs.len() as u64).collect::<Vec<_>>());
    // Output indexes advance per item; done events carry the full content.
    assert_eq!(
        out[7]["item"]["encrypted_content"],
        "fastllm-reasoning-v1:anthropic:SIG"
    );
    assert_eq!(out[12]["text"], "Hello");
    assert_eq!(
        out[18]["arguments"], "{\"a\":1}",
        "done arguments equal the concatenated deltas"
    );
    assert_eq!(out[19]["output_index"], 2);
    let done = &out[20]["response"];
    assert_eq!(
        done["output"].as_array().unwrap().len(),
        3,
        "completed carries the whole output"
    );
    assert_eq!(done["usage"]["output_tokens"], 12);
    assert_eq!(done["model"], "alias");
    for e in &out {
        let _: r::StreamEvent = serde_json::from_value(e.clone()).unwrap();
    }
}

#[test]
fn responses_upstream_stream_to_anthropic_and_chat() {
    let up: Vec<r::StreamEvent> = [
        json!({"type":"response.created","response":{"id":"resp_1","object":"response","created_at":1,"status":"in_progress","model":"gpt","output":[]},"sequence_number":0}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_1","summary":[]},"sequence_number":1}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_1","output_index":0,"summary_index":0,"delta":"plan","sequence_number":2}),
        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"plan"}],"encrypted_content":"gAAAA"},"sequence_number":3}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"message","id":"msg_1","role":"assistant","content":[]},"sequence_number":4}),
        json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":1,"content_index":0,"delta":"Hi","sequence_number":5}),
        json!({"type":"response.content_part.done","item_id":"msg_1","output_index":1,"content_index":0,"part":{"type":"output_text","text":"Hi"},"sequence_number":6}),
        json!({"type":"response.output_item.added","output_index":2,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"f","arguments":""},"sequence_number":7}),
        json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","output_index":2,"delta":"{}","sequence_number":8}),
        json!({"type":"response.output_item.done","output_index":2,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"f","arguments":"{}"},"sequence_number":9}),
        json!({"type":"response.web_search_call.searching","item_id":"ws","output_index":3,"sequence_number":10}),
        json!({"type":"response.completed","response":{"id":"resp_1","object":"response","created_at":1,"status":"completed","model":"gpt",
            "output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":"f","arguments":"{}"}],
            "usage":{"input_tokens":9,"output_tokens":4,"total_tokens":13}},"sequence_number":11}),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect();

    let mut d = Diagnostics::default();
    let mut dec = cr::StreamDecoder::default();
    let events: Vec<Event> = up.iter().flat_map(|e| dec.decode(e, &mut d)).collect();
    assert!(matches!(events.first(), Some(Event::Start { .. })));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ThinkingSignature { .. }))
    );
    assert!(matches!(
        events.last(),
        Some(Event::Stop(StopReason::ToolUse))
    ));

    // To an Anthropic client: OpenAI ciphertext is wrapped, not leaked raw.
    let mut enc = ca::StreamEncoder::new("alias");
    let mut anth: Vec<Value> = events
        .iter()
        .cloned()
        .flat_map(|e| enc.encode(e, &mut d))
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    anth.extend(
        enc.finish()
            .into_iter()
            .map(|e| serde_json::to_value(e).unwrap()),
    );
    let sig = anth
        .iter()
        .find(|e| e["delta"]["type"] == "signature_delta")
        .unwrap();
    assert_eq!(
        sig["delta"]["signature"],
        "fastllm-reasoning-v1:openai:gAAAA"
    );
    assert!(
        anth.iter()
            .any(|e| e["content_block"]["type"] == "tool_use")
    );
    let delta = anth.iter().find(|e| e["type"] == "message_delta").unwrap();
    assert_eq!(
        (
            delta["delta"]["stop_reason"].as_str(),
            delta["usage"]["output_tokens"].as_u64()
        ),
        (Some("tool_use"), Some(4))
    );

    // To a Chat client.
    let mut enc = co::StreamEncoder::new("alias", 1);
    let mut chunks: Vec<o::ChatCompletionChunk> = events
        .into_iter()
        .flat_map(|e| enc.encode(e, &mut d))
        .collect();
    chunks.extend(enc.finish());
    let v: Vec<Value> = chunks
        .iter()
        .map(|c| serde_json::to_value(c).unwrap())
        .collect();
    assert_eq!(v[0]["choices"][0]["delta"]["reasoning_content"], "plan");
    assert!(
        v.iter()
            .any(|c| c["choices"][0]["delta"]["content"] == "Hi")
    );
    assert!(
        v.iter()
            .any(|c| c["choices"][0]["finish_reason"] == "tool_calls")
    );
    assert_eq!(v.last().unwrap()["usage"]["completion_tokens"], 4);
}

#[test]
fn empty_upstream_stream_still_produces_a_valid_responses_stream() {
    let out = run_to_responses(vec![Event::Stop(StopReason::MaxTokens)]);
    let types: Vec<&str> = out.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        [
            "response.created",
            "response.in_progress",
            "response.incomplete"
        ]
    );
    assert_eq!(
        out[2]["response"]["incomplete_details"]["reason"],
        "max_output_tokens"
    );
}
