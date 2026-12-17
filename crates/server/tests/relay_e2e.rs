//! End-to-end relay tests: a real gateway in front of a fake upstream.
//!
//! The fake upstream records what it received and replies with canned
//! bodies, so each test can check both directions: what the gateway sends
//! upstream (auth headers, rewritten fields, untouched bytes) and what the
//! client gets back (status, headers, byte-identical streams).

#![allow(clippy::unwrap_used, clippy::print_stdout)]

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anthropic::types::messages::{
    MessageCreateParams, MessageParam, StopReason, Tool, ToolInputSchema,
};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::{NewUpstream, Store};

#[derive(Clone, Default)]
struct Seen {
    requests: Arc<Mutex<Vec<(String, HeaderMap, Bytes)>>>,
}

/// Starts a fake upstream that answers every POST with `reply(path)`.
async fn mock(reply: fn(&str) -> (StatusCode, &'static str, String)) -> (SocketAddr, Seen) {
    let seen = Seen::default();
    let s = seen.clone();
    let app = Router::new().fallback(post(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let s = s.clone();
        async move {
            let path = uri
                .path_and_query()
                .map(|p| p.as_str().to_owned())
                .unwrap_or_default();
            s.requests
                .lock()
                .unwrap()
                .push((path.clone(), headers, body));
            let (status, content_type, body) = reply(&path);
            Response::builder()
                .status(status)
                .header("content-type", content_type)
                .header("x-ratelimit-remaining-requests", "42")
                .header("x-internal-secret", "do-not-forward")
                .body(Body::from(body))
                .unwrap()
        }
    }));
    let addr = common::serve(app).await;
    (addr, seen)
}

/// Starts the gateway with one upstream per protocol pointing at `up`,
/// seeded into an in-memory database.
async fn gateway(up: SocketAddr) -> SocketAddr {
    let store = common::memory_store().await;
    let upstream =
        |name: &str, protocol, base_url: String, models: Vec<(&str, Option<&str>)>| NewUpstream {
            name: name.into(),
            protocol,
            provider: Provider::Generic,
            base_url,
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: models
                .into_iter()
                .map(|(m, u)| (m.to_owned(), u.map(str::to_owned)))
                .collect(),
            key: Some("upstream-secret".into()),
        };
    for ch in [
        upstream(
            "chat",
            Protocol::OpenAiChat,
            format!("http://{up}"),
            vec![("gpt-alias", Some("gpt-real-2024")), ("gpt-plain", None)],
        ),
        upstream(
            "resp",
            Protocol::OpenAiResponses,
            format!("http://{up}/prefix"),
            vec![("o-model", None)],
        ),
        upstream(
            "claude",
            Protocol::Anthropic,
            format!("http://{up}"),
            vec![("claude-x", None)],
        ),
        upstream(
            "gem",
            Protocol::Gemini,
            format!("http://{up}"),
            vec![("gemini-x", Some("gemini-real"))],
        ),
    ] {
        store.upsert(&ch).await.unwrap();
    }
    common::client_key(&store).await;
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    common::serve(fastllm_server::app(state)).await
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

const CHAT_SSE: &str = concat!(
    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hel\"},\"finish_reason\":null}],\"usage\":null}\n\n",
    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}],\"usage\":null}\n\n",
    "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":2,\"total_tokens\":14}}\n\n",
    "data: [DONE]\n\n",
);

fn reply(path: &str) -> (StatusCode, &'static str, String) {
    match path {
        "/v1/chat/completions" => (StatusCode::OK, "text/event-stream", CHAT_SSE.to_owned()),
        "/prefix/v1/responses" => (StatusCode::OK, "application/json", r#"{"id":"r1","object":"response","output":[],"usage":{"input_tokens":5,"output_tokens":7,"total_tokens":12}}"#.to_owned()),
        "/v1/messages" => (StatusCode::TOO_MANY_REQUESTS, "application/json", r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#.to_owned()),
        p if p.starts_with("/v1beta/models/gemini-real:streamGenerateContent") => (
            StatusCode::OK,
            "text/event-stream",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]}}]}\r\n\r\ndata: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":1}}\r\n\r\n".to_owned(),
        ),
        _ => (StatusCode::NOT_FOUND, "text/plain", "no route".to_owned()),
    }
}

#[tokio::test]
async fn openai_chat_stream_is_forwarded_byte_for_byte() {
    let (up, seen) = mock(reply).await;
    let gw = gateway(up).await;
    let body = r#"{"model":"gpt-alias","stream":true,"temperature":1,"messages":[{"role":"user","content":"hi"}],"vendor_ext":{"x" : 1}}"#;
    let resp = client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    assert_eq!(resp.headers()["x-ratelimit-remaining-requests"], "42");
    assert!(
        resp.headers().get("x-internal-secret").is_none(),
        "unknown upstream headers are dropped"
    );
    assert_eq!(
        resp.text().await.unwrap(),
        CHAT_SSE,
        "stream bytes unchanged"
    );

    let reqs = seen.requests.lock().unwrap();
    let (path, headers, sent) = &reqs[0];
    assert_eq!(path, "/v1/chat/completions");
    assert_eq!(
        headers["authorization"], "Bearer upstream-secret",
        "client key replaced by upstream key"
    );
    assert_eq!(
        std::str::from_utf8(sent).unwrap(),
        r#"{"model":"gpt-real-2024","stream":true,"temperature":1,"messages":[{"role":"user","content":"hi"}],"vendor_ext":{"x" : 1},"stream_options":{"include_usage":true}}"#,
        "only model and stream_options change; everything else is byte-identical"
    );
}

#[tokio::test]
async fn unmapped_non_stream_request_is_not_rewritten() {
    let (up, seen) = mock(reply).await;
    let gw = gateway(up).await;
    let body = r#"{"messages":[{"role":"user","content":"hi"}],"model":"gpt-plain"}"#;
    client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(
        seen.requests.lock().unwrap()[0].2,
        body.as_bytes(),
        "zero-copy path: original bytes"
    );
}

#[tokio::test]
async fn responses_uses_base_url_prefix() {
    let (up, _) = mock(reply).await;
    let gw = gateway(up).await;
    let resp = client()
        .post(format!("http://{gw}/v1/responses"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"o-model","input":"hi"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("\"output_tokens\":7"));
}

#[tokio::test]
async fn anthropic_upstream_error_is_forwarded_verbatim() {
    let (up, seen) = mock(reply).await;
    let gw = gateway(up).await;
    let resp = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .header("anthropic-beta", "some-feature-2026")
        .body(r#"{"model":"claude-x","max_tokens":10,"messages":[]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
    assert_eq!(
        resp.text().await.unwrap(),
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#
    );
    let reqs = seen.requests.lock().unwrap();
    let h = &reqs[0].1;
    assert_eq!(h["x-api-key"], "upstream-secret");
    assert_eq!(
        h["anthropic-version"], "2023-06-01",
        "default version added"
    );
    assert_eq!(
        h["anthropic-beta"], "some-feature-2026",
        "beta header forwarded"
    );
    assert!(h.get("authorization").is_none());
}

#[tokio::test]
async fn gemini_model_from_path_and_mapped() {
    let (up, seen) = mock(reply).await;
    let gw = gateway(up).await;
    let resp = client()
        .post(format!(
            "http://{gw}/v1beta/models/gemini-x:streamGenerateContent?alt=sse"
        ))
        .header("x-goog-api-key", common::CLIENT_KEY)
        .body(r#"{"contents":[{"parts":[{"text":"hi"}]}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("finishReason"));
    let reqs = seen.requests.lock().unwrap();
    assert_eq!(
        reqs[0].0,
        "/v1beta/models/gemini-real:streamGenerateContent?alt=sse"
    );
    assert_eq!(reqs[0].1["x-goog-api-key"], "upstream-secret");
}

#[tokio::test]
async fn auth_and_routing_errors_use_client_protocol() {
    let (up, seen) = mock(reply).await;
    let gw = gateway(up).await;
    let c = client();

    let r = c
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", "wrong")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["type"], "error");
    assert_eq!(v["error"]["type"], "authentication_error");

    let r = c
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"nope"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["error"]["type"], "invalid_request_error");

    let r = c
        .post(format!("http://{gw}/v1beta/models/gemini-x:embedContent"))
        .header("x-goog-api-key", common::CLIENT_KEY)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["error"]["status"], "NOT_FOUND");

    let r = c
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body("not json")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    assert!(
        seen.requests.lock().unwrap().is_empty(),
        "rejected requests never reach the upstream"
    );
}

#[tokio::test]
async fn unreachable_upstream_is_502() {
    let dead = common::dead_address();
    let gw = gateway(dead).await;
    let r = client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"gpt-plain"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["error"]["type"], "server_error");
}

/// Gateway over `store`, its API key ([`common::CLIENT_KEY`]) over the
/// upstreams in it now.
async fn gateway_with(store: Store) -> (SocketAddr, Arc<AppState>) {
    common::client_key(&store).await;
    serve_store(store).await
}

/// Gateway over `store` as it is: the test makes its API key.
async fn serve_store(store: Store) -> (SocketAddr, Arc<AppState>) {
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    let addr = common::serve(fastllm_server::app(state.clone())).await;
    (addr, state)
}

fn chat_upstream(name: &str, up: SocketAddr, key: &str) -> NewUpstream {
    NewUpstream {
        name: name.into(),
        protocol: Protocol::OpenAiChat,
        provider: Provider::Generic,
        base_url: format!("http://{up}"),
        proxy: None,
        enabled: true,
        settings: serde_json::Map::new(),
        remark: None,
        models: vec![("m".into(), None)],
        key: Some(key.into()),
    }
}

async fn post_chat(gw: SocketAddr) -> u16 {
    // A new session each time, so the API key's affinity does not keep
    // every request on the first upstream.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let session = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", session.to_string())
        .body(r#"{"model":"m"}"#)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn reload_applies_database_changes() {
    let (up, seen) = mock(reply).await;
    let store = common::memory_store().await;
    // The API key's group, empty until the upstream joins it.
    let groups = store.groups();
    let g = groups.create("pool", None).await.unwrap();
    common::group_key(&store, &[g], &["m"]).await;
    let (gw, state) = serve_store(store.clone()).await;
    assert_eq!(post_chat(gw).await, 404, "no upstream yet");

    store
        .upsert(&chat_upstream("a", up, "key-a"))
        .await
        .unwrap();
    groups
        .add_upstream(
            &fastllm_store::GroupRef::Id(g),
            &fastllm_store::UpstreamRef::Name("a".into()),
            fastllm_store::DEFAULT_PLACE,
        )
        .await
        .unwrap();
    assert_eq!(post_chat(gw).await, 404, "not applied until reload");
    assert_eq!(state.reload().await.unwrap(), 1);
    assert_eq!(post_chat(gw).await, 200);

    store
        .set_enabled(&fastllm_store::UpstreamRef::Name("a".into()), false)
        .await
        .unwrap();
    state.reload().await.unwrap();
    assert_eq!(post_chat(gw).await, 404, "disabled upstream stops serving");
    assert_eq!(seen.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn weighted_upstreams_share_traffic() {
    let (up, seen) = mock(reply).await;
    let store = common::memory_store().await;
    // Weights are a group's: both in one, `heavy` at three times `light`.
    let groups = store.groups();
    let pool = groups.create("pool", None).await.unwrap();
    let g = fastllm_store::GroupRef::Id(pool);
    for (name, weight) in [("heavy", 3), ("light", 1)] {
        store
            .upsert(&chat_upstream(name, up, &format!("key-{name}")))
            .await
            .unwrap();
        groups
            .add_upstream(
                &g,
                &fastllm_store::UpstreamRef::Name(name.into()),
                fastllm_store::Place {
                    priority: 0,
                    weight,
                },
            )
            .await
            .unwrap();
    }
    common::group_key(&store, &[pool], &["m"]).await;
    let (gw, _) = serve_store(store).await;
    for _ in 0..40 {
        assert_eq!(post_chat(gw).await, 200);
    }
    let reqs = seen.requests.lock().unwrap();
    let heavy = reqs
        .iter()
        .filter(|(_, h, _)| h["authorization"] == "Bearer key-heavy")
        .count();
    assert_eq!((heavy, reqs.len() - heavy), (30, 10), "3:1 split by weight");
}

#[tokio::test]
async fn a_standby_upstream_takes_traffic_only_when_the_others_cannot() {
    let (up, seen) = mock(reply).await;
    let store = common::memory_store().await;
    let groups = store.groups();
    let pool = groups.create("pool", None).await.unwrap();
    let g = fastllm_store::GroupRef::Id(pool);
    for (name, weight) in [("main", 2), ("standby", 0)] {
        store
            .upsert(&chat_upstream(name, up, &format!("key-{name}")))
            .await
            .unwrap();
        groups
            .add_upstream(
                &g,
                &fastllm_store::UpstreamRef::Name(name.into()),
                fastllm_store::Place {
                    priority: 0,
                    weight,
                },
            )
            .await
            .unwrap();
    }
    common::group_key(&store, &[pool], &["m"]).await;
    let (gw, _) = serve_store(store.clone()).await;
    for _ in 0..10 {
        assert_eq!(post_chat(gw).await, 200);
    }
    let used = |key: &str| {
        seen.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, h, _)| h["authorization"] == format!("Bearer key-{key}"))
            .count()
    };
    assert_eq!((used("main"), used("standby")), (10, 0));
}

// ---------------------------------------------------------------------------
// Cross-format conversion (phase one: Anthropic <-> OpenAI Chat)
// ---------------------------------------------------------------------------

fn conv_reply(path: &str) -> (StatusCode, &'static str, String) {
    match path {
        "/v1/chat/completions" => (StatusCode::OK, "application/json", r#"{"id":"chatcmpl-9","object":"chat.completion","created":1,"model":"gpt-real","choices":[{"index":0,"message":{"role":"assistant","content":"Bonjour","tool_calls":[{"id":"call_1","type":"function","function":{"name":"f","arguments":"{\"a\":1}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":30,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":10}}}"#.to_owned()),
        "/v1/messages" => (StatusCode::OK, "application/json", r#"{"id":"msg_9","type":"message","role":"assistant","model":"claude-real","content":[{"type":"text","text":"Hallo"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":7,"output_tokens":2}}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, "text/plain", "no route".to_owned()),
    }
}

const CHAT_TOOL_SSE: &str = concat!(
    "data: {\"id\":\"c2\",\"model\":\"gpt\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"c2\",\"model\":\"gpt\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"f\",\"arguments\":\"{\\\"a\\\":\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"c2\",\"model\":\"gpt\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"1}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: {\"id\":\"c2\",\"model\":\"gpt\",\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":6}}\n\n",
    "data: [DONE]\n\n",
);

fn conv_stream_reply(path: &str) -> (StatusCode, &'static str, String) {
    match path {
        "/v1/chat/completions" => (StatusCode::OK, "text/event-stream", CHAT_TOOL_SSE.to_owned()),
        "/v1/messages" => (StatusCode::OK, "text/event-stream", concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_s\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hal\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ).to_owned()),
        _ => (StatusCode::NOT_FOUND, "text/plain", "no route".to_owned()),
    }
}

/// One upstream per protocol, each serving a model only it has.
async fn conversion_gateway(up: SocketAddr, allow_conversion: bool) -> SocketAddr {
    conversion_gateway_priced(up, allow_conversion, |_| {}).await
}

/// The same, each model's (zero) price changed by `price` first.
async fn conversion_gateway_priced(
    up: SocketAddr,
    allow_conversion: bool,
    price: impl Fn(&mut fastllm_core::pricing::Price),
) -> SocketAddr {
    let store = common::memory_store().await;
    let mut settings = serde_json::Map::new();
    settings.insert(
        "allow_conversion".into(),
        serde_json::Value::Bool(allow_conversion),
    );
    for (name, protocol, model, sent_as) in [
        ("chat", Protocol::OpenAiChat, "only-on-chat", "gpt-real"),
        (
            "claude",
            Protocol::Anthropic,
            "only-on-claude",
            "claude-real",
        ),
    ] {
        store
            .upsert(&NewUpstream {
                name: name.into(),
                protocol,
                provider: Provider::Generic,
                base_url: format!("http://{up}"),
                proxy: None,
                enabled: true,
                settings: settings.clone(),
                remark: None,
                models: vec![(model.into(), Some(sent_as.into()))],
                key: Some("k".into()),
            })
            .await
            .unwrap();
    }
    common::client_key(&store).await;
    let billing = store.billing();
    for mut p in billing.prices().await.unwrap() {
        price(&mut p);
        billing.set_price(&p).await.unwrap();
    }
    serve_store(store).await.0
}

#[tokio::test]
async fn anthropic_client_reaches_chat_upstream() {
    let (up, seen) = mock(conv_reply).await;
    let gw = conversion_gateway(up, true).await;
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .header("anthropic-version", "2023-06-01")
        .body(r#"{"model":"only-on-chat","max_tokens":100,"system":"Be terse.","messages":[{"role":"user","content":"Hi"}],"tools":[{"name":"f","input_schema":{"type":"object"}}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["x-fastllm-conversion"],
        "anthropic->openai_chat"
    );
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["type"], "message");
    assert_eq!(v["model"], "only-on-chat", "client sees its own model name");
    assert_eq!(
        v["content"][0],
        serde_json::json!({"type": "text", "text": "Bonjour"})
    );
    assert_eq!(v["content"][1]["input"], serde_json::json!({"a": 1}));
    assert_eq!(v["stop_reason"], "tool_use");
    assert_eq!(v["usage"]["input_tokens"], 20);
    assert_eq!(v["usage"]["cache_read_input_tokens"], 10);

    let reqs = seen.requests.lock().unwrap();
    let (path, h, body) = &reqs[0];
    assert_eq!(path, "/v1/chat/completions");
    assert_eq!(h["authorization"], "Bearer k");
    assert!(
        h.get("anthropic-version").is_none(),
        "client vendor headers are not forwarded"
    );
    let sent: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(sent["model"], "gpt-real", "mapped upstream model");
    assert_eq!(
        sent["messages"][0],
        serde_json::json!({"role": "system", "content": "Be terse."})
    );
    assert_eq!(sent["tools"][0]["function"]["name"], "f");
}

fn anthropic_sdk_client(gateway: SocketAddr) -> anthropic::Client {
    anthropic::ClientBuilder::default()
        .base_url(format!("http://{gateway}"))
        .api_key(common::CLIENT_KEY)
        .max_retries(0)
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap()
}

#[tokio::test]
async fn anthropic_sdk_reads_converted_message() {
    let (up, _) = mock(conv_reply).await;
    let gw = conversion_gateway(up, true).await;
    let params = MessageCreateParams::new("only-on-chat", [MessageParam::user("Hi")], 100)
        .add_tool(Tool::new("f", ToolInputSchema::new()));

    let message = anthropic_sdk_client(gw)
        .messages()
        .create(params)
        .await
        .unwrap();

    assert_eq!(message.model.as_str(), "only-on-chat");
    assert_eq!(message.text(), "Bonjour");
    assert_eq!(message.stop_reason, Some(StopReason::ToolUse));
    assert_eq!(message.usage.input_tokens, 20);
    assert_eq!(message.usage.output_tokens, 4);
    assert_eq!(message.usage.cache_read_input_tokens, Some(10));
    let tool = message.tool_uses().next().unwrap();
    assert_eq!(tool.name, "f");
    assert_eq!(
        tool.parse_input::<serde_json::Value>().unwrap(),
        serde_json::json!({"a": 1})
    );
}

#[tokio::test]
async fn anthropic_sdk_accumulates_converted_tool_stream() {
    let (up, seen) = mock(conv_stream_reply).await;
    let gw = conversion_gateway(up, true).await;
    let params = MessageCreateParams::new("only-on-chat", [MessageParam::user("Hi")], 100)
        .add_tool(Tool::new("f", ToolInputSchema::new()));

    let stream = anthropic_sdk_client(gw)
        .messages()
        .create_stream(params)
        .accumulate()
        .await
        .unwrap();
    let message = stream.final_message().await.unwrap();

    assert_eq!(message.model.as_str(), "only-on-chat");
    assert_eq!(message.text(), "Hi");
    assert_eq!(message.stop_reason, Some(StopReason::ToolUse));
    assert_eq!(message.usage.input_tokens, 11);
    assert_eq!(message.usage.output_tokens, 6);
    let tool = message.tool_uses().next().unwrap();
    assert_eq!(tool.name, "f");
    assert_eq!(
        tool.parse_input::<serde_json::Value>().unwrap(),
        serde_json::json!({"a": 1})
    );

    let reqs = seen.requests.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].0, "/v1/chat/completions");
    let sent: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
    assert_eq!(sent["model"], "gpt-real");
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["tools"][0]["function"]["name"], "f");
}

#[tokio::test]
async fn chat_client_reaches_anthropic_upstream() {
    let (up, seen) = mock(conv_reply).await;
    let gw = conversion_gateway(up, true).await;
    let r = client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"only-on-claude","messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["object"], "chat.completion");
    assert_eq!(v["choices"][0]["message"]["content"], "Hallo");
    assert_eq!(v["choices"][0]["finish_reason"], "stop");
    assert_eq!(v["usage"]["prompt_tokens"], 7);
    let reqs = seen.requests.lock().unwrap();
    assert_eq!(reqs[0].0, "/v1/messages");
    assert_eq!(reqs[0].1["x-api-key"], "k");
    let sent: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
    assert_eq!(sent["model"], "claude-real");
    assert_eq!(sent["max_tokens"], 8192, "Anthropic requires max_tokens");
}

#[tokio::test]
async fn converted_streams_in_both_directions() {
    let (up, _) = mock(conv_stream_reply).await;
    let gw = conversion_gateway(up, true).await;

    // Anthropic client, Chat upstream.
    let text = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .body(r#"{"model":"only-on-chat","max_tokens":100,"stream":true,"messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let events: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("event: "))
        .collect();
    assert_eq!(
        events,
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_stop",
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop"
        ]
    );
    assert!(text.contains(r#""stop_reason":"tool_use""#));
    assert!(
        text.contains(r#""output_tokens":6"#),
        "usage from the final upstream chunk"
    );

    // Chat client, Anthropic upstream.
    let text = client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"only-on-claude","stream":true,"messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let datas: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .collect();
    assert_eq!(*datas.last().unwrap(), "[DONE]");
    let chunks: Vec<serde_json::Value> = datas[..datas.len() - 1]
        .iter()
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let content: String = chunks
        .iter()
        .filter_map(|c| c["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(content, "Hallo");
    assert!(
        chunks
            .iter()
            .any(|c| c["choices"][0]["finish_reason"] == "stop")
    );
    let usage = &chunks.last().unwrap()["usage"];
    assert_eq!(
        (
            usage["prompt_tokens"].as_u64(),
            usage["completion_tokens"].as_u64()
        ),
        (Some(5), Some(3))
    );
}

#[tokio::test]
async fn conversion_can_be_disabled_and_rejects_unconvertible() {
    let (up, seen) = mock(conv_reply).await;
    let gw = conversion_gateway(up, false).await;
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .body(r#"{"model":"only-on-chat","max_tokens":10,"messages":[]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "upstream opted out of conversion");

    // Web search priced, so billing lets the request through to the
    // conversion, which is what refuses it.
    let gw = conversion_gateway_priced(up, true, |p| p.web_search = Some(0)).await;
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .body(r#"{"model":"only-on-chat","max_tokens":10,"messages":[],"tools":[{"type":"web_search_20250305","name":"web_search"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["type"], "error", "error in the client's protocol");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("server tool")
    );
    assert!(
        seen.requests.lock().unwrap().is_empty(),
        "rejected before reaching the upstream"
    );
}

// ---------------------------------------------------------------------------
// Phase two: OpenAI Responses joins the conversion set
// ---------------------------------------------------------------------------

fn responses_reply(path: &str) -> (StatusCode, &'static str, String) {
    match path {
        "/v1/responses" => (StatusCode::OK, "application/json", r#"{"id":"resp_9","object":"response","created_at":1,"status":"completed","model":"gpt-real","output":[{"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Hola","annotations":[]}]}],"usage":{"input_tokens":12,"output_tokens":3,"total_tokens":15}}"#.to_owned()),
        "/v1/messages" => (StatusCode::OK, "text/event-stream", concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_s\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":4,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ).to_owned()),
        _ => (StatusCode::NOT_FOUND, "text/plain", "no route".to_owned()),
    }
}

async fn responses_gateway(up: SocketAddr) -> SocketAddr {
    let store = common::memory_store().await;
    for (name, protocol, model, sent_as) in [
        (
            "resp",
            Protocol::OpenAiResponses,
            "only-on-responses",
            "gpt-real",
        ),
        (
            "claude",
            Protocol::Anthropic,
            "only-on-claude",
            "claude-real",
        ),
    ] {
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
                models: vec![(model.into(), Some(sent_as.into()))],
                key: Some("k".into()),
            })
            .await
            .unwrap();
    }
    gateway_with(store).await.0
}

#[tokio::test]
async fn chat_client_reaches_responses_upstream_statelessly() {
    let (up, seen) = mock(responses_reply).await;
    let gw = responses_gateway(up).await;
    let r = client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"only-on-responses","messages":[{"role":"system","content":"sys"},{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["x-fastllm-conversion"],
        "openai_chat->openai_responses"
    );
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "Hola");
    assert_eq!(v["usage"]["prompt_tokens"], 12);
    let reqs = seen.requests.lock().unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
    assert_eq!(reqs[0].0, "/v1/responses");
    assert_eq!(sent["store"], false, "no history left on the upstream");
    assert_eq!(sent["instructions"], "sys");
    assert_eq!(sent["model"], "gpt-real");
}

#[tokio::test]
async fn responses_client_streams_from_anthropic_upstream() {
    let (up, _) = mock(responses_reply).await;
    let gw = responses_gateway(up).await;
    let text = client()
        .post(format!("http://{gw}/v1/responses"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"only-on-claude","stream":true,"input":"Hi"}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let events: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("event: "))
        .collect();
    assert_eq!(events.first(), Some(&"response.created"));
    assert_eq!(events.last(), Some(&"response.completed"));
    assert!(events.contains(&"response.output_text.delta"));
    let done = text
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .next_back()
        .unwrap();
    let done: serde_json::Value = serde_json::from_str(done).unwrap();
    assert_eq!(done["response"]["output"][0]["content"][0]["text"], "Hi");
    assert_eq!(done["response"]["usage"]["output_tokens"], 2);
}

#[tokio::test]
async fn stateful_responses_request_is_rejected_before_conversion() {
    let (up, seen) = mock(responses_reply).await;
    let gw = responses_gateway(up).await;
    let r = client()
        .post(format!("http://{gw}/v1/responses"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"only-on-claude","previous_response_id":"resp_1","input":"next"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(
        v["error"]["type"], "invalid_request_error",
        "OpenAI-style error for a Responses client"
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("previous_response_id")
    );
    assert!(seen.requests.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Phase three: Gemini joins the conversion set
// ---------------------------------------------------------------------------

fn gemini_reply(path: &str) -> (StatusCode, &'static str, String) {
    match path {
        "/v1beta/models/gemini-real:generateContent" => (StatusCode::OK, "application/json", r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"Ciao"}]},"finishReason":"STOP","index":0}],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":2,"totalTokenCount":11},"modelVersion":"gemini-real","responseId":"g1"}"#.to_owned()),
        "/v1beta/models/gemini-real:streamGenerateContent?alt=sse" => (StatusCode::OK, "text/event-stream", concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Ci\"}]},\"index\":0}],\"responseId\":\"g2\"}\r\n\r\n",
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ao\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":2,\"totalTokenCount\":11}}\r\n\r\n",
        ).to_owned()),
        _ => conv_stream_reply(path),
    }
}

async fn gemini_gateway(up: SocketAddr) -> SocketAddr {
    let store = common::memory_store().await;
    for (name, protocol, model, sent_as) in [
        ("gem", Protocol::Gemini, "only-on-gemini", "gemini-real"),
        ("chat", Protocol::OpenAiChat, "only-on-chat", "gpt-real"),
    ] {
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
                models: vec![(model.into(), Some(sent_as.into()))],
                key: Some("k".into()),
            })
            .await
            .unwrap();
    }
    gateway_with(store).await.0
}

#[tokio::test]
async fn anthropic_client_reaches_gemini_upstream() {
    let (up, seen) = mock(gemini_reply).await;
    let gw = gemini_gateway(up).await;
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .header("anthropic-version", "2023-06-01")
        .body(r#"{"model":"only-on-gemini","max_tokens":50,"system":"sys","messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-fastllm-conversion"], "anthropic->gemini");
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["content"][0]["text"], "Ciao");
    assert_eq!(v["usage"]["input_tokens"], 9);
    let reqs = seen.requests.lock().unwrap();
    assert_eq!(reqs[0].0, "/v1beta/models/gemini-real:generateContent");
    assert_eq!(reqs[0].1["x-goog-api-key"], "k");
    assert!(reqs[0].1.get("anthropic-version").is_none());
    let sent: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
    assert_eq!(sent["systemInstruction"]["parts"][0]["text"], "sys");
    assert_eq!(sent["contents"][0]["parts"][0]["text"], "Hi");
}

#[tokio::test]
async fn chat_client_streams_from_gemini_upstream() {
    let (up, _) = mock(gemini_reply).await;
    let gw = gemini_gateway(up).await;
    let text = client()
        .post(format!("http://{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"only-on-gemini","stream":true,"messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let data: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .collect();
    assert_eq!(data.last(), Some(&"[DONE]"));
    let content: String = data
        .iter()
        .filter_map(|d| serde_json::from_str::<serde_json::Value>(d).ok())
        .filter_map(|v| {
            v["choices"][0]["delta"]["content"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(content, "Ciao");
    assert!(text.contains("\"prompt_tokens\":9"), "{text}");
}

#[tokio::test]
async fn gemini_client_streams_from_chat_upstream() {
    let (up, seen) = mock(gemini_reply).await;
    let gw = gemini_gateway(up).await;
    let text = client()
        .post(format!(
            "http://{gw}/v1beta/models/only-on-chat:streamGenerateContent?alt=sse"
        ))
        .header("x-goog-api-key", common::CLIENT_KEY)
        .body(r#"{"contents":[{"role":"user","parts":[{"text":"Hi"}]}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let chunks: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let parts: Vec<&serde_json::Value> = chunks
        .iter()
        .flat_map(|c| c["candidates"][0]["content"]["parts"].as_array().unwrap())
        .collect();
    assert_eq!(parts[0]["text"], "Hi");
    assert_eq!(
        parts[1]["functionCall"],
        serde_json::json!({"name": "f", "args": {"a": 1}, "id": "call_1"})
    );
    let last = chunks.last().unwrap();
    assert_eq!(last["candidates"][0]["finishReason"], "STOP");
    assert_eq!(last["usageMetadata"]["promptTokenCount"], 11);
    assert!(!text.contains("[DONE]"), "Gemini streams have no sentinel");
    let reqs = seen.requests.lock().unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
    assert_eq!(reqs[0].0, "/v1/chat/completions");
    assert_eq!(sent["model"], "gpt-real");
    assert_eq!(sent["stream"], true);
}

// ---------------------------------------------------------------------------
// Provider adapters
// ---------------------------------------------------------------------------

fn deepseek_reply(path: &str) -> (StatusCode, &'static str, String) {
    match path {
        "/anthropic/v1/messages" => (StatusCode::OK, "text/event-stream", concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_d\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"deepseek-v4-pro\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hm\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"ds-sig\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ).to_owned()),
        "/v1/chat/completions" => conv_reply(path),
        _ => (StatusCode::NOT_FOUND, "text/plain", "no route".to_owned()),
    }
}

async fn deepseek_gateway(up: SocketAddr) -> SocketAddr {
    let store = common::memory_store().await;
    for (name, protocol, base_url, model) in [
        (
            "ds-anthropic",
            Protocol::Anthropic,
            format!("http://{up}/anthropic"),
            "ds-on-anthropic",
        ),
        (
            "ds-chat",
            Protocol::OpenAiChat,
            format!("http://{up}"),
            "ds-on-chat",
        ),
    ] {
        store
            .upsert(&NewUpstream {
                name: name.into(),
                protocol,
                provider: Provider::DeepSeek,
                base_url,
                proxy: None,
                enabled: true,
                settings: serde_json::Map::new(),
                remark: None,
                models: vec![(model.into(), Some("deepseek-v4-pro".into()))],
                key: Some("k".into()),
            })
            .await
            .unwrap();
    }
    gateway_with(store).await.0
}

#[tokio::test]
async fn deepseek_rules_apply_to_converted_requests() {
    let (up, seen) = mock(deepseek_reply).await;
    let gw = deepseek_gateway(up).await;

    // Responses client -> DeepSeek's Anthropic endpoint, streaming: the
    // forced tool choice is relaxed, and the signature reaches the client
    // tagged as DeepSeek's.
    let text = client()
        .post(format!("http://{gw}/v1/responses"))
        .bearer_auth(common::CLIENT_KEY)
        .body(r#"{"model":"ds-on-anthropic","stream":true,"input":"Hi","tools":[{"type":"function","name":"f","parameters":{"type":"object"}}],"tool_choice":"required"}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        text.contains("fastllm-reasoning-v1:deepseek:ds-sig"),
        "{text}"
    );
    // Anthropic client -> DeepSeek's Chat endpoint with thinking off.
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .header("anthropic-version", "2023-06-01")
        .body(r#"{"model":"ds-on-chat","max_tokens":50,"thinking":{"type":"disabled"},"messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    let reqs = seen.requests.lock().unwrap();
    let anth: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
    assert_eq!(reqs[0].0, "/anthropic/v1/messages");
    assert_eq!(anth["tool_choice"]["type"], "auto");
    let chat: serde_json::Value = serde_json::from_slice(&reqs[1].2).unwrap();
    assert_eq!(chat["thinking"], serde_json::json!({"type": "disabled"}));
    assert!(chat.get("reasoning_effort").is_none());
}

#[tokio::test]
async fn request_ids_reach_the_upstream_the_client_and_the_metrics() {
    let (up, seen) = mock(conv_reply).await;
    let gw = conversion_gateway(up, true).await;
    // A converted request: Anthropic in, OpenAI Chat out, with a field
    // conversion cannot carry.
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .header("anthropic-version", "2023-06-01")
        .header("x-request-id", "client-req-42")
        .body(r#"{"model":"only-on-chat","max_tokens":10,"container":"c1","messages":[{"role":"user","content":"Hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-fastllm-request-id"], "client-req-42");
    assert_eq!(
        seen.requests.lock().unwrap()[0].1["x-request-id"],
        "client-req-42"
    );

    // Without one, the gateway makes one; errors carry it too.
    let r = client()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        .body(r#"{"model":"nobody-serves-this","max_tokens":1,"messages":[]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let id = r.headers()["x-fastllm-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(id.len(), 36, "a UUID: {id}");

    // Loopback scrapes without a token.
    let m = client()
        .get(format!("http://{gw}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(m.status(), 200);
    let text = m.text().await.unwrap();
    for want in [
        "fastllm_requests_total{upstream=\"chat\",model=\"only-on-chat\",protocol=\"anthropic\",upstream_protocol=\"openai_chat\",status=\"2xx\",outcome=\"complete\",stream=\"false\"} 1",
        "fastllm_conversion_diagnostics_total{code=\"unknown_field_dropped\",from=\"anthropic\",to=\"openai_chat\"} 1",
        "fastllm_refused_total{protocol=\"anthropic\",reason=\"not_found\"} 1",
        "fastllm_tokens_total{upstream=\"chat\",model=\"only-on-chat\",kind=\"output\"} 4",
        "fastllm_upstream_cooling{upstream=\"chat\"} 0",
        "fastllm_first_byte_seconds_bucket{",
        "fastllm_db_pool_max_connections{backend=\"sqlite\"} 1",
        "fastllm_db_acquire_seconds_count{backend=\"sqlite\"}",
    ] {
        assert!(text.contains(want), "missing {want}\n{text}");
    }
    // A proxied request is not loopback, whatever the socket says.
    let m = client()
        .get(format!("http://{gw}/metrics"))
        .header("x-forwarded-for", "203.0.113.9")
        .send()
        .await
        .unwrap();
    assert_eq!(m.status(), 401);
}
