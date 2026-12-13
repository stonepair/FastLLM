//! The admin audit log: every change through the admin API is recorded
//! with who, from where, and the object before and after.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use fastllm_server::{AppState, Settings};
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

async fn gateway() -> (String, Arc<AppState>) {
    let (base, state, _) = serve_store(common::memory_store().await).await;
    (base, state)
}

/// A gateway and its store, for writing rows the test needs out of band.
async fn gateway_with_store() -> (String, fastllm_store::Store) {
    let store = common::memory_store().await;
    let (base, _, store) = serve_store(store).await;
    (base, store)
}

async fn serve_store(store: fastllm_store::Store) -> (String, Arc<AppState>, fastllm_store::Store) {
    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    common::owner_with_token(&store, "owner", ADMIN).await;
    let state = Arc::new(AppState::new(store.clone(), settings).await.unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s = state.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            fastllm_server::app(s).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    (format!("http://{addr}"), state, store)
}

async fn admin(
    base: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> reqwest::Response {
    let mut r = reqwest::Client::new()
        .request(method, format!("{base}/api/admin{path}"))
        .bearer_auth(ADMIN);
    if let Some(b) = body {
        r = r.json(&b);
    }
    r.send().await.unwrap()
}

async fn audit(base: &str, query: &str) -> Vec<Value> {
    admin(base, reqwest::Method::GET, &format!("/audit{query}"), None)
        .await
        .json::<Value>()
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn admin_changes_are_audited_with_before_and_after() {
    let (gw, store) = gateway_with_store().await;
    use reqwest::Method as M;
    // The account to bill, made out of band so it is not in the log.
    let acme = store.api_keys().account_for_test("acme").await.unwrap();

    let gid = admin(&gw, M::POST, "/groups", Some(json!({"name": "team"})))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    store
        .billing()
        .set_account_groups(acme, &[gid])
        .await
        .unwrap();
    let created: Value = admin(
        &gw,
        M::POST,
        "/api-keys",
        Some(json!({"name": "ci", "groups": [gid]})),
    )
    .await
    .json()
    .await
    .unwrap();
    let secret = created["secret"].as_str().unwrap().to_owned();
    let tid = created["api_key"]["id"].as_i64().unwrap();
    admin(
        &gw,
        M::PATCH,
        &format!("/api-keys/{tid}"),
        Some(json!({"enabled": false})),
    )
    .await;
    admin(
        &gw,
        M::PATCH,
        &format!("/groups/{gid}"),
        Some(json!({"name": "staff"})),
    )
    .await;
    admin(&gw, M::DELETE, &format!("/api-keys/{tid}"), None).await;
    admin(&gw, M::DELETE, &format!("/groups/{gid}"), None).await;
    // A change that fails is not audited.
    let r = admin(&gw, M::DELETE, "/api-keys/9999", None).await;
    assert_eq!(r.status(), 404);

    let all = audit(&gw, "").await;
    let actions: Vec<&str> = all.iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(
        actions,
        [
            "group.delete",
            "api_key.delete",
            "group.update",
            "api_key.update",
            "api_key.create",
            "group.create"
        ]
    );
    for e in &all {
        assert_eq!(e["actor"], "access_token");
        assert_eq!(e["actor_detail"], "test");
        assert_eq!(e["ip"], "127.0.0.1");
    }

    // Before and after say exactly what changed.
    let update = &all[3];
    assert_eq!(update["object_type"], "api_key");
    assert_eq!(update["object_id"], tid);
    assert_eq!(update["before"]["enabled"], true);
    assert_eq!(update["after"]["enabled"], false);
    assert!(all[4]["before"].is_null(), "create has no before");
    assert!(all[1]["after"].is_null(), "delete has no after");
    assert_eq!(all[2]["before"]["name"], "team");
    assert_eq!(all[2]["after"]["name"], "staff");

    // The API key's secret appears nowhere in the audit log.
    let text = serde_json::to_string(&all).unwrap();
    assert!(!text.contains(&secret), "{text}");
    assert!(
        all[4]["after"]["hint"]
            .as_str()
            .unwrap()
            .starts_with("sk-fastllm-")
    );

    // Filters.
    let api_keys_only = audit(&gw, "?type=api_key").await;
    assert_eq!(api_keys_only.len(), 3);
    let one = audit(&gw, &format!("?type=group&id={gid}&limit=1")).await;
    assert_eq!(one.len(), 1);
    assert_eq!(one[0]["action"], "group.delete");
    let older = audit(&gw, &format!("?before={}", all[1]["id"])).await;
    assert_eq!(older.len(), 4);
}

#[tokio::test]
async fn logins_are_audited_and_failed_ones_name_the_client() {
    let (gw, _) = gateway().await;
    let c = reqwest::Client::new();
    // An owner to sign in as, made by a script with an access token.
    let r = c
        .post(format!("{gw}/api/admin/members"))
        .bearer_auth(ADMIN)
        .json(&json!({"username": "ann", "password": "long enough", "role": "owner"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let login = |password: &'static str, forwarded: Option<&'static str>| {
        let mut r = c
            .post(format!("{gw}/api/admin/session"))
            .json(&json!({"username": "ann", "password": password}));
        if let Some(ip) = forwarded {
            r = r.header("x-forwarded-for", ip);
        }
        r.send()
    };
    assert_eq!(
        login("guess", Some("203.0.113.7, 10.0.0.1"))
            .await
            .unwrap()
            .status(),
        401
    );
    let ok = login("long enough", None).await.unwrap();
    assert_eq!(ok.status(), 204);
    let cookie = ok
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("; ");

    // A change made from the web UI names its login, not an API key.
    let r = c
        .post(format!("{gw}/api/admin/groups"))
        .header("cookie", &cookie)
        .json(&json!({"name": "from-ui"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let r = c
        .delete(format!("{gw}/api/admin/session"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);

    let all = audit(&gw, "").await;
    let row = |action: &str| all.iter().find(|e| e["action"] == action).unwrap().clone();
    let failed = row("session.login_failed");
    assert_eq!(failed["actor"], "anonymous");
    assert_eq!(failed["ip"], "203.0.113.7", "first X-Forwarded-For hop");
    let login = row("session.login");
    assert_eq!(login["actor"], "session");
    let who = login["actor_detail"].as_str().unwrap().to_owned();
    assert_eq!(who.len(), 8);
    let made = row("group.create");
    assert_eq!(
        (made["actor"].as_str(), made["actor_detail"].as_str()),
        (Some("session"), Some(who.as_str()))
    );
    assert_eq!(row("session.logout")["actor_detail"], who.as_str());
    // The script's token never appears.
    assert!(!serde_json::to_string(&all).unwrap().contains(ADMIN));
}

#[tokio::test]
async fn the_audit_log_needs_admin_credentials() {
    let (gw, _) = gateway().await;
    let r = reqwest::get(format!("{gw}/api/admin/audit")).await.unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn the_audit_log_filters_and_names_what_changed() {
    let (gw, _) = gateway().await;
    use reqwest::Method as M;
    for name in ["研发", "support"] {
        admin(&gw, M::POST, "/groups", Some(json!({"name": name}))).await;
    }
    let made: Value = admin(
        &gw,
        M::POST,
        "/users",
        Some(
            json!({"name": "acme", "owner": {"username": "acme-owner", "password": "long enough"}}),
        ),
    )
    .await
    .json()
    .await
    .unwrap();
    let acme = made["id"].as_i64().unwrap();
    admin(&gw, M::DELETE, &format!("/users/{acme}"), None).await;

    // Every entry names its object, even once it is deleted.
    let deleted = audit(&gw, "?action=user.delete").await;
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0]["object_name"], "acme");
    // By action, type and source.
    assert_eq!(audit(&gw, "?action=group.create").await.len(), 2);
    assert_eq!(audit(&gw, "?type=user").await.len(), 2);
    assert_eq!(audit(&gw, "?source=api").await.len(), 4);
    assert!(audit(&gw, "?source=web").await.is_empty());
    // A search reads names in the snapshots, encoded or not.
    let found = audit(&gw, "?q=%E7%A0%94%E5%8F%91").await;
    assert_eq!(
        (found.len(), found[0]["object_name"].as_str()),
        (1, Some("研发"))
    );
    // A time window.
    assert!(
        audit(&gw, &format!("?since={}", i64::MAX / 2))
            .await
            .is_empty()
    );
    assert_eq!(audit(&gw, "?until=1").await.len(), 0);
    // A filter repeated means any of its values.
    assert_eq!(audit(&gw, "?type=group&type=user").await.len(), 4);
    assert_eq!(
        audit(&gw, "?action=group.create&action=user.delete")
            .await
            .len(),
        3
    );

    // What the filters can offer: each combination with its count,
    // whatever the type, action, source and member filters say.
    let facets: Vec<Value> = admin(&gw, M::GET, "/audit/facets?type=price", None)
        .await
        .json()
        .await
        .unwrap();
    let count = |action: &str| {
        facets
            .iter()
            .filter(|f| f["action"] == action)
            .map(|f| f["count"].as_i64().unwrap())
            .sum::<i64>()
    };
    assert_eq!(count("group.create"), 2);
    assert_eq!(count("user.delete"), 1);
    assert!(facets.iter().all(|f| f["source"] == "api"));
    // Narrowed to some people.
    let nobody: Vec<Value> = admin(&gw, M::GET, "/audit/facets?member=999999", None)
        .await
        .json()
        .await
        .unwrap();
    assert!(nobody.is_empty());

    // People are searched, not listed in full.
    let actors: Vec<Value> = admin(&gw, M::GET, "/audit/actors?name=OWN", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(actors.len(), 1);
    assert_eq!(actors[0]["username"], "owner");
    assert_eq!(
        actors[0]["count"], 4,
        "two groups, an account and its deletion"
    );
    let none: Vec<Value> = admin(&gw, M::GET, "/audit/actors?name=zzz", None)
        .await
        .json()
        .await
        .unwrap();
    assert!(none.is_empty());
    // Narrowed by time and search like the list.
    let none: Vec<Value> = admin(&gw, M::GET, "/audit/facets?until=1", None)
        .await
        .json()
        .await
        .unwrap();
    assert!(none.is_empty());
}
