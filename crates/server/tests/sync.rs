//! Distributing upstreams to another site:
//! a distribution key reads the upstreams in its groups as they are, and
//! nothing of this site's pricing.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use fastllm_server::{AppState, Settings};
use reqwest::Method;
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-sync-owner";

#[tokio::test]
async fn a_committed_subscription_page_is_loaded_even_without_a_due_run() {
    let store = common::memory_store().await;
    let st = AppState::new(store.clone(), Settings::from_lookup(|_| None).unwrap())
        .await
        .unwrap();
    let group = store.groups().create("subscribed", None).await.unwrap();
    let supplier = store
        .suppliers()
        .create("supplier", "https://example.com", "fl-sync-test-key")
        .await
        .unwrap();
    let subs = store.subscriptions();
    let sub = subs
        .create(group, supplier.id, "remote", "remote", 900)
        .await
        .unwrap();
    assert!(subs.begin_run(sub.id, 0).await.unwrap());
    let running = subs.get(sub.id).await.unwrap();
    let upstream = fastllm_store::NewUpstream {
        name: "imported".to_owned(),
        protocol: fastllm_protocol::relay::Protocol::OpenAiChat,
        provider: fastllm_providers::Provider::Generic,
        base_url: "https://upstream.example.com".to_owned(),
        proxy: None,
        enabled: true,
        settings: serde_json::Map::new(),
        remark: None,
        models: vec![("imported-model".to_owned(), None)],
        key: Some("test-key".to_owned()),
    };
    store
        .apply_subscription_page(
            &running,
            12,
            &[(uuid::Uuid::now_v7().to_string(), upstream)],
            &[],
        )
        .await
        .unwrap()
        .unwrap();
    // The task stopped after the commit. A paused subscription isn't
    // fetched again, but its committed route still needs to be published.
    subs.update(sub.id, None, Some(false)).await.unwrap();
    assert_eq!(st.upstream_count(), 0);
    assert_eq!(st.run_due_subscriptions().await, 0);
    assert_eq!(st.upstream_count(), 1);
}

struct Gw {
    base: String,
    c: reqwest::Client,
}

impl Gw {
    async fn new() -> Self {
        let store = common::memory_store().await;
        common::owner_with_token(&store, "owner", ADMIN).await;
        let settings = Settings::from_lookup(|k| match k {
            "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
            _ => None,
        })
        .unwrap();
        let state = Arc::new(AppState::new(store, settings).await.unwrap());
        let addr = common::serve(fastllm_server::app(state)).await;
        Self {
            base: format!("http://{addr}"),
            c: reqwest::Client::new(),
        }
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
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    /// `GET /api/sync/v1{path}` with distribution key `key`.
    async fn feed(&self, key: &str, path: &str) -> (u16, Value) {
        let r = self
            .c
            .get(format!("{}/api/sync/v1{path}", self.base))
            .bearer_auth(key)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    /// Everything a key can read of its groups, as the old one-shot
    /// catalog: each group with its upstreams' uids, and the upstreams,
    /// read a page of changes at a time from the start.
    async fn catalog(&self, key: &str) -> (u16, Value) {
        let (s, g) = self.feed(key, "/groups").await;
        if s != 200 {
            return (s, g);
        }
        let mut groups = Vec::new();
        let mut ups = std::collections::BTreeMap::new();
        for group in g["groups"].as_array().unwrap() {
            let uid = group["uid"].as_str().unwrap();
            let mut since = 0;
            let mut mine = std::collections::BTreeSet::new();
            loop {
                let (s, page) = self
                    .feed(key, &format!("/groups/{uid}/changes?since={since}&limit=1"))
                    .await;
                assert_eq!(s, 200, "{page}");
                for u in page["upstreams"].as_array().unwrap() {
                    mine.insert(u["uid"].as_str().unwrap().to_owned());
                    ups.insert(u["name"].as_str().unwrap().to_owned(), u.clone());
                }
                for r in page["removed"].as_array().unwrap() {
                    mine.remove(r.as_str().unwrap());
                }
                since = page["next"].as_i64().unwrap();
                if page["more"] != true {
                    break;
                }
            }
            groups.push(json!({"name": group["name"], "upstreams": mine}));
        }
        (
            200,
            json!({"groups": groups, "upstreams": ups.into_values().collect::<Vec<_>>()}),
        )
    }

    async fn upstream(&self, name: &str, proxy: Option<&str>, group: i64) {
        let (s, v) = self
            .admin(
                Method::POST,
                "/upstreams",
                Some(json!({
                    "name": name,
                    "protocol": "openai_chat",
                    "base_url": "https://api.example.com",
                    "proxy": proxy,
                    "models": [{"model": "m-a"}, {"model": "alias", "upstream_model": "m-b"}],
                    "key": format!("sk-{name}"),
                    "max_concurrency": 4,
                    "remark": "internal note",
                    "groups": [group],
                })),
            )
            .await;
        assert_eq!(s, 201, "{v}");
    }
}

#[tokio::test]
async fn a_distribution_key_reads_its_groups_upstreams() {
    let gw = Gw::new().await;
    let group = |name: &str| {
        let name = name.to_owned();
        let gw = &gw;
        async move {
            let (s, g) = gw
                .admin(
                    Method::POST,
                    "/groups",
                    Some(json!({"name": name, "price_ratio": 1_500_000})),
                )
                .await;
            assert_eq!(s, 201, "{g}");
            g["id"].as_i64().unwrap()
        }
    };
    let (vip, other) = (group("vip").await, group("other").await);
    gw.upstream("a", Some("http://proxy.example.com:8080"), vip)
        .await;
    gw.upstream("b", None, other).await;

    let (s, made) = gw
        .admin(
            Method::POST,
            "/sync-keys",
            Some(json!({"name": "site-b", "groups": [vip]})),
        )
        .await;
    assert_eq!(s, 201, "{made}");
    let key = made["secret"].as_str().unwrap().to_owned();
    assert!(key.starts_with("fl-sync-"));
    let id = made["id"].as_i64().unwrap();

    // Its groups' upstreams, as they are: the key and the proxy go too.
    let (s, c) = gw.catalog(&key).await;
    assert_eq!(s, 200, "{c}");
    assert_eq!(c["groups"].as_array().unwrap().len(), 1);
    assert_eq!(c["groups"][0]["name"], "vip");
    let ups = c["upstreams"].as_array().unwrap();
    assert_eq!(ups.len(), 1);
    let a = &ups[0];
    assert_eq!(a["name"], "a");
    assert_eq!(a["key"], "sk-a");
    assert_eq!(a["proxy"], "http://proxy.example.com:8080");
    let alias = a["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "alias")
        .unwrap();
    assert_eq!(alias["upstream_model"], "m-b");
    assert_eq!(a["settings"], json!({"max_concurrency": 4}));
    assert_eq!(c["groups"][0]["upstreams"], json!([a["uid"]]));
    // Nothing of this site's pricing or notes.
    let text = c.to_string();
    for leak in ["price_ratio", "1500000", "internal note", "cost_ratio"] {
        assert!(!text.contains(leak), "{leak} leaked: {text}");
    }

    // A second group; an upstream without a proxy goes without one.
    let (s, _) = gw
        .admin(
            Method::PATCH,
            &format!("/sync-keys/{id}"),
            Some(json!({"groups": [vip, other]})),
        )
        .await;
    assert_eq!(s, 200);
    let (_, c) = gw.catalog(&key).await;
    let b = c["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "b")
        .unwrap()
        .clone();
    assert_eq!(b["proxy"], Value::Null);

    // Taking a group off stops later reads of it.
    gw.admin(
        Method::PATCH,
        &format!("/sync-keys/{id}"),
        Some(json!({"groups": [other]})),
    )
    .await;
    let (_, c) = gw.catalog(&key).await;
    let names: Vec<&str> = c["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["b"]);

    // Disabled, deleted or wrong: refused alike.
    gw.admin(
        Method::PATCH,
        &format!("/sync-keys/{id}"),
        Some(json!({"enabled": false})),
    )
    .await;
    assert_eq!(gw.catalog(&key).await.0, 401);
    gw.admin(
        Method::PATCH,
        &format!("/sync-keys/{id}"),
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(gw.catalog(&key).await.0, 200);
    assert_eq!(gw.catalog("fl-sync-nope").await.0, 401);
    assert_eq!(gw.catalog(ADMIN).await.0, 401);
    // A group it is not given is as missing as one that does not exist.
    let (_, all) = gw.admin(Method::GET, "/groups", None).await;
    let vip_uid = all
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == vip)
        .unwrap()["uid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        gw.feed(&key, &format!("/groups/{vip_uid}/changes")).await.0,
        404
    );
    let (s, list) = gw.admin(Method::GET, "/sync-keys", None).await;
    assert_eq!(s, 200);
    assert!(list[0]["last_used_at"].is_i64());
    assert!(list[0].get("secret").is_none());
    assert_eq!(
        gw.admin(Method::DELETE, &format!("/sync-keys/{id}"), None)
            .await
            .0,
        204
    );
    assert_eq!(gw.catalog(&key).await.0, 401);

    // A key needs a group; a distribution key is not an admin credential.
    let (s, _) = gw
        .admin(
            Method::POST,
            "/sync-keys",
            Some(json!({"name": "x", "groups": []})),
        )
        .await;
    assert_eq!(s, 400);
}

#[tokio::test]
async fn a_site_syncs_upstreams_from_its_supplier() {
    // Site B gives, site A takes.
    let b = Gw::new().await;
    let (_, vip) = b
        .admin(Method::POST, "/groups", Some(json!({"name": "vip"})))
        .await;
    let vip = vip["id"].as_i64().unwrap();
    b.upstream("openai-1", Some("http://proxy.example.com:8080"), vip)
        .await;
    let (_, made) = b
        .admin(
            Method::POST,
            "/sync-keys",
            Some(json!({"name": "site-a", "groups": [vip]})),
        )
        .await;
    let key = made["secret"].as_str().unwrap().to_owned();

    let a = Gw::new().await;
    // A wrong key is refused before the supplier is kept.
    let (s, e) = a
        .admin(
            Method::POST,
            "/suppliers",
            Some(json!({"name": "b", "base_url": b.base, "key": "fl-sync-wrong"})),
        )
        .await;
    assert_eq!(s, 502, "{e}");
    assert_eq!(a.admin(Method::GET, "/suppliers", None).await.1, json!([]));
    let (s, sup) = a
        .admin(
            Method::POST,
            "/suppliers",
            Some(json!({"name": "b", "base_url": b.base, "key": key})),
        )
        .await;
    assert_eq!(s, 201, "{sup}");
    assert!(sup["last_synced_at"].is_i64());
    assert!(sup.get("key").is_none());
    let sid = sup["id"].as_i64().unwrap();

    // Browsing shows its groups and upstreams, never the keys.
    let (s, groups) = a
        .admin(Method::GET, &format!("/suppliers/{sid}/groups"), None)
        .await;
    assert_eq!(s, 200, "{groups}");
    assert_eq!(groups[0]["name"], "vip");
    assert_eq!(groups[0]["upstreams"], 1);
    let remote = groups[0]["uid"].as_str().unwrap().to_owned();
    let browse = |q: &str| format!("/suppliers/{sid}/groups/{remote}/upstreams?{q}");
    let (s, cat) = a.admin(Method::GET, &browse("q=openai"), None).await;
    assert_eq!(s, 200, "{cat}");
    assert_eq!(cat["total"], 1);
    let (_, none) = a
        .admin(Method::GET, &browse("q=nothing%20here"), None)
        .await;
    assert_eq!(none["total"], 0);
    assert!(!cat.to_string().contains("sk-openai-1"), "{cat}");
    assert!(!cat.to_string().contains("proxy.example.com"), "{cat}");
    let up = &cat["upstreams"][0];
    assert_eq!(up["proxied"], true);
    assert_eq!(up["local_id"], Value::Null);
    let uid = up["uid"].as_str().unwrap().to_owned();

    // Synced into a local group: the same uid, at the group's last level.
    let (_, mine) = a
        .admin(Method::POST, "/groups", Some(json!({"name": "mine"})))
        .await;
    let mine = mine["id"].as_i64().unwrap();
    a.upstream("local", None, mine).await;
    let (s, r) = a
        .admin(
            Method::POST,
            &format!("/suppliers/{sid}/sync"),
            Some(json!({"upstreams": [uid], "group": mine})),
        )
        .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["created"].as_array().unwrap().len(), 1, "{r}");
    let local = r["created"][0].as_i64().unwrap();
    let (_, ups) = a.admin(Method::GET, "/upstreams", None).await;
    let got = ups
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == local)
        .unwrap()
        .clone();
    assert_eq!(got["uid"], uid);
    assert_eq!(got["proxy"], "http://proxy.example.com:8080");
    assert_eq!(got["max_concurrency"], 4);
    let (_, g) = a.admin(Method::GET, "/groups", None).await;
    let g = g
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == mine)
        .unwrap()
        .clone();
    let prio = |id: i64| {
        g["upstreams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()["priority"]
            .as_i64()
            .unwrap()
    };
    let other = g["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .find(|id| *id != local)
        .unwrap();
    assert!(prio(local) < prio(other), "{g}");

    // B changes it; syncing again updates it in place, not twice.
    let (_, g_before_resync) = a.admin(Method::GET, "/groups", None).await;
    let (_, b_ups) = b.admin(Method::GET, "/upstreams", None).await;
    let b_id = b_ups[0]["id"].as_i64().unwrap();
    let (s, _) = b
        .admin(
            Method::PUT,
            &format!("/upstreams/{b_id}"),
            Some(json!({
                "name": "openai-1",
                "protocol": "openai_chat",
                "base_url": "https://api2.example.com",
                "models": [{"model": "m-a"}, {"model": "m-c"}],
                "key": "sk-rotated",
                "groups": [vip],
            })),
        )
        .await;
    assert_eq!(s, 200);
    // "Resync" names no group: the upstream keeps its place in its groups.
    let (_, r) = a
        .admin(
            Method::POST,
            &format!("/suppliers/{sid}/sync"),
            Some(json!({"upstreams": [uid]})),
        )
        .await;
    assert_eq!(r["updated"], json!([local]), "{r}");
    let (_, g_after) = a.admin(Method::GET, "/groups", None).await;
    assert_eq!(g_after, g_before_resync, "a resync moved a group member");
    let (_, ups) = a.admin(Method::GET, "/upstreams", None).await;
    let got = ups
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == local)
        .unwrap()
        .clone();
    assert_eq!(got["base_url"], "https://api2.example.com");
    assert_eq!(got["proxy"], Value::Null);
    let (_, cat) = a.admin(Method::GET, &browse(""), None).await;
    assert_eq!(cat["upstreams"][0]["local_id"], local);

    // B takes the group off the key: A can no longer read it, and keeps
    // what it has.
    let (_, other_group) = b
        .admin(Method::POST, "/groups", Some(json!({"name": "other"})))
        .await;
    let key_id = made["id"].as_i64().unwrap();
    b.admin(
        Method::PATCH,
        &format!("/sync-keys/{key_id}"),
        Some(json!({"groups": [other_group["id"]]})),
    )
    .await;
    let (_, r) = a
        .admin(
            Method::POST,
            &format!("/suppliers/{sid}/sync"),
            Some(json!({"upstreams": [uid]})),
        )
        .await;
    assert_eq!(r["failed"][0]["uid"], uid, "{r}");
    assert_eq!(a.admin(Method::GET, &browse(""), None).await.0, 404);
    let (_, ups) = a.admin(Method::GET, "/upstreams", None).await;
    assert!(ups.as_array().unwrap().iter().any(|u| u["id"] == local));

    // Deleting the supplier keeps its upstreams, as local ones.
    assert_eq!(
        a.admin(Method::DELETE, &format!("/suppliers/{sid}"), None)
            .await
            .0,
        204
    );
    let (_, ups) = a.admin(Method::GET, "/upstreams", None).await;
    assert!(ups.as_array().unwrap().iter().any(|u| u["id"] == local));
}

#[tokio::test]
async fn a_group_follows_its_suppliers_group() {
    let b = Gw::new().await;
    let (_, vip) = b
        .admin(Method::POST, "/groups", Some(json!({"name": "vip"})))
        .await;
    let vip = vip["id"].as_i64().unwrap();
    // More than a page of changes: the run reads them a page at a time.
    for i in 0..3 {
        b.upstream(&format!("u{i}"), None, vip).await;
    }
    let (_, made) = b
        .admin(
            Method::POST,
            "/sync-keys",
            Some(json!({"name": "site-a", "groups": [vip]})),
        )
        .await;
    let key = made["secret"].as_str().unwrap().to_owned();

    let a = Gw::new().await;
    let (_, sup) = a
        .admin(
            Method::POST,
            "/suppliers",
            Some(json!({"name": "b", "base_url": b.base, "key": key})),
        )
        .await;
    let sid = sup["id"].as_i64().unwrap();
    let (_, groups) = a
        .admin(Method::GET, &format!("/suppliers/{sid}/groups"), None)
        .await;
    let remote = groups[0]["uid"].as_str().unwrap().to_owned();
    let (_, mine) = a
        .admin(Method::POST, "/groups", Some(json!({"name": "mine"})))
        .await;
    let mine = mine["id"].as_i64().unwrap();

    // Only offered frequencies; only groups it shares.
    let sub = |interval: i64, remote: &str| {
        json!({"group_id": mine, "supplier_id": sid, "remote_group_uid": remote,
               "interval_secs": interval})
    };
    let (s, _) = a
        .admin(Method::POST, "/subscriptions", Some(sub(61, &remote)))
        .await;
    assert_eq!(s, 400);
    let (s, _) = a
        .admin(
            Method::POST,
            "/subscriptions",
            Some(sub(3600, "00000000-0000-0000-0000-000000000000")),
        )
        .await;
    assert_eq!(s, 404);
    let (s, made) = a
        .admin(Method::POST, "/subscriptions", Some(sub(3600, &remote)))
        .await;
    assert_eq!(s, 201, "{made}");
    assert_eq!(made["remote_group_name"], "vip");
    let id = made["id"].as_i64().unwrap();
    let run = || async {
        let (s, r) = a
            .admin(Method::POST, &format!("/subscriptions/{id}/run"), None)
            .await;
        assert_eq!(s, 200, "{r}");
        r
    };
    let members = || async {
        let (_, g) = a.admin(Method::GET, "/groups", None).await;
        let g = g
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == mine)
            .unwrap()
            .clone();
        let mut ids: Vec<i64> = g["upstreams"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect();
        ids.sort_unstable();
        ids
    };
    let local = || async {
        let (_, ups) = a.admin(Method::GET, "/upstreams", None).await;
        ups.as_array().unwrap().clone()
    };

    // The first run brings the whole group.
    let r = run().await;
    assert_eq!(r["created"], 3, "{r}");
    assert_eq!(r["error"], Value::Null, "{r}");
    assert!(r["subscription"]["last_run_at"].is_i64());
    assert_eq!(members().await.len(), 3);

    // Nothing changed: nothing happens.
    let r = run().await;
    assert_eq!(
        (r["created"].clone(), r["updated"].clone()),
        (json!(0), json!(0))
    );

    // B adds one, changes one, takes one out.
    b.upstream("u3", None, vip).await;
    let (_, b_ups) = b.admin(Method::GET, "/upstreams", None).await;
    let b_id = |name: &str| {
        b_ups
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["name"] == name)
            .unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    b.admin(
        Method::PUT,
        &format!("/upstreams/{}", b_id("u0")),
        Some(json!({
            "name": "u0", "protocol": "openai_chat",
            "base_url": "https://api2.example.com",
            "models": [{"model": "m-a"}], "key": "sk-new", "groups": [vip],
        })),
    )
    .await;
    b.admin(
        Method::PATCH,
        &format!("/groups/{vip}"),
        Some(json!({"remove_upstreams": [b_id("u1")]})),
    )
    .await;
    let r = run().await;
    assert_eq!(r["created"], 1, "{r}");
    assert_eq!(r["updated"], 1, "{r}");
    assert_eq!(r["gone"], 1, "{r}");
    let ups = local().await;
    let by = |name: &str| ups.iter().find(|u| u["name"] == name).unwrap().clone();
    assert_eq!(by("u0")["base_url"], "https://api2.example.com");
    assert!(by("u1")["origin_gone_at"].is_i64(), "kept, marked gone");
    assert_eq!(members().await.len(), 4);

    // Taken out of the group here, or deleted here: not brought back.
    let u2 = by("u2")["id"].as_i64().unwrap();
    let u3 = by("u3")["id"].as_i64().unwrap();
    a.admin(
        Method::PATCH,
        &format!("/groups/{mine}"),
        Some(json!({"remove_upstreams": [u2]})),
    )
    .await;
    a.admin(Method::DELETE, &format!("/upstreams/{u3}"), None)
        .await;
    for name in ["u2", "u3"] {
        b.admin(
            Method::PUT,
            &format!("/upstreams/{}", b_id(name)),
            Some(json!({
                "name": name, "protocol": "openai_chat",
                "base_url": "https://api3.example.com",
                "models": [{"model": "m-a"}], "key": "sk-again", "groups": [vip],
            })),
        )
        .await;
    }
    let r = run().await;
    assert_eq!(r["created"], 0, "{r}");
    assert!(!members().await.contains(&u2));
    assert!(local().await.iter().all(|u| u["name"] != "u3"));

    // B stops sharing the group: the subscription stops, A keeps it all.
    let (_, keys) = b.admin(Method::GET, "/sync-keys", None).await;
    let (_, other) = b
        .admin(Method::POST, "/groups", Some(json!({"name": "other"})))
        .await;
    b.admin(
        Method::PATCH,
        &format!("/sync-keys/{}", keys[0]["id"]),
        Some(json!({"groups": [other["id"]]})),
    )
    .await;
    let r = run().await;
    assert_eq!(r["subscription"]["stopped"], true, "{r}");
    assert!(r["error"].is_string());
    assert_eq!(local().await.len(), 3);

    // Pausing, a new frequency, and stopping for good.
    let (s, p) = a
        .admin(
            Method::PATCH,
            &format!("/subscriptions/{id}"),
            Some(json!({"interval_secs": 900, "enabled": false})),
        )
        .await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["interval_secs"], 900);
    assert_eq!(p["enabled"], false);
    let (_, list) = a
        .admin(Method::GET, &format!("/subscriptions?group={mine}"), None)
        .await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(
        a.admin(Method::DELETE, &format!("/subscriptions/{id}"), None)
            .await
            .0,
        204
    );
    assert_eq!(local().await.len(), 3);
}
