//! Responses to a mapped model name the model the client asked for.
//!
//! An upstream can map a client-facing name (`alias`) to an upstream one
//! (`real-2024`). The upstream echoes the name it was sent; the client
//! must see its own name back, in every protocol, streamed or not, so its
//! logs, caches and SDK checks match what it requested.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::NewUpstream;
use serde_json::{Value, json};

const REAL: &str = "real-2024";

/// Upstream echoing `REAL` as the model, in each protocol's shape. Some
/// events are split across chunk boundaries to exercise the rewriter.
async fn mock() -> SocketAddr {
    let app = Router::new().fallback(axum::routing::post(|uri: Uri, body: axum::body::Bytes| async move {
        let path = uri.path().to_owned();
        let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let stream = req["stream"] == json!(true) || path.contains("streamGenerateContent");
        let (ctype, chunks): (&str, Vec<String>) = match (path.as_str(), stream) {
            ("/v1/chat/completions", false) => ("application/json", vec![common::chat_reply(REAL, "hi").to_string()]),
            ("/v1/chat/completions", true) => ("text/event-stream", vec![
                format!("data: {{\"id\":\"c\",\"model\":\"{REAL}\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"h"),
                format!("i\"}}}}]}}\n\ndata: {{\"id\":\"c\",\"model\":\"{REAL}\",\"choices\":[],\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":1}}}}\n\n"),
                "data: [DONE]\n\n".to_owned(),
            ]),
            ("/v1/responses", false) => ("application/json", vec![json!({
                "id": "r", "object": "response", "model": REAL, "output": [],
            }).to_string()]),
            ("/v1/responses", true) => ("text/event-stream", vec![
                format!("event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"r\",\"model\":\"{REAL}\"}}}}\n\n"),
                format!("event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"r\",\"model\":\"{REAL}\",\"output\":[]}}}}\n\n"),
            ]),
            ("/v1/messages", false) => ("application/json", vec![json!({
                "id": "m", "type": "message", "role": "assistant", "model": REAL,
                "content": [{"type": "text", "text": "hi"}], "stop_reason": "end_turn",
                "usage": {"input_tokens": 1, "output_tokens": 1},
            }).to_string()]),
            ("/v1/messages", true) => ("text/event-stream", vec![
                format!("event: message_start\r\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m\",\"model\":\"{REAL}\",\"usage\":{{\"input_tokens\":1}}}}}}\r\n\r\n"),
                "event: message_stop\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n".to_owned(),
            ]),
            (p, false) if p.ends_with(":generateContent") => ("application/json", vec![json!({
                "candidates": [{"content": {"parts": [{"text": "hi"}]}}], "modelVersion": REAL,
            }).to_string()]),
            (_, true) => ("text/event-stream", vec![
                format!("data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"text\":\"hi\"}}]}}}}],\"modelVersion\":\"{REAL}\"}}\n\n"),
            ]),
            _ => ("text/plain", vec!["no route".to_owned()]),
        };
        let stream = futures::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>));
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", ctype)
            .body(Body::from_stream(stream))
            .unwrap()
    }));
    common::serve(app).await
}

/// One upstream per protocol, each mapping `alias` to `REAL`, plus an
/// unmapped `plain` model on the Chat upstream.
async fn gateway() -> String {
    let up = mock().await;
    let store = common::memory_store().await;
    for (name, protocol) in [
        ("chat", Protocol::OpenAiChat),
        ("resp", Protocol::OpenAiResponses),
        ("claude", Protocol::Anthropic),
        ("gem", Protocol::Gemini),
    ] {
        let mut models = vec![(format!("{name}-alias"), Some(REAL.to_owned()))];
        if name == "chat" {
            models.push(("plain".to_owned(), None));
        }
        store
            .upsert(&NewUpstream {
                name: name.into(),
                protocol,
                provider: Provider::Generic,
                base_url: format!("http://{up}"),
                proxy: None,
                enabled: true,
                settings: serde_json::Map::new(),
                remark: None,
                models,
                key: Some("k".into()),
            })
            .await
            .unwrap();
    }
    common::client_key(&store).await;
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    let addr = common::serve(fastllm_server::app(state)).await;
    format!("http://{addr}")
}

async fn send(base: &str, path: &str, body: Value) -> String {
    reqwest::Client::new()
        .post(format!("{base}{path}"))
        // Each protocol's SDK sends it its own way; Bearer is read for all.
        .bearer_auth(common::CLIENT_KEY)
        .json(&body)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

fn assert_named(body: &str, client_name: &str) {
    assert!(!body.contains(REAL), "upstream name leaked: {body}");
    assert!(body.contains(client_name), "client name missing: {body}");
}

#[tokio::test]
async fn openai_chat() {
    let gw = gateway().await;
    let msg = json!([{"role": "user", "content": "hi"}]);
    let body = send(
        &gw,
        "/v1/chat/completions",
        json!({"model": "chat-alias", "messages": msg}),
    )
    .await;
    assert_named(&body, "\"model\":\"chat-alias\"");
    let body = send(
        &gw,
        "/v1/chat/completions",
        json!({"model": "chat-alias", "messages": msg, "stream": true}),
    )
    .await;
    assert_named(&body, "\"model\":\"chat-alias\"");
    assert_eq!(body.matches("chat-alias").count(), 2, "every event: {body}");
    assert!(body.ends_with("data: [DONE]\n\n"), "framing kept: {body}");
}

#[tokio::test]
async fn openai_responses() {
    let gw = gateway().await;
    let body = send(
        &gw,
        "/v1/responses",
        json!({"model": "resp-alias", "input": "hi"}),
    )
    .await;
    assert_named(&body, "\"model\":\"resp-alias\"");
    let body = send(
        &gw,
        "/v1/responses",
        json!({"model": "resp-alias", "input": "hi", "stream": true}),
    )
    .await;
    assert_named(&body, "\"model\":\"resp-alias\"");
    assert!(
        body.contains("event: response.completed\n"),
        "event lines kept: {body}"
    );
}

#[tokio::test]
async fn anthropic() {
    let gw = gateway().await;
    let msg = json!([{"role": "user", "content": "hi"}]);
    let body = send(
        &gw,
        "/v1/messages",
        json!({"model": "claude-alias", "max_tokens": 8, "messages": msg}),
    )
    .await;
    assert_named(&body, "\"model\":\"claude-alias\"");
    let body = send(
        &gw,
        "/v1/messages",
        json!({"model": "claude-alias", "max_tokens": 8, "messages": msg, "stream": true}),
    )
    .await;
    assert_named(&body, "\"model\":\"claude-alias\"");
    assert!(body.contains("\r\n\r\n"), "CRLF framing kept: {body:?}");
}

#[tokio::test]
async fn gemini() {
    let gw = gateway().await;
    let contents = json!([{"role": "user", "parts": [{"text": "hi"}]}]);
    let body = send(
        &gw,
        "/v1beta/models/gem-alias:generateContent",
        json!({"contents": contents}),
    )
    .await;
    assert_named(&body, "\"modelVersion\":\"gem-alias\"");
    let body = send(
        &gw,
        "/v1beta/models/gem-alias:streamGenerateContent?alt=sse",
        json!({"contents": contents}),
    )
    .await;
    assert_named(&body, "\"modelVersion\":\"gem-alias\"");
}

#[tokio::test]
async fn unmapped_models_are_left_alone() {
    let gw = gateway().await;
    let body = send(
        &gw,
        "/v1/chat/completions",
        json!({"model": "plain", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    // No mapping: the upstream's own name is the truth and is kept, even
    // though it differs from what the client sent.
    assert!(body.contains(REAL), "{body}");
}
