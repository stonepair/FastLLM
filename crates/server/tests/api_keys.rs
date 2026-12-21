//! Client API keys end to end: created through the admin API, used on the
//! relay, revoked, and the relay refusing everyone without one.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::{NewUpstream, Store};
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

/// Upstream that answers every chat request and echoes the credential it
/// was sent, so tests can check the client's API key never reaches it.
async fn mock() -> SocketAddr {
    let app = Router::new().fallback(post(|headers: HeaderMap| async move {
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        axum::Json(common::chat_reply("m", auth))
    }));
    common::serve(app).await
}

async fn store_with_upstream(up: SocketAddr) -> Store {
    let store = common::memory_store().await;
    store
        .upsert(&NewUpstream {
            name: "up".into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: format!("http://{up}"),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::from_iter([("allow_conversion".into(), json!(false))]),
            remark: None,
            models: vec![("m".into(), None)],
            key: Some("upstream-key".into()),
        })
        .await
        .unwrap();
    // API keys must be limited to a group: `everything` (id 1) holds the
    // one upstream.
    let groups = store.groups();
    let gid = groups.create("everything", None).await.unwrap();
    assert_eq!(gid, GROUP);
    groups
        .add_upstream(
            &fastllm_store::GroupRef::Id(gid),
            &fastllm_store::UpstreamRef::Name("up".into()),
            fastllm_store::DEFAULT_PLACE,
        )
        .await
        .unwrap();
    // Every API key is billed: `acme` (postpaid, may use the group) pays
    // for the ones these tests create.
    let acme = store.api_keys().account_for_test("acme").await.unwrap();
    assert_eq!(acme, ACCOUNT);
    store
        .billing()
        .set_account_groups(acme, &[gid])
        .await
        .unwrap();
    store
}

/// The group every API key in these tests is limited to.
const GROUP: i64 = 1;
/// The account billed for the API keys these tests create.
const ACCOUNT: i64 = 2;

fn settings(listen: &'static str) -> Settings {
    Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some(listen.to_owned()),
        _ => None,
    })
    .unwrap()
}

async fn serve(state: Arc<AppState>) -> String {
    let addr = common::serve(fastllm_server::app(state)).await;
    format!("http://{addr}")
}

async fn chat(c: &reqwest::Client, base: &str, api_key: &str) -> reqwest::Response {
    c.post(format!("{base}/v1/chat/completions"))
        .bearer_auth(api_key)
        .json(&json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
}

/// Creates an API key through the admin API, billed to the signed-in
/// admin's own account (the only one it can be); bodies without
/// `groups` get the test group, so each test states only what it is
/// about.
async fn create_api_key(c: &reqwest::Client, base: &str, mut body: Value) -> reqwest::Response {
    if let Some(o) = body.as_object_mut()
        && !o.is_empty()
    {
        o.entry("groups").or_insert(json!([GROUP]));
    }
    c.post(format!("{base}/api/admin/api-keys"))
        .bearer_auth(ADMIN)
        .json(&body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn api_key_lifecycle_through_the_admin_api() {
    let store = store_with_upstream(mock().await).await;
    // Seed one API key so the relay is not open from the start.
    store
        .api_keys()
        .create_for_test("seed", None)
        .await
        .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(
        AppState::new(store, settings("0.0.0.0:8080"))
            .await
            .unwrap(),
    );
    let base = serve(state.clone()).await;
    let c = reqwest::Client::new();

    // Create: the secret comes back once, with the right shape.
    let r = create_api_key(&c, &base, json!({"name": "ci"})).await;
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    let secret = created["secret"].as_str().unwrap().to_owned();
    let id = created["api_key"]["id"].as_i64().unwrap();
    assert!(secret.starts_with("sk-fastllm-"), "{secret}");
    assert_eq!(secret.len(), "sk-fastllm-".len() + 48);
    assert!(
        created["api_key"]["hint"]
            .as_str()
            .unwrap()
            .ends_with(&secret[secret.len() - 4..])
    );

    // The console can see the new key's routable models without its secret.
    let models = c
        .get(format!("{base}/api/admin/api-keys/{id}/models"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), 200);
    assert_eq!(
        models.json::<Value>().await.unwrap(),
        json!({"openai_chat": ["m"]})
    );

    // Usable at once, and the upstream sees the upstream key, not ours.
    let r = chat(&c, &base, &secret).await;
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "Bearer upstream-key");

    // Listing never includes a secret.
    let list = c
        .get(format!("{base}/api/admin/api-keys"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!list.contains(&secret));
    assert!(list.contains("\"name\":\"ci\""));

    // Disable: refused on the very next request, in the client's format.
    let r = c
        .patch(format!("{base}/api/admin/api-keys/{id}"))
        .bearer_auth(ADMIN)
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = chat(&c, &base, &secret).await;
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error"]["type"], "authentication_error");

    let models = c
        .get(format!("{base}/api/admin/api-keys/{id}/models"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), 200);
    assert_eq!(models.json::<Value>().await.unwrap(), json!({}));

    // Re-enable, then delete.
    c.patch(format!("{base}/api/admin/api-keys/{id}"))
        .bearer_auth(ADMIN)
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(chat(&c, &base, &secret).await.status(), 200);
    let r = c
        .delete(format!("{base}/api/admin/api-keys/{id}"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(chat(&c, &base, &secret).await.status(), 401);

    // Removing every API key locks the relay; it never falls back to open.
    let seed = state_api_keys(&c, &base).await;
    for id in seed {
        c.delete(format!("{base}/api/admin/api-keys/{id}"))
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap();
    }
    assert_eq!(state.api_key_count(), 0);
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "m", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "no credentials left must not mean open");
    let r = c
        .delete(format!("{base}/api/admin/api-keys/{id}"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

async fn state_api_keys(c: &reqwest::Client, base: &str) -> Vec<i64> {
    let v: Value = c
        .get(format!("{base}/api/admin/api-keys"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn usage_is_written_back_on_flush() {
    let store = store_with_upstream(mock().await).await;
    let created = store.api_keys().create_for_test("t", None).await.unwrap();
    let api_keys = store.api_keys();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(AppState::new(store, settings("127.0.0.1:0")).await.unwrap());
    let base = serve(state.clone()).await;
    let c = reqwest::Client::new();

    assert_eq!(chat(&c, &base, &created.api_key).await.status(), 200);
    assert_eq!(
        api_keys.list().await.unwrap()[0].last_used_at,
        None,
        "not on the hot path"
    );
    assert_eq!(state.flush_api_key_usage().await.unwrap(), 1);
    assert!(api_keys.list().await.unwrap()[0].last_used_at.is_some());
}

#[tokio::test]
async fn create_validates_input() {
    let store = store_with_upstream(mock().await).await;
    store
        .api_keys()
        .create_for_test("seed", None)
        .await
        .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(AppState::new(store, settings("127.0.0.1:0")).await.unwrap());
    let base = serve(state).await;
    let c = reqwest::Client::new();

    for body in [
        json!({"name": ""}),
        json!({"name": "x", "expires_at": 1}),
        json!({"name": "x", "unknown": true}),
        json!({}),
        // Every API key must be limited to a group.
        json!({"name": "x", "groups": []}),
        json!({"name": "x", "groups": null}),
    ] {
        let r = create_api_key(&c, &base, body.clone()).await;
        assert_eq!(r.status(), 400, "{body}");
    }
    // Only for the caller's own account: not a customer's, not the
    // platform's.
    for other in [ACCOUNT, 1] {
        let r = create_api_key(&c, &base, json!({"name": "x", "user_id": other})).await;
        assert_eq!(r.status(), 403, "{other}");
    }
    let r = create_api_key(&c, &base, json!({"name": "x", "expires_at": null})).await;
    assert_eq!(r.status(), 201);
    // Billed to the admin's own account, named or not.
    let made: Value = r.json().await.unwrap();
    let own = made["api_key"]["user_id"].as_i64().unwrap();
    assert!(own > ACCOUNT, "{made}");
    let r = create_api_key(&c, &base, json!({"name": "mine", "user_id": own})).await;
    assert_eq!(r.status(), 201);
    // Who pays cannot change afterwards.
    let id = made["api_key"]["id"].as_i64().unwrap();
    let r = c
        .patch(format!("{base}/api/admin/api-keys/{id}"))
        .bearer_auth(ADMIN)
        .json(&json!({"user_id": ACCOUNT}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = c
        .patch(format!("{base}/api/admin/api-keys/{id}"))
        .bearer_auth(ADMIN)
        .json(&json!({"user_id": own, "name": "renamed"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "the same account is no change");
    // API key routes require admin credentials like every admin route.
    let r = c
        .get(format!("{base}/api/admin/api-keys"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

/// There is no open relay: without an API key every request is refused,
/// on any address, and the old ways to serve unbilled are refused at
/// startup.
#[tokio::test]
async fn without_an_api_key_every_request_is_refused() {
    let store = store_with_upstream(mock().await).await;
    let state = Arc::new(
        AppState::new(store, settings("0.0.0.0:0"))
            .await
            .expect("starts with no API key"),
    );
    let base = serve(state).await;
    let c = reqwest::Client::new();
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = chat(&c, &base, "anything").await;
    assert_eq!(r.status(), 401);

    for removed in ["FASTLLM_API_KEYS", "FASTLLM_ALLOW_OPEN_RELAY"] {
        let err = Settings::from_lookup(|k| (k == removed).then(|| "1".to_owned()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no longer supported"), "{err}");
    }
}

#[tokio::test]
async fn api_keys_can_be_renamed_given_an_expiry_and_report_usage() {
    let store = store_with_upstream(mock().await).await;
    store
        .api_keys()
        .create_for_test("seed", None)
        .await
        .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(AppState::new(store, settings("127.0.0.1:0")).await.unwrap());
    state.start_request_log();
    let base = serve(state.clone()).await;
    let c = reqwest::Client::new();
    let admin = |m: reqwest::Method, path: &str| {
        c.request(m, format!("{base}/api/admin{path}"))
            .bearer_auth(ADMIN)
    };

    let created: Value = create_api_key(&c, &base, json!({"name": "app"}))
        .await
        .json()
        .await
        .unwrap();
    let id = created["api_key"]["id"].as_i64().unwrap();
    let secret = created["secret"].as_str().unwrap().to_owned();
    assert_eq!(chat(&c, &base, &secret).await.status(), 200);

    // Usage over the last day shows up in the list (rows are batched).
    let mut row = Value::Null;
    for _ in 0..50 {
        let list: Value = admin(reqwest::Method::GET, "/api-keys")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        row = list
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
            .clone();
        if row["usage"]["requests"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(row["usage"]["requests"], 1, "{row}");

    // Rename and set an expiry in one edit.
    let soon = chrono::Utc::now().timestamp() + 3600;
    let r = admin(reqwest::Method::PATCH, &format!("/api-keys/{id}"))
        .json(&json!({"name": "  app-prod ", "expires_at": soon}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let t: Value = r.json().await.unwrap();
    assert_eq!(
        (t["name"].as_str(), t["expires_at"].as_i64()),
        (Some("app-prod"), Some(soon))
    );

    // A past expiry is refused; `null` clears it.
    let r = admin(reqwest::Method::PATCH, &format!("/api-keys/{id}"))
        .json(&json!({"expires_at": soon - 7200}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = admin(reqwest::Method::PATCH, &format!("/api-keys/{id}"))
        .json(&json!({"expires_at": null}))
        .send()
        .await
        .unwrap();
    let t: Value = r.json().await.unwrap();
    assert!(t["expires_at"].is_null());

    // History lists only real edits.
    let history: Value = admin(reqwest::Method::GET, &format!("/api-keys/{id}/history"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let actions: Vec<&str> = history
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        ["api_key.update", "api_key.update", "api_key.create"]
    );
    let fields: Vec<&str> = history[1]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["expires_at", "name"]);
}

#[tokio::test]
async fn an_api_key_can_be_copied_again_and_that_is_audited() {
    let store = store_with_upstream(mock().await).await;
    // An API key as made before secrets were kept: no secret stored.
    let old = store.api_keys().create_for_test("old", None).await.unwrap();
    store.forget_api_key_secret_for_test(old.record.id).await;
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(
        AppState::new(store.clone(), settings("127.0.0.1:0"))
            .await
            .unwrap(),
    );
    let base = serve(state).await;
    let c = reqwest::Client::new();
    let created: Value = create_api_key(&c, &base, json!({"name": "new"}))
        .await
        .json()
        .await
        .unwrap();
    let id = created["api_key"]["id"].as_i64().unwrap();
    let secret = created["secret"].as_str().unwrap();

    let copy = |id: i64| {
        let c = c.clone();
        let base = base.clone();
        async move {
            c.post(format!("{base}/api/admin/api-keys/{id}/secret"))
                .bearer_auth(ADMIN)
                .send()
                .await
                .unwrap()
        }
    };
    let r = copy(id).await;
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["secret"], secret);

    // Stored sealed, never in the clear.
    let raw: Vec<u8> = sqlx_free_secret(&store, id).await;
    assert!(!String::from_utf8_lossy(&raw).contains(secret));

    // An old API key has nothing to copy.
    let v: Value = copy(old.record.id).await.json().await.unwrap();
    assert!(v["secret"].is_null());

    // Reading it is in the API key's history.
    let h: Value = c
        .get(format!("{base}/api/admin/api-keys/{id}/history"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        h.as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "api_key.reveal"),
        "{h}"
    );
}

/// The sealed bytes in the database, through the store's own export.
async fn sqlx_free_secret(store: &Store, id: i64) -> Vec<u8> {
    store.raw_api_key_secret_for_test(id).await
}

#[tokio::test]
async fn the_list_filters_search_accounts_and_groups() {
    let store = store_with_upstream(mock().await).await;
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(AppState::new(store, settings("127.0.0.1:0")).await.unwrap());
    // Two API keys of the customer `acme`, made as its own members (or
    // the CLI) would: the admin API makes them for the admin's account.
    for name in ["a", "b"] {
        state
            .api_key_for_test(name, ACCOUNT, &[GROUP], None)
            .await
            .unwrap();
    }
    let base = serve(state).await;
    let c = reqwest::Client::new();
    let get = |path: &'static str| {
        let (c, base) = (c.clone(), base.clone());
        async move {
            let r = c
                .get(format!("{base}/api/admin/api-keys/{path}"))
                .bearer_auth(ADMIN)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200, "{path}");
            r.json::<Vec<Value>>().await.unwrap()
        }
    };

    // Only accounts and groups that have API keys, with how many.
    let accounts = get("accounts").await;
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["id"], ACCOUNT);
    assert_eq!(accounts[0]["name"], "acme");
    assert_eq!(accounts[0]["api_keys"], 2);
    assert!(accounts[0]["kind"].is_string());
    assert_eq!(get("accounts?name=CM").await.len(), 1);
    assert!(get("accounts?name=zzz").await.is_empty());
    // A `%` is searched for, not a wildcard.
    assert!(get("accounts?name=%25").await.is_empty());

    let groups = get("groups?name=every").await;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["id"], GROUP);
    assert_eq!(groups[0]["api_keys"], 2);
    assert!(groups[0]["kind"].is_null());
    assert_eq!(get("groups?limit=1").await.len(), 1);
    // Paged: past the last one, nothing.
    assert_eq!(get("groups?offset=0&limit=1").await.len(), 1);
    assert!(get("groups?offset=1").await.is_empty());
    assert!(get("accounts?offset=1").await.is_empty());
    assert!(get("groups?name=zzz").await.is_empty());

    let bad = c
        .get(format!("{base}/api/admin/api-keys/groups?limit=x"))
        .bearer_auth(ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}
