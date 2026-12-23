//! The upstreams admin API end to end: create, edit keys without seeing
//! them, test keys against the upstream, list upstream models, toggle and
//! delete, with every change visible to the relay at once.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use fastllm_server::{AppState, Settings};
use reqwest::Method;
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

/// Upstream that accepts only `sk-good`: lists two models and answers
/// chat with "ok", streamed when asked; any other key gets 401.
async fn mock() -> SocketAddr {
    fn authorized(h: &HeaderMap) -> bool {
        h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer sk-good")
    }
    let app = Router::new()
        .route(
            "/v1/models",
            get(|h: HeaderMap| async move {
                if authorized(&h) {
                    (
                        StatusCode::OK,
                        axum::Json(json!({"data": [{"id": "m-b"}, {"id": "m-a"}]})),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"error": {"message": "Incorrect API key"}})),
                    )
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                if !authorized(&h) {
                    return (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"error": {"message": "Incorrect API key"}})),
                    )
                        .into_response();
                }
                if body["stream"] == true {
                    let events = "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n\
                                  data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n\
                                  data: [DONE]\n\n";
                    return ([("content-type", "text/event-stream")], events).into_response();
                }
                axum::Json(common::chat_reply("x", "ok")).into_response()
            }),
        );
    common::serve(app).await
}

struct Gw {
    base: String,
    c: reqwest::Client,
    /// The group [`common::CLIENT_KEY`] is bound to: an upstream the
    /// relay should serve it is put there (see [`Gw::serve`]).
    group: i64,
}

impl Gw {
    async fn new() -> Self {
        let store = common::memory_store().await;
        Self::with_store(store).await
    }

    async fn with_store(store: fastllm_store::Store) -> Self {
        let settings = Settings::from_lookup(|k| match k {
            "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
            _ => None,
        })
        .unwrap();
        common::owner_with_token(&store, "owner", ADMIN).await;
        let group = store.groups().create("clients", None).await.unwrap();
        common::group_key(&store, &[group], &["m-a", "m-b", "m-d", "alias", "old"]).await;
        let state = Arc::new(AppState::new(store, settings).await.unwrap());
        state.start_request_log();
        let addr = common::serve(fastllm_server::app(state)).await;
        Self {
            base: format!("http://{addr}"),
            c: reqwest::Client::new(),
            group,
        }
    }

    /// `upstream` in the API key's group, so the relay serves it.
    fn serve(&self, mut upstream: Value) -> Value {
        upstream["groups"] = json!([self.group]);
        upstream
    }

    async fn admin(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self
            .c
            .request(method, format!("{}/api/admin{path}", self.base))
            .bearer_auth(ADMIN);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        let v = r.json().await.unwrap_or(Value::Null);
        (status, v)
    }

    async fn chat(&self, model: &str) -> u16 {
        self.c
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(common::CLIENT_KEY)
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }
}

#[tokio::test]
async fn group_and_upstream_model_prices_agree_on_supplier_quotes() {
    let store = common::memory_store().await;
    let source: Value = serde_json::from_str(include_str!(
        "../../../xtask/data/dashscope-beijing-quotes.json"
    ))
    .unwrap();
    let publication = json!({"suppliers": {"dashscope_cn": source}}).to_string();
    store
        .pricing()
        .save_official_catalog(0, Some((&publication, None)), 1)
        .await
        .unwrap();
    let gw = Gw::with_store(store).await;
    let (status, upstream) = gw
        .admin(
            Method::POST,
            "/upstreams",
            Some(gw.serve(json!({
                "name": "Beijing",
                "protocol": "openai_chat",
                "base_url": "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "key": "sk-test",
                "models": [
                    {"model": "kimi-k2.7-code"},
                    {"model": "team-chat", "upstream_model": "glm-5.3"}
                ]
            }))),
        )
        .await;
    assert_eq!(status, 201, "{upstream}");
    let id = upstream["id"].as_i64().unwrap();
    let (status, result) = gw
        .admin(
            Method::PATCH,
            &format!("/groups/{}", gw.group),
            Some(json!({
                "price_ratio": 2_000_000
            })),
        )
        .await;
    assert_eq!(status, 200, "{result}");
    let (status, result) = gw
        .admin(
            Method::PUT,
            "/prices",
            Some(json!({
                "model": "team-chat", "input": 2_000_000, "output": 4_000_000
            })),
        )
        .await;
    assert_eq!(status, 200, "{result}");
    let (status, channel) = gw
        .admin(Method::GET, &format!("/upstreams/{id}/model-prices"), None)
        .await;
    assert_eq!(status, 200, "{channel}");
    let (status, group) = gw
        .admin(
            Method::GET,
            &format!("/groups/{}/model-prices", gw.group),
            None,
        )
        .await;
    assert_eq!(status, 200, "{group}");
    assert_eq!(channel["rows"][0]["rates"]["kind"], "reference");
    assert_eq!(channel["rows"][0], group["rows"][0]);
    assert_eq!(channel["rows"][1]["rates"]["price"]["input"], 2_000_000);
    assert_eq!(group["rows"][1]["rates"]["price"]["input"], 4_000_000);
}

/// An upstream named `main` with `key`; `None` keeps the current one on
/// an edit.
fn input(up: SocketAddr, key: Option<&str>) -> Value {
    json!({
        "name": "main",
        "protocol": "openai_chat",
        "base_url": format!("http://{up}/"),
        "models": [{"model": "m-a"}, {"model": "alias", "upstream_model": "m-b"}],
        "key": key,
        "max_concurrency": 4,
    })
}

#[tokio::test]
async fn upstream_lifecycle() {
    let up = mock().await;
    let gw = Gw::new().await;

    // Models can be listed before the upstream exists, with a typed key.
    let (s, models) = gw
        .admin(
            Method::POST,
            "/upstreams/models",
            Some(json!({"protocol": "openai_chat", "base_url": format!("http://{up}"), "key": "sk-good"})),
        )
        .await;
    assert_eq!(
        (s, models),
        (
            200,
            json!([{"id": "m-a", "released": null}, {"id": "m-b", "released": null}])
        )
    );
    let (s, err) = gw
        .admin(
            Method::POST,
            "/upstreams/models",
            Some(json!({"protocol": "openai_chat", "base_url": format!("http://{up}"), "key": "sk-bad"})),
        )
        .await;
    assert_eq!(s, 400);
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Incorrect API key")
    );

    // Create: the key comes back as a hint only, settings as fields.
    let (s, ch) = gw
        .admin(
            Method::POST,
            "/upstreams",
            Some(gw.serve(input(up, Some("sk-bad")))),
        )
        .await;
    assert_eq!(s, 201, "{ch}");
    let id = ch["id"].as_i64().unwrap();
    assert_eq!(
        ch["base_url"],
        format!("http://{up}"),
        "trailing slash trimmed"
    );
    assert_eq!(ch["max_concurrency"], 4);
    assert_eq!(
        ch["models"][0],
        json!({"model": "alias", "upstream_model": "m-b"})
    );
    assert_eq!(ch["runtime"]["serving"], true);
    assert!(!ch.to_string().contains("sk-bad"), "no secret in the view");
    assert_eq!(ch["key"]["hint"], "…-bad");
    let bad_key = ch["key"]["id"].as_i64().unwrap();

    // The same name again is refused; an upstream needs a key.
    let (s, _) = gw
        .admin(Method::POST, "/upstreams", Some(input(up, Some("sk-good"))))
        .await;
    assert_eq!(s, 400);
    let mut keyless = input(up, None);
    keyless["name"] = json!("keyless");
    let (s, _) = gw.admin(Method::POST, "/upstreams", Some(keyless)).await;
    assert_eq!(s, 400);

    // A test sends a real request for the upstream's first model, and
    // cools the upstream down when it fails.
    let (s, t) = gw
        .admin(Method::POST, &format!("/upstreams/{id}/test"), None)
        .await;
    assert_eq!(s, 200, "{t}");
    assert_eq!(t["ok"], false);
    assert_eq!(t["model"], "alias");
    assert_eq!(t["status"], 401);
    assert_eq!(t["error"], "Incorrect API key");
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    assert!(list[0]["runtime"]["cooling_until"].is_u64());
    // The console's status counts it.
    let (_, info) = gw.admin(Method::GET, "/info", None).await;
    assert_eq!(
        (info["configured"].as_u64(), info["cooling"].as_u64()),
        (Some(1), Some(1)),
        "{info}"
    );

    // Edit without a key keeps it; with one, replaces it, and the new key
    // starts healthy.
    let mut edit = gw.serve(input(up, None));
    edit["name"] = json!("renamed");
    edit["max_concurrency"] = Value::Null;
    let (s, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(edit))
        .await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["name"], "renamed");
    assert_eq!(ch["key"]["id"], bad_key, "kept");
    assert!(ch["max_concurrency"].is_null());
    let mut edit = gw.serve(input(up, Some("sk-good")));
    edit["name"] = json!("renamed");
    let (s, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(edit))
        .await;
    assert_eq!(s, 200, "{ch}");
    assert_ne!(ch["key"]["id"], bad_key, "replaced");
    assert_eq!(ch["key"]["hint"], "…good");
    assert!(ch["runtime"]["cooling_until"].is_null());

    // Requests go through, under the client name and the alias.
    assert_eq!(gw.chat("m-a").await, 200);
    assert_eq!(gw.chat("alias").await, 200);

    // Disable takes the upstream out of routing at once.
    let (s, ch) = gw
        .admin(
            Method::PATCH,
            &format!("/upstreams/{id}"),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(ch["runtime"]["serving"], false);
    assert_eq!(gw.chat("m-a").await, 404);

    // A disabled upstream can still be tested, on any of its models and
    // streamed; the test is logged as one, under the client's name.
    let (s, t) = gw
        .admin(
            Method::POST,
            &format!("/upstreams/{id}/test"),
            Some(json!({"model": "alias", "stream": true})),
        )
        .await;
    assert_eq!(s, 200, "{t}");
    assert_eq!(t["ok"], true, "{t}");
    assert_eq!(t["reply"], "ok");
    assert_eq!(t["stream"], true);
    let rid = t["request_id"].as_str().unwrap().to_owned();
    let mut row = Value::Null;
    for _ in 0..100 {
        let (_, logs) = gw
            .admin(Method::GET, &format!("/logs?request_id={rid}"), None)
            .await;
        if let Some(r) = logs.as_array().and_then(|l| l.first()) {
            row = r.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(row["origin"], "test");
    assert_eq!(row["model"], "alias");
    assert_eq!(row["status"], 200);
    assert_eq!(row["stream"], true);

    let (s, _) = gw
        .admin(Method::DELETE, &format!("/upstreams/{id}"), None)
        .await;
    assert_eq!(s, 204);
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    assert_eq!(list, json!([]));
    let (_, audit) = gw.admin(Method::GET, "/audit", None).await;
    let actions: Vec<&str> = audit
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["action"].as_str())
        .filter(|a| a.starts_with("upstream."))
        .collect();
    assert_eq!(
        actions,
        [
            "upstream.delete",
            "upstream.disable",
            "upstream.update",
            "upstream.update",
            "upstream.create"
        ]
    );
}

#[tokio::test]
async fn a_batch_makes_one_upstream_per_key() {
    let up = mock().await;
    let gw = Gw::new().await;
    let (_, g) = gw
        .admin(Method::POST, "/groups", Some(json!({"name": "team"})))
        .await;
    let gid = g["id"].as_i64().unwrap();
    let mut upstream = input(up, None);
    upstream["name"] = json!("pool");
    upstream["groups"] = json!([{"id": gid, "priority": 3}]);
    upstream["tags"] = json!([{"key": "region", "value": "us"}]);
    let (s, made) = gw
        .admin(
            Method::POST,
            "/upstreams/batch",
            Some(json!({"upstream": upstream, "keys": ["sk-good", " sk-bad ", ""]})),
        )
        .await;
    assert_eq!(s, 201, "{made}");
    let made = made.as_array().unwrap();
    let names: Vec<&str> = made.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["pool", "pool-2"], "blank lines skipped");
    for c in made {
        assert_eq!(
            c["groups"],
            json!([{"id": gid, "priority": 3, "weight": 2}])
        );
        assert_eq!(c["tags"], json!([{"key": "region", "value": "us"}]));
        assert_eq!(c["max_concurrency"], 4);
    }
    assert_eq!(made[1]["key"]["hint"], "…-bad");

    // All or none: a taken name leaves nothing behind.
    let (s, _) = gw
        .admin(
            Method::POST,
            "/upstreams/batch",
            Some(json!({"upstream": upstream, "keys": ["sk-x", "sk-y"]})),
        )
        .await;
    assert_eq!(s, 400);
    let (s, _) = gw
        .admin(
            Method::POST,
            "/upstreams/batch",
            Some(json!({"upstream": upstream, "keys": []})),
        )
        .await;
    assert_eq!(s, 400, "no key");
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    let (_, audit) = gw.admin(Method::GET, "/audit?type=upstream", None).await;
    assert_eq!(audit.as_array().unwrap().len(), 2, "each one audited");
}

#[tokio::test]
async fn groups_are_set_with_the_upstream() {
    let up = mock().await;
    let gw = Gw::new().await;
    let (_, g) = gw
        .admin(Method::POST, "/groups", Some(json!({"name": "team"})))
        .await;
    let gid = g["id"].as_i64().unwrap();

    // A bare id joins at the default place; a place can be given.
    let mut body = input(up, Some("sk-good"));
    body["groups"] = json!([gid]);
    let (s, ch) = gw.admin(Method::POST, "/upstreams", Some(body)).await;
    assert_eq!(s, 201);
    assert_eq!(
        ch["groups"],
        json!([{"id": gid, "priority": 0, "weight": 2}])
    );
    let id = ch["id"].as_i64().unwrap();

    // Moving it in the group; a place left out stays as it was.
    let mut body = input(up, None);
    body["groups"] = json!([{"id": gid, "priority": 5}]);
    let (_, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(body))
        .await;
    assert_eq!(
        ch["groups"],
        json!([{"id": gid, "priority": 5, "weight": 2}])
    );
    let mut body = input(up, None);
    body["groups"] = json!([{"id": gid, "weight": 3}]);
    let (_, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(body))
        .await;
    assert_eq!(
        ch["groups"],
        json!([{"id": gid, "priority": 5, "weight": 3}])
    );

    let mut body = input(up, None);
    body["groups"] = json!([]);
    let (_, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(body))
        .await;
    assert_eq!(ch["groups"], json!([]));

    let mut body = input(up, Some("sk-good"));
    body["name"] = json!("other");
    body["groups"] = json!([gid + 100]);
    let (s, _) = gw.admin(Method::POST, "/upstreams", Some(body)).await;
    assert_eq!(s, 400, "unknown group");
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "nothing was created");
}

#[tokio::test]
async fn tags_are_set_with_the_upstream() {
    let up = mock().await;
    let gw = Gw::new().await;
    let mut body = input(up, Some("sk-good"));
    body["tags"] =
        json!([{"key": "region", "value": " us-west "}, {"key": "billing", "value": "card"}]);
    let (s, ch) = gw.admin(Method::POST, "/upstreams", Some(body)).await;
    assert_eq!(s, 201, "{ch}");
    assert_eq!(
        ch["tags"],
        json!([{"key": "billing", "value": "card"}, {"key": "region", "value": "us-west"}])
    );
    let id = ch["id"].as_i64().unwrap();
    let (_, keys) = gw.admin(Method::GET, "/upstreams/tags", None).await;
    assert_eq!(keys[1], json!({"key": "region", "values": ["us-west"]}));

    // Saving without tags clears them; bad tags change nothing.
    let mut body = input(up, None);
    body["name"] = json!("renamed");
    body["tags"] = json!([{"key": "a", "value": "1"}, {"key": "A", "value": "2"}]);
    let (s, _) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(body.clone()))
        .await;
    assert_eq!(s, 400, "one value per key");
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    assert_eq!(list[0]["name"], "main", "nothing was saved");
    body["tags"] = json!([]);
    let (_, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(body))
        .await;
    assert_eq!(ch["tags"], json!([]));
}

/// Upstream with two accounts: `sk-full` serves `m-a` and `m-b`;
/// `sk-part` only `m-a`, and answers `m-b` as OpenAI does for a model the
/// account cannot use.
async fn partial_upstream() -> SocketAddr {
    fn key(h: &HeaderMap) -> String {
        h.get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .trim_start_matches("Bearer ")
            .to_owned()
    }
    let app = Router::new()
        .route(
            "/v1/models",
            get(|h: HeaderMap| async move {
                let ids: &[&str] = if key(&h) == "sk-full" {
                    &["m-a", "m-b"]
                } else {
                    &["m-a"]
                };
                axum::Json(json!({
                    "data": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                if body["model"] == "m-b" && key(&h) != "sk-full" {
                    return (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"error": {
                            "message": "The model `m-b` does not exist or you do not have access to it.",
                            "code": "model_not_found"
                        }})),
                    )
                        .into_response();
                }
                axum::Json(common::chat_reply("x", key(&h)))
                .into_response()
            }),
        );
    common::serve(app).await
}

#[tokio::test]
async fn a_upstream_missing_a_model_is_passed_over_for_it_only() {
    let up = partial_upstream().await;
    let gw = Gw::new().await;
    let upstream = json!({
        "name": "mixed",
        "protocol": "openai_chat",
        "base_url": format!("http://{up}"),
        "models": [{"model": "m-a"}, {"model": "m-b"}],
    });
    let (s, made) = gw
        .admin(
            Method::POST,
            "/upstreams/batch",
            Some(json!({"upstream": gw.serve(upstream), "keys": ["sk-part", "sk-full"]})),
        )
        .await;
    assert_eq!(s, 201, "{made}");
    let part = made[0]["id"].as_i64().unwrap();

    // Whichever upstream goes first, m-b is always answered: the partial
    // one's "no such model" moves the request to the full one.
    for _ in 0..4 {
        assert_eq!(gw.chat("m-b").await, 200);
    }
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    let lacking: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| {
            !c["runtime"]["missing_models"]
                .as_array()
                .unwrap()
                .is_empty()
        })
        .collect();
    assert_eq!(lacking.len(), 1);
    assert_eq!(lacking[0]["id"], part);
    assert_eq!(lacking[0]["runtime"]["missing_models"][0]["model"], "m-b");
    assert!(
        lacking[0]["runtime"]["cooling_until"].is_null(),
        "the upstream is not cooled"
    );
    // The partial upstream still serves m-a.
    for _ in 0..2 {
        assert_eq!(gw.chat("m-a").await, 200);
    }

    // Testing the missing model says so, without cooling the key.
    let (s, t) = gw
        .admin(
            Method::POST,
            &format!("/upstreams/{part}/test"),
            Some(json!({"model": "m-b"})),
        )
        .await;
    assert_eq!(s, 200, "{t}");
    assert_eq!(
        (t["ok"].clone(), t["status"].clone()),
        (json!(false), json!(404))
    );
    let (_, list) = gw.admin(Method::GET, "/upstreams", None).await;
    let ch = list
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == part)
        .unwrap();
    assert!(ch["runtime"]["cooling_until"].is_null());
    // A model the upstream does not serve can be tried before adding it:
    // it is sent upstream as it is.
    let (s, t) = gw
        .admin(
            Method::POST,
            &format!("/upstreams/{part}/test"),
            Some(json!({"model": "m-new"})),
        )
        .await;
    assert_eq!(s, 200, "{t}");
    assert_eq!(
        (t["model"].clone(), t["ok"].clone()),
        (json!("m-new"), json!(true))
    );
}

#[tokio::test]
async fn upstream_history_says_who_from_where_and_what_changed() {
    let up = mock().await;
    let gw = Gw::new().await;

    // A script with the admin token creates the upstream.
    let r =
        gw.c.post(format!("{}/api/admin/upstreams", gw.base))
            .bearer_auth(ADMIN)
            .header("user-agent", "deploy-script/1.0")
            .json(&input(up, Some("sk-good")))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 201);
    let ch: Value = r.json().await.unwrap();
    let id = ch["id"].as_i64().unwrap();
    assert!(ch["created_at"].as_i64().unwrap() > 0);

    // The console, signed in with cookies, edits it.
    let ua = "Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0";
    let (s, _) = gw
        .admin(
            Method::POST,
            "/members",
            Some(json!({"username": "ann", "password": "long enough", "role": "owner"})),
        )
        .await;
    assert_eq!(s, 201);
    let login =
        gw.c.post(format!("{}/api/admin/session", gw.base))
            .header("user-agent", ua)
            .json(&json!({"username": "ann", "password": "long enough"}))
            .send()
            .await
            .unwrap();
    assert_eq!(login.status(), 204);
    let access = login
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|c| c.starts_with("fastllm_access="))
        .and_then(|c| c.split(';').next())
        .unwrap()
        .to_owned();
    let mut edit = input(up, None);
    edit["remark"] = json!("rotated");
    let r =
        gw.c.put(format!("{}/api/admin/upstreams/{id}", gw.base))
            .header("user-agent", ua)
            .header("cookie", access)
            .json(&edit)
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 200);

    let (_, history) = gw
        .admin(Method::GET, &format!("/upstreams/{id}/history"), None)
        .await;
    let h = history.as_array().unwrap();
    assert_eq!(h.len(), 2);
    let (update, create) = (&h[0], &h[1]);
    assert_eq!(create["action"], "upstream.create");
    assert_eq!(create["source"], "api");
    assert_eq!(create["client"], "deploy-script/1.0");
    assert_eq!(create["changes"], json!([]));
    assert_eq!(update["action"], "upstream.update");
    assert_eq!(update["source"], "web");
    assert!(update["client"].as_str().unwrap().contains("Firefox"));
    assert_eq!(
        update["changes"],
        json!([{"field": "remark", "from": null, "to": "rotated"}]),
        "only what was edited; timestamps and runtime state are not changes"
    );
}

/// Upstream whose listing is whatever `listed` holds; chat answers for
/// any model.
async fn listing_upstream(listed: Arc<std::sync::Mutex<Vec<&'static str>>>) -> SocketAddr {
    let app = Router::new()
        .route(
            "/v1/models",
            get(move || {
                let ids = listed.lock().unwrap().clone();
                async move {
                    axum::Json(json!({
                        "data": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()
                    }))
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|| async { axum::Json(common::chat_reply("x", "ok")) }),
        );
    common::serve(app).await
}

#[tokio::test]
async fn a_model_the_upstream_stops_listing_is_skipped_until_removed_or_kept() {
    let listed = Arc::new(std::sync::Mutex::new(vec!["m-a", "m-b", "m-c"]));
    let up = listing_upstream(listed.clone()).await;
    let gw = Gw::new().await;
    let upstream = json!({
        "name": "listed",
        "protocol": "openai_chat",
        "base_url": format!("http://{up}"),
        "models": [{"model": "m-a"}, {"model": "alias", "upstream_model": "m-b"}, {"model": "old"}],
        "key": "sk-x",
    });
    let (s, ch) = gw
        .admin(Method::POST, "/upstreams", Some(gw.serve(upstream)))
        .await;
    assert_eq!(s, 201, "{ch}");
    let id = ch["id"].as_i64().unwrap();
    assert!(ch["listing"]["checked_at"].is_null());
    // Never checked: every model is routed.
    assert_eq!(gw.chat("old").await, 200);

    // The check compares by upstream name: the alias's m-b is listed, old
    // is not, m-c is new.
    let check = format!("/upstreams/{id}/listing/check");
    let (s, ch) = gw.admin(Method::POST, &check, None).await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["listing"]["listed"], 3);
    assert_eq!(ch["listing"]["delisted"], json!(["old"]));
    assert_eq!(ch["listing"]["new_models"], json!(["m-c"]));
    assert_eq!(ch["models"].as_array().unwrap().len(), 3, "nothing changed");

    // Requests for old now skip the upstream, and say why.
    let r =
        gw.c.post(format!("{}/v1/chat/completions", gw.base))
            .bearer_auth(common::CLIENT_KEY)
            .json(&json!({"model": "old", "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 404);
    let err: Value = r.json().await.unwrap();
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no longer listed by its upstream"),
        "{err}"
    );
    assert_eq!(gw.chat("m-a").await, 200);
    assert_eq!(gw.chat("alias").await, 200);
    // An admin can still test it.
    let (_, t) = gw
        .admin(
            Method::POST,
            &format!("/upstreams/{id}/test"),
            Some(json!({"model": "old"})),
        )
        .await;
    assert_eq!(t["ok"], true, "{t}");

    // Answers must come from the last check.
    let apply = format!("/upstreams/{id}/listing/apply");
    let (s, _) = gw
        .admin(Method::POST, &apply, Some(json!({"remove": ["m-a"]})))
        .await;
    assert_eq!(s, 400);

    // Keep old, ignore m-c: old is routed again, nothing is offered.
    let (s, ch) = gw
        .admin(
            Method::POST,
            &apply,
            Some(json!({"keep": ["old"], "ignore": ["m-c"]})),
        )
        .await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["listing"]["delisted"], json!([]));
    assert_eq!(ch["listing"]["new_models"], json!([]));
    assert_eq!(gw.chat("old").await, 200);

    // Editing the upstream keeps the listing and the answers.
    let (_, ch) = gw.admin(Method::GET, "/upstreams", None).await;
    let edit = json!({
        "name": "listed",
        "protocol": "openai_chat",
        "base_url": format!("http://{up}"),
        "models": ch[0]["models"],
        "remark": "edited",
        "groups": [gw.group],
    });
    let (s, ch) = gw
        .admin(Method::PUT, &format!("/upstreams/{id}"), Some(edit.clone()))
        .await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["listing"]["kept"], json!(["old"]));

    // The upstream drops m-a and adds m-d; removing m-a and adding m-d
    // changes the upstream's models.
    *listed.lock().unwrap() = vec!["m-b", "m-c", "m-d"];
    // A new check reports the kept and the ignored models again: an
    // answer lasts one check.
    let (_, ch) = gw.admin(Method::POST, &check, None).await;
    assert_eq!(ch["listing"]["delisted"], json!(["m-a", "old"]));
    assert_eq!(ch["listing"]["kept"], json!([]));
    assert_eq!(ch["listing"]["ignored"], json!([]));
    assert_eq!(ch["listing"]["new_models"], json!(["m-c", "m-d"]));
    assert_eq!(gw.chat("old").await, 404);
    let (s, ch) = gw
        .admin(
            Method::POST,
            &apply,
            Some(json!({"remove": ["m-a"], "add": ["m-d"]})),
        )
        .await;
    assert_eq!(s, 200, "{ch}");
    let names: Vec<&str> = ch["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["model"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["alias", "m-d", "old"]);
    assert_eq!(gw.chat("m-a").await, 404);
    assert_eq!(gw.chat("m-d").await, 200);
    let (_, history) = gw
        .admin(Method::GET, &format!("/upstreams/{id}/history"), None)
        .await;
    assert_eq!(
        history[0]["action"], "upstream.update",
        "the change is audited"
    );

    // Any model can be deleted from the upstream; its last one cannot.
    let (s, ch) = gw
        .admin(Method::DELETE, &format!("/upstreams/{id}/models/old"), None)
        .await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["models"].as_array().unwrap().len(), 2);
    assert_eq!(
        ch["listing"]["kept"],
        json!([]),
        "no answer about a model gone"
    );
    assert_eq!(gw.chat("old").await, 404);
    let (s, _) = gw
        .admin(
            Method::DELETE,
            &format!("/upstreams/{id}/models/nope"),
            None,
        )
        .await;
    assert_eq!(s, 404);
    let (s, _) = gw
        .admin(
            Method::DELETE,
            &format!("/upstreams/{id}/models/alias"),
            None,
        )
        .await;
    assert_eq!(s, 200);
    let (s, _) = gw
        .admin(Method::DELETE, &format!("/upstreams/{id}/models/m-d"), None)
        .await;
    assert_eq!(s, 400, "the last model stays");

    // An empty listing is refused, not taken as "everything is gone".
    *listed.lock().unwrap() = vec![];
    let (s, _) = gw.admin(Method::POST, &check, None).await;
    assert_eq!(s, 400);
    assert_eq!(gw.chat("m-d").await, 200);
}
