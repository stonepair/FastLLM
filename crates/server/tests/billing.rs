//! Billing end to end: users with balances, priced models, charging after
//! each request, and refusing requests that cannot be paid for.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::{NewUpstream, Store};
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

/// Upstream reporting 1M input and 100k output tokens for `metered`, and
/// no usage at all for `silent`.
async fn mock() -> SocketAddr {
    let app = Router::new().fallback(post(|body: axum::body::Bytes| async move {
        let req: Value = serde_json::from_slice(&body).unwrap();
        let mut resp = common::chat_reply(req["model"].clone(), "12345678");
        if req["model"] != "silent" {
            resp["usage"] = json!({"prompt_tokens": 1_000_000, "completion_tokens": 100_000});
        }
        // Out of priority capacity: served at default, as OpenAI does.
        if req["service_tier"] == "priority" {
            resp["service_tier"] = json!("default");
        }
        if req["service_tier"] == "flex" {
            resp["service_tier"] = json!("flex");
        }
        // Held open, so concurrent requests overlap; uses its whole
        // max_tokens, as a long answer would.
        if req["model"] == "slow" {
            resp["usage"] = json!({"prompt_tokens": 10, "completion_tokens": req["max_tokens"]});
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        axum::Json(resp)
    }));
    common::serve(app).await
}

/// Streams that end without full usage: `stream-silent` (OpenAI Chat)
/// reports none, 100 chunks of "word " each; `claude-cut` (Anthropic)
/// sends `message_start` with its input, 4000 bytes of text, and then
/// breaks off before the `message_delta` that would carry its output.
async fn stream_upstream() -> SocketAddr {
    use axum::body::{Body, Bytes};
    use futures::StreamExt;
    let app = Router::new().fallback(post(|body: Bytes| async move {
        let req: Value = serde_json::from_slice(&body).unwrap();
        let events: Vec<Result<Bytes, std::io::Error>> = if req["model"] == "claude-cut" {
            let mut e = vec![
                Ok(Bytes::from(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-cut\",\"content\":[],\"usage\":{\"input_tokens\":1000,\"output_tokens\":1}}}\n\n",
                )),
                Ok(Bytes::from(
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                )),
            ];
            for _ in 0..40 {
                e.push(Ok(Bytes::from(format!(
                    "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{}\"}}}}\n\n",
                    "x".repeat(100)
                ))));
            }
            e
        } else {
            let mut e: Vec<_> = (0..100)
                .map(|_| {
                    Ok(Bytes::from(
                        "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"stream-silent\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"word \"},\"finish_reason\":null}]}\n\n",
                    ))
                })
                .collect();
            e.push(Ok(Bytes::from(
                "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"stream-silent\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            )));
            e
        };
        let cut = req["model"] == "claude-cut";
        // Dies a moment after the last chunk, so the chunks reach the
        // gateway first.
        let die = futures::stream::once(async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Err(std::io::Error::other("upstream died"))
        })
        .filter(move |_| futures::future::ready(cut));
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(
                futures::stream::iter(events).chain(die),
            ))
            .unwrap()
    }));
    common::serve(app).await
}

struct Gw {
    base: String,
    state: Arc<AppState>,
    c: reqwest::Client,
}

impl Gw {
    async fn admin(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let mut r = self
            .c
            .request(method, format!("{}/api/admin{path}", self.base))
            .bearer_auth(ADMIN);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let r = r.send().await.unwrap();
        let status = r.status().as_u16();
        let mut v: Value = r.json().await.unwrap_or(Value::Null);
        if let Value::Object(m) = &mut v {
            m.insert("_status".into(), json!(status));
        }
        v
    }

    async fn chat(&self, api_key: &str, model: &str) -> (u16, Value) {
        let r = self
            .c
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(api_key)
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap())
    }

    async fn user(&self, id: i64) -> Value {
        let list: Value = self
            .c
            .get(format!("{}/api/admin/users", self.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        list.as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == id)
            .unwrap()
            .clone()
    }
}

async fn gateway() -> Gw {
    let settings = Settings::from_lookup(|_| None).unwrap();
    start_gateway(billing_store().await, settings).await
}

async fn billing_store() -> Store {
    let store = common::memory_store().await;
    let catalog = fastllm_core::catalog::Document::from_litellm(
        r#"{"gpt-4o-mini":{"mode":"chat","input_cost_per_token":0.00000015,"output_cost_per_token":0.0000006,"release_date":"2024-07-18"}}"#,
        "2026-12-21".into(),
    )
    .unwrap();
    store
        .pricing()
        .change_catalog(0, Some((&catalog, None)))
        .await
        .unwrap();
    store
        .upsert(&NewUpstream {
            name: "chat".into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: format!("http://{}", mock().await),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: [
                "metered",
                "silent",
                "unpriced",
                "slow",
                "gpt-4o-mini",
                "free",
            ]
            .iter()
            .map(|m| ((*m).to_owned(), None))
            .collect(),
            key: Some("k".into()),
        })
        .await
        .unwrap();
    let streams = format!("http://{}", stream_upstream().await);
    for (name, protocol, model) in [
        ("openai-streams", Protocol::OpenAiChat, "stream-silent"),
        ("claude-streams", Protocol::Anthropic, "claude-cut"),
    ] {
        store
            .upsert(&NewUpstream {
                name: name.into(),
                protocol,
                provider: Provider::Generic,
                base_url: streams.clone(),
                proxy: None,
                enabled: true,
                settings: serde_json::Map::new(),
                remark: None,
                models: [(model.to_owned(), None)].into_iter().collect(),
                key: Some("k".into()),
            })
            .await
            .unwrap();
    }
    // A seed API key so the relay is not open.
    store
        .api_keys()
        .create_for_test("seed", None)
        .await
        .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    store
}

async fn start_gateway(store: Store, settings: Settings) -> Gw {
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    serve_gateway(state).await
}

async fn serve_gateway(state: Arc<AppState>) -> Gw {
    state.start_request_log();
    let addr = common::serve(fastllm_server::app(state.clone())).await;
    Gw {
        base: format!("http://{addr}"),
        state,
        c: reqwest::Client::new(),
    }
}

#[tokio::test]
async fn price_catalog_switch_keeps_requests_admitted_at_the_previous_rate() {
    use fastllm_core::catalog::Document;
    use reqwest::Method as M;
    use tokio::sync::Notify;

    for shared in [false, true] {
        let store = common::memory_store().await;
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let upstream = common::serve(Router::new().fallback(post({
            let (arrived, release) = (arrived.clone(), release.clone());
            move || {
                let (arrived, release, calls) = (arrived.clone(), release.clone(), calls.clone());
                async move {
                    if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                        arrived.notify_one();
                        release.notified().await;
                    }
                    let mut reply = common::chat_reply(json!("catalog-model"), "hello");
                    reply["usage"] = json!({"prompt_tokens": 1_000_000, "completion_tokens": 1});
                    axum::Json(reply)
                }
            }
        })))
        .await;
        store
            .upsert(&NewUpstream {
                name: "catalog".into(),
                protocol: Protocol::OpenAiChat,
                provider: Provider::Generic,
                base_url: format!("http://{upstream}"),
                proxy: None,
                enabled: true,
                settings: serde_json::Map::new(),
                remark: None,
                models: vec![("catalog-model".into(), None)],
                key: Some("k".into()),
            })
            .await
            .unwrap();
        store
            .api_keys()
            .create_for_test("seed", None)
            .await
            .unwrap();
        common::owner_with_token(&store, "owner", ADMIN).await;

        let document = |input| {
            let rates = json!({
                "catalog-model": {
                    "mode": "chat",
                    "input_cost_per_token": input,
                    "output_cost_per_token": 0
                }
            });
            Document::from_litellm(&rates.to_string(), "2026-12-21".into()).unwrap()
        };
        let (first, second) = (document(0.000_001), document(0.000_002));
        let pricing = store.pricing();
        // The test key helper seeds uncovered models with a custom zero price.
        pricing.delete_price("catalog-model").await.unwrap();
        assert!(
            pricing
                .change_catalog(0, Some((&first, Some("\"first\""))))
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            pricing
                .change_catalog(0, Some((&second, None)))
                .await
                .unwrap()
                .is_none()
        );

        let settings = Settings::from_lookup(|_| None).unwrap();
        let logs = if shared {
            let source = store.request_logs();
            let target = common::memory_store().await.request_logs();
            source.activate_weekly_segments().await.unwrap();
            target.activate_weekly_segments().await.unwrap();
            source.cut_over_history_to(&target).await.unwrap();
            Some(target)
        } else {
            None
        };
        let gw = serve_gateway(Arc::new(
            AppState::new_with_log_store(store.clone(), settings.clone(), logs.clone())
                .await
                .unwrap(),
        ))
        .await;
        let (uid, key, _) = customer(&gw, "catalog-user", 10_000_000, None).await;
        let replica = serve_gateway(Arc::new(
            AppState::new_with_log_store(store.clone(), settings, logs)
                .await
                .unwrap(),
        ))
        .await;

        let request = async {
            assert_eq!(gw.chat(&key, "catalog-model").await.0, 200);
        };
        let switch = async {
            arrived.notified().await;
            assert!(
                pricing
                    .change_catalog(1, Some((&second, None)))
                    .await
                    .unwrap()
                    .is_some()
            );
            if !shared {
                gw.state.reload().await.unwrap();
                replica.state.reload().await.unwrap();
            }
            assert_eq!(replica.chat(&key, "catalog-model").await.0, 200);
            replica.state.settle_billing().await.unwrap();
            release.notify_one();
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(request, switch);
        })
        .await
        .unwrap();
        gw.state.settle_billing().await.unwrap();
        assert_eq!(gw.user(uid).await["balance"], 7_000_000, "shared={shared}");

        let current = gw.admin(M::GET, "/price-catalog", None).await;
        assert_eq!(current["active"]["version"], second.version);
        assert_eq!(current["previous"]["version"], first.version);
        let endpoint = format!("{}/api/admin/price-catalog/rollback", gw.base);
        assert_eq!(
            gw.c.post(&endpoint)
                .bearer_auth(ADMIN)
                .json(&json!({"generation": 1}))
                .send()
                .await
                .unwrap()
                .status(),
            409
        );
        assert_eq!(
            gw.c.post(&endpoint)
                .bearer_auth(ADMIN)
                .json(&json!({"generation": 2}))
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(gw.chat(&key, "catalog-model").await.0, 200);
        gw.state.settle_billing().await.unwrap();
        assert_eq!(gw.user(uid).await["balance"], 6_000_000);
        let custom = gw
            .admin(
                M::PUT,
                "/prices",
                Some(json!({"model": "catalog-model", "input": 3_000_000, "output": 0})),
            )
            .await;
        assert_eq!(custom["_status"], 200);
        assert_eq!(gw.chat(&key, "catalog-model").await.0, 200);
        gw.state.settle_billing().await.unwrap();
        assert_eq!(gw.user(uid).await["balance"], 3_000_000);
    }
}

/// The group the seed API key made, holding every upstream: customers' api_keys
/// are limited to it unless a test rebinds them. Its ratio is 1x.
const EVERYONE: i64 = 1;
/// The seed API key's postpaid account, which may use `EVERYONE`.
const SEED_ACCOUNT: i64 = 2;

/// Creates a user with `balance` micro-USD and an API key owned by it.
async fn customer(gw: &Gw, name: &str, balance: i64, limit: Option<i64>) -> (i64, String, i64) {
    use reqwest::Method as M;
    let u = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": name, "balance": balance,
                        "owner": {"username": name, "password": "long enough"}})),
        )
        .await;
    assert_eq!(u["_status"], 201, "{u}");
    let uid = u["id"].as_i64().unwrap();
    allow(gw, uid, &[EVERYONE]).await;
    // The customer's own API key: the admin API makes them for the
    // admin's account only.
    let (id, secret) = gw
        .state
        .api_key_for_test(name, uid, &[EVERYONE], limit)
        .await
        .unwrap();
    (uid, secret, id)
}

/// Lets account `uid`'s API keys use `groups` (and only them).
async fn allow(gw: &Gw, uid: i64, groups: &[i64]) {
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/users/{uid}"),
            Some(json!({ "groups": groups })),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
}

async fn set_prices(gw: &Gw) {
    use reqwest::Method as M;
    // $2 per M input, $10 per M output.
    for model in ["metered", "silent"] {
        let r = gw
            .admin(
                M::PUT,
                "/prices",
                Some(json!({"model": model, "input": 2_000_000, "output": 10_000_000})),
            )
            .await;
        assert_eq!(r["_status"], 200, "{r}");
    }
}

#[tokio::test]
async fn retrieval_routes_are_isolated_and_bill_using_their_own_units() {
    let upstream = common::serve(
        Router::new()
            .route("/v1/embeddings", post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["model"], "vector-upstream");
                assert_eq!(body["input"], json!(["hello", "world"]));
                axum::Json(json!({
                    "model": "vector-upstream",
                    "data": [{"index": 0, "embedding": [0.2, 0.3]}, {"index": 1, "embedding": [0.4, 0.5]}],
                    "usage": {"prompt_tokens": 12, "total_tokens": 12}
                }))
            }))
            .route("/v2/rerank", post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["model"], "rank-upstream");
                assert_eq!(body["documents"], json!(["world", "hello"]));
                axum::Json(json!({
                    "results": [{"index": 1, "relevance_score": 0.98}],
                    "meta": {"billed_units": {"search_units": 2}}
                }))
            })),
    )
    .await;
    let store = common::memory_store().await;
    for (model, protocol, version, sent_as) in [
        (
            "vector",
            Protocol::OpenAiEmbeddings,
            "v1",
            "vector-upstream",
        ),
        ("rank", Protocol::Rerank, "v2", "rank-upstream"),
    ] {
        store
            .upsert(&NewUpstream {
                name: model.into(),
                protocol,
                provider: Provider::Generic,
                base_url: format!("http://{upstream}/{version}"),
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
    store
        .api_keys()
        .create_for_test("seed", None)
        .await
        .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let gw = start_gateway(store, Settings::from_lookup(|_| None).unwrap()).await;
    use reqwest::Method;
    for price in [
        json!({"model": "vector", "input": 1_000_000, "output": 9_000_000}),
        json!({"model": "rank", "input": 9_000_000, "output": 0, "per_request": 100}),
    ] {
        let r = gw.admin(Method::PUT, "/prices", Some(price)).await;
        assert_eq!(r["_status"], 200, "{r}");
    }
    let (uid, key, _) = customer(&gw, "retrieval", 10_000, None).await;
    let models: Value =
        gw.c.get(format!("{}/v1/models?protocol=openai_embeddings", gw.base))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(models["data"].as_array().unwrap().len(), 1);
    assert_eq!(models["data"][0]["id"], "vector");

    let response =
        gw.c.post(format!("{}/v1/embeddings", gw.base))
            .bearer_auth(&key)
            .json(&json!({"model": "vector", "input": ["hello", "world"]}))
            .send()
            .await
            .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["model"], "vector");
    assert_eq!(body["data"][1]["embedding"], json!([0.4, 0.5]));

    let response = gw.c.post(format!("{}/v1/rerank", gw.base)).bearer_auth(&key)
        .json(&json!({"model": "rank", "query": "hello", "documents": ["world", "hello"], "top_n": 1}))
        .send().await.unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["results"][0]["index"], 1);
    assert_eq!(body["meta"]["billed_units"]["search_units"], 2);

    assert_eq!(gw.chat(&key, "vector").await.0, 404);
    let response =
        gw.c.post(format!("{}/v1/rerank", gw.base))
            .bearer_auth(&key)
            .json(&json!({"model": "vector", "query": "hello", "documents": ["world"]}))
            .send()
            .await
            .unwrap();
    assert_eq!(response.status(), 404);

    gw.state.settle_billing().await.unwrap();
    assert_eq!(gw.user(uid).await["spent"], 112);
    gw.state.flush_request_log().await;
    let logs = gw.admin(Method::GET, "/logs", None).await;
    let rows = logs.as_array().unwrap();
    let embedding = rows
        .iter()
        .find(|r| r["protocol"] == "openai_embeddings" && r["status"] == 200)
        .unwrap();
    assert_eq!(embedding["input_tokens"], 12);
    assert_eq!(embedding["output_tokens"], 0);
    assert_eq!(embedding["cost"], 12);
    let rerank = rows
        .iter()
        .find(|r| r["protocol"] == "rerank" && r["status"] == 200)
        .unwrap();
    assert_eq!(rerank["cost"], 100);
}

#[tokio::test]
async fn requests_are_charged_and_refused_when_unpaid() {
    let gw = gateway().await;
    set_prices(&gw).await;
    // $5: enough for one $3 request, not two.
    let (uid, api_key, _) = customer(&gw, "alice", 5_000_000, None).await;

    // 1M input * $2 + 100k output * $10 = $2 + $1 = $3.
    let (status, _) = gw.chat(&api_key, "metered").await;
    assert_eq!(status, 200);
    let (status, _) = gw.chat(&api_key, "metered").await;
    assert_eq!(status, 200, "balance was still positive: $2 left");
    // Now -$1: refused before anything is sent upstream, even before the
    // charges are settled to the database.
    let (status, body) = gw.chat(&api_key, "metered").await;
    assert_eq!(status, 402);
    assert_eq!(body["error"]["type"], "insufficient_quota");
    assert_eq!(body["error"]["message"], "insufficient balance");

    gw.state.settle_billing().await.unwrap();
    let u = gw.user(uid).await;
    assert_eq!(
        (u["balance"].as_i64(), u["spent"].as_i64()),
        (Some(-1_000_000), Some(6_000_000))
    );

    // A top-up lets requests through again.
    gw.admin(
        reqwest::Method::PATCH,
        &format!("/users/{uid}"),
        Some(json!({"add_balance": 10_000_000})),
    )
    .await;
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);

    // The cost is in the request log.
    gw.state.flush_request_log().await;
    let logs: Value =
        gw.c.get(format!("{}/api/admin/logs", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    let served: Vec<&Value> = logs
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["status"] == 200)
        .collect();
    assert_eq!(served.len(), 3);
    assert!(
        served
            .iter()
            .all(|r| r["cost"] == 3_000_000 && r["user_id"] == uid)
    );
    let refused = logs
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["status"] == 402)
        .unwrap();
    assert_eq!(refused["outcome"], "gateway_error");
}

#[tokio::test]
async fn unpriced_models_are_refused_and_no_api_key_goes_unbilled() {
    let gw = gateway().await;
    set_prices(&gw).await;
    let (uid, api_key, tid) = customer(&gw, "bob", 5_000_000, None).await;
    let (status, body) = gw.chat(&api_key, "unpriced").await;
    assert_eq!(status, 402);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no price is set for model `unpriced`")
    );

    // An admin's API key is billed to their own account, and none is
    // moved off its account.
    let mine = gw
        .admin(
            reqwest::Method::POST,
            "/api-keys",
            Some(json!({"name": "mine", "groups": [EVERYONE]})),
        )
        .await;
    assert_eq!(mine["_status"], 201, "{mine}");
    let own = gw.user(mine["api_key"]["user_id"].as_i64().unwrap()).await;
    assert_eq!(own["admin"]["username"], "owner", "{own}");
    let moved = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"user_id": null})),
        )
        .await;
    assert_eq!(moved["_status"], 400, "{moved}");
    // Deleting the account deletes its API keys with it.
    gw.admin(reqwest::Method::DELETE, &format!("/users/{uid}"), None)
        .await;
    assert_eq!(gw.chat(&api_key, "metered").await.0, 401);
}

#[tokio::test]
async fn unpriced_models_use_the_installed_catalog_price_until_given_one() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (uid, api_key, _) = customer(&gw, "erin", 5_000_000, None).await;
    // The catalog price: $0.15/M input, $0.60/M output; 1M in + 100k out.
    assert_eq!(gw.chat(&api_key, "gpt-4o-mini").await.0, 200);
    gw.state.settle_billing().await.unwrap();
    assert_eq!(gw.user(uid).await["balance"], 5_000_000 - 150_000 - 60_000);

    let list = gw.admin(M::GET, "/prices", None).await;
    let row = |list: &Value| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|p| p["model"] == "gpt-4o-mini")
            .cloned()
            .unwrap()
    };
    let builtin = row(&list);
    assert_eq!(builtin["source"], "builtin");
    assert_eq!(builtin["input"], 150_000);

    // A price of one's own wins.
    let r = gw
        .admin(
            M::PUT,
            "/prices",
            Some(json!({"model": "gpt-4o-mini", "input": 1_000_000, "output": 0, "source": "builtin"})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    assert_eq!(
        row(&gw.admin(M::GET, "/prices", None).await)["source"],
        "override"
    );
    assert_eq!(gw.chat(&api_key, "gpt-4o-mini").await.0, 200);
    gw.state.settle_billing().await.unwrap();
    assert_eq!(
        gw.user(uid).await["balance"],
        5_000_000 - 210_000 - 1_000_000
    );

    // Deleting it restores the catalog price.
    gw.admin(M::DELETE, "/prices/gpt-4o-mini", None).await;
    assert_eq!(
        row(&gw.admin(M::GET, "/prices", None).await)["source"],
        "builtin"
    );

    let cat = gw.admin(M::GET, "/price-catalog", None).await;
    assert_eq!(cat["enabled"], true);
    assert_eq!(cat["models"], 1);
}

#[tokio::test]
async fn api_key_spend_limits_and_disabled_users() {
    let gw = gateway().await;
    set_prices(&gw).await;
    // Plenty of balance, but the API key may spend only $4.
    let (uid, api_key, tid) = customer(&gw, "carol", 100_000_000, Some(4_000_000)).await;
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    assert_eq!(
        gw.chat(&api_key, "metered").await.0,
        200,
        "$3 spent is under $4"
    );
    let (status, body) = gw.chat(&api_key, "metered").await;
    assert_eq!(status, 402);
    assert_eq!(
        body["error"]["message"],
        "this API key has reached its spending limit"
    );

    // Raising the limit lets it continue.
    gw.state.settle_billing().await.unwrap();
    gw.admin(
        reqwest::Method::PATCH,
        &format!("/api-keys/{tid}"),
        Some(json!({"spend_limit": 100_000_000})),
    )
    .await;
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);

    // Disabling the user stops all its API keys.
    gw.admin(
        reqwest::Method::PATCH,
        &format!("/users/{uid}"),
        Some(json!({"enabled": false})),
    )
    .await;
    let (status, body) = gw.chat(&api_key, "metered").await;
    assert_eq!(
        (status, body["error"]["message"].as_str()),
        (402, Some("this account is disabled"))
    );
}

#[tokio::test]
async fn group_price_ratio_scales_the_cost() {
    let gw = gateway().await;
    set_prices(&gw).await;
    use reqwest::Method as M;
    let ratio_path = "/upstreams/1/cost-ratio";
    assert_eq!(
        gw.admin(M::GET, ratio_path, None).await["cost_ratio_ppm"],
        1_000_000
    );
    assert_eq!(
        gw.admin(M::PUT, ratio_path, Some(json!({"cost_ratio_ppm": -1})))
            .await["_status"],
        400
    );
    assert_eq!(
        gw.admin(M::PUT, ratio_path, Some(json!({"cost_ratio_ppm": 600_000})))
            .await["cost_ratio_ppm"],
        600_000
    );
    let upstreams = gw.admin(M::GET, "/upstreams", None).await;
    let channel = upstreams.as_array().unwrap().iter().find(|u| u["id"] == 1);
    assert_eq!(channel.unwrap()["cost_ratio_ppm"], 600_000);
    let g = gw
        .admin(
            M::POST,
            "/groups",
            Some(json!({"name": "premium", "upstreams": [1]})),
        )
        .await;
    let gid = g["id"].as_i64().unwrap();
    gw.admin(
        M::PATCH,
        &format!("/groups/{gid}"),
        Some(json!({"price_ratio": 1_500_000})),
    )
    .await;
    // The ratio applies to API keys bound to the group.
    let (uid, api_key, tid) = customer(&gw, "dave", 100_000_000, None).await;
    allow(&gw, uid, &[EVERYONE, gid]).await;
    gw.admin(
        M::PATCH,
        &format!("/api-keys/{tid}"),
        Some(json!({"groups": [gid]})),
    )
    .await;
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    gw.state.settle_billing().await.unwrap();
    // $3 at 1.5x.
    assert_eq!(gw.user(uid).await["spent"], 4_500_000);

    let log = last_log(&gw, "metered").await;
    assert_eq!(log["cost"], 4_500_000);
    assert_eq!(log["upstream_cost"], 1_800_000);
    assert_eq!(log["upstream_cost_ratio_ppm"], 600_000);
    assert_eq!(
        gw.admin(M::PUT, ratio_path, Some(json!({"cost_ratio_ppm": 0})))
            .await["cost_ratio_ppm"],
        0
    );
    assert_eq!(
        last_log(&gw, "metered").await["upstream_cost_ratio_ppm"],
        600_000
    );
    // Reading the first completed batch stopped the test's log writer.
    gw.state.start_request_log();
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    let log = last_log(&gw, "metered").await;
    assert_eq!(log["cost"], 4_500_000);
    assert_eq!(log["upstream_cost"], 0);
    assert_eq!(log["upstream_cost_ratio_ppm"], 0);

    let member = gw
        .admin(
            M::POST,
            "/members",
            Some(json!({
                "username": "ops", "password": "long enough", "role": "operator"
            })),
        )
        .await;
    assert_eq!(member["_status"], 201, "{member}");
    let ops = In {
        cookie: sign_in(&gw, "ops", "long enough").await,
        account: None,
    };
    let ratio = as_member(&gw, &ops, M::GET, ratio_path, None).await;
    assert_eq!(ratio["_status"], 403);
    let edit = as_member(
        &gw,
        &ops,
        M::PUT,
        ratio_path,
        Some(json!({"cost_ratio_ppm": 1})),
    )
    .await;
    assert_eq!(edit["_status"], 403);
    let upstreams = as_member(&gw, &ops, M::GET, "/upstreams", None).await;
    assert_eq!(upstreams["_status"], 200);
    assert!(upstreams["body"][0].get("cost_ratio_ppm").is_none());
    let logs = as_member(&gw, &ops, M::GET, "/logs?model=metered", None).await;
    assert_eq!(logs["_status"], 200);
    assert_eq!(logs["body"][0]["cost"], 4_500_000);
    assert!(logs["body"][0].get("upstream_cost").is_none());
    assert!(logs["body"][0].get("upstream_cost_ratio_ppm").is_none());
}

#[tokio::test]
async fn each_api_key_pays_its_own_groups_ratio() {
    let gw = gateway().await;
    set_prices(&gw).await;
    use reqwest::Method as M;
    // One upstream, in a free internal group and a 2x customer group.
    let group =
        |name: &str, ratio: i64| json!({"name": name, "upstreams": [1], "price_ratio": ratio});
    let free = gw
        .admin(M::POST, "/groups", Some(group("internal", 0)))
        .await["id"]
        .clone();
    let dear = gw
        .admin(M::POST, "/groups", Some(group("enterprise", 2_000_000)))
        .await["id"]
        .clone();

    let (staff, staff_api_key, staff_tid) = customer(&gw, "staff", 100_000_000, None).await;
    let (client, client_api_key, client_tid) = customer(&gw, "client", 100_000_000, None).await;
    let (both, both_api_key, both_tid) = customer(&gw, "both", 100_000_000, None).await;
    let (open, open_api_key, _) = customer(&gw, "open", 100_000_000, None).await;
    let (free_id, dear_id) = (free.as_i64().unwrap(), dear.as_i64().unwrap());
    for uid in [staff, client, both] {
        allow(&gw, uid, &[EVERYONE, free_id, dear_id]).await;
    }
    for (id, groups) in [
        (staff_tid, json!([free])),
        (client_tid, json!([dear])),
        (both_tid, json!([free, dear])),
    ] {
        gw.admin(
            M::PATCH,
            &format!("/api-keys/{id}"),
            Some(json!({"groups": groups})),
        )
        .await;
    }

    for api_key in [
        &staff_api_key,
        &client_api_key,
        &both_api_key,
        &open_api_key,
    ] {
        assert_eq!(gw.chat(api_key, "metered").await.0, 200);
    }
    gw.state.settle_billing().await.unwrap();
    // $3 at base price.
    assert_eq!(gw.user(staff).await["spent"], 0, "internal is free");
    assert_eq!(
        gw.user(client).await["spent"],
        6_000_000,
        "enterprise pays 2x"
    );
    assert_eq!(
        gw.user(both).await["spent"],
        0,
        "in both: the cheaper group"
    );
    assert_eq!(
        gw.user(open).await["spent"],
        3_000_000,
        "no groups: base price"
    );
}

#[tokio::test]
async fn a_private_group_charges_each_account_its_own_ratio() {
    let gw = gateway().await;
    set_prices(&gw).await;
    use reqwest::Method as M;
    let (acme, acme_key, acme_tid) = customer(&gw, "acme", 100_000_000, None).await;
    let (lab, lab_key, lab_tid) = customer(&gw, "lab", 100_000_000, None).await;
    // 2x for everyone, but acme pays 0.5x and lab the group's.
    let g = gw
        .admin(
            M::POST,
            "/groups",
            Some(json!({
                "name": "vip", "upstreams": [1], "price_ratio": 2_000_000,
                "accounts": [{"id": acme, "price_ratio": 500_000}, lab],
            })),
        )
        .await;
    assert_eq!(
        g["accounts"],
        json!([
            {"id": acme, "price_ratio": 500_000},
            {"id": lab, "price_ratio": null},
        ])
    );
    let gid = g["id"].as_i64().unwrap();
    for tid in [acme_tid, lab_tid] {
        let r = gw
            .admin(
                M::PATCH,
                &format!("/api-keys/{tid}"),
                Some(json!({"groups": [gid]})),
            )
            .await;
        assert_eq!(r["groups"], json!([gid]), "{r}");
    }
    for key in [&acme_key, &lab_key] {
        assert_eq!(gw.chat(key, "metered").await.0, 200);
    }
    gw.state.settle_billing().await.unwrap();
    // $3 at 0.5x and at 2x.
    assert_eq!(gw.user(acme).await["spent"], 1_500_000);
    assert_eq!(gw.user(lab).await["spent"], 6_000_000);

    // Editing the account's groups keeps the ratio of a group it keeps.
    gw.admin(
        M::PATCH,
        &format!("/users/{acme}"),
        Some(json!({"groups": [EVERYONE, gid]})),
    )
    .await;
    let g = gw.admin(M::GET, "/groups", None).await;
    let vip = g
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == gid)
        .unwrap();
    assert_eq!(
        vip["accounts"][0],
        json!({"id": acme, "price_ratio": 500_000})
    );
}

#[tokio::test]
async fn the_portal_prices_groups_before_an_api_key_is_made() {
    let gw = gateway().await;
    set_prices(&gw).await;
    use reqwest::Method as M;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    let dear = gw
        .admin(
            M::POST,
            "/groups",
            Some(json!({"name": "dear", "upstreams": [1], "price_ratio": 3_000_000})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    // The account's group: base price, and only prices, no upstreams.
    let r = as_member(
        &gw,
        &olga,
        M::GET,
        &format!("/portal/reach?groups={EVERYONE}"),
        None,
    )
    .await;
    let rows = r["body"].as_array().unwrap();
    let metered = rows.iter().find(|x| x["model"] == "metered").unwrap();
    assert_eq!(
        metered,
        &json!({"model": "metered", "ratio": 1_000_000, "ratio_max": 1_000_000,
                "input": 2_000_000, "output": 10_000_000})
    );
    // A private group the account is not assigned is refused.
    let r = as_member(
        &gw,
        &olga,
        M::GET,
        &format!("/portal/reach?groups={dear}"),
        None,
    )
    .await;
    assert_eq!(r["_status"], 400, "{r}");
    // Once assigned, the dearer group is what the key would pay where it
    // is the one serving.
    allow(&gw, acme, &[EVERYONE, dear]).await;
    let r = as_member(
        &gw,
        &olga,
        M::GET,
        &format!("/portal/reach?groups={dear}"),
        None,
    )
    .await;
    let metered = r["body"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["model"] == "metered")
        .unwrap();
    assert_eq!(metered["ratio"], 3_000_000);
    assert_eq!(metered["input"], 6_000_000);
}

#[tokio::test]
async fn missing_usage_is_estimated_and_flagged() {
    let gw = gateway().await;
    set_prices(&gw).await;
    let (uid, api_key, _) = customer(&gw, "erin", 100_000_000, None).await;
    assert_eq!(gw.chat(&api_key, "silent").await.0, 200);
    gw.state.settle_billing().await.unwrap();
    let spent = gw.user(uid).await["spent"].as_i64().unwrap();
    assert!(spent > 0, "estimated usage is charged, not given away");

    gw.state.flush_request_log().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let logs: Value =
        gw.c.get(format!("{}/api/admin/logs?model=silent", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    let row = &logs[0];
    assert_eq!(row["usage_estimated"], true);
    assert!(row["input_tokens"].as_u64().unwrap() > 0);
    assert_eq!(row["cost"].as_i64(), Some(spent));
}

/// The newest request log row for `model`.
async fn last_log(gw: &Gw, model: &str) -> Value {
    gw.state.flush_request_log().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let logs: Value =
        gw.c.get(format!("{}/api/admin/logs?model={model}", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    logs[0].clone()
}

async fn price(gw: &Gw, model: &str) {
    let r = gw
        .admin(
            reqwest::Method::PUT,
            "/prices",
            Some(json!({"model": model, "input": 2_000_000, "output": 10_000_000})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
}

#[tokio::test]
async fn a_stream_without_usage_is_estimated_from_its_text_not_its_bytes() {
    let gw = gateway().await;
    price(&gw, "stream-silent").await;
    let (_, api_key, _) = customer(&gw, "gina", 100_000_000, None).await;
    let r =
        gw.c.post(format!("{}/v1/chat/completions", gw.base))
            .bearer_auth(&api_key)
            .json(&json!({"model": "stream-silent", "stream": true,
                      "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    // 100 chunks of 160-odd bytes; 500 bytes of text in them.
    assert!(body.len() > 15_000, "{}", body.len());
    let row = last_log(&gw, "stream-silent").await;
    assert_eq!(row["usage_estimated"], true, "{row}");
    // 500 bytes of text at 4 a token. Counting the stream's bytes billed
    // some 4000.
    assert_eq!(row["output_tokens"], 125, "{row}");
}

#[tokio::test]
async fn a_cut_off_anthropic_stream_bills_the_output_it_sent() {
    let gw = gateway().await;
    price(&gw, "claude-cut").await;
    let (_, api_key, _) = customer(&gw, "hal", 100_000_000, None).await;
    let r =
        gw.c.post(format!("{}/v1/messages", gw.base))
            .header("x-api-key", &api_key)
            .header("anthropic-version", "2023-06-01")
            .json(
                &json!({"model": "claude-cut", "stream": true, "max_tokens": 4096,
                      "messages": [{"role": "user", "content": "hi"}]}),
            )
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 200);
    // The body breaks off; what arrived is the client's.
    let _ = r.text().await;
    let row = last_log(&gw, "claude-cut").await;
    // Input as message_start reported it; output from the 4000 bytes of
    // text relayed, not the 1 message_start claimed.
    assert_eq!(row["input_tokens"], 1000, "{row}");
    assert_eq!(row["output_tokens"], 1000, "{row}");
    assert_eq!(row["usage_estimated"], true);
    assert_eq!(row["outcome"], "upstream_error");
}

#[tokio::test]
async fn billing_changes_are_audited() {
    let gw = gateway().await;
    set_prices(&gw).await;
    let (uid, _, _) = customer(&gw, "frank", 1_000_000, None).await;
    gw.admin(
        reqwest::Method::PATCH,
        &format!("/users/{uid}"),
        Some(json!({"add_balance": 500})),
    )
    .await;
    let audit: Value =
        gw.c.get(format!("{}/api/admin/audit", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    let topup = audit
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "user.balance")
        .unwrap();
    assert_eq!(topup["before"]["balance"], 1_000_000);
    assert_eq!(topup["after"]["balance"], 1_000_500);
    assert!(
        audit
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "price.set")
    );
}

#[tokio::test]
async fn api_keys_can_be_rate_limited() {
    let gw = gateway().await;
    let (tid, api_key) = gw
        .state
        .api_key_for_test("busy", SEED_ACCOUNT, &[EVERYONE], None)
        .await
        .unwrap();
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"rpm_limit": 2})),
        )
        .await;
    assert_eq!(r["rpm_limit"], 2);
    assert_eq!(gw.chat(&api_key, "free").await.0, 200);
    assert_eq!(gw.chat(&api_key, "free").await.0, 200);
    let (status, body) = gw.chat(&api_key, "free").await;
    assert_eq!(status, 429);
    assert_eq!(body["error"]["type"], "rate_limit_error");
    // Removing the limit lifts it at once.
    gw.admin(
        reqwest::Method::PATCH,
        &format!("/api-keys/{tid}"),
        Some(json!({"rpm_limit": null})),
    )
    .await;
    assert_eq!(gw.chat(&api_key, "free").await.0, 200);
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"rpm_limit": 0})),
        )
        .await;
    assert_eq!(r["_status"], 400);
}

fn redis_settings() -> (Settings, String) {
    let prefix = format!("fastllm-billing-test-{}", uuid::Uuid::now_v7());
    redis_settings_with_prefix(&prefix)
}

fn redis_settings_with_prefix(prefix: &str) -> (Settings, String) {
    let url = std::env::var("FASTLLM_TEST_REDIS_URL").unwrap();
    let settings = Settings::from_lookup(|name| match name {
        "FASTLLM_REDIS_URL" => Some(url.clone()),
        "FASTLLM_REDIS_PREFIX" => Some(prefix.to_owned()),
        _ => None,
    })
    .unwrap();
    (settings, url)
}

async fn wait_for_redis_minute(url: &str) {
    let (seconds, _): (u64, u64) = redis::cmd("TIME")
        .query_async(
            &mut redis::Client::open(url)
                .unwrap()
                .get_multiplexed_async_connection()
                .await
                .unwrap(),
        )
        .await
        .unwrap();
    if seconds % 60 > 54 {
        tokio::time::sleep(Duration::from_secs(60 - seconds % 60)).await;
    }
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_replicas_apply_admin_policies_before_handling_requests() {
    let (settings, _) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    let enabled = a
        .admin(
            reqwest::Method::PATCH,
            "/settings",
            Some(json!({"signup": true, "log_retention_days": 7})),
        )
        .await;
    assert_eq!(enabled["_status"], 200);
    let b = start_gateway(store, settings).await;
    let disabled = a
        .admin(
            reqwest::Method::PATCH,
            "/settings",
            Some(json!({"signup": false, "log_retention_days": 0})),
        )
        .await;
    assert_eq!(disabled["_status"], 200);
    let signup =
        b.c.post(format!("{}/api/admin/signup", b.base))
            .json(&json!({"username": "late-signup", "password": "a sufficiently long password"}))
            .send()
            .await
            .unwrap();
    assert_eq!(signup.status(), 403);
    assert_eq!(
        b.admin(reqwest::Method::GET, "/info", None).await["log_retention_days"],
        0
    );
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_replicas_refresh_routes_on_notification_and_database_poll() {
    let prefix = format!("fastllm-route-test-{}", uuid::Uuid::now_v7());
    let (settings, url) = redis_settings_with_prefix(&prefix);
    let route_channel = format!("{prefix}:v1:routes:changed");
    let store = billing_store().await;
    let publisher = AppState::new(store.clone(), settings.clone())
        .await
        .unwrap();
    let replica = start_gateway(store.clone(), settings).await;
    let initial = replica.state.upstream_count();
    let mut redis = redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (_, subscribers): (String, u32) = redis::cmd("PUBSUB")
                .arg("NUMSUB")
                .arg(&route_channel)
                .query_async(&mut redis)
                .await
                .unwrap();
            if subscribers == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let target = fastllm_store::UpstreamRef::Name("chat".to_owned());
    store.set_enabled(&target, false).await.unwrap();
    publisher.reload().await.unwrap();
    let next_count = |expected| {
        let state = replica.state.clone();
        async move {
            while state.upstream_count() != expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(2), next_count(initial - 1))
        .await
        .unwrap();
    store.set_enabled(&target, true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(7), next_count(initial))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_rejects_duplicate_dispatch_and_persists_the_diagnostic() {
    let (settings, _) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    let (_, key) = a
        .state
        .api_key_for_test("idempotent", SEED_ACCOUNT, &[EVERYONE], None)
        .await
        .unwrap();
    let b = start_gateway(store.clone(), settings).await;
    let send = |gw: &Gw| {
        gw.c.post(format!("{}/v1/chat/completions", gw.base))
            .bearer_auth(&key)
            .header("idempotency-key", "same-client-operation")
            .header("x-request-id", "reused-request-id")
            .json(&json!({"model": "free", "messages":[{"role":"user","content":"hi"}]}))
            .send()
    };
    assert_eq!(send(&a).await.unwrap().status(), 200);
    assert_eq!(send(&b).await.unwrap().status(), 409);
    let rows = store
        .request_logs()
        .list(&fastllm_store::LogQuery {
            limit: 10,
            request_id: Some("reused-request-id".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.status).collect::<Vec<_>>(),
        [409, 200]
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if store
                .api_keys()
                .list()
                .await
                .unwrap()
                .iter()
                .any(|key| key.name == "idempotent" && key.last_used_at.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_request_preparation_failure_leaves_idempotency_key_available() {
    let (settings, _) = redis_settings();
    let store = billing_store().await;
    let upstream = store
        .upsert(&NewUpstream {
            name: "bad-request-url".into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: "http://[".into(),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: [("invalid-url".into(), None)].into_iter().collect(),
            key: Some("k".into()),
        })
        .await
        .unwrap();
    store
        .groups()
        .join(EVERYONE, upstream, fastllm_store::DEFAULT_PLACE)
        .await
        .unwrap();
    let gw = start_gateway(store, settings).await;
    price(&gw, "invalid-url").await;
    let (_, key) = gw
        .state
        .api_key_for_test("retry-preparation", SEED_ACCOUNT, &[EVERYONE], None)
        .await
        .unwrap();
    for _ in 0..2 {
        let response = gw
            .c
            .post(format!("{}/v1/chat/completions", gw.base))
            .bearer_auth(&key)
            .header("Idempotency-Key", "retry-preparation")
            .json(&json!({"model": "invalid-url", "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, 502, "{}", response.text().await.unwrap());
    }
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn api_key_rpm_is_shared_across_redis_gateways() {
    let (settings, url) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    let (id, key) = a
        .state
        .api_key_for_test("shared", SEED_ACCOUNT, &[EVERYONE], None)
        .await
        .unwrap();
    let b = start_gateway(store, settings).await;
    assert_eq!(b.chat(&key, "free").await.0, 200);
    let response = a
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{id}"),
            Some(json!({"rpm_limit": 2})),
        )
        .await;
    assert_eq!(response["rpm_limit"], 2);
    wait_for_redis_minute(&url).await;
    assert_eq!(a.chat(&key, "free").await.0, 200);
    assert_eq!(b.chat(&key, "free").await.0, 200);
    let (status, body) = a.chat(&key, "free").await;
    assert_eq!(status, 429);
    assert_eq!(body["error"]["type"], "rate_limit_error");

    let response = a
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{id}"),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(response["enabled"], false);
    assert_eq!(b.chat(&key, "free").await.0, 401);
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_replicas_apply_api_key_changes_and_fall_back_to_database_poll() {
    let (settings, _) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    let (id, key) = a
        .state
        .api_key_for_test("pushed", SEED_ACCOUNT, &[EVERYONE], None)
        .await
        .unwrap();
    let b = start_gateway(store.clone(), settings).await;
    assert_eq!(b.chat(&key, "free").await.0, 200);
    // An admin change on another replica is pushed over Redis Pub/Sub, so
    // the replica refreshes its snapshot without waiting for its poll.
    let disabled = a
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{id}"),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(disabled["enabled"], false);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if b.chat(&key, "free").await.0 == 401 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // A change written straight to the database sends no notification; the
    // per-request revision check picks it up once its interval has passed.
    store.api_keys().set_enabled(id, true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if b.chat(&key, "free").await.0 == 200 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_tpm_is_settled_before_the_response_completes() {
    let (settings, url) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    price(&a, "stream-silent").await;
    let b = start_gateway(store, settings).await;
    for (model, stream, limit) in [("free", false, 1_000), ("stream-silent", true, 120)] {
        let (id, key) = a
            .state
            .api_key_for_test(model, SEED_ACCOUNT, &[EVERYONE], None)
            .await
            .unwrap();
        let response = a
            .admin(
                reqwest::Method::PATCH,
                &format!("/api-keys/{id}"),
                Some(json!({"tpm_limit": limit})),
            )
            .await;
        assert_eq!(response["tpm_limit"], limit);
        wait_for_redis_minute(&url).await;
        let body = json!({"model": model, "stream": stream, "max_tokens": 1,
                          "messages": [{"role": "user", "content": "hi"}]});
        let response =
            a.c.post(format!("{}/v1/chat/completions", a.base))
                .bearer_auth(&key)
                .json(&body)
                .send()
                .await
                .unwrap();
        assert_eq!(response.status(), 200);
        let bytes = response.bytes().await.unwrap();
        if stream {
            assert!(bytes.ends_with(b"data: [DONE]\n\n"));
        }
        let response =
            b.c.post(format!("{}/v1/chat/completions", b.base))
                .bearer_auth(&key)
                .json(&body)
                .send()
                .await
                .unwrap();
        assert_eq!(response.status(), 429);
    }
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_gateways_share_billing_holds_and_commit_completed_charges() {
    let (settings, _) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    price(&a, "slow").await;
    let (user, key, _) = customer(&a, "shared-billing", 40_000, None).await;
    let b = start_gateway(store.clone(), settings.clone()).await;

    let body = json!({"model": "slow", "max_tokens": 4_000,
                      "messages": [{"role": "user", "content": "hi"}]});
    let send = |gw: &Gw| {
        gw.c.post(format!("{}/v1/chat/completions", gw.base))
            .bearer_auth(&key)
            .header("x-request-id", "caller-controlled-id")
            .json(&body)
            .send()
    };
    let (left, right) = tokio::join!(send(&a), send(&b));
    let mut statuses = [
        left.unwrap().status().as_u16(),
        right.unwrap().status().as_u16(),
    ];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 402]);
    let account = store.billing().user(user).await.unwrap();
    assert_eq!((account.spent, account.balance), (40_020, -20));

    // A replacement sees the debit without flushing either old gateway.
    let replacement = start_gateway(store.clone(), settings).await;
    assert_eq!(send(&replacement).await.unwrap().status(), 402);
    let logs: Value = replacement
        .c
        .get(format!("{}/api/admin/logs?model=slow", replacement.base))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let charged: Vec<_> = logs
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["cost"] == 40_020)
        .collect();
    assert_eq!(charged.len(), 1, "{logs}");
    let query = fastllm_store::LogQuery {
        limit: 100,
        ..Default::default()
    };
    let previous = store
        .request_logs()
        .list(&query)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.cost == Some(40_020))
        .unwrap();
    let recovered = fastllm_store::Settlement {
        id: format!("test-retry-{}", uuid::Uuid::now_v7()),
        by_account: [(user, 1)].into(),
        by_member: Default::default(),
        by_api_key: Default::default(),
        by_project: Default::default(),
        at: fastllm_core::clock::unix_secs(),
        tz: fastllm_core::ledger::utc(),
    };
    let mut recovered_log = previous;
    recovered_log.cost = Some(1);
    let billing = store.billing();
    billing
        .settle_request(&recovered, &recovered_log)
        .await
        .unwrap();
    billing
        .settle_request(&recovered, &recovered_log)
        .await
        .unwrap();
    assert_eq!(billing.user(user).await.unwrap().spent, 40_021);
    let rows = store.request_logs().list(&query).await.unwrap();
    assert_eq!(rows.iter().filter(|row| row.cost == Some(1)).count(), 1);
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
async fn redis_gateways_share_upstream_concurrency_slots() {
    let (settings, _) = redis_settings();
    let store = billing_store().await;
    let a = start_gateway(store.clone(), settings.clone()).await;
    price(&a, "slow").await;
    let (_, left, _) = customer(&a, "slot-one", 1_000_000, None).await;
    let (_, right, _) = customer(&a, "slot-two", 1_000_000, None).await;
    let b = start_gateway(store.clone(), settings).await;
    let upstream = store
        .load()
        .await
        .unwrap()
        .into_iter()
        .find(|up| up.name == "chat")
        .unwrap();
    let mut input = NewUpstream {
        name: upstream.name,
        protocol: upstream.protocol,
        provider: upstream.provider,
        base_url: upstream.base_url,
        proxy: upstream.proxy,
        enabled: upstream.enabled,
        settings: upstream.settings,
        remark: upstream.remark,
        models: upstream
            .models
            .into_iter()
            .map(|m| (m.model, m.upstream_model))
            .collect(),
        key: None,
    };
    input
        .settings
        .insert("max_concurrency".to_owned(), json!(1));
    store.update(upstream.id, &input).await.unwrap();
    // The settings were written straight to the database. A management
    // request checks the shared configuration immediately; relay requests
    // check it at most once per second.
    a.admin(reqwest::Method::GET, "/info", None).await;
    b.admin(reqwest::Method::GET, "/info", None).await;
    let (left, right) = tokio::join!(burst(&a, &left, 1, 20), burst(&b, &right, 1, 20));
    let mut statuses = [left[0], right[0]];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 503]);
}

/// Sends `n` chat requests for `slow` at once, each asking for
/// `max_tokens` output, and returns their statuses.
async fn burst(gw: &Gw, api_key: &str, n: usize, max_tokens: u64) -> Vec<u16> {
    let body = json!({"model": "slow", "max_tokens": max_tokens,
                      "messages": [{"role": "user", "content": "hi"}]});
    let sends = (0..n).map(|_| {
        let c = gw.c.clone();
        let url = format!("{}/v1/chat/completions", gw.base);
        let (api_key, body) = (api_key.to_owned(), body.clone());
        async move {
            c.post(url)
                .bearer_auth(api_key)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    });
    futures::future::join_all(sends).await
}

#[tokio::test]
async fn tokens_per_minute_reserve_while_in_flight() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (tid, api_key) = gw
        .state
        .api_key_for_test("heavy", SEED_ACCOUNT, &[EVERYONE], None)
        .await
        .unwrap();
    let r = gw
        .admin(
            M::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"tpm_limit": 10_000})),
        )
        .await;
    assert_eq!(r["tpm_limit"], 10_000);
    // Each reserves a little over 3000 (its body plus max_tokens), so
    // three are in flight together and the rest are refused. Counted
    // only when they end, all ten would pass.
    let statuses = burst(&gw, &api_key, 10, 3000).await;
    assert_eq!(
        statuses.iter().filter(|s| **s == 200).count(),
        3,
        "{statuses:?}"
    );
    assert_eq!(statuses.iter().filter(|s| **s == 429).count(), 7);
    let now = gw.admin(M::GET, "/api-keys", None).await;
    let me = now
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == tid)
        .unwrap();
    // Settled at what they used: 10 input and 3000 output each.
    assert_eq!(me["rate_now"]["tokens"], 3 * 3010, "{me}");

    // A refusal says when to come back, and names the limit.
    let r =
        gw.c.post(format!("{}/v1/chat/completions", gw.base))
            .bearer_auth(&api_key)
            .json(&json!({"model": "slow", "max_tokens": 3000,
                      "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
    // Unless the minute just turned over.
    if r.status() == 429 {
        let secs: u64 = r.headers()["retry-after"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=60).contains(&secs));
        let body: Value = r.json().await.unwrap();
        assert_eq!(body["error"]["type"], "rate_limit_error");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("token per minute limit of this API key"),
            "{body}"
        );
    }

    gw.admin(
        M::PATCH,
        &format!("/api-keys/{tid}"),
        Some(json!({"tpm_limit": null})),
    )
    .await;
    assert_eq!(gw.chat(&api_key, "free").await.0, 200);
    let r = gw
        .admin(
            M::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"tpm_limit": 0})),
        )
        .await;
    assert_eq!(r["_status"], 400);
}

#[tokio::test]
async fn an_accounts_limits_bind_all_its_api_keys() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let (uid, first, _) = customer(&gw, "acme", 100_000_000, None).await;
    let (_, second) = gw
        .state
        .api_key_for_test("acme-2", uid, &[EVERYONE], None)
        .await
        .unwrap();
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{uid}"),
            Some(json!({"rpm_limit": 3})),
        )
        .await;
    assert_eq!(r["rpm_limit"], 3, "{r}");
    assert_eq!(gw.chat(&first, "metered").await.0, 200);
    assert_eq!(gw.chat(&second, "metered").await.0, 200);
    assert_eq!(gw.chat(&first, "metered").await.0, 200);
    // A new API key does not get a fresh allowance.
    let (status, body) = gw.chat(&second, "metered").await;
    if status == 429 {
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("request per minute limit of this account"),
            "{body}"
        );
        assert_eq!(gw.user(uid).await["rate_now"]["requests"], 3);
    }
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{uid}"),
            Some(json!({"rpm_limit": null, "tpm_limit": 5})),
        )
        .await;
    assert_eq!(
        (r["rpm_limit"].clone(), r["tpm_limit"].clone()),
        (Value::Null, json!(5))
    );
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{uid}"),
            Some(json!({"rpm_limit": 0})),
        )
        .await;
    assert_eq!(r["_status"], 400);
}

#[tokio::test]
async fn service_tiers_and_paid_tools_are_billed_or_refused() {
    use reqwest::Method as M;
    let gw = gateway().await;
    // Standard $2/$10, flex half, priority double; $0.01 per search.
    let r = gw
        .admin(
            M::PUT,
            "/prices",
            Some(
                json!({"model": "metered", "input": 2_000_000, "output": 10_000_000,
                "web_search": 10_000,
                "service_tiers": [
                    {"tier": "flex", "input": 1_000_000, "output": 5_000_000},
                    {"tier": "priority", "input": 4_000_000, "output": 20_000_000}]}),
            ),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    let (_, api_key, _) = customer(&gw, "tiers", 100_000_000, None).await;
    let send = |body: Value| {
        let c = gw.c.clone();
        let url = format!("{}/v1/chat/completions", gw.base);
        let api_key = api_key.clone();
        async move {
            let r = c
                .post(url)
                .bearer_auth(api_key)
                .json(&body)
                .send()
                .await
                .unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let msg = json!([{"role": "user", "content": "hi"}]);

    // Flex: $1 + $0.50.
    let (s, _) = send(json!({"model": "metered", "messages": msg, "service_tier": "flex"})).await;
    assert_eq!(s, 200);
    // Priority asked, upstream served default: billed at standard, $3.
    let (s, _) =
        send(json!({"model": "metered", "messages": msg, "service_tier": "priority"})).await;
    assert_eq!(s, 200);
    // Ultrafast has no price: refused before sending.
    let (s, body) =
        send(json!({"model": "metered", "messages": msg, "service_tier": "ultrafast"})).await;
    assert_eq!(s, 402);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("ultrafast"),
        "{body}"
    );
    // A tool the gateway cannot price: refused.
    let (s, body) = send(json!({"model": "metered", "messages": msg,
        "tools": [{"type": "code_interpreter"}]}))
    .await;
    assert_eq!(s, 402);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("code_interpreter"),
        "{body}"
    );
    // Web search is priced here, so it goes through.
    let (s, _) = send(json!({"model": "metered", "messages": msg, "web_search_options": {}})).await;
    assert_eq!(s, 200);

    gw.state.flush_request_log().await;
    let logs: Value =
        gw.c.get(format!("{}/api/admin/logs", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    let mut served: Vec<(i64, String)> = logs
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["status"] == 200)
        .map(|r| {
            (
                r["cost"].as_i64().unwrap(),
                r["service_tier"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    served.sort();
    assert_eq!(
        served,
        [
            (1_500_000, "flex".to_owned()),
            (3_000_000, "standard".to_owned()),
            (3_000_000, "standard".to_owned()),
        ]
    );
}

#[tokio::test]
async fn concurrent_requests_cannot_overdraw_the_balance() {
    use reqwest::Method as M;
    let gw = gateway().await;
    // `slow` uses all of max_tokens: 100k output is $1 at $10/M.
    let r = gw
        .admin(
            M::PUT,
            "/prices",
            Some(json!({"model": "slow", "input": 2_000_000, "output": 10_000_000})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    // $5: each request reserves a little over $1 (its input estimate
    // plus 100k output), so four fit, not five.
    let (uid, api_key, _) = customer(&gw, "burst", 5_000_000, None).await;
    let body = json!({"model": "slow", "max_tokens": 100_000,
                      "messages": [{"role": "user", "content": "hi"}]});
    let sends = (0..10).map(|_| {
        let c = gw.c.clone();
        let url = format!("{}/v1/chat/completions", gw.base);
        let (api_key, body) = (api_key.clone(), body.clone());
        async move {
            let r = c
                .post(url)
                .bearer_auth(api_key)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = r.status().as_u16();
            (status, r.json::<Value>().await.unwrap())
        }
    });
    let results = futures::future::join_all(sends).await;
    let served = results.iter().filter(|(s, _)| *s == 200).count();
    let refused: Vec<_> = results.iter().filter(|(s, _)| *s == 402).collect();
    // Without reservations all ten pass the balance check at once and
    // spend $10 of $5.
    assert_eq!(served, 4, "{results:?}");
    assert_eq!(served + refused.len(), 10);
    assert!(
        refused[0].1["error"]["message"]
            .as_str()
            .unwrap()
            .contains("in flight"),
        "{:?}",
        refused[0]
    );
    // Charged at the real cost, and the balance never went below zero.
    gw.state.settle_billing().await.unwrap();
    let u = gw.user(uid).await;
    assert_eq!(u["spent"].as_i64(), Some(4 * 1_000_020));
    assert!(u["balance"].as_i64().unwrap() >= 0, "{u}");

    // Every reservation was released: the next one is admitted on what
    // remains, not on what was held.
    gw.admin(
        M::PATCH,
        &format!("/users/{uid}"),
        Some(json!({"add_balance": 100_000_000})),
    )
    .await;
    let (s, _) = gw.chat(&api_key, "slow").await;
    assert_eq!(s, 200);
}

#[tokio::test]
async fn postpaid_accounts_and_period_quotas() {
    let gw = gateway().await;
    set_prices(&gw).await;
    use reqwest::Method as M;
    // No balance at all, but postpaid with a $5 monthly quota.
    let (uid, api_key, tid) = customer(&gw, "acme", 0, None).await;
    let a = gw
        .admin(
            M::PATCH,
            &format!("/users/{uid}"),
            Some(json!({
                "billing": "postpaid",
                "period_quota": {"period": "month", "quota": 5_000_000},
                "alert_at": 90
            })),
        )
        .await;
    assert_eq!(a["_status"], 200, "{a}");
    assert_eq!(
        (a["billing"].as_str(), a["period"].as_str()),
        (Some("postpaid"), Some("month"))
    );
    assert!(a["period_ends_at"].as_i64().unwrap() > 0);

    // $3 a request: two fit in $5 (the second starts with $2 left), the
    // third is refused, naming the account and the month.
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    let (status, body) = gw.chat(&api_key, "metered").await;
    assert_eq!(status, 402);
    let msg = body["error"]["message"].as_str().unwrap();
    assert!(
        msg.starts_with("this account has used up its monthly quota; it resets at"),
        "{msg}"
    );

    // Settled, the period spend is reported; the balance went negative,
    // which a postpaid account does not check.
    gw.state.settle_billing().await.unwrap();
    let u = gw.user(uid).await;
    assert_eq!(u["period_spent"], 6_000_000);
    assert_eq!(u["balance"], -6_000_000);

    // An API key's own daily quota refuses with the API key named.
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{uid}"),
            Some(json!({"period_quota": null})),
        )
        .await;
    assert!(r["period"].is_null());
    let t = gw
        .admin(
            M::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"period_quota": {"period": "day", "quota": 1}})),
        )
        .await;
    assert_eq!(t["period"], "day");
    // A new period quota starts a fresh count: one request gets through,
    // the next is refused.
    assert_eq!(t["period_spent"], 0);
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    let (status, body) = gw.chat(&api_key, "metered").await;
    assert_eq!(status, 402);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("this API key has used up its daily quota")
    );

    // Settings changes are audited with their fields.
    let history: Value =
        gw.c.get(format!("{}/api/admin/users/{uid}/history", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    let fields: Vec<&str> = history[1]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["alert_at", "billing", "period", "period_quota"]);
}

/// A console login's access cookie.
async fn sign_in(gw: &Gw, username: &str, password: &str) -> String {
    let r =
        gw.c.post(format!("{}/api/admin/session", gw.base))
            .json(&json!({"username": username, "password": password}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 204, "{username}");
    access_cookie(&r)
}

fn access_cookie(r: &reqwest::Response) -> String {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("fastllm_access="))
        .and_then(|v| v.split(';').next())
        .unwrap()
        .to_owned()
}

/// A signed-in person acting in `account` (`None`: in no account).
#[derive(Clone)]
struct In {
    cookie: String,
    account: Option<i64>,
}

impl In {
    fn at(&self, account: i64) -> Self {
        Self {
            account: Some(account),
            ..self.clone()
        }
    }
}

/// A request as `who`; the status in `_status`.
async fn as_member(
    gw: &Gw,
    who: &In,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Value {
    let mut r =
        gw.c.request(method, format!("{}/api/admin{path}", gw.base))
            .header("cookie", &who.cookie);
    if let Some(a) = who.account {
        r = r.header("x-fastllm-account", a.to_string());
    }
    if let Some(b) = body {
        r = r.json(&b);
    }
    let r = r.send().await.unwrap();
    let status = r.status().as_u16();
    let mut v: Value = r.json().await.unwrap_or(Value::Null);
    match &mut v {
        Value::Object(m) => {
            m.insert("_status".into(), json!(status));
        }
        _ => v = json!({ "_status": status, "body": v }),
    }
    v
}

/// A customer account made by the platform, with `owner` (a new login)
/// as its owner, allowed every upstream.
async fn team_account(gw: &Gw, name: &str, owner: &str) -> (i64, In) {
    use reqwest::Method as M;
    let id = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": name, "balance": 100_000_000, "kind": "team",
                        "owner": {"username": owner, "password": "long enough"}})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    allow(gw, id, &[EVERYONE]).await;
    let c = sign_in(gw, owner, "long enough").await;
    (
        id,
        In {
            cookie: c,
            account: Some(id),
        },
    )
}

/// Invites someone with `role` (and a `quota` body) to the account `by`
/// acts in; returns the code.
async fn invite(gw: &Gw, by: &In, role: &str, extra: Value) -> String {
    let mut body = json!({ "role": role });
    if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    let r = as_member(gw, by, reqwest::Method::POST, "/portal/invites", Some(body)).await;
    assert_eq!(r["_status"], 201, "{r}");
    r["code"].as_str().unwrap().to_owned()
}

/// Accepts `code` with a new login `username`; returns them, signed in
/// and acting in the account they joined.
async fn join_new(gw: &Gw, code: &str, username: &str) -> In {
    let r =
        gw.c.post(format!("{}/api/admin/invites/{code}", gw.base))
            .json(&json!({"username": username, "password": "long enough"}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 204, "{username}");
    let c = access_cookie(&r);
    let me = as_member(
        gw,
        &In {
            cookie: c.clone(),
            account: None,
        },
        reqwest::Method::GET,
        "/me",
        None,
    )
    .await;
    In {
        cookie: c,
        account: me["accounts"][0]["account_id"].as_i64(),
    }
}

#[tokio::test]
async fn relay_uses_purchased_timed_credit_before_wallet() {
    use fastllm_store::{
        AccountKind, PaymentProvider, PaymentSelection, PaymentState, PaymentUpdate, Role,
        TopUpPackageInput,
    };

    let store = billing_store().await;
    let accounts = store.accounts();
    let account = accounts
        .create_account("timed-relay", Role::User, AccountKind::Personal)
        .await
        .unwrap();
    accounts
        .set_account_groups(account, &[EVERYONE])
        .await
        .unwrap();
    let package = accounts
        .save_top_up_package(
            None,
            &TopUpPackageInput {
                name: "Timed relay".into(),
                price_cents: 300,
                price_cny_cents: None,
                credit_amount: 3_000_000,
                enabled: true,
                valid_days: Some(10),
                wallet_fallback: Some(false),
                quota_reset: None,
                auto_renew: None,
            },
        )
        .await
        .unwrap();
    let order = accounts
        .open_payment_order(
            account,
            uuid::Uuid::now_v7(),
            PaymentSelection::Package {
                id: &package.id,
                revision: package.revision,
            },
        )
        .await
        .unwrap();
    accounts
        .apply_payment_update(PaymentUpdate {
            order_id: &order.id,
            is_package: true,
            is_timed: true,
            is_subscription: false,
            provider: PaymentProvider::Stripe,
            provider_reference: "cs_test_timed_relay",
            amount_cents: 300,
            currency: "usd",
            checkout_url: None,
            state: PaymentState::Paid,
        })
        .await
        .unwrap();

    let gw = start_gateway(store, Settings::from_lookup(|_| None).unwrap()).await;
    set_prices(&gw).await;
    let (_, key) = gw
        .state
        .api_key_for_test("timed-key", account, &[EVERYONE], None)
        .await
        .unwrap();
    assert_eq!(gw.chat(&key, "metered").await.0, 200);
    assert_eq!(
        accounts.usage_passes(account).await.unwrap()[0].remaining,
        0
    );
    assert_eq!(accounts.user(account).await.unwrap().balance, 0);
    assert_eq!(gw.chat(&key, "metered").await.0, 402);
}

#[tokio::test]
async fn owners_can_manage_top_up_packages_with_stripe_disabled() {
    use reqwest::Method as M;

    let gw = gateway().await;
    let (_, customer) = team_account(&gw, "package-team", "package-user").await;
    let package = json!({
        "name": "Starter",
        "price_cents": 1000,
        "credit_amount": 12_000_000,
        "enabled": true,
    });
    let issued = gw
        .admin(M::POST, "/top-up-packages", Some(package.clone()))
        .await;
    assert_eq!(issued["_status"], 201);
    assert_eq!(issued["credit_amount"], 12_000_000);
    assert_eq!(issued["revision"], 1);
    let id = issued["id"].as_str().unwrap();
    let path = format!("/top-up-packages/{id}");
    let denied = as_member(&gw, &customer, M::GET, "/top-up-packages", None).await;
    assert_eq!(denied["_status"], 403);

    let updated = gw.admin(M::PUT, &path, Some(json!({
        "revision": 1,
        "package": { "enabled": false, "name": "Starter", "price_cents": 1000, "credit_amount": 12_000_000 },
    }))).await;
    assert_eq!(updated["_status"], 200);
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["enabled"], false);
    let stale = gw
        .admin(
            M::PUT,
            &path,
            Some(json!({"revision": 1, "package": package})),
        )
        .await;
    assert_eq!(stale["_status"], 409);
    assert_eq!(stale["error"]["code"], "top_up_package_changed");
    let wallet = as_member(&gw, &customer, M::GET, "/portal/wallet/orders", None).await;
    assert_eq!(wallet["_status"], 200);
    assert_eq!(wallet["enabled"], false);
    assert_eq!(wallet["packages"], json!([]));
}

#[tokio::test]
async fn wallet_codes_are_private_and_retries_credit_once() {
    use reqwest::Method as M;

    let gw = gateway().await;
    let (account, owner) = team_account(&gw, "wallet-team", "wallet-owner").await;
    let (_, other) = team_account(&gw, "wallet-other-team", "wallet-other-owner").await;
    let viewer_invite = invite(&gw, &owner, "viewer", json!({})).await;
    let viewer = join_new(&gw, &viewer_invite, "wallet-viewer")
        .await
        .at(account);

    let response =
        gw.c.post(format!("{}/api/admin/redeem-codes", gw.base))
            .bearer_auth(ADMIN)
            .json(&json!({"amount": 750_000, "count": 1}))
            .send()
            .await
            .unwrap();
    assert_eq!(response.status(), 201);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let issued: Value = response.json().await.unwrap();
    let secret = issued[0]["secret"].as_str().unwrap();
    let list = gw.admin(M::GET, "/redeem-codes", None).await;
    assert!(!list.to_string().contains(secret));
    assert_eq!(list[0]["amount"], 750_000);

    let request = || Some(json!({"code": secret}));
    let denied = as_member(&gw, &viewer, M::POST, "/portal/wallet/redeem", request()).await;
    assert_eq!(denied["_status"], 403);
    let (one, two) = tokio::join!(
        as_member(&gw, &owner, M::POST, "/portal/wallet/redeem", request()),
        as_member(&gw, &owner, M::POST, "/portal/wallet/redeem", request()),
    );
    assert_eq!(one["_status"], 200, "{one}");
    assert_eq!(one, two);
    let denied = as_member(&gw, &other, M::POST, "/portal/wallet/redeem", request()).await;
    assert_eq!(denied["_status"], 400);
    assert_eq!(gw.user(account).await["balance"], 100_750_000);
    let wallet = as_member(&gw, &owner, M::GET, "/portal/wallet", None).await;
    assert_eq!(wallet["body"].as_array().unwrap().len(), 2);
    assert_eq!(wallet["body"][0]["source"], "redeem_code");
    assert_eq!(wallet["body"][1]["source"], "manual");
}

#[tokio::test]
async fn customer_members_use_their_portal_within_their_accounts_groups() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let other = gw
        .admin(
            M::POST,
            "/groups",
            Some(json!({"name": "other", "upstreams": [1]})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    // An account is made with its owner, or not at all.
    let r = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "acme", "kind": "team"})),
        )
        .await;
    assert_eq!(r["_status"], 400, "an owner is required: {r}");
    let r = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "acme", "kind": "team",
                        "owner": {"username": "ghost"}})),
        )
        .await;
    assert_eq!(r["_status"], 400, "an existing login must exist: {r}");
    let r = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "acme", "kind": "team",
                        "owner": {"username": "a", "password": "long enough"}})),
        )
        .await;
    assert_eq!(r["_status"], 400, "a bad username: {r}");
    assert!(
        gw.admin(M::GET, "/users", None)
            .await
            .as_array()
            .is_some_and(|a| a.iter().all(|u| u["name"] != "acme")),
        "a refused owner leaves no account behind"
    );
    // The platform gets a free login to start from, and can check its own.
    let s = gw.admin(M::GET, "/logins/suggest", None).await;
    let (name, pw) = (
        s["username"].as_str().unwrap().to_owned(),
        s["password"].as_str().unwrap().to_owned(),
    );
    assert!(name.starts_with('u') && pw.len() == 16, "{s}");
    let c = gw
        .admin(M::GET, &format!("/logins/check?username={name}"), None)
        .await;
    assert_eq!(c["free"], true, "{c}");
    let made = gw
        .admin(
            M::POST,
            "/users",
            Some(
                json!({"name": "acme", "balance": 100_000_000, "kind": "team",
                        "owner": {"username": "olga", "password": "long enough"}}),
            ),
        )
        .await;
    assert_eq!(made["_status"], 201, "{made}");
    assert_eq!(made["members"], 1);
    let acme = made["id"].as_i64().unwrap();
    allow(&gw, acme, &[EVERYONE]).await;
    // Taken now, in any case, and refused for the next account.
    let c = gw.admin(M::GET, "/logins/check?username=OLGA", None).await;
    assert_eq!(c["free"], false, "{c}");
    let c = gw.admin(M::GET, "/logins/check?username=a", None).await;
    assert_eq!(c["free"], false, "malformed: {c}");
    let r = gw
        .admin(
            M::POST,
            "/users",
            Some(
                json!({"name": "other", "owner": {"username": "Olga", "password": "long enough"}}),
            ),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");

    // The owner signs in at once; /me lists her accounts, and the portal needs
    // one named.
    let olga_c = sign_in(&gw, "olga", "long enough").await;
    let nowhere = In {
        cookie: olga_c,
        account: None,
    };
    let me = as_member(&gw, &nowhere, M::GET, "/me", None).await;
    assert_eq!(me["platform_role"], Value::Null);
    assert_eq!(
        (
            me["accounts"][0]["account_name"].as_str(),
            me["accounts"][0]["role"].as_str(),
            me["accounts"][0]["kind"].as_str()
        ),
        (Some("acme"), Some("owner"), Some("team"))
    );
    assert_eq!(
        as_member(&gw, &nowhere, M::GET, "/portal/account", None).await["_status"],
        403
    );
    let olga = nowhere.at(acme);
    assert_eq!(
        as_member(&gw, &olga, M::GET, "/users", None).await["_status"],
        403
    );
    assert_eq!(
        as_member(&gw, &olga, M::GET, "/api-keys", None).await["_status"],
        403
    );
    let account = as_member(&gw, &olga, M::GET, "/portal/account", None).await;
    assert_eq!(account["groups"][0]["id"], EVERYONE);
    // Each group says which models it gives, in any protocol.
    let models: Vec<&str> = account["groups"][0]["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert!(
        models.contains(&"metered") && models.contains(&"claude-cut"),
        "{models:?}"
    );
    // Once each, the dated (gpt-4o-mini) before the undated, which are
    // by name.
    let mut once = models.clone();
    once.dedup();
    assert_eq!(once.len(), models.len());
    assert_eq!(models[0], "gpt-4o-mini", "{models:?}");
    assert!(models[1..].windows(2).all(|w| w[0] < w[1]), "{models:?}");
    assert_eq!(account["kind"], "team");

    // She invites a member with a $4 weekly quota; admins cannot invite
    // owners, owners can.
    let code = invite(
        &gw,
        &olga,
        "member",
        json!({"period_quota": {"period": "week", "quota": 4_000_000}}),
    )
    .await;
    let preview = as_member(&gw, &olga, M::GET, &format!("/invites/{code}"), None).await;
    assert_eq!(
        (preview["account_name"].as_str(), preview["role"].as_str()),
        (Some("acme"), Some("member"))
    );
    let bob = join_new(&gw, &code, "bob").await;
    assert_eq!(bob.account, Some(acme));
    // An invitation works once.
    let r =
        gw.c.post(format!("{}/api/admin/invites/{code}", gw.base))
            .json(&json!({"username": "eve", "password": "long enough"}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 404);
    let bob_id = as_member(&gw, &bob, M::GET, "/portal/account", None).await["me"]["id"]
        .as_i64()
        .unwrap();

    // Bob makes API keys, only within the account's groups.
    let r = as_member(
        &gw,
        &bob,
        M::POST,
        "/portal/api-keys",
        Some(json!({"name": "mine", "groups": [other]})),
    )
    .await;
    assert_eq!(r["_status"], 400, "a group the account may not use: {r}");
    let mut secrets = Vec::new();
    for name in ["laptop", "ci"] {
        let r = as_member(
            &gw,
            &bob,
            M::POST,
            "/portal/api-keys",
            Some(json!({"name": name, "groups": [EVERYONE]})),
        )
        .await;
        assert_eq!(r["_status"], 201, "{r}");
        assert_eq!(
            (
                r["api_key"]["user_id"].as_i64(),
                r["api_key"]["member_id"].as_i64()
            ),
            (Some(acme), Some(bob_id))
        );
        secrets.push(r["secret"].as_str().unwrap().to_owned());
    }
    // A member sees who is in the team, but manages nobody, nor invites.
    assert_eq!(
        as_member(&gw, &bob, M::GET, "/portal/members", None).await["_status"],
        200
    );
    assert_eq!(
        as_member(
            &gw,
            &bob,
            M::POST,
            "/portal/invites",
            Some(json!({"role": "member"}))
        )
        .await["_status"],
        403
    );

    // $3 a request: the first fits in the week's $4, the second (from
    // the other API key) is still let through on $1 left, the third is not.
    assert_eq!(gw.chat(&secrets[0], "metered").await.0, 200);
    assert_eq!(gw.chat(&secrets[1], "metered").await.0, 200);
    let (status, body) = gw.chat(&secrets[0], "metered").await;
    assert_eq!(status, 402);
    let msg = body["error"]["message"].as_str().unwrap();
    assert!(
        msg.starts_with("the member who owns this API key has used up its weekly quota"),
        "{msg}"
    );
    gw.state.settle_billing().await.unwrap();
    let list = as_member(&gw, &olga, M::GET, "/portal/members", None).await;
    let bob_row = list["body"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["username"] == "bob")
        .unwrap()
        .clone();
    assert_eq!(
        (bob_row["spent"].as_i64(), bob_row["api_keys"].as_i64()),
        (Some(6_000_000), Some(2))
    );

    // The owner sees every API key in the account; bob sees his own.
    let api_keys = as_member(&gw, &olga, M::GET, "/portal/api-keys", None).await;
    assert_eq!(api_keys["body"].as_array().unwrap().len(), 2);

    // Taking the group from the account unbinds it from bob's API keys.
    allow(&gw, acme, &[]).await;
    let api_keys = as_member(&gw, &bob, M::GET, "/portal/api-keys", None).await;
    assert!(
        api_keys["body"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["groups"] == json!([]))
    );

    // Removing bob disables his API keys; he is still signed in, with only
    // the personal account his login came with.
    let r = as_member(
        &gw,
        &olga,
        M::DELETE,
        &format!("/portal/members/{bob_id}"),
        None,
    )
    .await;
    assert_eq!(r["_status"], 204, "{r}");
    assert_eq!(
        as_member(&gw, &bob, M::GET, "/portal/account", None).await["_status"],
        403
    );
    let me = as_member(&gw, &bob, M::GET, "/me", None).await;
    let left: Vec<_> = me["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["kind"].as_str().unwrap())
        .collect();
    assert_eq!(left, ["personal"]);
    let api_keys = as_member(&gw, &olga, M::GET, "/portal/api-keys", None).await;
    assert!(
        api_keys["body"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["enabled"] == false)
    );
}

#[tokio::test]
async fn one_login_in_a_personal_account_and_a_team() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    // The platform makes Kim a personal account; she signs in to it at
    // once.
    let kims = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "kim", "kind": "personal",
                        "owner": {"username": "kim", "password": "long enough"}})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    // A personal account takes nobody else, and has no members page.
    let r = gw
        .admin(
            M::POST,
            &format!("/users/{kims}/members"),
            Some(json!({"username": "olga", "role": "viewer"})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    let kim = In {
        cookie: sign_in(&gw, "kim", "long enough").await,
        account: Some(kims),
    };
    assert_eq!(
        as_member(&gw, &kim, M::GET, "/portal/members", None).await["_status"],
        403
    );
    assert_eq!(
        as_member(
            &gw,
            &kim,
            M::POST,
            "/portal/invites",
            Some(json!({"role": "member"}))
        )
        .await["_status"],
        403
    );

    // Olga invites Kim to acme; Kim accepts while signed in, and has two
    // accounts on one login.
    let code = invite(&gw, &olga, "admin", json!({})).await;
    let r = as_member(&gw, &kim, M::POST, &format!("/invites/{code}"), None).await;
    assert_eq!(r["account_id"], acme, "{r}");
    let me = as_member(&gw, &kim, M::GET, "/me", None).await;
    let names: Vec<&str> = me["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["account_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["acme", "kim"]);
    // Each request is in the account it names.
    let in_acme = kim.at(acme);
    assert_eq!(
        as_member(&gw, &in_acme, M::GET, "/portal/account", None).await["name"],
        "acme"
    );
    assert_eq!(
        as_member(&gw, &in_acme, M::GET, "/portal/members", None).await["_status"],
        200,
        "an admin in acme"
    );
    // An admin cannot invite an owner.
    assert_eq!(
        as_member(
            &gw,
            &in_acme,
            M::POST,
            "/portal/invites",
            Some(json!({"role": "owner"}))
        )
        .await["_status"],
        403
    );
    // Someone else's account is not hers to name.
    let (_, _) = team_account(&gw, "lab", "lars").await;
    let lab = gw.admin(M::GET, "/users", None).await;
    let lab = lab
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "lab")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        as_member(&gw, &kim.at(lab), M::GET, "/portal/account", None).await["_status"],
        403
    );

    // Kim leaves acme; her own account stays. Nobody leaves their
    // personal account.
    let r = as_member(&gw, &in_acme, M::DELETE, "/portal/membership", None).await;
    assert_eq!(r["_status"], 204, "{r}");
    let r = as_member(&gw, &kim, M::DELETE, "/portal/membership", None).await;
    assert_eq!(r["_status"], 400);
    // Only the platform makes an account a team's, and never back.
    let r = as_member(&gw, &kim, M::POST, "/portal/account/upgrade", None).await;
    assert_ne!(r["_status"], 200, "{r}");
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{kims}"),
            Some(json!({"kind": "team"})),
        )
        .await;
    assert_eq!(r["kind"], "team", "{r}");
    invite(&gw, &kim, "member", json!({})).await;
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{kims}"),
            Some(json!({"kind": "personal"})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    let history: Value =
        gw.c.get(format!("{}/api/admin/users/{kims}/history", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert!(
        history
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "user.upgrade"),
        "{history}"
    );

    // The platform's logins and customers' do not mix.
    let platform = gw
        .admin(
            M::POST,
            "/members",
            Some(json!({"username": "ops", "password": "long enough", "role": "owner"})),
        )
        .await;
    assert_eq!(platform["_status"], 201, "{platform}");
    let ops = In {
        cookie: sign_in(&gw, "ops", "long enough").await,
        account: None,
    };
    let code = invite(&gw, &olga, "member", json!({})).await;
    let r = as_member(&gw, &ops, M::POST, &format!("/invites/{code}"), None).await;
    assert_eq!(r["_status"], 403, "{r}");
    let r = gw
        .admin(
            M::POST,
            &format!("/users/{acme}/members"),
            Some(json!({"username": "ops", "role": "member"})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
}

#[tokio::test]
async fn the_platform_caps_how_many_people_a_team_has() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{acme}"),
            Some(json!({"member_limit": 2})),
        )
        .await;
    assert_eq!(r["member_limit"], 2, "{r}");
    // Invitations do not hold seats: two go out, one fits.
    let first = invite(&gw, &olga, "member", json!({})).await;
    let second = invite(&gw, &olga, "member", json!({})).await;
    join_new(&gw, &first, "ann").await;
    let r =
        gw.c.post(format!("{}/api/admin/invites/{second}", gw.base))
            .json(&json!({"username": "ben", "password": "long enough"}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let body: Value = r.json().await.unwrap();
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("at most 2 members"),
        "{body}"
    );
    let account = as_member(&gw, &olga, M::GET, "/portal/account", None).await;
    assert_eq!(
        (account["members"].clone(), account["member_limit"].clone()),
        (json!(2), json!(2))
    );
    // The platform's direct add is held to it too.
    let r = gw
        .admin(
            M::POST,
            &format!("/users/{acme}/members"),
            Some(json!({"username": "cid", "password": "long enough", "role": "viewer"})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    // Lowering it removes nobody; lifting it lets the waiting invite in.
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{acme}"),
            Some(json!({"member_limit": 1})),
        )
        .await;
    assert_eq!(r["members"], 2, "{r}");
    gw.admin(
        M::PATCH,
        &format!("/users/{acme}"),
        Some(json!({"member_limit": null})),
    )
    .await;
    join_new(&gw, &second, "ben").await;
    // Customers cannot change it.
    let r = as_member(
        &gw,
        &olga,
        M::PATCH,
        &format!("/users/{acme}"),
        Some(json!({"member_limit": 99})),
    )
    .await;
    assert_eq!(r["_status"], 403);
}

#[tokio::test]
async fn spend_reports_by_member_model_and_account_tag() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    // The platform tags the account.
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{acme}"),
            Some(json!({"tags": [{"key": "industry", "value": "retail"}]})),
        )
        .await;
    assert_eq!(r["tags"][0]["value"], "retail", "{r}");

    // Two members; m0 makes two $3 requests, m1 one.
    let mut secrets = Vec::new();
    for name in ["m0", "m1"] {
        let code = invite(&gw, &olga, "member", json!({})).await;
        let c = join_new(&gw, &code, name).await;
        let t = as_member(
            &gw,
            &c,
            M::POST,
            "/portal/api-keys",
            Some(json!({"name": name, "groups": [EVERYONE]})),
        )
        .await;
        secrets.push(t["secret"].as_str().unwrap().to_owned());
    }
    for s in [&secrets[0], &secrets[0], &secrets[1]] {
        assert_eq!(gw.chat(s, "metered").await.0, 200);
    }
    gw.state.flush_request_log().await;

    // By member (the portal's default), with names.
    let r = as_member(&gw, &olga, M::GET, "/portal/reports/spend", None).await;
    assert_eq!(r["_status"], 200, "{r}");
    let rows: Vec<(String, i64)> = r["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["label"].as_str().unwrap().to_owned(),
                l["cost"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [("m0".into(), 6_000_000), ("m1".into(), 3_000_000)]);
    assert_eq!(r["total"]["cost"], 9_000_000);
    // As CSV.
    let csv =
        gw.c.get(format!(
            "{}/api/admin/portal/reports/spend?by=model&format=csv",
            gw.base
        ))
        .header("cookie", &olga.cookie)
        .header("x-fastllm-account", acme.to_string())
        .send()
        .await
        .unwrap();
    let body = csv.text().await.unwrap();
    assert!(body.contains("metered,3,0,9.000000,"), "{body}");
    // The portal does not group by the platform's account tags.
    let r = as_member(
        &gw,
        &olga,
        M::GET,
        "/portal/reports/spend?by=tag&tag=industry",
        None,
    )
    .await;
    assert_eq!(r["_status"], 400);

    // A member sees no account report.
    let m0 = sign_in(&gw, "m0", "long enough").await;
    let r = as_member(
        &gw,
        &In {
            cookie: m0,
            account: Some(acme),
        },
        M::GET,
        "/portal/reports/spend",
        None,
    )
    .await;
    assert_eq!(r["_status"], 403);

    // The platform groups accounts by its own tag.
    let r = gw
        .admin(M::GET, "/reports/spend?by=tag&tag=industry", None)
        .await;
    assert_eq!(
        (
            r["rows"][0]["label"].as_str(),
            r["rows"][0]["cost"].as_i64()
        ),
        (Some("retail"), Some(9_000_000))
    );
}

#[tokio::test]
async fn request_logs_show_each_member_what_their_role_reaches() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    let (_, otto) = team_account(&gw, "other", "otto").await;
    let other = otto.account.unwrap();
    // Sam is a member, Vic a viewer.
    let mut people = std::collections::HashMap::new();
    for (name, role) in [("sam", "member"), ("vic", "viewer")] {
        let code = invite(&gw, &olga, role, json!({})).await;
        people.insert(name, join_new(&gw, &code, name).await);
    }
    people.insert("olga", olga.clone());
    people.insert("otto", otto.clone());
    // Sam, Olga and Otto each make one request.
    for name in ["sam", "olga", "otto"] {
        let t = as_member(
            &gw,
            &people[name],
            M::POST,
            "/portal/api-keys",
            Some(json!({"name": name, "groups": [EVERYONE]})),
        )
        .await;
        assert_eq!(t["_status"], 201, "{t}");
        assert_eq!(
            gw.chat(t["secret"].as_str().unwrap(), "metered").await.0,
            200
        );
    }
    gw.state.flush_request_log().await;

    let count = |v: &Value| v["body"].as_array().map_or(0, Vec::len);
    let seen = |who: &str| {
        let c = people[who].clone();
        let gw = &gw;
        async move { count(&as_member(gw, &c, M::GET, "/portal/logs", None).await) }
    };
    // A member sees their own; viewers and owners, the account's.
    assert_eq!(seen("sam").await, 1);
    assert_eq!(seen("vic").await, 2);
    assert_eq!(seen("olga").await, 2);
    assert_eq!(seen("otto").await, 1);
    let all: Value =
        gw.c.get(format!("{}/api/admin/logs", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(all.as_array().unwrap().len(), 3);

    // Asking for more than one may see changes nothing.
    let sam = &people["sam"];
    let r = as_member(
        &gw,
        sam,
        M::GET,
        &format!("/portal/logs?account={other}"),
        None,
    )
    .await;
    assert_eq!(count(&r), 1, "still only Sam's own");
    assert!(
        r["body"][0]["upstream_name"].is_null(),
        "upstreams are the platform's"
    );
    assert!(r["body"][0].get("upstream_cost").is_none());
    assert!(r["body"][0].get("upstream_cost_ratio_ppm").is_none());
    // The platform console refuses customers.
    let r = as_member(&gw, sam, M::GET, "/logs", None).await;
    assert_eq!(r["_status"], 403);
    let _ = acme;
}

/// An admin's upstream test is a real request, billed like any: to the
/// admin's own account, at the model's base price.
#[tokio::test]
async fn an_admins_upstream_test_is_billed_to_their_own_account() {
    let gw = gateway().await;
    set_prices(&gw).await;
    let upstreams = gw.admin(reqwest::Method::GET, "/upstreams", None).await;
    let chat = upstreams
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "chat")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let t = gw
        .admin(
            reqwest::Method::POST,
            &format!("/upstreams/{chat}/test"),
            Some(json!({"model": "metered"})),
        )
        .await;
    assert_eq!(
        (t["_status"].as_u64(), t["ok"].as_bool()),
        (Some(200), Some(true)),
        "{t}"
    );

    let row = last_log(&gw, "metered").await;
    assert_eq!(row["origin"], "test");
    // 1M input * $2 + 100k output * $10 = $3.
    assert_eq!(row["cost"].as_i64(), Some(3_000_000), "{row}");
    let account = row["user_id"].as_i64().expect("billed to an account");
    gw.state.settle_billing().await.unwrap();
    let u = gw.user(account).await;
    assert_eq!(u["spent"].as_i64(), Some(3_000_000), "{u}");
    assert_eq!(
        u["admin"]["username"], "owner",
        "the admin's own account: {u}"
    );
}

#[tokio::test]
async fn an_unsaved_upstream_model_can_be_tested_without_creating_a_channel() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let upstream = common::serve(Router::new().fallback(post(
        |headers: axum::http::HeaderMap, axum::Json(req): axum::Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer draft-test-key");
            assert_eq!(req["model"], "metered");
            assert_eq!(req["max_tokens"], 16);
            assert_eq!(req["stream"], false);
            let mut response = common::chat_reply(req["model"].clone(), "draft reply");
            response["usage"] = json!({"prompt_tokens": 1_000_000, "completion_tokens": 100_000});
            axum::Json(response)
        },
    )))
    .await;
    let before = gw.admin(M::GET, "/upstreams", None).await;
    let draft = json!({
        "protocol": "openai_chat", "provider": "generic", "base_url": format!("http://{upstream}"),
        "key": "draft-test-key", "model": "metered", "stream": false
    });
    let result = gw.admin(M::POST, "/upstreams/test", Some(draft)).await;
    assert_eq!(result["_status"], 200, "{result}");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["reply"], "draft reply", "{result}");
    let row = last_log(&gw, "metered").await;
    assert_eq!(row["request_id"], result["request_id"]);
    assert_eq!(row["origin"], "test");
    assert!(row["upstream_id"].is_null(), "{row}");
    assert!(row["upstream_cost"].is_null(), "{row}");
    assert_eq!(row["cost"], 3_000_000, "{row}");
    assert_eq!(
        gw.admin(M::GET, "/upstreams", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        before.as_array().unwrap().len()
    );
}

/// Switching billing keeps the one running balance: postpaid runs it
/// negative, a switch to prepaid is then refused until paid in, and the
/// payment can come with the switch in one save.
#[tokio::test]
async fn switching_billing_keeps_the_balance_and_can_pay_in_with_it() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let (uid, api_key, _) = customer(&gw, "acme", 0, None).await;
    let path = format!("/users/{uid}");
    let patch = |body: Value| gw.admin(M::PATCH, &path, Some(body));

    // Postpaid: served with nothing paid in; it owes the $3.
    assert_eq!(patch(json!({"billing": "postpaid"})).await["_status"], 200);
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);
    gw.state.settle_billing().await.unwrap();
    assert_eq!(gw.user(uid).await["balance"], -3_000_000);

    // Prepaid without paying: refused, the debt still there.
    assert_eq!(patch(json!({"billing": "prepaid"})).await["_status"], 200);
    assert_eq!(gw.chat(&api_key, "metered").await.0, 402);
    assert_eq!(patch(json!({"billing": "postpaid"})).await["_status"], 200);

    // The switch and the payment in one save: $10 in, $7 left, served.
    let u = patch(json!({"billing": "prepaid", "add_balance": 10_000_000})).await;
    assert_eq!(u["_status"], 200, "{u}");
    assert_eq!(
        (u["billing"].as_str(), u["balance"].as_i64()),
        (Some("prepaid"), Some(7_000_000))
    );
    assert_eq!(gw.chat(&api_key, "metered").await.0, 200);

    // Back to postpaid: what is left is kept as credit.
    gw.state.settle_billing().await.unwrap();
    let u = patch(json!({"billing": "postpaid"})).await;
    assert_eq!(u["balance"], 4_000_000, "{u}");
}

/// Makes an API key in the account `by` acts in, the account's own when
/// `shared`.
async fn make_api_key(gw: &Gw, by: &In, name: &str, shared: bool) -> Value {
    as_member(
        gw,
        by,
        reqwest::Method::POST,
        "/portal/api-keys",
        Some(json!({"name": name, "groups": [EVERYONE], "shared": shared})),
    )
    .await
}

/// A team's own API key, for a service: only owners and admins make one,
/// it counts against no member's quota, and it keeps working when the
/// admin who made it leaves. A personal account has none.
#[tokio::test]
async fn a_team_keeps_its_own_api_keys_when_their_maker_leaves() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    // An admin with a $1 weekly quota, and a plain member.
    let code = invite(
        &gw,
        &olga,
        "admin",
        json!({"period_quota": {"period": "week", "quota": 1_000_000}}),
    )
    .await;
    let ada = join_new(&gw, &code, "ada").await;
    let code = invite(&gw, &olga, "member", json!({})).await;
    let bob = join_new(&gw, &code, "bob").await;

    // A member may not make the account's own API keys.
    assert_eq!(make_api_key(&gw, &bob, "svc", true).await["_status"], 403);
    let made = make_api_key(&gw, &ada, "svc", true).await;
    assert_eq!(made["_status"], 201, "{made}");
    assert_eq!(made["api_key"]["user_id"].as_i64(), Some(acme));
    assert!(made["api_key"]["member_id"].is_null(), "nobody's: {made}");
    let svc = made["secret"].as_str().unwrap().to_owned();
    let svc_id = made["api_key"]["id"].as_i64().unwrap();
    let mine = make_api_key(&gw, &ada, "laptop", false).await;
    let mine_id = mine["api_key"]["id"].as_i64().unwrap();

    // $3 a request, past ada's $1 week: her quota does not bound it.
    assert_eq!(gw.chat(&svc, "metered").await.0, 200);
    assert_eq!(gw.chat(&svc, "metered").await.0, 200);

    // Ada leaves: her own API key stops, the team's goes on.
    let ada_id = as_member(&gw, &ada, M::GET, "/portal/account", None).await["me"]["id"]
        .as_i64()
        .unwrap();
    let r = as_member(
        &gw,
        &olga,
        M::DELETE,
        &format!("/portal/members/{ada_id}"),
        None,
    )
    .await;
    assert_eq!(r["_status"], 204, "{r}");
    let keys = as_member(&gw, &olga, M::GET, "/portal/api-keys", None).await;
    let enabled = |id: i64| {
        keys["body"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["id"] == id)
            .unwrap()["enabled"]
            .as_bool()
    };
    assert_eq!(enabled(mine_id), Some(false));
    assert_eq!(enabled(svc_id), Some(true));
    assert_eq!(gw.chat(&svc, "metered").await.0, 200);

    // A member does not see it among their own, and may not change it.
    let bobs = as_member(&gw, &bob, M::GET, "/portal/api-keys", None).await;
    assert!(
        bobs["body"]
            .as_array()
            .unwrap()
            .iter()
            .all(|k| k["id"] != svc_id)
    );
    let r = as_member(
        &gw,
        &bob,
        M::PATCH,
        &format!("/portal/api-keys/{svc_id}"),
        Some(json!({"name": "mine now"})),
    )
    .await;
    assert_eq!(r["_status"], 403, "{r}");

    // A personal account's API keys are its owner's.
    let kims = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "kim", "kind": "personal",
                        "owner": {"username": "kim", "password": "long enough"}})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    allow(&gw, kims, &[EVERYONE]).await;
    let kim = In {
        cookie: sign_in(&gw, "kim", "long enough").await,
        account: Some(kims),
    };
    assert_eq!(make_api_key(&gw, &kim, "svc", true).await["_status"], 400);
}

/// A team's owner or admin adds someone at once, with a new login they
/// make and hand over; an existing login is not pulled in (it joins by
/// invitation). Members may not add anyone; seats and owner rules hold.
#[tokio::test]
async fn a_team_admin_adds_someone_with_a_new_login() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    let add = |by: &In, body: Value| {
        let by = by.clone();
        let gw = &gw;
        async move { as_member(gw, &by, M::POST, "/portal/members", Some(body)).await }
    };

    // A suggested login, free to use.
    let s = as_member(&gw, &olga, M::GET, "/portal/logins/suggest", None).await;
    assert_eq!(s["_status"], 200, "{s}");
    assert!(s["username"].as_str().unwrap().starts_with('u'), "{s}");
    assert_eq!(s["password"].as_str().unwrap().len(), 16);

    // An admin, at once, with a weekly quota; he signs in and is in.
    let r = add(
        &olga,
        json!({"username": "ada", "password": "long enough", "role": "admin",
               "period_quota": {"period": "week", "quota": 1_000_000}}),
    )
    .await;
    assert_eq!(r["_status"], 201, "{r}");
    assert_eq!(
        (r["username"].as_str(), r["role"].as_str()),
        (Some("ada"), Some("admin"))
    );
    let ada = In {
        cookie: sign_in(&gw, "ada", "long enough").await,
        account: Some(acme),
    };
    assert_eq!(
        as_member(&gw, &ada, M::GET, "/portal/account", None).await["_status"],
        200
    );

    // A taken username, or no password (an existing login), is refused.
    let taken = as_member(
        &gw,
        &ada,
        M::GET,
        "/portal/logins/check?username=OLGA",
        None,
    )
    .await;
    assert_eq!(taken["free"], false, "{taken}");
    let r = add(
        &ada,
        json!({"username": "olga", "password": "long enough", "role": "member"}),
    )
    .await;
    assert_eq!(r["_status"], 400, "{r}");
    let r = add(&ada, json!({"username": "olga", "role": "member"})).await;
    assert_eq!(r["_status"], 400, "{r}");

    // Admins add members but not owners; members add nobody.
    let r = add(
        &ada,
        json!({"username": "owen", "password": "long enough", "role": "owner"}),
    )
    .await;
    assert_eq!(r["_status"], 403, "{r}");
    let r = add(
        &ada,
        json!({"username": "bob", "password": "long enough", "role": "member"}),
    )
    .await;
    assert_eq!(r["_status"], 201, "{r}");
    let bob = In {
        cookie: sign_in(&gw, "bob", "long enough").await,
        account: Some(acme),
    };
    let r = add(
        &bob,
        json!({"username": "eve", "password": "long enough", "role": "member"}),
    )
    .await;
    assert_eq!(r["_status"], 403, "{r}");
    assert_eq!(
        as_member(&gw, &bob, M::GET, "/portal/logins/suggest", None).await["_status"],
        403
    );

    // The account's seat limit holds: three in, three allowed.
    gw.admin(
        M::PATCH,
        &format!("/users/{acme}"),
        Some(json!({"member_limit": 3})),
    )
    .await;
    let r = add(
        &olga,
        json!({"username": "zed", "password": "long enough", "role": "member"}),
    )
    .await;
    assert_eq!(r["_status"], 400, "full: {r}");
}

#[tokio::test]
async fn a_projects_budget_models_and_teams_bound_its_api_keys() {
    use reqwest::Method as M;
    let gw = gateway().await;
    set_prices(&gw).await;
    // An organization run by ada, with a team owned by tom in it.
    let org = gw
        .admin(
            M::POST,
            "/orgs",
            Some(json!({"name": "Acme",
                        "admin": {"username": "ada", "password": "long enough"}})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let (team, tom) = team_account(&gw, "lab", "tom").await;
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{team}"),
            Some(json!({"org_id": org})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");

    // Ada makes a project with a $4 budget, `metered` only, and gives it
    // to the team.
    let ada = In {
        cookie: sign_in(&gw, "ada", "long enough").await,
        account: None,
    };
    let p = as_member(
        &gw,
        &ada,
        M::POST,
        "/portal/projects",
        Some(json!({"org_id": org, "name": "launch", "quota": 4_000_000})),
    )
    .await;
    assert_eq!(p["_status"], 201, "{p}");
    let project = p["id"].as_i64().unwrap();
    let r = as_member(
        &gw,
        &ada,
        M::PATCH,
        &format!("/portal/projects/{project}"),
        Some(json!({"models": ["metered"]})),
    )
    .await;
    assert_eq!(r["models"], json!(["metered"]), "{r}");
    let r = as_member(
        &gw,
        &ada,
        M::PUT,
        &format!("/portal/projects/{project}/teams/{team}"),
        None,
    )
    .await;
    assert_eq!(r["_status"], 204, "{r}");

    // Tom sees the project, cannot change it, and makes a key in it.
    let seen = as_member(&gw, &tom, M::GET, "/portal/projects", None).await;
    assert_eq!(seen["body"][0]["can_manage"], false, "{seen}");
    let r = as_member(
        &gw,
        &tom,
        M::PATCH,
        &format!("/portal/projects/{project}"),
        Some(json!({"quota": null})),
    )
    .await;
    assert_eq!(r["_status"], 403, "{r}");
    let made = as_member(
        &gw,
        &tom,
        M::POST,
        "/portal/api-keys",
        Some(json!({"name": "svc", "groups": [EVERYONE], "project": project})),
    )
    .await;
    assert_eq!(made["_status"], 201, "{made}");
    assert_eq!(made["api_key"]["project_id"], project);
    let secret = made["secret"].as_str().unwrap().to_owned();
    let key_id = made["api_key"]["id"].as_i64().unwrap();
    let portal_models = format!("/portal/api-keys/{key_id}/models");
    let preview = as_member(&gw, &tom, M::GET, &portal_models, None).await;
    assert_eq!(preview["_status"], 200, "{preview}");
    assert_eq!(preview["openai_chat"], json!(["metered"]));
    assert!(
        preview
            .as_object()
            .unwrap()
            .iter()
            .all(|(name, models)| name == "_status" || *models == json!(["metered"]))
    );
    let project_path = format!("/portal/projects/{project}");
    let updated = as_member(
        &gw,
        &ada,
        M::PATCH,
        &project_path,
        Some(json!({"models": ["silent"]})),
    )
    .await;
    assert_eq!(updated["_status"], 200, "{updated}");
    let preview = as_member(&gw, &tom, M::GET, &portal_models, None).await;
    assert_eq!(preview["openai_chat"], json!(["silent"]));
    let updated = as_member(
        &gw,
        &ada,
        M::PATCH,
        &project_path,
        Some(json!({"models": ["metered"]})),
    )
    .await;
    assert_eq!(updated["_status"], 200, "{updated}");

    let models = format!("{}/v1/models", gw.base);
    let gemini_models = format!("{}/v1beta/models", gw.base);
    for (request, list, field, model) in [
        (
            gw.c.get(&models).bearer_auth(&secret),
            "data",
            "id",
            "metered",
        ),
        (
            gw.c.get(&models).header("x-api-key", &secret),
            "data",
            "id",
            "metered",
        ),
        (
            gw.c.get(&gemini_models).header("x-goog-api-key", &secret),
            "models",
            "name",
            "models/metered",
        ),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        let models = body[list].as_array().unwrap();
        assert_eq!(models.len(), 1, "{body}");
        assert_eq!(models[0][field], model);
    }

    // Its models only; anything else is "not found".
    let (status, _) = gw.chat(&secret, "silent").await;
    assert_eq!(status, 404);
    // $3 a request: the first passes, the second spends past $4, the
    // third is refused by the project, though the team has money.
    assert_eq!(gw.chat(&secret, "metered").await.0, 200);
    assert_eq!(gw.chat(&secret, "metered").await.0, 200);
    let (status, body) = gw.chat(&secret, "metered").await;
    assert_eq!(status, 402, "{body}");
    assert!(
        body.to_string()
            .contains("project has reached its spending limit"),
        "{body}"
    );

    let code = invite(&gw, &tom, "member", Value::Null).await;
    let dev = join_new(&gw, &code, "dev").await.at(team);
    assert_eq!(
        as_member(&gw, &dev, M::GET, &portal_models, None).await["_status"],
        404
    );
    let project_keys = format!("/portal/projects/{project}/api-keys");
    let keys = as_member(&gw, &dev, M::GET, &project_keys, None).await;
    assert_eq!(keys["body"], json!([]), "{keys}");
    let personal = as_member(
        &gw,
        &dev,
        M::POST,
        "/portal/api-keys",
        Some(json!({"name": "dev", "groups": [EVERYONE], "project": project})),
    )
    .await;
    assert_eq!(personal["_status"], 201, "{personal}");
    let keys = as_member(&gw, &dev, M::GET, &project_keys, None).await;
    assert_eq!(keys["body"].as_array().unwrap().len(), 1, "{keys}");
    assert_eq!(keys["body"][0]["name"], "dev", "{keys}");
    assert_eq!(
        as_member(&gw, &tom, M::GET, &project_keys, None).await["body"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let details = as_member(
        &gw,
        &dev,
        M::GET,
        &format!("/portal/projects/{project}"),
        None,
    )
    .await;
    assert!(
        details["spent"].is_null() && details["api_keys"].is_null(),
        "{details}"
    );
    let private_usage = as_member(
        &gw,
        &dev,
        M::GET,
        &format!("/portal/projects/{project}/usage"),
        None,
    )
    .await;
    assert_eq!(private_usage["_status"], 403, "{private_usage}");

    let unbound = as_member(
        &gw,
        &tom,
        M::POST,
        "/portal/api-keys",
        Some(json!({"name": "unbound", "groups": [EVERYONE]})),
    )
    .await;
    assert_eq!(unbound["_status"], 201, "{unbound}");
    assert_eq!(
        gw.chat(unbound["secret"].as_str().unwrap(), "metered")
            .await
            .0,
        200
    );

    // The project counts what was spent, per model too.
    gw.state.settle_billing().await.unwrap();
    gw.state.flush_request_log().await;
    let p = as_member(
        &gw,
        &ada,
        M::GET,
        &format!("/portal/projects/{project}"),
        None,
    )
    .await;
    assert_eq!(p["spent"], 6_000_000, "{p}");
    let usage = as_member(
        &gw,
        &ada,
        M::GET,
        &format!("/portal/projects/{project}/usage"),
        None,
    )
    .await;
    let metered = usage["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "metered")
        .unwrap();
    assert_eq!(metered["cost"], 6_000_000, "{usage}");
    let keys = as_member(
        &gw,
        &ada,
        M::GET,
        &format!("/portal/projects/{project}/api-keys"),
        None,
    )
    .await;
    assert_eq!(keys["body"].as_array().unwrap().len(), 2);
    let spend_path = format!("/portal/orgs/{org}/spend");
    let team_spend = as_member(&gw, &ada, M::GET, &spend_path, None).await;
    assert_eq!(team_spend["total"]["cost"], 9_000_000, "{team_spend}");
    assert_eq!(team_spend["rows"][0]["label"], "lab", "{team_spend}");
    let by_project = format!("{spend_path}?by=project");
    let project_spend = as_member(&gw, &ada, M::GET, &by_project, None).await;
    assert_eq!(
        project_spend["rows"][0]["label"], "launch",
        "{project_spend}"
    );
    assert_eq!(
        project_spend["rows"][0]["cost"], 6_000_000,
        "{project_spend}"
    );
    assert_eq!(
        project_spend["rows"][1]["cost"], 3_000_000,
        "{project_spend}"
    );
    let forbidden = as_member(&gw, &tom, M::GET, &spend_path, None).await;
    assert_eq!(forbidden["_status"], 404, "{forbidden}");
    let export =
        gw.c.get(format!("{}/api/admin{by_project}&format=csv", gw.base))
            .header("cookie", &ada.cookie)
            .send()
            .await
            .unwrap();
    assert_eq!(export.status().as_u16(), 200);
    assert!(export.text().await.unwrap().contains("launch,"));

    // Raised budget, then the team taken off: refused at once.
    as_member(
        &gw,
        &ada,
        M::PATCH,
        &format!("/portal/projects/{project}"),
        Some(json!({"quota": null})),
    )
    .await;
    assert_eq!(gw.chat(&secret, "metered").await.0, 200);
    as_member(
        &gw,
        &ada,
        M::DELETE,
        &format!("/portal/projects/{project}/teams/{team}"),
        None,
    )
    .await;
    let (status, body) = gw.chat(&secret, "metered").await;
    assert_eq!(status, 402, "{body}");
    // A project with API keys cannot be deleted; disabling is the way.
    let r = as_member(
        &gw,
        &ada,
        M::DELETE,
        &format!("/portal/projects/{project}"),
        None,
    )
    .await;
    assert_eq!(r["_status"], 400, "{r}");
    let r = as_member(
        &gw,
        &ada,
        M::PUT,
        &format!("/portal/projects/{project}/teams/{team}"),
        None,
    )
    .await;
    assert_eq!(r["_status"], 204, "{r}");
    assert_eq!(gw.chat(&secret, "metered").await.0, 200);
    let r = gw
        .admin(M::DELETE, &format!("/orgs/{org}/teams/{team}"), None)
        .await;
    assert!(r.is_null(), "{r}");
    assert_eq!(gw.chat(&secret, "metered").await.0, 402);
    let historical = as_member(&gw, &ada, M::GET, &by_project, None).await;
    assert_eq!(historical["total"]["cost"], 9_000_000, "{historical}");

    // A key for a project its team does not have is refused.
    let r = as_member(
        &gw,
        &tom,
        M::POST,
        "/portal/api-keys",
        Some(json!({"name": "late", "groups": [EVERYONE], "project": project})),
    )
    .await;
    assert_eq!(r["_status"], 400, "{r}");
    // Someone outside sees nothing of it.
    let (_, outsider, _) = customer(&gw, "zed", 1_000_000, None).await;
    let _ = outsider;
    let r = gw.admin(M::GET, "/projects", None).await;
    assert_eq!(r.as_array().unwrap().len(), 1, "{r}");
}

#[tokio::test]
async fn an_independent_team_owner_opens_projects_without_granting_team_creation() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (team, owner) = team_account(&gw, "studio", "sam").await;
    let code = invite(&gw, &owner, "admin", Value::Null).await;
    let admin = join_new(&gw, &code, "lee").await.at(team);
    let path = "/portal/team/projects";
    let body = json!({"name": "production", "org_name": "Studio", "quota": 5_000_000});
    let denied = as_member(&gw, &admin, M::POST, path, Some(body.clone())).await;
    assert_eq!(denied["_status"], 403, "{denied}");
    let invalid = as_member(
        &gw,
        &owner,
        M::POST,
        path,
        Some(json!({"name": " ", "org_name": "Studio"})),
    )
    .await;
    assert_eq!(invalid["_status"], 400, "{invalid}");
    let orgs = gw.admin(M::GET, "/orgs", None).await;
    assert_eq!(orgs, json!([]), "{orgs}");

    let project = as_member(&gw, &owner, M::POST, path, Some(body.clone())).await;
    assert_eq!(project["_status"], 201, "{project}");
    assert_eq!(project["teams"][0]["id"], team, "{project}");
    assert_eq!(project["quota"], 5_000_000, "{project}");
    let org = project["org_id"].as_i64().unwrap();
    let duplicate = as_member(&gw, &owner, M::POST, path, Some(body)).await;
    assert_eq!(duplicate["_status"], 400, "{duplicate}");
    let second = as_member(&gw, &owner, M::POST, path, Some(json!({"name": "test"}))).await;
    assert_eq!(second["org_id"], org, "{second}");
    let denied = as_member(
        &gw,
        &owner,
        M::POST,
        &format!("/portal/orgs/{org}/teams"),
        Some(json!({"name": "another", "owner": {"username": "sam"}})),
    )
    .await;
    assert_eq!(denied["_status"], 403, "{denied}");
    let admins = gw.admin(M::GET, &format!("/orgs/{org}/admins"), None).await;
    assert_eq!(admins[0]["inherited"], true, "{admins}");

    let detached = gw
        .admin(M::DELETE, &format!("/orgs/{org}/teams/{team}"), None)
        .await;
    assert!(detached.is_null(), "{detached}");
    let projects = as_member(&gw, &owner, M::GET, "/portal/projects", None).await;
    assert_eq!(projects["body"], json!([]), "{projects}");
    let denied = as_member(
        &gw,
        &owner,
        M::GET,
        &format!("/portal/orgs/{org}/spend"),
        None,
    )
    .await;
    assert_eq!(denied["_status"], 404, "{denied}");
}

#[tokio::test]
async fn a_teams_history_is_for_platform_owners_and_its_own_admins() {
    use reqwest::Method as M;
    let gw = gateway().await;
    let (acme, olga) = team_account(&gw, "acme", "olga").await;
    // The platform notes something of its own, and changes something the
    // team sees.
    gw.admin(
        M::PATCH,
        &format!("/users/{acme}"),
        Some(json!({"remark": "net 30, call Bob", "rpm_limit": 50})),
    )
    .await;
    let made = gw
        .admin(
            M::POST,
            "/members",
            Some(json!({"username": "ops", "password": "long enough", "role": "operator"})),
        )
        .await;
    assert_eq!(made["_status"], 201, "{made}");
    let ops = In {
        cookie: sign_in(&gw, "ops", "long enough").await,
        account: None,
    };

    // The console's: owners only.
    let all: Value =
        gw.c.get(format!("{}/api/admin/users/{acme}/history", gw.base))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert!(
        all.as_array().unwrap().iter().any(|e| e["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["field"] == "remark")),
        "{all}"
    );
    let r = as_member(&gw, &ops, M::GET, &format!("/users/{acme}/history"), None).await;
    assert_eq!(r["_status"], 403, "{r}");

    // The team's owners and admins: the team's part, without the
    // platform's notes or who on its staff made the change.
    let admin = join_new(&gw, &invite(&gw, &olga, "admin", json!({})).await, "ada").await;
    let member = join_new(&gw, &invite(&gw, &olga, "member", json!({})).await, "max").await;
    for who in [&olga, &admin] {
        let r = as_member(&gw, who, M::GET, "/portal/history", None).await;
        assert_eq!(r["_status"], 200, "{r}");
        let entries = r["body"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["action"] == "user.invite"), "{r}");
        let update = entries
            .iter()
            .find(|e| e["action"] == "user.update")
            .expect("the rpm change");
        let fields: Vec<_> = update["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["field"].clone())
            .collect();
        assert_eq!(fields, [json!("rpm_limit")], "{update}");
        assert!(update["after"].get("remark").is_none(), "{update}");
        assert!(
            update["member"].is_null() && update["ip"].is_null(),
            "{update}"
        );
    }
    let r = as_member(&gw, &member, M::GET, "/portal/history", None).await;
    assert_eq!(r["_status"], 403, "{r}");
}
