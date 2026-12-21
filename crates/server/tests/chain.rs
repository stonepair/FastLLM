//! Gateways in a chain: a fastllm whose upstream points at another fastllm.
//!
//! Layout: client -> A -> B -> vendor. A's upstream has provider `fastllm`
//! and B's API key as its key; B's upstream points at a fake vendor.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Uri};
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::{NewUpstream, Store};
use serde_json::{Value, json};

type Seen = Arc<Mutex<Vec<(String, HeaderMap, Bytes)>>>;

/// Vendor speaking OpenAI Chat only; records what it receives.
async fn vendor() -> (SocketAddr, Seen) {
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let app = Router::new().fallback(post(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let s = s.clone();
        async move {
            s.lock()
                .unwrap()
                .push((uri.path().to_owned(), headers, body));
            axum::Json(json!({
                "id": "c1", "object": "chat.completion", "created": 0, "model": "gpt-x",
                "choices": [{"index": 0, "finish_reason": "stop",
                             "message": {"role": "assistant", "content": "hello"}}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            }))
        }
    }));
    let addr = common::serve(app).await;
    (addr, seen)
}

fn upstream(
    name: &str,
    protocol: Protocol,
    provider: Provider,
    base: String,
    key: &str,
) -> NewUpstream {
    NewUpstream {
        name: name.into(),
        protocol,
        provider,
        base_url: base,
        proxy: None,
        enabled: true,
        settings: serde_json::Map::new(),
        remark: None,
        models: vec![("gpt-x".into(), None)],
        key: Some(key.into()),
    }
}

/// Starts a gateway over `store` on a fresh port. `listener` may be
/// pre-bound so a gateway's own address can be put in its upstreams.
async fn start(store: Store, listener: tokio::net::TcpListener) -> SocketAddr {
    let addr = listener.local_addr().unwrap();
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    tokio::spawn(async move {
        axum::serve(listener, fastllm_server::app(state))
            .await
            .unwrap()
    });
    addr
}

async fn bind() -> tokio::net::TcpListener {
    tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap()
}

async fn store() -> Store {
    common::memory_store().await
}

/// B (Chat upstream to the vendor) behind A (fastllm upstream to B).
/// Returns A's address, A's client API key and the vendor's log.
async fn chain() -> (SocketAddr, String, Seen) {
    let (v, seen) = vendor().await;

    let b_store = store().await;
    b_store
        .upsert(&upstream(
            "vendor",
            Protocol::OpenAiChat,
            Provider::Generic,
            format!("http://{v}"),
            "vendor-key",
        ))
        .await
        .unwrap();
    let api_key_b = b_store
        .api_keys()
        .create_for_test("for A", None)
        .await
        .unwrap()
        .api_key;
    let b = start(b_store, bind().await).await;

    let a_store = store().await;
    // The protocol field matters little for a fastllm upstream: it is
    // offered under every protocol.
    a_store
        .upsert(&upstream(
            "b",
            Protocol::OpenAiChat,
            Provider::Fastllm,
            format!("http://{b}"),
            &api_key_b,
        ))
        .await
        .unwrap();
    let api_key_a = a_store
        .api_keys()
        .create_for_test("client", None)
        .await
        .unwrap()
        .api_key;
    let a = start(a_store, bind().await).await;
    (a, api_key_a, seen)
}

#[tokio::test]
async fn every_protocol_passes_through_a_to_b_unconverted() {
    let (a, api_key, seen) = chain().await;
    let c = reqwest::Client::new();

    // Chat: straight through both gateways.
    let r = c
        .post(format!("http://{a}/v1/chat/completions"))
        .bearer_auth(&api_key)
        .json(&json!({"model": "gpt-x", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
        "hello"
    );

    // Anthropic: A forwards it as Anthropic to B (no conversion at A);
    // B converts to Chat for the vendor and back.
    let r = c
        .post(format!("http://{a}/v1/messages"))
        .header("x-api-key", &api_key)
        .header("anthropic-version", "2023-06-01")
        .json(&json!({"model": "gpt-x", "max_tokens": 16,
                      "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["type"], "message");
    assert_eq!(v["content"][0]["text"], "hello");

    // Gemini likewise.
    let r = c
        .post(format!("http://{a}/v1beta/models/gpt-x:generateContent"))
        .header("x-goog-api-key", &api_key)
        .json(&json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["candidates"][0]["content"]["parts"][0]["text"], "hello");

    // The vendor saw three Chat requests, each with B's upstream key and a
    // hop count of 2 (A then B); neither A's client API key nor B's api_key
    // reached it.
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    for (path, headers, _) in reqs.iter() {
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(headers["authorization"], "Bearer vendor-key");
        assert_eq!(headers["x-fastllm-hops"], "2");
    }
}

/// Records the path of every request A sends to `b`, then forwards it.
async fn spy(b: SocketAddr) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let paths: Arc<Mutex<Vec<String>>> = Arc::default();
    let p = paths.clone();
    let client = reqwest::Client::new();
    let app = Router::new().fallback(post(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let (p, client) = (p.clone(), client.clone());
        async move {
            let path = uri.path_and_query().unwrap().as_str().to_owned();
            p.lock().unwrap().push(path.clone());
            let mut req = client.post(format!("http://{b}{path}")).body(body);
            for (k, v) in &headers {
                if k != "host" && k != "content-length" {
                    req = req.header(k, v);
                }
            }
            let r = req.send().await.unwrap();
            let status = r.status().as_u16();
            (
                axum::http::StatusCode::from_u16(status).unwrap(),
                [("content-type", "application/json")],
                r.bytes().await.unwrap(),
            )
        }
    }));
    let listener = bind().await;
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, paths)
}

#[tokio::test]
async fn upper_gateway_forwards_each_protocol_natively() {
    let (v, _) = vendor().await;
    let b_store = store().await;
    b_store
        .upsert(&upstream(
            "vendor",
            Protocol::OpenAiChat,
            Provider::Generic,
            format!("http://{v}"),
            "vendor-key",
        ))
        .await
        .unwrap();
    let api_key_b = b_store
        .api_keys()
        .create_for_test("for A", None)
        .await
        .unwrap()
        .api_key;
    let b = start(b_store, bind().await).await;
    let (between, paths) = spy(b).await;

    let a_store = store().await;
    a_store
        .upsert(&upstream(
            "b",
            Protocol::OpenAiChat,
            Provider::Fastllm,
            format!("http://{between}"),
            &api_key_b,
        ))
        .await
        .unwrap();
    let api_key = a_store
        .api_keys()
        .create_for_test("c", None)
        .await
        .unwrap()
        .api_key;
    let a = start(a_store, bind().await).await;

    let c = reqwest::Client::new();
    c.post(format!("http://{a}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({"model": "gpt-x", "max_tokens": 8, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    c.post(format!("http://{a}/v1beta/models/gpt-x:generateContent"))
        .header("x-goog-api-key", &api_key)
        .json(&json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]}))
        .send()
        .await
        .unwrap();
    c.post(format!("http://{a}/v1/responses"))
        .bearer_auth(&api_key)
        .json(&json!({"model": "gpt-x", "input": "hi"}))
        .send()
        .await
        .unwrap();
    // A converted nothing: each request reached B on its own endpoint.
    assert_eq!(
        *paths.lock().unwrap(),
        [
            "/v1/messages",
            "/v1beta/models/gpt-x:generateContent",
            "/v1/responses"
        ]
    );
}

#[tokio::test]
async fn models_list_shows_what_the_chain_serves() {
    let (a, api_key, _) = chain().await;
    let c = reqwest::Client::new();

    let v: Value = c
        .get(format!("http://{a}/v1/models"))
        .bearer_auth(&api_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["object"], "list");
    assert_eq!(v["data"][0]["id"], "gpt-x");

    let v: Value = c
        .get(format!("http://{a}/v1/models"))
        .header("x-api-key", &api_key)
        .header("anthropic-version", "2023-06-01")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["data"][0]["type"], "model");
    assert_eq!(v["last_id"], "gpt-x");

    let v: Value = c
        .get(format!("http://{a}/v1beta/models"))
        .header("x-goog-api-key", &api_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["models"][0]["name"], "models/gpt-x");

    // Listing needs a valid API key like any relay endpoint.
    let r = c.get(format!("http://{a}/v1/models")).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn a_loop_between_gateways_is_cut_off() {
    // A and B forward to each other: A -> B -> A -> ...
    let (a_listener, b_listener) = (bind().await, bind().await);
    let (a_addr, b_addr) = (
        a_listener.local_addr().unwrap(),
        b_listener.local_addr().unwrap(),
    );
    let (a_store, b_store) = (store().await, store().await);
    let api_key_a = a_store
        .api_keys()
        .create_for_test("t", None)
        .await
        .unwrap()
        .api_key;
    let api_key_b = b_store
        .api_keys()
        .create_for_test("t", None)
        .await
        .unwrap()
        .api_key;
    a_store
        .upsert(&upstream(
            "to-b",
            Protocol::OpenAiChat,
            Provider::Fastllm,
            format!("http://{b_addr}"),
            &api_key_b,
        ))
        .await
        .unwrap();
    b_store
        .upsert(&upstream(
            "to-a",
            Protocol::OpenAiChat,
            Provider::Fastllm,
            format!("http://{a_addr}"),
            &api_key_a,
        ))
        .await
        .unwrap();
    // The API keys were made before the upstreams: put the upstreams in
    // their groups (`create_for_test` named them `all-t`), and price the
    // model they serve (every request is billed).
    for (store, ch) in [(&a_store, "to-b"), (&b_store, "to-a")] {
        store
            .groups()
            .add_upstream(
                &fastllm_store::GroupRef::Name("all-t".into()),
                &fastllm_store::UpstreamRef::Name(ch.into()),
                fastllm_store::DEFAULT_PLACE,
            )
            .await
            .unwrap();
        store
            .billing()
            .set_price(&fastllm_core::pricing::Price {
                model: "gpt-x".into(),
                input: 0,
                output: 0,
                cache_read: None,
                cache_write: None,
                cache_write_long: None,
                per_request: 0,
                tiers: Vec::new(),
                service_tiers: Vec::new(),
                fast_ratio: None,
                extras: fastllm_core::pricing::Extras::default(),
                web_search: None,
                web_search_per_request: false,
                off_peak: None,
            })
            .await
            .unwrap();
    }
    start(a_store, a_listener).await;
    start(b_store, b_listener).await;

    let r = reqwest::Client::new()
        .post(format!("http://{a_addr}/v1/chat/completions"))
        .bearer_auth(&api_key_a)
        .json(&json!({"model": "gpt-x", "messages": []}))
        .send()
        .await
        .unwrap();
    // The gateway that sees the 5th hop answers 508; each gateway before
    // it forwards that answer back unchanged.
    assert_eq!(r.status(), 508);
    let v: Value = r.json().await.unwrap();
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fastllm gateways")
    );
}

#[tokio::test]
async fn clients_cannot_dodge_the_hop_limit() {
    let (a, api_key, seen) = chain().await;
    let c = reqwest::Client::new();
    for (sent, expect) in [("4", 508), ("0", 200), ("not-a-number", 200)] {
        let r = c
            .post(format!("http://{a}/v1/chat/completions"))
            .bearer_auth(&api_key)
            .header("x-fastllm-hops", sent)
            .json(&json!({"model": "gpt-x", "messages": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), expect, "hops={sent}");
    }
    // "4" reached B as 5 and was refused there; the vendor saw only the
    // two others, at a count derived from what the client sent.
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 2);
}
