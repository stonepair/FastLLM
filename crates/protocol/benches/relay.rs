//! Benchmarks of the same-format relay helpers: request inspection and
//! top-level rewriting, response and SSE usage extraction.
//!
//! Run with `cargo bench -p fastllm-protocol`.

#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use fastllm_protocol::relay::{
    Protocol, RequestView, response_usage, rewrite_top_level, stream_event_content_bytes,
    stream_event_start, stream_event_usage, stream_options_with_usage,
};
use serde_json::json;
use serde_json::value::to_raw_value;

const CHAT_REQUEST: &str = include_str!("../tests/fixtures/openai_chat/request_full.json");
const ANTHROPIC_REQUEST: &str = include_str!("../tests/fixtures/anthropic/request_full.json");
const RESPONSES_REQUEST: &str =
    include_str!("../tests/fixtures/openai_responses/request_replay.json");
const GEMINI_REQUEST: &str = include_str!("../tests/fixtures/gemini/request_full.json");

const CHAT_RESPONSE: &str = include_str!("../tests/fixtures/openai_chat/response_basic.json");
const ANTHROPIC_RESPONSE: &str =
    include_str!("../tests/fixtures/anthropic/response_thinking_tool_use.json");
const GEMINI_RESPONSE: &str = include_str!("../tests/fixtures/gemini/response_function_call.json");

const CHAT_STREAM: &str = include_str!("../tests/fixtures/openai_chat/stream_chunks.jsonl");
const ANTHROPIC_STREAM: &str = include_str!("../tests/fixtures/anthropic/stream_thinking.jsonl");
const GEMINI_STREAM: &str = include_str!("../tests/fixtures/gemini/stream_chunks.jsonl");
const RESPONSES_STREAM: &str =
    include_str!("../tests/fixtures/openai_responses/stream_tool_calls.jsonl");

fn lines(source: &'static str) -> Vec<&'static str> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

/// A request the size of one carrying a 64 KiB prompt, to measure how
/// top-level rewriting scales with the bytes it copies verbatim.
fn large_request() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "model": "gpt-4o",
        "stream": true,
        "stream_options": {"include_usage": false},
        "messages": [{"role": "user", "content": "x".repeat(64 * 1024)}],
    }))
    .unwrap()
}

fn request_views(c: &mut Criterion) {
    let mut group = c.benchmark_group("relay_request_view");
    for (name, body) in [
        ("openai_chat", CHAT_REQUEST.as_bytes()),
        ("anthropic", ANTHROPIC_REQUEST.as_bytes()),
        ("openai_responses", RESPONSES_REQUEST.as_bytes()),
        ("gemini", GEMINI_REQUEST.as_bytes()),
    ] {
        group.throughput(Throughput::Bytes(body.len() as u64));
        group.bench_function(name, |b| {
            b.iter(|| black_box(RequestView::parse(black_box(body)).unwrap()));
        });
    }
    group.finish();
}

fn rewrite(c: &mut Criterion) {
    let mut group = c.benchmark_group("relay_rewrite");
    let model = to_raw_value("gpt-4o-2024-08-06").unwrap();
    let stream_options = to_raw_value(&json!({"include_usage": true})).unwrap();
    let large = large_request();
    for (name, body) in [("fixture", CHAT_REQUEST.as_bytes()), ("large", &large)] {
        group.throughput(Throughput::Bytes(body.len() as u64));
        group.bench_function(BenchmarkId::new("model", name), |b| {
            b.iter(|| black_box(rewrite_top_level(black_box(body), &[("model", &model)]).unwrap()));
        });
        group.bench_function(BenchmarkId::new("model_and_stream_options", name), |b| {
            b.iter(|| {
                black_box(
                    rewrite_top_level(
                        black_box(body),
                        &[("model", &model), ("stream_options", &stream_options)],
                    )
                    .unwrap(),
                )
            });
        });
    }
    let existing = to_raw_value(&json!({"include_usage": false})).unwrap();
    group.bench_function("stream_options_with_usage", |b| {
        b.iter(|| black_box(stream_options_with_usage(Some(black_box(&existing))).unwrap()));
    });
    group.finish();
}

fn responses(c: &mut Criterion) {
    let mut group = c.benchmark_group("relay_response_usage");
    for (name, protocol, body) in [
        ("openai_chat", Protocol::OpenAiChat, CHAT_RESPONSE),
        ("anthropic", Protocol::Anthropic, ANTHROPIC_RESPONSE),
        ("gemini", Protocol::Gemini, GEMINI_RESPONSE),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| black_box(response_usage(protocol, black_box(body.as_bytes()))));
        });
    }
    group.finish();
}

fn streams(c: &mut Criterion) {
    let mut group = c.benchmark_group("relay_stream_event");
    for (name, protocol, source) in [
        ("openai_chat", Protocol::OpenAiChat, CHAT_STREAM),
        ("anthropic", Protocol::Anthropic, ANTHROPIC_STREAM),
        ("gemini", Protocol::Gemini, GEMINI_STREAM),
        (
            "openai_responses",
            Protocol::OpenAiResponses,
            RESPONSES_STREAM,
        ),
    ] {
        let events: Vec<&[u8]> = lines(source).into_iter().map(str::as_bytes).collect();
        group.bench_function(BenchmarkId::new("start", name), |b| {
            b.iter(|| {
                for event in &events {
                    black_box(stream_event_start(protocol, black_box(event)));
                }
            });
        });
        group.bench_function(BenchmarkId::new("content_bytes", name), |b| {
            b.iter(|| {
                for event in &events {
                    black_box(stream_event_content_bytes(protocol, black_box(event)));
                }
            });
        });
        group.bench_function(BenchmarkId::new("usage", name), |b| {
            b.iter(|| {
                for event in &events {
                    black_box(stream_event_usage(protocol, black_box(event)));
                }
            });
        });
    }
    group.finish();
}

criterion_group!(benches, request_views, rewrite, responses, streams);
criterion_main!(benches);
