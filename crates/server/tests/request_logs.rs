//! Request logs end to end: relay requests become database rows, readable
//! through the admin API.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::{LogQuery, NewUpstream, RequestLogDeliveryWorker, Store};
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

async fn mock() -> SocketAddr {
    let app = Router::new().fallback(post(|body: axum::body::Bytes| async move {
        let req: Value = serde_json::from_slice(&body).unwrap();
        if req["model"] == "broken" {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error": {"message": "no"}})),
            )
                .into_response();
        }
        axum::Json(json!({
            "id": "c", "object": "chat.completion", "created": 0, "model": req["model"],
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": "hi"}}],
            "usage": {"prompt_tokens": 11, "completion_tokens": 4,
                      "prompt_tokens_details": {"cached_tokens": 3}},
        }))
        .into_response()
    }));
    common::serve(app).await
}

async fn configure(store: &Store) -> String {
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
            models: vec![("gpt".into(), None), ("broken".into(), None)],
            key: Some("k".into()),
        })
        .await
        .unwrap();
    let api_key = store
        .api_keys()
        .create_for_test("t", None)
        .await
        .unwrap()
        .api_key;
    common::owner_with_token(store, "owner", ADMIN).await;
    api_key
}

fn settings() -> Settings {
    Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        "FASTLLM_METRICS_TOKEN" => Some("test-outbox-metrics".to_owned()),
        _ => None,
    })
    .unwrap()
}

async fn gateway() -> (String, String, Arc<AppState>) {
    let store = common::memory_store().await;
    let api_key = configure(&store).await;
    let state = Arc::new(AppState::new(store, settings()).await.unwrap());
    state.start_request_log();
    let addr = common::serve(fastllm_server::app(state.clone())).await;
    (format!("http://{addr}"), api_key, state)
}

#[tokio::test]
async fn independent_gateways_share_capacity_and_resume_after_delivery() {
    let source = common::memory_store().await;
    let target = common::memory_store().await;
    let key = configure(&source).await;
    let source_logs = source.request_logs();
    let target_logs = target.request_logs();
    for logs in [&source_logs, &target_logs] {
        logs.activate_weekly_segments().await.unwrap();
    }
    assert!(
        AppState::new_with_log_store(source.clone(), settings(), Some(target_logs.clone()))
            .await
            .is_err()
    );
    source_logs.cut_over_history_to(&target_logs).await.unwrap();
    let outbox = source_logs.outbox();
    outbox.set_capacity(2).await.unwrap();
    assert!(AppState::new(source.clone(), settings()).await.is_err());

    let first = Arc::new(
        AppState::new_with_log_store(source.clone(), settings(), Some(target_logs.clone()))
            .await
            .unwrap(),
    );
    let second = Arc::new(
        AppState::new_with_log_store(source.clone(), settings(), Some(target_logs.clone()))
            .await
            .unwrap(),
    );
    first.start_request_log();
    second.start_request_log();
    let a = format!(
        "http://{}",
        common::serve(fastllm_server::app(first.clone())).await
    );
    let b = format!(
        "http://{}",
        common::serve(fastllm_server::app(second)).await
    );
    let client = reqwest::Client::new();
    let send = |base: &str| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(&key)
            .json(&json!({"model": "gpt", "messages": [{"role": "user", "content": "x"}]}))
            .send()
    };
    assert_eq!(send(&a).await.unwrap().status(), 200);
    assert_eq!(outbox.capacity().await.unwrap().slots_used, 1);
    assert_eq!(send(&b).await.unwrap().status(), 503);
    first.sample_request_log_outbox().await;
    let metrics = || async {
        client
            .get(format!("{a}/metrics"))
            .bearer_auth("test-outbox-metrics")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    let sampled = metrics().await;
    assert!(sampled.contains("fastllm_request_log_outbox_pending 1\n"));
    assert!(sampled.contains("fastllm_request_log_outbox_utilization_ratio 0.5\n"));
    assert!(sampled.contains("fastllm_request_log_outbox_sample_up 1\n"));

    let worker = RequestLogDeliveryWorker::connect(&source_logs, target_logs.clone())
        .await
        .unwrap();
    let lease = Duration::from_secs(60);
    assert_eq!(
        worker
            .deliver_batch_observed(4, lease, |observation| {
                first.record_request_log_delivery(observation);
            })
            .await
            .unwrap()
            .acknowledged,
        1
    );
    assert_eq!(send(&b).await.unwrap().status(), 200);
    assert_eq!(
        worker.deliver_batch(4, lease).await.unwrap().acknowledged,
        1
    );
    let rows = wait_for_rows(&a, 2).await;
    assert_eq!(rows.iter().filter(|r| r["status"] == 200).count(), 2);
    let query = LogQuery {
        limit: 10,
        ..Default::default()
    };
    assert!(source_logs.list(&query).await.unwrap().is_empty());
    assert_eq!(outbox.capacity().await.unwrap().slots_used, 0);
    first.sample_request_log_outbox().await;
    let sampled = metrics().await;
    assert!(sampled.contains("fastllm_request_log_outbox_pending 0\n"));
    assert!(
        sampled.contains("fastllm_request_log_delivery_attempts_total{outcome=\"success\"} 1\n")
    );
    assert!(
        sampled
            .contains("fastllm_request_log_delivery_results_total{outcome=\"acknowledged\"} 1\n")
    );
}

async fn admin_get(base: &str, path: &str) -> Value {
    reqwest::Client::new()
        .get(format!("{base}/api/admin{path}"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// Polls the log API until `n` rows exist (writes are batched).
async fn wait_for_rows(base: &str, n: usize) -> Vec<Value> {
    for _ in 0..50 {
        let rows = admin_get(base, "/logs").await;
        let rows = rows.as_array().unwrap().clone();
        if rows.len() >= n {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("request log rows did not arrive");
}

#[tokio::test]
async fn web_search_counts_reach_log_api_for_sync_and_streaming_messages() {
    let upstream = common::serve(Router::new().fallback(post(|body: axum::body::Bytes| async move {
        let req: Value = serde_json::from_slice(&body).unwrap();
        if req["stream"] == true {
            ([("content-type", "text/event-stream")], concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"name\":\"WebFetch\",\"id\":\"t1\",\"input\":{}}}\n\n",
                "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"name\":\"WebFetch\",\"id\":\"t2\",\"input\":{}}}\n\n",
                "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4,\"server_tool_use\":{\"web_search_requests\":2,\"web_fetch_requests\":3}}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            )).into_response()
        } else {
            axum::Json(json!({"id":"msg_1","type":"message","role":"assistant","model":"search-model",
                "content":[{"type":"tool_use","name":"WebFetch","id":"t1","input":{}}],"usage":{"input_tokens":10,"output_tokens":4,"server_tool_use":{"web_search_requests":1,"web_fetch_requests":4}}})).into_response()
        }
    }))).await;
    let store = common::memory_store().await;
    store
        .upsert(&NewUpstream {
            name: "search".into(),
            protocol: Protocol::Anthropic,
            provider: Provider::Generic,
            base_url: format!("http://{upstream}"),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: vec![("search-model".into(), None)],
            key: Some("k".into()),
        })
        .await
        .unwrap();
    let key = common::client_key(&store).await;
    common::owner_with_token(&store, "owner", ADMIN).await;
    let billing = store.billing();
    for mut price in billing.prices().await.unwrap() {
        price.web_search = Some(0);
        billing.set_price(&price).await.unwrap();
    }
    let state = Arc::new(AppState::new(store, settings()).await.unwrap());
    state.start_request_log();
    let base = format!(
        "http://{}",
        common::serve(fastllm_server::app(state.clone())).await
    );
    let client = reqwest::Client::new();
    for stream in [false, true] {
        let response = client
            .post(format!("{base}/v1/messages"))
            .header("x-api-key", key)
            .header("user-agent", "claude-cli/2.1.15 (external, cli)")
            .json(
                &json!({"model":"search-model","max_tokens":16,"stream":stream,
                "messages":[{"role":"user","content":"search"}],
                "tools":[{"type":"web_search_20250305","name":"web_search"}]}),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
    }
    state.flush_request_log().await;
    let rows = wait_for_rows(&base, 2).await;
    assert_eq!(
        rows.iter().find(|r| r["stream"] == false).unwrap()["web_searches"],
        1
    );
    assert_eq!(
        rows.iter().find(|r| r["stream"] == true).unwrap()["web_searches"],
        2
    );
    let sync = rows.iter().find(|r| r["stream"] == false).unwrap();
    let stream = rows.iter().find(|r| r["stream"] == true).unwrap();
    for row in [sync, stream] {
        assert_eq!(row["client"]["kind"], "client");
        assert_eq!(row["client"]["name"], "Claude Code");
        assert_eq!(row["client"]["version"], "2.1.15");
        assert_eq!(row["client"]["entrypoint"], "cli");
        assert!(row["client_agent"].is_null());
    }
    assert_eq!(
        (
            sync["web_fetches"].as_u64(),
            sync["client_web_fetches"].as_u64()
        ),
        (Some(4), Some(1))
    );
    assert_eq!(
        (
            stream["web_fetches"].as_u64(),
            stream["client_web_fetches"].as_u64()
        ),
        (Some(3), Some(2))
    );
}

#[tokio::test]
async fn clients_are_classified_at_read_time_from_user_agent_and_metadata() {
    let (base, key, state) = gateway().await;
    let c = reqwest::Client::new();
    let chat = |request_id: &'static str, user_agent: &'static str| {
        let c = c.clone();
        let base = base.clone();
        let key = key.clone();
        async move {
            let response = c
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(key)
                .header("x-request-id", request_id)
                .header("user-agent", user_agent)
                .json(&json!({"model": "gpt", "messages": [{"role": "user", "content": "x"}]}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            response.bytes().await.unwrap();
        }
    };
    chat(
        "cherry",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) CherryStudio/1.9.12 Chrome/146.0.0.0 Electron/41.2.1 Safari/537.36",
    )
    .await;
    chat(
        "sdk",
        "claude-cli/2.1.263 (external, sdk-ts, agent-sdk/0.3.220)",
    )
    .await;
    chat("raw", "Go-http-client/2.0").await;

    // A generic User-Agent with Claude Code's metadata.user_id counts as
    // Claude Code: Anthropic request converted to the chat upstream.
    let legacy = "user_a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2_account__session_123e4567-e89b-12d3-a456-426614174000";
    let response = c
        .post(format!("{base}/v1/messages"))
        .header("x-api-key", &key)
        .header("anthropic-version", "2023-06-01")
        .header("x-request-id", "metadata")
        .header("user-agent", "Go-http-client/2.0")
        .json(&json!({
            "model": "gpt",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}],
            "metadata": {"user_id": legacy},
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();

    state.flush_request_log().await;
    let rows = wait_for_rows(&base, 4).await;
    let client = |id: &str| rows.iter().find(|r| r["request_id"] == id).unwrap()["client"].clone();
    assert_eq!(
        client("cherry"),
        json!({"kind": "client", "name": "Cherry Studio", "version": "1.9.12", "entrypoint": ""})
    );
    assert_eq!(
        client("sdk"),
        json!({"kind": "sdk", "name": "Claude Agent SDK", "version": "2.1.263", "entrypoint": "sdk-ts"})
    );
    assert_eq!(
        client("raw"),
        json!({"kind": "raw", "name": "Go-http-client", "version": "2.0", "entrypoint": ""})
    );
    assert_eq!(
        client("metadata"),
        json!({"kind": "client", "name": "Claude Code", "version": "", "entrypoint": "metadata"})
    );
}

#[tokio::test]
async fn every_relay_request_becomes_a_row() {
    let (gw, api_key, _state) = gateway().await;
    let c = reqwest::Client::new();
    let chat = |model: &'static str, auth: bool| {
        let mut r = c
            .post(format!("{gw}/v1/chat/completions"))
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "x"}]}));
        if auth {
            r = r.bearer_auth(&api_key);
        }
        r.send()
    };
    assert_eq!(chat("gpt", true).await.unwrap().status(), 200);
    assert_eq!(chat("broken", true).await.unwrap().status(), 400);
    assert_eq!(chat("unknown", true).await.unwrap().status(), 404);
    assert_eq!(chat("gpt", false).await.unwrap().status(), 401);
    // Converted: an Anthropic client on the Chat upstream.
    let r = c
        .post(format!("{gw}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({"model": "gpt", "max_tokens": 8, "messages": [{"role": "user", "content": "x"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    let rows = wait_for_rows(&gw, 5).await;
    assert_eq!(rows.len(), 5);
    // Newest first.
    let anth = &rows[0];
    assert_eq!(anth["protocol"], "anthropic");
    assert_eq!(anth["upstream_protocol"], "openai_chat");
    assert_eq!(anth["outcome"], "complete");

    let unauth = &rows[1];
    assert_eq!(
        (unauth["status"].as_u64(), unauth["outcome"].as_str()),
        (Some(401), Some("gateway_error"))
    );
    assert!(unauth["api_key_id"].is_null());

    let unknown = &rows[2];
    assert_eq!(unknown["status"], 404);
    assert_eq!(unknown["model"], "unknown");
    assert!(unknown["upstream_id"].is_null());
    assert!(
        unknown["api_key_id"].is_number(),
        "authenticated before routing failed"
    );
    // Refused, but listed under the API key's account, at no cost.
    assert_eq!(unknown["user_id"], rows[4]["user_id"]);
    assert_eq!(unknown["cost"], 0);
    assert!(unauth["user_id"].is_null(), "no API key, so no account");

    let broken = &rows[3];
    assert_eq!(broken["status"], 400);
    assert_eq!(
        broken["outcome"], "complete",
        "upstream answered, with an error"
    );
    assert_eq!(broken["upstream_name"], "chat");

    let ok = &rows[4];
    assert_eq!(ok["status"], 200);
    assert_eq!(ok["attempts"], 1);
    assert_eq!(ok["stream"], false);
    assert_eq!(
        (
            ok["input_tokens"].as_u64(),
            ok["cache_read_tokens"].as_u64(),
            ok["output_tokens"].as_u64()
        ),
        (Some(8), Some(3), Some(4))
    );
    assert!(ok["first_byte_ms"].as_u64().unwrap() <= ok["duration_ms"].as_u64().unwrap());
    // The gateway's own time is part of the time to first byte.
    let overhead = ok["overhead_us"].as_u64().expect("overhead recorded");
    assert!(overhead <= (ok["first_byte_ms"].as_u64().unwrap() + 1) * 1000);

    // Filters and paging.
    let by_model = admin_get(&gw, "/logs?model=broken").await;
    assert_eq!(by_model.as_array().unwrap().len(), 1);
    let before = rows[1]["id"].as_i64().unwrap();
    let older = admin_get(&gw, &format!("/logs?before={before}&limit=2")).await;
    assert_eq!(older.as_array().unwrap().len(), 2);
    assert_eq!(older[0]["id"], rows[2]["id"]);
    let bad = reqwest::Client::new()
        .get(format!("{gw}/api/admin/logs?limit=lots"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    // Repeated filters mean any of them; statuses are exact codes.
    let len = |v: Value| v.as_array().unwrap().len();
    assert_eq!(
        len(admin_get(&gw, "/logs?model=broken&model=unknown").await),
        2
    );
    assert_eq!(len(admin_get(&gw, "/logs?status=404&status=401").await), 2);
    assert_eq!(len(admin_get(&gw, "/logs?status=200").await), 2);
    let uid = rows[4]["user_id"].as_i64().unwrap();
    assert_eq!(
        len(admin_get(&gw, &format!("/logs?account={uid}&account=9999")).await),
        4,
        "every request but the unauthenticated one"
    );

    // What the model and status filters can offer, whatever they say.
    let facets = admin_get(&gw, "/logs/facets?status=500&model=x").await;
    let count = |model: &str, status: u64| {
        facets
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["model"] == model && f["status"] == status)
            .map(|f| f["count"].as_i64().unwrap())
            .sum::<i64>()
    };
    assert_eq!(count("gpt", 200), 2);
    assert_eq!(count("broken", 400), 1);
    assert_eq!(count("unknown", 404), 1);
    assert_eq!(count("", 401), 1);
    assert_eq!(len(admin_get(&gw, "/logs/facets?until=1").await), 0);

    // Accounts are searched, the busiest first, a page at a time.
    let accounts = admin_get(&gw, "/logs/accounts").await;
    assert_eq!(accounts[0]["id"], uid);
    assert_eq!(accounts[0]["requests"], 4);
    assert!(["personal", "team"].contains(&accounts[0]["kind"].as_str().unwrap()));
    let name = accounts[0]["name"].as_str().unwrap().to_owned();
    let found = admin_get(&gw, &format!("/logs/accounts?name={}", &name[1..])).await;
    assert_eq!(found[0]["id"], uid);
    assert_eq!(len(admin_get(&gw, "/logs/accounts?name=zzz").await), 0);
    let total = len(accounts);
    assert_eq!(
        len(admin_get(&gw, &format!("/logs/accounts?offset={total}")).await),
        0
    );

    // Usage totals per model: `gpt` was served twice (once converted),
    // `broken` once with an upstream error. The unauthenticated request is
    // logged without a model: its body is never read.
    let usage = admin_get(&gw, "/usage?hours=1").await;
    let by = |m: &str| {
        let u = usage
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["model"] == m)
            .unwrap()
            .clone();
        (
            u["requests"].as_u64().unwrap(),
            u["failed"].as_u64().unwrap(),
        )
    };
    assert_eq!(by("gpt"), (2, 0));
    assert_eq!(by(""), (1, 1));
    assert_eq!(by("broken"), (1, 1));
    assert_eq!(by("unknown"), (1, 1));

    // The same requests per day, for the overview: all today.
    let daily = admin_get(&gw, "/usage/daily?days=7").await;
    let today = daily["today"].as_str().unwrap();
    let days = daily["days"].as_array().unwrap();
    assert!(days.iter().all(|d| d["day"] == today), "{daily}");
    let gpt = days.iter().find(|d| d["model"] == "gpt").unwrap();
    assert_eq!(
        (gpt["requests"].as_u64(), gpt["failed"].as_u64()),
        (Some(2), Some(0))
    );
    assert!(gpt["tokens"].as_u64().unwrap() >= 2 * (8 + 3 + 4));
    let total: u64 = days.iter().map(|d| d["requests"].as_u64().unwrap()).sum();
    assert_eq!(total, 5);
    let yesterday = today
        .parse::<chrono::NaiveDate>()
        .unwrap()
        .pred_opt()
        .unwrap();
    let trend = admin_get(&gw, &format!("/usage/buckets?from={yesterday}&to={today}")).await;
    let point = trend
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["model"] == "gpt")
        .unwrap();
    assert_eq!(point["bucket"], 1);
    assert_eq!(point["requests"], 2);
    assert!(point["key"].is_null());
    let tokens: u64 = ["input", "cached", "output"]
        .iter()
        .map(|k| point[*k].as_u64().unwrap())
        .sum();
    assert_eq!(gpt["tokens"], tokens);
    let path = format!("/usage/buckets?from={today}&to={today}&by=key");
    let buckets = admin_get(&gw, &path).await;
    let bucket_rows = buckets.as_array().unwrap();
    assert!(
        bucket_rows
            .iter()
            .all(|r| r["bucket"].as_u64().unwrap() < 24)
    );
    assert_eq!(
        bucket_rows
            .iter()
            .map(|r| r["requests"].as_u64().unwrap())
            .sum::<u64>(),
        5
    );
    assert!(
        bucket_rows
            .iter()
            .any(|r| r["model"] == "gpt" && r["key"].is_number())
    );
    for filter in ["api_key=9999", "project=9999"] {
        assert_eq!(admin_get(&gw, &format!("{path}&{filter}")).await, json!([]));
    }
    // One API key's usage: its requests by model, with latencies.
    let tid = rows[4]["api_key_id"].as_i64().unwrap();
    let tu = admin_get(&gw, &format!("/api-keys/{tid}/usage?hours=24")).await;
    assert_eq!(tu["hours"], 24);
    let gpt = tu["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "gpt")
        .unwrap();
    assert_eq!(
        (gpt["requests"].as_u64(), gpt["failed"].as_u64()),
        (Some(2), Some(0))
    );
    assert!(gpt["latency"]["duration_p50"].is_number(), "{tu}");
    // The unauthenticated request is no API key's.
    assert_eq!(tu["sampled"], 4);
    assert_eq!(tu["retention_days"], 30);
    let missing = reqwest::Client::new()
        .get(format!("{gw}/api/admin/api-keys/99999/usage"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    // The same report for the upstream that served it and the account it
    // was billed to; unknown ones are a 404 too.
    let cid = ok["upstream_id"].as_i64().unwrap();
    let cu = admin_get(&gw, &format!("/upstreams/{cid}/usage?hours=24")).await;
    let served: u64 = cu["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["requests"].as_u64().unwrap())
        .sum();
    assert!(served >= 1, "{cu}");
    let uid = ok["user_id"].as_i64().expect("billed to an account");
    let au = admin_get(&gw, &format!("/users/{uid}/usage")).await;
    assert_eq!(au["hours"], 168, "{au}");
    assert!(au["sampled"].as_u64().unwrap() >= 1, "{au}");
    for path in ["/upstreams/99999/usage", "/users/99999/usage"] {
        let r = reqwest::Client::new()
            .get(format!("{gw}/api/admin{path}"))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "{path}");
    }

    // Narrowed to an account nobody bills to: nothing.
    let none = admin_get(&gw, "/usage/daily?account=9999").await;
    assert!(none["days"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn shutdown_writes_everything_queued() {
    let (gw, api_key, state) = gateway().await;
    let c = reqwest::Client::new();
    for _ in 0..20 {
        c.post(format!("{gw}/v1/chat/completions"))
            .bearer_auth(&api_key)
            .json(&json!({"model": "gpt", "messages": []}))
            .send()
            .await
            .unwrap();
    }
    // Flush immediately, before the batch window would have.
    state.flush_request_log().await;
    let rows = admin_get(&gw, "/logs?limit=1000").await;
    assert_eq!(rows.as_array().unwrap().len(), 20);
}

#[tokio::test]
async fn an_unreachable_upstream_is_logged_against_its_upstream() {
    let store = common::memory_store().await;
    let dead = common::dead_address();
    // Two upstreams to the same dead upstream, one key each: both are tried.
    store
        .create_many(
            &NewUpstream {
                name: "dead".into(),
                protocol: Protocol::OpenAiChat,
                provider: Provider::Generic,
                base_url: format!("http://{dead}"),
                proxy: None,
                enabled: true,
                settings: serde_json::Map::new(),
                remark: None,
                models: vec![("m".into(), None)],
                key: None,
            },
            &["k1".into(), "k2".into()],
        )
        .await
        .unwrap();
    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    common::client_key(&store).await;
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    state.start_request_log();
    let gw = format!(
        "http://{}",
        common::serve(fastllm_server::app(state.clone())).await
    );

    let r = reqwest::Client::new()
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(common::CLIENT_KEY)
        .json(&json!({"model": "m", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    let rows = wait_for_rows(&gw, 1).await;
    assert_eq!(rows.len(), 1, "one row, not one per attempt: {rows:?}");
    let row = &rows[0];
    assert_eq!(row["status"], 502);
    assert_eq!(row["outcome"], "gateway_error");
    assert!(
        row["upstream_name"].as_str().unwrap().starts_with("dead"),
        "the failing upstream is named: {row}"
    );
    assert_eq!(row["attempts"], 2, "both upstreams were tried");
}
