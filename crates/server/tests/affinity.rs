//! Session affinity: one conversation keeps its upstream and key, a new one
//! is scheduled afresh, and a failing bound key hands the session over.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::NewUpstream;
use serde_json::{Value, json};

/// Keys told to fail answer 500 until cleared; every key answers with its
/// name. `hold` keeps a response open for that long.
#[derive(Clone, Default)]
struct Up {
    failing: Arc<Mutex<HashSet<String>>>,
    hold_ms: Arc<Mutex<HashMap<String, u64>>>,
}

async fn mock(up: Up) -> SocketAddr {
    let app = Router::new().fallback(post(move |headers: HeaderMap| {
        let up = up.clone();
        async move {
            let key = headers["authorization"]
                .to_str()
                .unwrap()
                .trim_start_matches("Bearer ")
                .to_owned();
            let hold = up.hold_ms.lock().unwrap().get(&key).copied();
            if let Some(ms) = hold {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            if up.failing.lock().unwrap().contains(&key) {
                return (StatusCode::INTERNAL_SERVER_ERROR, "down").into_response();
            }
            axum::Json(common::chat_reply("m", key)).into_response()
        }
    }));
    common::serve(app).await
}

/// An upstream with one key, the first of `keys` (the tests name a key
/// after its upstream).
fn upstream(name: &str, up: SocketAddr, keys: &[&str]) -> NewUpstream {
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
        key: Some(keys[0].to_owned()),
    }
}

struct Gw {
    base: String,
    api_key: String,
    _state: Arc<AppState>,
}

async fn gateway(upstreams: Vec<NewUpstream>) -> Gw {
    gateway_weighted(upstreams, &[]).await
}

/// A gateway whose API key's group holds `upstreams`, those named in
/// `weights` at that weight (the rest at 1), all at one priority.
async fn gateway_weighted(upstreams: Vec<NewUpstream>, weights: &[(&str, u32)]) -> Gw {
    let store = common::memory_store().await;
    for ch in upstreams {
        store.upsert(&ch).await.unwrap();
    }
    let api_key = store
        .api_keys()
        .create_for_test("t", None)
        .await
        .unwrap()
        .api_key;
    for (name, weight) in weights {
        store
            .groups()
            .set_place_for_test(
                name,
                fastllm_store::Place {
                    priority: 0,
                    weight: *weight,
                },
            )
            .await
            .unwrap();
    }
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    let addr = common::serve(fastllm_server::app(state.clone())).await;
    Gw {
        base: format!("http://{addr}"),
        api_key,
        _state: state,
    }
}

impl Gw {
    /// Sends a chat request in `session` (a `prompt_cache_key`, or none);
    /// returns the key that answered.
    async fn chat(&self, session: Option<&str>) -> (u16, String) {
        let mut body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
        if let Some(s) = session {
            body["prompt_cache_key"] = json!(s);
        }
        let r = reqwest::Client::new()
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        (
            status,
            v["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }
}

#[tokio::test]
async fn a_session_keeps_its_key_and_new_sessions_spread() {
    let up = mock(Up::default()).await;
    let gw = gateway(vec![
        upstream("a", up, &["a1"]),
        upstream("a2", up, &["a2"]),
        upstream("b", up, &["b1"]),
        upstream("b2", up, &["b2"]),
    ])
    .await;

    // Each conversation sticks to the key that first served it.
    let mut first = HashMap::new();
    for s in ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8"] {
        let (status, key) = gw.chat(Some(s)).await;
        assert_eq!(status, 200);
        first.insert(s, key);
    }
    for _ in 0..3 {
        for (s, key) in &first {
            assert_eq!(&gw.chat(Some(s)).await.1, key, "session {s} moved");
        }
    }
    // New conversations are scheduled afresh: they spread over both
    // upstreams instead of piling onto one.
    let used: HashSet<&str> = first.values().map(|k| &k[..1]).collect();
    assert_eq!(used, HashSet::from(["a", "b"]), "{first:?}");
}

#[tokio::test]
async fn without_a_session_id_the_token_is_the_session() {
    let up = mock(Up::default()).await;
    let gw = gateway(vec![upstream("a", up, &["a1"]), upstream("b", up, &["b1"])]).await;
    let (_, key) = gw.chat(None).await;
    for _ in 0..6 {
        assert_eq!(gw.chat(None).await.1, key);
    }
}

#[tokio::test]
async fn a_failing_bound_key_hands_the_session_over() {
    let u = Up::default();
    let up = mock(u.clone()).await;
    let gw = gateway(vec![upstream("a", up, &["a1"]), upstream("b", up, &["b1"])]).await;
    let (_, bound) = gw.chat(Some("conv")).await;
    let other = if bound == "a1" { "b1" } else { "a1" };

    // The bound key breaks: this request fails over, and the session
    // moves to the key that answered.
    u.failing.lock().unwrap().insert(bound.clone());
    assert_eq!(gw.chat(Some("conv")).await, (200, other.to_owned()));
    // It stays there once the old key recovers: moving back would throw
    // away the cache built on the new one.
    u.failing.lock().unwrap().clear();
    for _ in 0..3 {
        assert_eq!(gw.chat(Some("conv")).await.1, other);
    }
}

#[tokio::test]
async fn a_busy_bound_upstream_is_waited_for() {
    let u = Up::default();
    let up = mock(u.clone()).await;
    let mut a = upstream("a", up, &["a1"]);
    a.settings.insert("max_concurrency".into(), json!(1));
    let mut b = upstream("b", up, &["b1"]);
    b.settings.insert("max_concurrency".into(), json!(1));
    let gw = Arc::new(gateway(vec![a, b]).await);
    let (_, bound) = gw.chat(Some("conv")).await;

    // Another request on the same session holds the bound upstream's only
    // slot for a while; this one waits for it rather than moving.
    u.hold_ms.lock().unwrap().insert(bound.clone(), 300);
    let g = gw.clone();
    let holder = tokio::spawn(async move { g.chat(Some("conv")).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    u.hold_ms.lock().unwrap().clear();
    let started = std::time::Instant::now();
    assert_eq!(gw.chat(Some("conv")).await.1, bound);
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(150),
        "it waited"
    );
    assert_eq!(holder.await.unwrap().1, bound);

    // A request without that session does not wait: it is scheduled on
    // whatever is free.
    u.hold_ms.lock().unwrap().insert(bound.clone(), 300);
    let g = gw.clone();
    let holder = tokio::spawn(async move { g.chat(Some("conv")).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let (status, key) = gw.chat(Some("someone-else")).await;
    assert_eq!(status, 200);
    assert_ne!(key, bound);
    holder.await.unwrap();
}

#[tokio::test]
async fn new_sessions_go_to_the_less_loaded_upstream() {
    let u = Up::default();
    let up = mock(u.clone()).await;
    // `a` has three times the weight, but both take 4 at once.
    let mut a = upstream("a", up, &["a1"]);
    a.settings.insert("max_concurrency".into(), json!(4));
    let mut b = upstream("b", up, &["b1"]);
    b.settings.insert("max_concurrency".into(), json!(4));
    let gw = Arc::new(gateway_weighted(vec![a, b], &[("a", 3)]).await);

    // Three slow requests keep `a` three-quarters full.
    u.hold_ms.lock().unwrap().insert("a1".into(), 400);
    let mut held = Vec::new();
    for i in 0..3 {
        let g = gw.clone();
        held.push(tokio::spawn(async move {
            g.chat(Some(&format!("slow-{i}"))).await
        }));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Fresh sessions now go to `b`, the idle one, despite the weights.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    for i in 0..5 {
        assert_eq!(gw.chat(Some(&format!("new-{i}"))).await.1, "b1");
    }
    for h in held {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn a_upstream_at_its_session_limit_takes_no_new_sessions() {
    let up = mock(Up::default()).await;
    let mut a = upstream("a", up, &["a1"]);
    a.settings.insert("max_sessions".into(), json!(2));
    let b = upstream("b", up, &["b1"]);
    let gw = gateway_weighted(vec![a, b], &[("a", 100)]).await;

    // `a` gets the first two sessions (by weight), then is full.
    let mut on_a = Vec::new();
    for i in 0..6 {
        let s = format!("s{i}");
        if gw.chat(Some(&s)).await.1 == "a1" {
            on_a.push(s);
        }
    }
    assert_eq!(on_a.len(), 2, "{on_a:?}");
    // The sessions it has stay with it.
    for s in &on_a {
        assert_eq!(gw.chat(Some(s)).await.1, "a1");
    }
    // New ones keep going elsewhere.
    assert_eq!(gw.chat(Some("later")).await.1, "b1");
}
