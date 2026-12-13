//! Upstream groups end to end: API keys limited to groups, managed through
//! the admin API, enforced on every relay path.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::http::Uri;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::{ApiKeyScope, NewUpstream, Store};
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

/// Upstream that replies with its own name, so tests can see which upstream
/// served a request. Speaks Chat and Anthropic.
async fn mock(name: &'static str) -> SocketAddr {
    let app = Router::new().fallback(post(move |uri: Uri| async move {
        if uri.path().ends_with("/messages") {
            axum::Json(json!({
                "id": "m1", "type": "message", "role": "assistant", "model": "x",
                "content": [{"type": "text", "text": name}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 1, "output_tokens": 1},
            }))
        } else {
            axum::Json(common::chat_reply("x", name))
        }
    }));
    common::serve(app).await
}

/// An upstream; `priority` is where it sits in the groups [`gateway`] puts
/// it in.
fn upstream(
    name: &str,
    protocol: Protocol,
    up: SocketAddr,
    _priority: i64,
    models: &[&str],
) -> NewUpstream {
    NewUpstream {
        name: name.into(),
        protocol,
        provider: Provider::Generic,
        base_url: format!("http://{up}"),
        proxy: None,
        enabled: true,
        settings: serde_json::Map::new(),
        remark: None,
        models: models.iter().map(|m| ((*m).to_owned(), None)).collect(),
        key: Some("k".into()),
    }
}

struct Gw {
    base: String,
    store: Store,
    state: Arc<AppState>,
    c: reqwest::Client,
}

impl Gw {
    /// Picks up changes made directly in the store, as SIGHUP would.
    async fn reload(&self) {
        self.state.reload().await.unwrap();
    }

    async fn chat(&self, api_key: &str, model: &str) -> (u16, String) {
        let r = self
            .c
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(api_key)
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        let who = v["choices"][0]["message"]["content"]
            .as_str()
            .or(v["error"]["message"].as_str())
            .unwrap_or_default()
            .to_owned();
        (status, who)
    }

    async fn models(&self, api_key: &str) -> Vec<String> {
        let v: Value = self
            .c
            .get(format!("{}/v1/models", self.base))
            .bearer_auth(api_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn admin(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> reqwest::Response {
        let mut req = self
            .c
            .request(method, format!("{}/api/admin{path}", self.base))
            .bearer_auth(ADMIN);
        if let Some(b) = body {
            req = req.json(&b);
        }
        req.send().await.unwrap()
    }
}

/// Upstreams: `public` (chat, models a, shared), `team` (chat, models b,
/// shared) and `claude` (anthropic, model c). Group 1 `team` holds `team`
/// (priority 1) and `claude` (0); the seed API key's group `all-seed`
/// holds every upstream, `public` at priority 9 and `team` at 1.
async fn gateway() -> (Gw, i64) {
    let store = common::memory_store().await;
    store
        .upsert(&upstream(
            "public",
            Protocol::OpenAiChat,
            mock("public").await,
            9,
            &["a", "shared"],
        ))
        .await
        .unwrap();
    let team = store
        .upsert(&upstream(
            "team",
            Protocol::OpenAiChat,
            mock("team").await,
            1,
            &["b", "shared"],
        ))
        .await
        .unwrap();
    let claude = store
        .upsert(&upstream(
            "claude",
            Protocol::Anthropic,
            mock("claude").await,
            0,
            &["c"],
        ))
        .await
        .unwrap();
    let groups = store.groups();
    let gid = groups.create("team", None).await.unwrap();
    for (ch, priority) in [(team, 1), (claude, 0)] {
        groups
            .add_upstream(
                &fastllm_store::GroupRef::Id(gid),
                &fastllm_store::UpstreamRef::Id(ch),
                at(priority),
            )
            .await
            .unwrap();
    }
    // Keep the relay closed from the start.
    store
        .api_keys()
        .create_for_test("seed", None)
        .await
        .unwrap();
    for (name, priority) in [("public", 9), ("team", 1)] {
        groups
            .add_upstream(
                &fastllm_store::GroupRef::Name("all-seed".into()),
                &fastllm_store::UpstreamRef::Name(name.into()),
                at(priority),
            )
            .await
            .unwrap();
    }
    // The account billed for API keys the tests create; it may use `team`.
    let acct = store.api_keys().account_for_test("acme").await.unwrap();
    assert_eq!(acct, ACCOUNT);
    store
        .billing()
        .set_account_groups(acct, &[gid])
        .await
        .unwrap();

    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(AppState::new(store.clone(), settings).await.unwrap());
    let addr = common::serve(fastllm_server::app(state.clone())).await;
    (
        Gw {
            base: format!("http://{addr}"),
            store,
            state,
            c: reqwest::Client::new(),
        },
        gid,
    )
}

fn at(priority: i64) -> fastllm_store::Place {
    fastllm_store::Place {
        priority,
        weight: 1,
    }
}

/// The account `gateway` makes for the tests' API keys (after the seed's).
const ACCOUNT: i64 = 3;

#[tokio::test]
async fn scoped_api_keys_reach_only_their_upstreams() {
    let (gw, gid) = gateway().await;
    let api_keys = gw.store.api_keys();
    let all = api_keys.create_for_test("all", None).await.unwrap().api_key;
    // Its group `all-all` holds every upstream; order it like the seed's.
    for (name, priority) in [("public", 9), ("team", 1)] {
        gw.store
            .groups()
            .add_upstream(
                &fastllm_store::GroupRef::Name("all-all".into()),
                &fastllm_store::UpstreamRef::Name(name.into()),
                at(priority),
            )
            .await
            .unwrap();
    }
    let acct = api_keys.account_for_test("team").await.unwrap();
    gw.store
        .billing()
        .set_account_groups(acct, &[gid])
        .await
        .unwrap();
    let team = api_keys
        .create_scoped("team", None, &ApiKeyScope::Groups(vec![gid]), acct)
        .await
        .unwrap()
        .api_key;
    gw.reload().await;

    // Every upstream: `shared` goes to the one first in that group.
    assert_eq!(gw.chat(&all, "a").await, (200, "public".into()));
    assert_eq!(gw.chat(&all, "shared").await, (200, "public".into()));
    assert_eq!(gw.models(&all).await, ["a", "b", "c", "shared"]);

    // The team's group: `shared` goes to the team upstream, public is not
    // in it; `a` looks like it does not exist.
    assert_eq!(gw.chat(&team, "shared").await, (200, "team".into()));
    assert_eq!(gw.chat(&team, "b").await, (200, "team".into()));
    let (status, msg) = gw.chat(&team, "a").await;
    assert_eq!(status, 404);
    assert_eq!(msg, "model `a` is not served by this gateway");
    assert_eq!(gw.models(&team).await, ["b", "c", "shared"]);

    // Conversion paths are scoped too: Chat -> Anthropic upstream in group.
    assert_eq!(gw.chat(&team, "c").await, (200, "claude".into()));
}

#[tokio::test]
async fn admin_changes_apply_to_the_next_request() {
    let (gw, gid) = gateway().await;
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/api-keys",
            Some(json!({"name": "t", "groups": [gid]})),
        )
        .await;
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    let api_key = created["secret"].as_str().unwrap().to_owned();
    let tid = created["api_key"]["id"].as_i64().unwrap();
    assert_eq!(created["api_key"]["groups"], json!([gid]));
    assert_eq!(gw.chat(&api_key, "a").await.0, 404);

    // Add `public` (id 1) to the group, at the default place: `a` becomes
    // reachable at once. (`shared` is not asked yet: the API key's first
    // request would bind its session to whichever upstream answered.)
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"add_upstreams": [{"id": 1}]})),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<Value>().await.unwrap()["upstreams"],
        json!([
            {"id": 1, "priority": 0, "weight": 2},
            {"id": 2, "priority": 1, "weight": 1},
            {"id": 3, "priority": 0, "weight": 1},
        ])
    );
    assert_eq!(gw.chat(&api_key, "a").await, (200, "public".into()));
    // Move it above `team` in this group: `shared` follows the group's
    // order.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"add_upstreams": [{"id": 1, "priority": 5}]})),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(gw.chat(&api_key, "shared").await, (200, "public".into()));

    // An API key cannot be widened to every upstream, or narrowed to none.
    for groups in [json!(null), json!([])] {
        let r = gw
            .admin(
                reqwest::Method::PATCH,
                &format!("/api-keys/{tid}"),
                Some(json!({"groups": groups})),
            )
            .await;
        assert_eq!(r.status(), 400, "{groups}");
    }
    assert_eq!(gw.chat(&api_key, "a").await, (200, "public".into()));

    // Enabling alone leaves the scope as it is.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(r.json::<Value>().await.unwrap()["groups"], json!([gid]));

    // Unknown groups are refused and change nothing.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/api-keys/{tid}"),
            Some(json!({"groups": [999]})),
        )
        .await;
    assert_eq!(r.status(), 404);
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/api-keys",
            Some(json!({"name": "x", "groups": [999]})),
        )
        .await;
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn the_same_upstream_leads_one_group_and_backs_up_another() {
    let (gw, gid) = gateway().await;
    // A second group: `public` first, `team` after it, the other way
    // round from what an `all-…` key would see in `team`.
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/groups",
            Some(json!({"name": "public-first", "upstreams": [
                {"id": 1, "priority": 9},
                {"id": 2, "priority": 1},
            ]})),
        )
        .await;
    assert_eq!(r.status(), 201);
    let other = r.json::<Value>().await.unwrap()["id"].as_i64().unwrap();
    // `team` leads group `team`; put `public` in it below `team`.
    gw.admin(
        reqwest::Method::PATCH,
        &format!("/groups/{gid}"),
        Some(json!({"add_upstreams": [{"id": 1, "priority": -1}]})),
    )
    .await;
    gw.store
        .billing()
        .set_account_groups(ACCOUNT, &[gid, other])
        .await
        .unwrap();
    let key = |groups: Value| {
        let gw = &gw;
        async move {
            let r = gw
                .admin(
                    reqwest::Method::POST,
                    "/api-keys",
                    Some(json!({"name": "k", "groups": groups})),
                )
                .await;
            assert_eq!(r.status(), 201);
            r.json::<Value>().await.unwrap()["secret"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let in_team = key(json!([gid])).await;
    let in_other = key(json!([other])).await;
    assert_eq!(gw.chat(&in_team, "shared").await, (200, "team".into()));
    assert_eq!(gw.chat(&in_other, "shared").await, (200, "public".into()));
    // Through both, each upstream is at its best place: public 9, team 1.
    let both = key(json!([gid, other])).await;
    assert_eq!(gw.chat(&both, "shared").await, (200, "public".into()));
    // An upstream's own view lists its place in each group.
    let list: Value = gw
        .admin(reqwest::Method::GET, "/upstreams", None)
        .await
        .json()
        .await
        .unwrap();
    let ch = list
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == 1)
        .unwrap();
    let mut places: Vec<(i64, i64)> = ch["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["id"].as_i64().unwrap(), m["priority"].as_i64().unwrap()))
        .collect();
    places.sort_unstable();
    assert!(
        places.contains(&(gid, -1)) && places.contains(&(other, 9)),
        "{places:?}"
    );
}

#[tokio::test]
async fn a_model_can_have_its_own_order_in_a_group() {
    let (gw, gid) = gateway().await;
    // Group `team`: `team` (priority 1) and, added for this, `public`
    // below it (-1). Both serve `shared`; only `public` serves `a`.
    let patch = |body: Value| {
        let gw = &gw;
        async move {
            let r = gw
                .admin(
                    reqwest::Method::PATCH,
                    &format!("/groups/{gid}"),
                    Some(body),
                )
                .await;
            let status = r.status().as_u16();
            (status, r.json::<Value>().await.unwrap())
        }
    };
    let (s, _) = patch(json!({"add_upstreams": [{"id": 1, "priority": -1}]})).await;
    assert_eq!(s, 200);
    // A new API key per check: without a session id the key is the
    // session, which would stick to the upstream that served it first.
    let first = || {
        let gw = &gw;
        async move {
            let r = gw
                .admin(
                    reqwest::Method::POST,
                    "/api-keys",
                    Some(json!({"name": "k", "groups": [gid]})),
                )
                .await;
            let key = r.json::<Value>().await.unwrap()["secret"]
                .as_str()
                .unwrap()
                .to_owned();
            gw.chat(&key, "shared").await
        }
    };
    assert_eq!(first().await, (200, "team".into()));

    // `shared` gets its own order: `public` first. Other models keep the
    // group's.
    let (s, g) = patch(json!({"model_orders": [
        {"model": "shared", "upstreams": [{"id": 1, "priority": 5}, {"id": 2, "priority": 0}]},
    ]}))
    .await;
    assert_eq!(s, 200, "{g}");
    assert_eq!(g["model_orders"][0]["model"], "shared");
    assert_eq!(
        g["model_orders"][0]["upstreams"].as_array().unwrap().len(),
        2
    );
    assert_eq!(first().await, (200, "public".into()));

    // A place left out is the upstream's in the group's order; an upstream
    // not serving the model, or not a member, is refused.
    let (s, g) = patch(json!({"model_orders": [
        {"model": "shared", "upstreams": [{"id": 1, "weight": 4}, {"id": 2, "priority": 9}]},
    ]}))
    .await;
    assert_eq!(s, 200, "{g}");
    let public = g["model_orders"][0]["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == 1)
        .unwrap()
        .clone();
    assert_eq!(
        (public["priority"].as_i64(), public["weight"].as_i64()),
        (Some(-1), Some(4))
    );
    assert_eq!(first().await, (200, "team".into()));
    let (s, _) = patch(json!({"model_orders": [
        {"model": "shared", "upstreams": [{"id": 3}]},
    ]}))
    .await;
    assert_eq!(s, 400, "claude does not serve `shared`");

    // An upstream ordered for the model goes ahead of one that joined
    // later: `public` alone ordered, `team` unordered goes last even at
    // a higher default priority.
    let (s, _) = patch(json!({"model_orders": [
        {"model": "shared", "upstreams": [{"id": 1, "priority": -5}]},
    ]}))
    .await;
    assert_eq!(s, 200);
    assert_eq!(first().await, (200, "public".into()));

    // Leaving the group drops its places; clearing sends the model back.
    let (_, g) = patch(json!({"remove_upstreams": [1]})).await;
    assert!(g["model_orders"].as_array().unwrap().is_empty(), "{g}");
    let (_, g) = patch(json!({"add_upstreams": [{"id": 1, "priority": -1}],
        "model_orders": [{"model": "shared", "upstreams": [{"id": 1, "priority": 5}]}]}))
    .await;
    assert_eq!(g["model_orders"].as_array().unwrap().len(), 1);
    let (_, g) = patch(json!({"model_orders": [{"model": "shared", "upstreams": null}]})).await;
    assert!(g["model_orders"].as_array().unwrap().is_empty());
    assert_eq!(first().await, (200, "team".into()));
}

#[tokio::test]
async fn deleting_a_group_in_use_needs_force() {
    let (gw, gid) = gateway().await;
    let acct = gw.store.api_keys().account_for_test("t").await.unwrap();
    gw.store
        .billing()
        .set_account_groups(acct, &[gid])
        .await
        .unwrap();
    let api_key = gw
        .store
        .api_keys()
        .create_scoped("t", None, &ApiKeyScope::Groups(vec![gid]), acct)
        .await
        .unwrap();
    gw.reload().await;

    let r = gw
        .admin(reqwest::Method::DELETE, &format!("/groups/{gid}"), None)
        .await;
    assert_eq!(r.status(), 409);
    let v: Value = r.json().await.unwrap();
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&api_key.record.id.to_string())
    );
    assert_eq!(gw.chat(&api_key.api_key, "b").await.0, 200, "still works");

    let r = gw
        .admin(
            reqwest::Method::DELETE,
            &format!("/groups/{gid}?force=true"),
            None,
        )
        .await;
    assert_eq!(r.status(), 204);
    // The API key is now scoped to nothing, not opened to everything.
    assert_eq!(gw.chat(&api_key.api_key, "b").await.0, 404);
    assert_eq!(gw.chat(&api_key.api_key, "a").await.0, 404);
}

#[tokio::test]
async fn group_admin_validation() {
    let (gw, _) = gateway().await;
    for body in [
        json!({"name": ""}),
        json!({"name": "42"}),
        json!({"name": "team"}),
    ] {
        let r = gw
            .admin(reqwest::Method::POST, "/groups", Some(body.clone()))
            .await;
        assert_eq!(r.status(), 400, "{body}");
    }
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/groups",
            Some(json!({"name": "new", "upstreams": [1, 99]})),
        )
        .await;
    assert_eq!(r.status(), 404, "unknown upstream");
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/groups",
            Some(json!({"name": "ok", "description": "d", "upstreams": [1]})),
        )
        .await;
    assert_eq!(r.status(), 201);
    let g: Value = r.json().await.unwrap();
    assert_eq!(
        g["upstreams"],
        json!([{"id": 1, "priority": 0, "weight": 2}]),
        "a bare id joins at the default place"
    );
    assert_eq!(g["uid"].as_str().unwrap().len(), 36);
    let list: Value = gw
        .admin(reqwest::Method::GET, "/groups", None)
        .await
        .json()
        .await
        .unwrap();
    assert!(list.as_array().unwrap().len() >= 2);
    let r =
        gw.c.get(format!("{}/api/admin/groups", gw.base))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn a_group_is_edited_as_a_whole_and_reports_its_usage() {
    let (gw, gid) = gateway().await;
    let api_key = gw
        .store
        .api_keys()
        .create_for_test("all", None)
        .await
        .unwrap()
        .api_key;
    gw.reload().await;
    gw.state.start_request_log();
    // `team` (upstream b) serves model `b`; `public` does not belong.
    assert_eq!(gw.chat(&api_key, "b").await.0, 200);

    // Request logs are written in batches: wait for the row.
    let mut list = Value::Null;
    for _ in 0..50 {
        list = gw
            .admin(reqwest::Method::GET, "/groups", None)
            .await
            .json()
            .await
            .unwrap();
        if list[0]["usage"]["requests"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let logs: Value = gw
        .admin(reqwest::Method::GET, "/logs", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(list[0]["usage"]["requests"], 1, "{list} logs={logs}");

    let upstreams: Vec<i64> = list[0]["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    let keep = upstreams[0];
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({
                "description": "  paid users ",
                "upstreams": [keep],
                "price_ratio": 1_500_000
            })),
        )
        .await;
    assert_eq!(r.status(), 200);
    let g: Value = r.json().await.unwrap();
    assert_eq!(g["description"], "paid users");
    assert_eq!(g["upstreams"].as_array().unwrap().len(), 1);
    assert_eq!(g["upstreams"][0]["id"], keep);
    assert_eq!(g["price_ratio"], 1_500_000);

    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"upstreams": [], "add_upstreams": [keep]})),
        )
        .await;
    assert_eq!(r.status(), 400, "replacing and adding at once");

    let audit: Value = gw
        .admin(
            reqwest::Method::GET,
            &format!("/audit?type=group&id={gid}"),
            None,
        )
        .await
        .json()
        .await
        .unwrap();
    let fields: Vec<&str> = audit[0]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["description", "price_ratio", "upstreams"]);
}

#[tokio::test]
async fn a_group_can_withhold_a_model_its_upstreams_serve() {
    let (gw, gid) = gateway().await;
    // A key of `team` alone, and a key of every upstream (`all-seed`'s
    // upstreams include `team`, which serves `shared`).
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/api-keys",
            Some(json!({"name": "t", "groups": [gid]})),
        )
        .await;
    assert_eq!(r.status(), 201);
    let team: Value = r.json().await.unwrap();
    let team = team["secret"].as_str().unwrap().to_owned();
    let seed = gw
        .store
        .api_keys()
        .create_for_test("other", None)
        .await
        .unwrap();
    gw.store
        .groups()
        .add_upstream(
            &fastllm_store::GroupRef::Name("all-other".into()),
            &fastllm_store::UpstreamRef::Name("team".into()),
            at(1),
        )
        .await
        .unwrap();
    gw.reload().await;
    assert_eq!(gw.chat(&team, "shared").await.0, 200);

    // Withheld: refused through `team`, listed no more; the upstream still
    // serves it to another group, and `team`'s other models are untouched.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"disable_models": ["shared"]})),
        )
        .await;
    assert_eq!(r.status(), 200);
    let g: Value = r.json().await.unwrap();
    assert_eq!(g["disabled_models"], json!(["shared"]));
    assert_eq!(gw.chat(&team, "shared").await.0, 404);
    assert!(!gw.models(&team).await.contains(&"shared".to_owned()));
    assert_eq!(gw.chat(&team, "b").await.0, 200);
    assert_eq!(gw.chat(&seed.api_key, "shared").await.0, 200);

    // Given back: served again.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"enable_models": ["shared"]})),
        )
        .await;
    let g: Value = r.json().await.unwrap();
    assert_eq!(g["disabled_models"], json!([]));
    assert_eq!(gw.chat(&team, "shared").await.0, 200);

    // Only an admin's ×/↺ changes it. A model the group's upstreams stop
    // serving is not withheld for that, and serving it again does not
    // withhold it either.
    let rec = gw
        .store
        .load()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.name == "team")
        .unwrap();
    let mut ch = fastllm_store::NewUpstream {
        name: rec.name.clone(),
        protocol: rec.protocol,
        provider: rec.provider,
        base_url: rec.base_url.clone(),
        proxy: rec.proxy.clone(),
        enabled: rec.enabled,
        settings: rec.settings.clone(),
        remark: rec.remark.clone(),
        models: vec![("b".into(), None)],
        key: None,
    };
    gw.store.update(rec.id, &ch).await.unwrap();
    gw.reload().await;
    let list: Value = gw
        .admin(reqwest::Method::GET, "/groups", None)
        .await
        .json()
        .await
        .unwrap();
    let mine = |l: &Value| {
        l.as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == gid)
            .unwrap()["disabled_models"]
            .clone()
    };
    assert_eq!(
        mine(&list),
        json!([]),
        "dropped by the upstream: not withheld"
    );
    ch.models = vec![("b".into(), None), ("shared".into(), None)];
    gw.store.update(rec.id, &ch).await.unwrap();
    gw.reload().await;
    assert_eq!(
        gw.chat(&team, "shared").await.0,
        200,
        "served again: offered"
    );
    let list: Value = gw
        .admin(reqwest::Method::GET, "/groups", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(mine(&list), json!([]));
}

#[tokio::test]
async fn a_private_group_is_for_the_accounts_assigned_it_a_public_one_for_all() {
    let (gw, _) = gateway().await;
    let keys = gw.store.api_keys();
    let (acme, lab) = (
        keys.account_for_test("acme-vip").await.unwrap(),
        keys.account_for_test("lab").await.unwrap(),
    );
    let r = gw
        .admin(
            reqwest::Method::POST,
            "/groups",
            Some(json!({"name": "vip", "visibility": "private", "accounts": [lab]})),
        )
        .await;
    assert_eq!(r.status(), 201);
    let g: Value = r.json().await.unwrap();
    assert_eq!(
        (g["visibility"].clone(), g["accounts"].clone()),
        (json!("private"), json!([{"id": lab, "price_ratio": null}]))
    );
    let gid = g["id"].as_i64().unwrap();
    let scope = ApiKeyScope::Groups(vec![gid]);
    assert!(keys.create_scoped("a", None, &scope, acme).await.is_err());
    let on_lab = keys.create_scoped("l", None, &scope, lab).await.unwrap();

    // Public: acme may use it too; its accounts are kept.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"visibility": "public"})),
        )
        .await;
    assert_eq!(r.status(), 200);
    let on_acme = keys.create_scoped("a", None, &scope, acme).await.unwrap();

    // Private, now assigned acme only: lab's API key loses it.
    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"visibility": "private", "accounts": [acme]})),
        )
        .await;
    assert_eq!(r.status(), 200);
    let g: Value = r.json().await.unwrap();
    assert_eq!(g["api_keys"], json!([on_acme.record.id]));
    assert_ne!(on_lab.record.id, on_acme.record.id);

    let r = gw
        .admin(
            reqwest::Method::PATCH,
            &format!("/groups/{gid}"),
            Some(json!({"visibility": "secret"})),
        )
        .await;
    assert_eq!(r.status(), 400);
}
