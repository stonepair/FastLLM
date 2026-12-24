//! Failover across keys and upstreams, key cooldown, and what is never
//! retried.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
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

/// What the fake upstream does for each key: a status to return, or
/// `None` to answer normally. Records every key it saw, in order.
#[derive(Clone, Default)]
struct Script {
    by_key: Arc<Mutex<HashMap<String, Vec<u16>>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Script {
    /// `key` answers these statuses in turn, then succeeds.
    fn fail(&self, key: &str, statuses: &[u16]) {
        self.by_key
            .lock()
            .unwrap()
            .insert(key.to_owned(), statuses.to_vec());
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// A scripted answer: 429 `insufficient_quota`.
const OUT_OF_CREDIT: u16 = 1429;
const ADMIN: &str = "fl-pat-test-retry";

async fn mock(script: Script) -> SocketAddr {
    let app = Router::new().fallback(post(move |headers: HeaderMap| {
        let script = script.clone();
        async move {
            let key = headers["authorization"]
                .to_str()
                .unwrap()
                .trim_start_matches("Bearer ")
                .to_owned();
            script.seen.lock().unwrap().push(key.clone());
            let next = script
                .by_key
                .lock()
                .unwrap()
                .get_mut(&key)
                .and_then(|v| (!v.is_empty()).then(|| v.remove(0)));
            match next {
                // OpenAI's answer for an account out of credit: a 429, but
                // not a rate limit.
                Some(OUT_OF_CREDIT) => (
                    StatusCode::TOO_MANY_REQUESTS,
                    axum::Json(json!({"error": {
                        "message": "You exceeded your current quota, please check your plan and billing details.",
                        "type": "insufficient_quota", "code": "insufficient_quota"}})),
                )
                    .into_response(),
                Some(code) => {
                    let mut r = (
                        StatusCode::from_u16(code).unwrap(),
                        axum::Json(json!({"error": {"message": format!("{key} says {code}")}})),
                    )
                        .into_response();
                    if code == 429 {
                        r.headers_mut()
                            .insert("retry-after", "120".parse().unwrap());
                    }
                    r
                }
                None => axum::Json(common::chat_reply("m", key))
                .into_response(),
            }
        }
    }));
    common::serve(app).await
}

/// One upstream per key, each at `priority` in the one group [`gateway`]
/// puts every upstream in: the first named `name`, the others `name-2`,
/// `name-3`, ... (an upstream is one upstream key).
fn upstream(name: &str, up: SocketAddr, priority: i64, keys: &[&str]) -> Vec<(NewUpstream, i64)> {
    keys.iter()
        .enumerate()
        .map(|(i, k)| {
            (
                NewUpstream {
                    name: if i == 0 {
                        name.to_owned()
                    } else {
                        format!("{name}-{}", i + 1)
                    },
                    protocol: Protocol::OpenAiChat,
                    provider: Provider::Generic,
                    base_url: format!("http://{up}"),
                    proxy: None,
                    enabled: true,
                    settings: serde_json::Map::new(),
                    remark: None,
                    models: vec![("m".into(), None)],
                    key: Some((*k).to_owned()),
                },
                priority,
            )
        })
        .collect()
}

async fn gateway(upstreams: Vec<Vec<(NewUpstream, i64)>>) -> String {
    gateway_state(upstreams).await.0
}

/// A session id no request has used, so the API key's session affinity
/// does not steer these tests, which are about scheduling.
fn fresh_session() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .to_string()
}

/// A gateway over `upstreams`, all in one group at their priority, with
/// an API key ([`common::CLIENT_KEY`]) bound to that group.
async fn gateway_state(upstreams: Vec<Vec<(NewUpstream, i64)>>) -> (String, Arc<AppState>) {
    let store = common::memory_store().await;
    let groups = store.groups();
    let all = groups.create("all", None).await.unwrap();
    let g = fastllm_store::GroupRef::Id(all);
    for (ch, priority) in upstreams.into_iter().flatten() {
        let id = store.upsert(&ch).await.unwrap();
        groups
            .add_upstream(
                &g,
                &fastllm_store::UpstreamRef::Id(id),
                fastllm_store::Place {
                    priority,
                    weight: 1,
                },
            )
            .await
            .unwrap();
    }
    common::group_key(&store, &[all], &["m"]).await;
    common::owner_with_token(&store, "owner", ADMIN).await;
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    let addr = common::serve(fastllm_server::app(state.clone())).await;
    (format!("http://{addr}"), state)
}

/// Sends a chat request; returns the status and either the key that
/// answered or the error message.
async fn chat(base: &str) -> (u16, String) {
    let r = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", fresh_session())
        .json(&json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let v: Value = r.json().await.unwrap();
    let text = v["choices"][0]["message"]["content"]
        .as_str()
        .or(v["error"]["message"].as_str())
        .unwrap_or_default()
        .to_owned();
    (status, text)
}

#[tokio::test]
async fn a_failing_key_fails_over_to_the_next_and_cools_down() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let gw = gateway(vec![upstream("a", up, 0, &["k1", "k2"])]).await;
    s.fail("k1", &[503, 503, 503]);
    s.fail("k2", &[]);

    // Whichever key round-robin starts with, the request succeeds.
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 200);
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 200);

    // k1 failed once and is cooling: later requests go straight to k2
    // instead of hitting k1 first every other time.
    let before = s.seen().iter().filter(|k| *k == "k1").count();
    for _ in 0..4 {
        assert_eq!(chat(&gw).await, (200, "k2".into()));
    }
    let after = s.seen().iter().filter(|k| *k == "k1").count();
    assert_eq!(before, 1, "k1 tried once: {:?}", s.seen());
    assert_eq!(after, before, "cooling key skipped: {:?}", s.seen());
}

#[tokio::test]
async fn failover_walks_upstreams_and_priority_tiers() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let gw = gateway(vec![
        upstream("primary", up, 9, &["p1"]),
        upstream("backup", up, 1, &["b1"]),
    ])
    .await;
    s.fail("p1", &[500]);
    assert_eq!(chat(&gw).await, (200, "b1".into()), "lower tier served");
    assert_eq!(s.seen(), ["p1", "b1"]);
}

#[tokio::test]
async fn request_errors_are_answered_not_retried() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let gw = gateway(vec![upstream("a", up, 0, &["k1", "k2"])]).await;
    s.fail("k1", &[400]);
    s.fail("k2", &[400]);
    let (status, msg) = chat(&gw).await;
    assert_eq!(status, 400);
    assert!(msg.ends_with("says 400"), "upstream body forwarded: {msg}");
    assert_eq!(
        s.seen().len(),
        1,
        "a bad request is sent once: {:?}",
        s.seen()
    );
    // And the key is not blamed for it.
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 400);
    assert_eq!(s.seen().len(), 2);
}

#[tokio::test]
async fn a_rejected_key_is_set_aside() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let gw = gateway(vec![upstream("a", up, 0, &["bad", "good"])]).await;
    s.fail("bad", &[401, 401, 401, 401]);
    for _ in 0..4 {
        assert_eq!(chat(&gw).await, (200, "good".into()));
    }
    assert!(
        s.seen().iter().filter(|k| *k == "bad").count() <= 1,
        "{:?}",
        s.seen()
    );
}

#[tokio::test]
async fn a_key_out_of_credit_is_set_aside_like_a_refused_one() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let (gw, st) = gateway_state(vec![upstream("a", up, 0, &["broke", "good"])]).await;
    s.fail("broke", &[OUT_OF_CREDIT; 4]);
    for _ in 0..4 {
        assert_eq!(chat(&gw).await, (200, "good".into()));
    }
    // Tried once, then passed over: not retried every few seconds like a
    // rate limit.
    assert!(
        s.seen().iter().filter(|k| *k == "broke").count() <= 1,
        "{:?}",
        s.seen()
    );
    // Cooled down for long (30 minutes), as for a refused key, not the
    // few seconds of a rate limit. Expiring every cooldown brings it back
    // for one probe, which finds it still broke.
    st.expire_cooldowns_for_test();
    assert_eq!(chat(&gw).await.0, 200);
}

#[tokio::test]
async fn when_everything_fails_the_last_upstream_answer_is_forwarded() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let gw = gateway(vec![upstream("a", up, 0, &["only"])]).await;
    s.fail("only", &[429, 429]);
    let (status, msg) = chat(&gw).await;
    assert_eq!(status, 429);
    assert_eq!(msg, "only says 429");
    // The single key is cooling (Retry-After: 120), but it is all there
    // is: the next request still tries it rather than failing outright.
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 429);
    assert_eq!(s.seen(), ["only", "only"]);
    // Once the upstream recovers, so does the gateway.
    assert_eq!(chat(&gw).await, (200, "only".into()));
}

#[tokio::test]
async fn connect_errors_fail_over_and_never_leak_the_address() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let dead = common::dead_address();
    let gw = gateway(vec![
        upstream("dead", dead, 9, &["d1"]),
        upstream("alive", up, 1, &["a1"]),
    ])
    .await;
    assert_eq!(chat(&gw).await, (200, "a1".into()));

    let gw = gateway(vec![upstream("dead", dead, 0, &["d1"])]).await;
    let (status, msg) = chat(&gw).await;
    assert_eq!(status, 502);
    assert_eq!(msg, "could not connect to the upstream");
}

#[tokio::test]
async fn attempts_are_bounded() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let keys: Vec<String> = (0..10).map(|i| format!("k{i}")).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut upstreams = Vec::new();
    for (i, k) in refs.iter().enumerate() {
        upstreams.push(upstream(&format!("c{i}"), up, 0, &[k]));
        s.fail(k, &[502]);
    }
    let gw = gateway(upstreams).await;
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 502);
    assert_eq!(s.seen().len(), 4, "at most 4 tries: {:?}", s.seen());
}

/// Accepts connections and reads requests but never answers.
async fn silent() -> SocketAddr {
    let app = Router::new().fallback(post(|| async {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        ""
    }));
    common::serve(app).await
}

#[tokio::test]
async fn a_silent_upstream_times_out_and_fails_over() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let mut hung = upstream("hung", silent().await, 9, &["h1"]);
    hung[0]
        .0
        .settings
        .insert("first_byte_timeout_secs".into(), json!(1));
    let gw = gateway(vec![hung, upstream("alive", up, 1, &["a1"])]).await;
    let started = std::time::Instant::now();
    assert_eq!(chat(&gw).await, (200, "a1".into()));
    let took = started.elapsed();
    assert!(
        took >= std::time::Duration::from_secs(1) && took < std::time::Duration::from_secs(5),
        "{took:?}"
    );

    // Alone, the silent upstream times out with 504 and a generic message.
    let mut hung = upstream("hung", silent().await, 0, &["h1"]);
    hung[0]
        .0
        .settings
        .insert("first_byte_timeout_secs".into(), json!(1));
    let gw = gateway(vec![hung]).await;
    assert_eq!(
        chat(&gw).await,
        (504, "the upstream did not respond in time".into())
    );
}

/// Streams one event, then breaks the connection mid-response.
async fn breaks_mid_stream() -> (SocketAddr, Arc<Mutex<u32>>) {
    let calls = Arc::new(Mutex::new(0));
    let c = calls.clone();
    let app = Router::new().fallback(post(move || {
        let c = c.clone();
        async move {
            *c.lock().unwrap() += 1;
            // The first event goes out, then the stream dies a moment
            // later: the client has already been answered.
            let first = futures::stream::once(async {
                Ok::<_, std::io::Error>(axum::body::Bytes::from(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n",
                ))
            });
            let die = futures::stream::once(async {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Err(std::io::Error::other("upstream died"))
            });
            let events = futures::StreamExt::chain(first, die);
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from_stream(events))
                .unwrap()
        }
    }));
    let addr = common::serve(app).await;
    (addr, calls)
}

/// Answers `200 text/event-stream`, then fails before any content: an
/// error event, or a role-only chunk and a broken connection.
async fn fails_before_content(error_event: bool) -> (SocketAddr, Arc<Mutex<u32>>) {
    let calls = Arc::new(Mutex::new(0));
    let c = calls.clone();
    let app = Router::new().fallback(post(move || {
        let c = c.clone();
        async move {
            *c.lock().unwrap() += 1;
            let first: &'static str = if error_event {
                "data: {\"error\":{\"message\":\"upstream overloaded\"}}\n\n"
            } else {
                "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n"
            };
            let first = futures::stream::once(async move {
                Ok::<_, std::io::Error>(axum::body::Bytes::from_static(first.as_bytes()))
            });
            // Dies a moment after the first chunk, once the headers are out.
            let die = futures::stream::once(async {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                Err::<axum::body::Bytes, _>(std::io::Error::other("upstream died"))
            });
            let events: std::pin::Pin<Box<dyn futures::Stream<Item = _> + Send>> = if error_event {
                Box::pin(first)
            } else {
                Box::pin(futures::StreamExt::chain(first, die))
            };
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from_stream(events))
                .unwrap()
        }
    }));
    let addr = common::serve(app).await;
    (addr, calls)
}

/// Streams a chat request and returns its status and whole body.
async fn stream_chat(gw: &str) -> (u16, String) {
    let mut r = reqwest::Client::new()
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", fresh_session())
        .json(
            &json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let mut got = String::new();
    while let Ok(Some(chunk)) = r.chunk().await {
        got.push_str(&String::from_utf8_lossy(&chunk));
    }
    (status, got)
}

#[tokio::test]
async fn a_stream_that_fails_before_content_fails_over() {
    for error_event in [true, false] {
        let s = Script::default();
        let good = mock(s.clone()).await;
        let (flaky, calls) = fails_before_content(error_event).await;
        let gw = gateway(vec![
            upstream("flaky", flaky, 9, &["f1"]),
            upstream("good", good, 1, &["g1"]),
        ])
        .await;
        let (status, body) = stream_chat(&gw).await;
        assert_eq!(
            status,
            200,
            "error_event={error_event} {body} seen={:?}",
            s.seen()
        );
        // The good upstream answered; nothing of the failed one leaked.
        assert!(
            !body.contains("overloaded") && !body.contains("assistant\"}}]}"),
            "{body}"
        );
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(s.seen(), ["g1"], "error_event={error_event}");
    }
}

#[tokio::test]
async fn grouped_logs_record_actual_route_and_filter_by_the_historical_group() {
    let primary = Script::default();
    primary.fail("p", &[429]);
    let (gw, state) = gateway_state(vec![
        upstream("primary", mock(primary).await, 9, &["p"]),
        upstream("backup", mock(Script::default()).await, 1, &["b"]),
    ])
    .await;
    state.start_request_log();
    assert_eq!(chat(&gw).await, (200, "b".into()));

    let client = reqwest::Client::new();
    let groups: Value = client
        .get(format!("{gw}/api/admin/groups"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let group = groups[0]["id"].as_i64().unwrap();
    // The request is still discoverable after removing its two channels.
    client
        .patch(format!("{gw}/api/admin/groups/{group}"))
        .bearer_auth(ADMIN)
        .json(&json!({ "upstreams": [] }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut found = None;
    for _ in 0..30 {
        let rows: Vec<Value> = client
            .get(format!("{gw}/api/admin/logs?group={group}"))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(row) = rows.into_iter().next() {
            found = Some(row);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let log = found.expect("the completed request should be logged for its original group");
    assert_eq!(log["upstream_name"], "backup");
    let steps = log["route"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["upstream_name"], "primary");
    assert_eq!(steps[0]["reason"], "retry_status");
    assert_eq!(steps[0]["status"], 429);
    assert_eq!(steps[1]["upstream_name"], "backup");
    assert_eq!(steps[1]["reason"], "response");
    assert_eq!(steps[1]["status"], 200);

    let other: Vec<Value> = client
        .get(format!("{gw}/api/admin/logs?group={group}1"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(other.is_empty(), "{other:?}");
}

#[tokio::test]
async fn the_last_upstreams_failing_stream_is_forwarded_as_it_was() {
    let (flaky, calls) = fails_before_content(true).await;
    let gw = gateway(vec![upstream("flaky", flaky, 9, &["f1"])]).await;
    let (status, body) = stream_chat(&gw).await;
    // Nowhere else to go: the client gets the upstream's own error event.
    assert_eq!(status, 200);
    assert!(body.contains("upstream overloaded"), "{body}");
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_stream_that_started_is_never_retried() {
    let s = Script::default();
    let good = mock(s.clone()).await;
    let (flaky, calls) = breaks_mid_stream().await;
    let gw = gateway(vec![
        upstream("flaky", flaky, 9, &["f1"]),
        upstream("good", good, 1, &["g1"]),
    ])
    .await;
    let r = reqwest::Client::new()
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", fresh_session())
        .json(
            &json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // The client gets what was streamed, then the connection ends early.
    let mut got = String::new();
    let mut r = r;
    while let Ok(Some(chunk)) = r.chunk().await {
        got.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(got.contains("partial"), "{got}");
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(s.seen().is_empty(), "no second upstream got the request");
}

#[tokio::test]
async fn cooling_keys_do_not_use_up_the_attempt_budget() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    // One upstream with five keys that all fail once, then a backup.
    let bad: Vec<String> = (0..5).map(|i| format!("bad{i}")).collect();
    let refs: Vec<&str> = bad.iter().map(String::as_str).collect();
    for k in &refs {
        s.fail(k, &[503]);
    }
    let gw = gateway(vec![
        upstream("busy", up, 9, &refs),
        upstream("backup", up, 1, &["ok"]),
    ])
    .await;
    // First request: tries 4 bad keys (the cap), cools them, and fails.
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 503);
    // Second request: the plan puts the cooling keys last, so it tries the
    // one bad key still healthy and then the backup upstream.
    let seen_before = s.seen().len();
    let (status, who) = chat(&gw).await;
    assert_eq!((status, who.as_str()), (200, "ok"), "{:?}", s.seen());
    assert!(s.seen().len() - seen_before <= 2, "{:?}", s.seen());
}

#[tokio::test]
async fn skipped_keys_cost_no_backoff() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let keys = ["a", "b", "c", "d"];
    for k in &keys[..3] {
        s.fail(k, &[503]);
    }
    let gw = gateway(vec![upstream("c", up, 0, &keys)]).await;
    // Cool a, b and c down.
    for _ in 0..3 {
        chat(&gw).await;
    }
    // Now only d is healthy: the plan puts it first, so no backoff is
    // spent on the cooling keys.
    let started = std::time::Instant::now();
    assert_eq!(chat(&gw).await, (200, "d".into()));
    assert!(
        started.elapsed() < std::time::Duration::from_millis(200),
        "{:?}",
        started.elapsed()
    );
}

/// Streams forever, one event a second, so a request holds its upstream.
async fn endless_stream() -> SocketAddr {
    let app = Router::new().fallback(post(|| async {
        let ticks = futures::stream::unfold((), |()| async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            Some((
                Ok::<_, std::io::Error>(axum::body::Bytes::from(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\n",
                )),
                (),
            ))
        });
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from_stream(ticks))
            .unwrap()
    }));
    common::serve(app).await
}

#[tokio::test]
async fn concurrency_limit_holds_for_the_whole_stream() {
    let s = Script::default();
    let backup = mock(s.clone()).await;
    let mut limited = upstream("limited", endless_stream().await, 9, &["l1"]);
    limited[0]
        .0
        .settings
        .insert("max_concurrency".into(), json!(1));
    let gw = gateway(vec![limited, upstream("backup", backup, 1, &["b1"])]).await;

    let c = reqwest::Client::new();
    let open = c
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", fresh_session())
        .json(
            &json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), 200, "first request holds the only slot");

    // While it streams, the limited upstream is full: the next request goes
    // to the backup instead of queuing.
    assert_eq!(chat(&gw).await, (200, "b1".into()));

    // Closing the stream frees the slot.
    drop(open);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let r = c
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", fresh_session())
        .json(
            &json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(s.seen(), ["b1"], "backup used only while full");
}

#[tokio::test]
async fn a_full_upstream_with_no_alternative_answers_busy() {
    let mut limited = upstream("limited", endless_stream().await, 0, &["l1"]);
    limited[0]
        .0
        .settings
        .insert("max_concurrency".into(), json!(1));
    let gw = gateway(vec![limited]).await;
    let c = reqwest::Client::new();
    let _open = c
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .header("x-session-id", fresh_session())
        .json(
            &json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(
        chat(&gw).await,
        (
            503,
            "all upstreams for this model are busy; retry shortly".into()
        )
    );
}

#[tokio::test]
async fn a_failing_upstream_trips_its_breaker_but_stays_reachable() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    // Many keys, so key cooldowns alone do not take the upstream out.
    let keys: Vec<String> = (0..8).map(|i| format!("f{i}")).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    for k in &refs {
        s.fail(k, &[500, 500, 500]);
    }
    let gw = gateway(vec![
        upstream("flaky", up, 9, &refs),
        upstream("steady", up, 1, &["s1"]),
    ])
    .await;
    // Enough failures on `flaky` to trip it.
    for _ in 0..3 {
        chat(&gw).await;
    }
    let flaky_before = s.seen().iter().filter(|k| k.starts_with('f')).count();
    // Tripped: traffic goes to `steady` first now, though `flaky` still
    // has healthy keys and a higher priority.
    for _ in 0..3 {
        assert_eq!(chat(&gw).await, (200, "s1".into()));
    }
    let flaky_after = s.seen().iter().filter(|k| k.starts_with('f')).count();
    assert_eq!(flaky_before, flaky_after, "{:?}", s.seen());
}

#[tokio::test]
async fn the_only_upstream_is_tried_even_when_tripped() {
    let s = Script::default();
    let up = mock(s.clone()).await;
    let keys: Vec<String> = (0..8).map(|i| format!("k{i}")).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    for k in &refs {
        s.fail(k, &[500]);
    }
    let gw = gateway(vec![upstream("only", up, 0, &refs)]).await;
    for _ in 0..2 {
        chat(&gw).await;
    }
    // Keys failed once each and the upstream has recovered: the tripped
    // upstream is still used because nothing else serves the model.
    let (status, _) = chat(&gw).await;
    assert_eq!(status, 200, "{:?}", s.seen());
}

/// Upstream that refuses chat with 401 "no credit" while `revoked`, and
/// answers otherwise; counts the requests.
async fn account(revoked: Arc<Mutex<bool>>, asked: Arc<Mutex<u32>>) -> SocketAddr {
    let app = Router::new().fallback(post(move || {
        let (revoked, asked) = (revoked.clone(), asked.clone());
        async move {
            *asked.lock().unwrap() += 1;
            if *revoked.lock().unwrap() {
                (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": {"message": "no credit"}})),
                )
                    .into_response()
            } else {
                axum::Json(common::chat_reply("m", "back")).into_response()
            }
        }
    }));
    common::serve(app).await
}

#[tokio::test]
async fn a_probe_brings_back_a_key_once_its_account_recovers() {
    let revoked = Arc::new(Mutex::new(true));
    let asked = Arc::new(Mutex::new(0));
    let up = account(revoked.clone(), asked.clone()).await;
    let (gw, state) = gateway_state(vec![upstream("acct", up, 0, &["k"])]).await;

    // The account has no credit: the key is rejected and set aside.
    assert_eq!(chat(&gw).await.0, 401);
    assert_eq!(
        state.probe_cooled_keys().await,
        0,
        "still cooling: no probe yet"
    );

    // Cooldown over while still revoked: the probe, a real request for the
    // upstream's model, fails and the key keeps cooling.
    state.expire_cooldowns_for_test();
    assert_eq!(state.probe_cooled_keys().await, 1);
    assert_eq!(*asked.lock().unwrap(), 2);
    assert_eq!(state.probe_cooled_keys().await, 0, "cooling again");

    // Credit topped up: the next probe succeeds and the key is healthy, so
    // a single request is enough (no failed attempt first).
    *revoked.lock().unwrap() = false;
    state.expire_cooldowns_for_test();
    assert_eq!(state.probe_cooled_keys().await, 1);
    assert_eq!(chat(&gw).await, (200, "back".into()));
    assert_eq!(*asked.lock().unwrap(), 4, "one probe, one request");
    assert_eq!(
        state.probe_cooled_keys().await,
        0,
        "healthy keys are not probed"
    );
}
