//! Benchmarks of cross-format conversion through the IR, end to end from
//! wire bytes to wire bytes for requests, responses and streams.
//!
//! Run with `cargo bench -p fastllm-protocol`.

#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use fastllm_protocol::anthropic as a;
use fastllm_protocol::convert::{anthropic as ca, openai_chat as co};
use fastllm_protocol::ir::Diagnostics;
use fastllm_protocol::openai_chat as o;
use fastllm_protocol::relay::Protocol;

const CHAT_REQUEST: &str =
    include_str!("../tests/fixtures/openai_chat/official/functions.request.json");
/// A typical Messages request: system prompt, thinking, a tool result
/// round trip and a tool schema.
const ANTHROPIC_REQUEST: &str = r#"{
  "model": "claude-opus-5-5",
  "max_tokens": 4096,
  "system": "You are a careful assistant.",
  "messages": [
    {"role": "user", "content": "What is the weather in Paris?"},
    {"role": "assistant", "content": [
      {"type": "thinking", "thinking": "I should call the tool.", "signature": "EqQBCgIYAhIM"},
      {"type": "text", "text": "Checking the weather."},
      {"type": "tool_use", "id": "toolu_01A", "name": "get_weather", "input": {"city": "Paris"}}
    ]},
    {"role": "user", "content": [
      {"type": "tool_result", "tool_use_id": "toolu_01A", "content": [{"type": "text", "text": "15C, sunny"}]}
    ]}
  ],
  "tools": [{
    "name": "get_weather",
    "description": "Current weather for a city",
    "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}
  }]
}"#;
const CHAT_RESPONSE: &str = include_str!("../tests/fixtures/openai_chat/response_basic.json");
const ANTHROPIC_RESPONSE: &str =
    include_str!("../tests/fixtures/anthropic/response_thinking_tool_use.json");
const CHAT_STREAM: &str = include_str!("../tests/fixtures/openai_chat/stream_chunks.jsonl");
const ANTHROPIC_STREAM: &str = include_str!("../tests/fixtures/anthropic/stream_thinking.jsonl");

fn requests(c: &mut Criterion) {
    let mut group = c.benchmark_group("convert_request");
    group.bench_function("openai_chat_to_anthropic", |b| {
        b.iter(|| {
            let mut d = Diagnostics::default();
            let req: o::ChatCompletionRequest = serde_json::from_str(CHAT_REQUEST).unwrap();
            let ir = co::decode_request(&req, Protocol::Anthropic, &mut d).unwrap();
            let out =
                ca::encode_request(&ir, "upstream-model", Protocol::OpenAiChat, &mut d).unwrap();
            black_box((serde_json::to_vec(&out).unwrap(), d))
        });
    });
    group.bench_function("anthropic_to_openai_chat", |b| {
        b.iter(|| {
            let mut d = Diagnostics::default();
            let req: a::MessagesRequest = serde_json::from_str(ANTHROPIC_REQUEST).unwrap();
            let ir = ca::decode_request(&req, Protocol::OpenAiChat, &mut d).unwrap();
            let out =
                co::encode_request(&ir, "upstream-model", Protocol::Anthropic, &mut d).unwrap();
            black_box((serde_json::to_vec(&out).unwrap(), d))
        });
    });
    group.finish();
}

fn responses(c: &mut Criterion) {
    let mut group = c.benchmark_group("convert_response");
    group.bench_function("openai_chat_to_anthropic", |b| {
        b.iter(|| {
            let mut d = Diagnostics::default();
            let resp: o::ChatCompletionResponse = serde_json::from_str(CHAT_RESPONSE).unwrap();
            let ir = co::decode_response(&resp, &mut d);
            let out = ca::encode_response(&ir, "client-model", &mut d);
            black_box((serde_json::to_vec(&out).unwrap(), d))
        });
    });
    group.bench_function("anthropic_to_openai_chat", |b| {
        b.iter(|| {
            let mut d = Diagnostics::default();
            let resp: a::MessagesResponse = serde_json::from_str(ANTHROPIC_RESPONSE).unwrap();
            let ir = ca::decode_response(&resp, &mut d);
            let out = co::encode_response(&ir, "client-model", 0, &mut d);
            black_box((serde_json::to_vec(&out).unwrap(), d))
        });
    });
    group.finish();
}

fn streams(c: &mut Criterion) {
    let chunks: Vec<o::ChatCompletionChunk> = CHAT_STREAM
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let events: Vec<a::StreamEvent> = ANTHROPIC_STREAM
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let mut group = c.benchmark_group("convert_stream");
    group.bench_function("openai_chat_to_anthropic", |b| {
        b.iter(|| {
            let mut d = Diagnostics::default();
            let mut dec = co::StreamDecoder::default();
            let mut enc = ca::StreamEncoder::new("client-model");
            let mut out = Vec::new();
            for chunk in &chunks {
                for ev in dec.decode(chunk, &mut d) {
                    out.extend(enc.encode(ev, &mut d));
                }
            }
            out.extend(enc.finish());
            black_box((out, d))
        });
    });
    group.bench_function("anthropic_to_openai_chat", |b| {
        b.iter(|| {
            let mut d = Diagnostics::default();
            let mut dec = ca::StreamDecoder::default();
            let mut enc = co::StreamEncoder::new("client-model", 0);
            let mut out = Vec::new();
            for event in &events {
                for ev in dec.decode(event, &mut d) {
                    out.extend(enc.encode(ev, &mut d));
                }
            }
            out.extend(enc.finish());
            black_box((out, d))
        });
    });
    group.finish();
}

criterion_group!(benches, requests, responses, streams);
criterion_main!(benches);
