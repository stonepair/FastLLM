//! Platform members end to end: the first owner set up in the console,
//! password logins, roles enforced on every route, and changes to
//! a member taking effect on their next request.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use fastllm_server::{AppState, Settings};
use reqwest::Method;
use serde_json::{Value, json};

async fn gateway() -> SocketAddr {
    let store = common::memory_store().await;
    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    common::serve(fastllm_server::app(state)).await
}

/// A signed-in console: the access cookie of one login.
struct Session {
    base: String,
    cookie: String,
    c: reqwest::Client,
}

impl Session {
    async fn login(base: &str, body: Value) -> Result<Self, (u16, Value)> {
        Self::start(base, "session", body).await
    }

    /// Sets up the console's first owner, signed in.
    async fn setup(base: &str, body: Value) -> Result<Self, (u16, Value)> {
        Self::start(base, "setup", body).await
    }

    async fn start(base: &str, path: &str, body: Value) -> Result<Self, (u16, Value)> {
        let c = reqwest::Client::new();
        let r = c
            .post(format!("{base}/api/admin/{path}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        if status != 204 {
            return Err((status, r.json().await.unwrap_or(Value::Null)));
        }
        let cookie = r
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with("fastllm_access="))
            .and_then(|v| v.split(';').next())
            .unwrap()
            .to_owned();
        Ok(Self {
            base: base.to_owned(),
            cookie,
            c,
        })
    }

    async fn call(&self, m: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self
            .c
            .request(m, format!("{}/api/admin{path}", self.base))
            .header("cookie", &self.cookie);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn members_sign_in_with_passwords_and_roles_are_enforced() {
    let addr = gateway().await;
    let base = format!("http://{addr}");

    // The console signs in with a username and password only.
    let (s, e) = Session::login(&base, json!({"token": "fl-pat-anything"}))
        .await
        .err()
        .unwrap();
    assert_eq!(s, 400, "no token sign-in: {e}");

    // Before any member exists, the console sets up the first owner and
    // signs them in.
    let c = reqwest::Client::new();
    let state: Value = c
        .get(format!("{base}/api/admin/setup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state["needed"], true);
    let r = c
        .post(format!("{base}/api/admin/setup"))
        .json(&json!({"username": "alice", "password": "short"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400, "passwords are checked");
    let root = Session::setup(
        &base,
        json!({"username": "alice", "password": "long enough"}),
    )
    .await
    .unwrap();
    let (_, me) = root.call(Method::GET, "/me", None).await;
    assert_eq!(
        (
            me["platform_role"].as_str(),
            me["member"]["username"].as_str()
        ),
        (Some("owner"), Some("alice"))
    );
    // Only once.
    let r = c
        .post(format!("{base}/api/admin/setup"))
        .json(&json!({"username": "mallory", "password": "long enough"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);

    for (name, role) in [("ops", "operator"), ("audit", "viewer")] {
        let (s, m) = root
            .call(
                Method::POST,
                "/members",
                Some(json!({"username": name, "password": "long enough", "role": role})),
            )
            .await;
        assert_eq!(s, 201, "{m}");
        assert!(m.get("password").is_none() && m.get("password_hash").is_none());
    }

    // Wrong passwords, unknown users and short passwords are refused.
    let (s, e) = Session::login(&base, json!({"username": "alice", "password": "nope nope"}))
        .await
        .err()
        .unwrap();
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (401, Some("bad_credentials"))
    );
    assert!(
        Session::login(
            &base,
            json!({"username": "nobody", "password": "long enough"})
        )
        .await
        .is_err()
    );

    let alice = Session::login(
        &base,
        json!({"username": "ALICE", "password": "long enough"}),
    )
    .await
    .unwrap();
    let (_, me) = alice.call(Method::GET, "/me", None).await;
    assert_eq!(me["member"]["username"], "alice");

    // An operator manages accounts but not upstreams or members.
    let ops = Session::login(&base, json!({"username": "ops", "password": "long enough"}))
        .await
        .unwrap();
    let (s, _) = ops
        .call(Method::POST, "/users", Some(json!({"name": "acme", "owner": {"username": "acme-owner", "password": "long enough"}})))
        .await;
    assert_eq!(s, 201);
    assert_eq!(ops.call(Method::GET, "/upstreams", None).await.0, 200);
    let (s, e) = ops
        .call(Method::POST, "/groups", Some(json!({"name": "g"})))
        .await;
    assert_eq!((s, e["error"]["code"].as_str()), (403, Some("forbidden")));
    let (s, _) = ops
        .call(
            Method::POST,
            "/members",
            Some(json!({"username": "eve", "password": "long enough", "role": "owner"})),
        )
        .await;
    assert_eq!(s, 403, "no escalation");

    // A viewer reads everything and changes nothing.
    let audit = Session::login(
        &base,
        json!({"username": "audit", "password": "long enough"}),
    )
    .await
    .unwrap();
    assert_eq!(audit.call(Method::GET, "/users", None).await.0, 200);
    assert_eq!(audit.call(Method::GET, "/audit", None).await.0, 200);
    let (s, _) = audit
        .call(
            Method::POST,
            "/users",
            Some(json!({"name": "x", "owner": {"username": "x-owner", "password": "long enough"}})),
        )
        .await;
    assert_eq!(s, 403);

    // Disabling a member ends their access on the next request.
    let (_, list) = alice.call(Method::GET, "/members", None).await;
    let ops_id = list
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["username"] == "ops")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let (s, _) = alice
        .call(
            Method::PATCH,
            &format!("/members/{ops_id}"),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(s, 200);
    let (s, e) = ops.call(Method::GET, "/users", None).await;
    assert_eq!(
        (s, e["error"]["code"].as_str()),
        (401, Some("session_expired"))
    );

    // The audit log names the member who acted.
    let (_, log) = alice.call(Method::GET, "/audit?type=user", None).await;
    assert_eq!(log[0]["member"]["username"], "ops");
    assert_eq!(log[0]["action"], "user.create");

    // A member changes their own password, given the current one.
    let (s, _) = alice
        .call(
            Method::PATCH,
            "/me",
            Some(json!({"current_password": "wrong", "new_password": "a new password"})),
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = alice
        .call(
            Method::PATCH,
            "/me",
            Some(json!({"current_password": "long enough", "new_password": "a new password"})),
        )
        .await;
    assert_eq!(s, 204);
    assert!(
        Session::login(
            &base,
            json!({"username": "alice", "password": "a new password"})
        )
        .await
        .is_ok()
    );

    // The last owner cannot be demoted, and no one deletes themselves.
    let alice_id = me["member"]["id"].as_i64().unwrap();
    let (s, _) = alice
        .call(
            Method::PATCH,
            &format!("/members/{alice_id}"),
            Some(json!({"role": "viewer"})),
        )
        .await;
    assert_eq!(s, 400);
    let (s, _) = alice
        .call(Method::DELETE, &format!("/members/{alice_id}"), None)
        .await;
    assert_eq!(s, 400);

    // A deleted admin's own account goes with them: no account is left
    // that nobody can sign in to.
    let accounts = || async {
        let (_, users) = alice.call(Method::GET, "/users", None).await;
        users
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(accounts().await.contains(&"audit".to_owned()));
    let (_, members) = alice.call(Method::GET, "/members", None).await;
    let audit_id = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["username"] == "audit")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let (s, _) = alice
        .call(Method::DELETE, &format!("/members/{audit_id}"), None)
        .await;
    assert_eq!(s, 204);
    assert!(!accounts().await.contains(&"audit".to_owned()));
}

#[tokio::test]
async fn the_platform_account_is_not_a_customer() {
    let addr = gateway().await;
    let base = format!("http://{addr}");
    let root = Session::setup(
        &base,
        json!({"username": "root", "password": "long enough"}),
    )
    .await
    .unwrap();
    let (_, users) = root.call(Method::GET, "/users", None).await;
    // Not the platform account; root's own account, which their API keys
    // are billed to, postpaid.
    let users = users.as_array().unwrap();
    assert_eq!(users.len(), 1, "{users:?}");
    assert_eq!(users[0]["name"], "root");
    assert_eq!(users[0]["admin"]["username"], "root");
    assert_eq!(users[0]["billing"], "postpaid");
    let own = users[0]["id"].clone();
    let (s, gid) = root
        .call(Method::POST, "/groups", Some(json!({"name": "all"})))
        .await;
    assert_eq!(s, 201);
    let (s, t) = root
        .call(
            Method::POST,
            "/api-keys",
            Some(json!({"name": "mine", "groups": [gid["id"]]})),
        )
        .await;
    assert_eq!(s, 201, "{t}");
    assert_eq!(t["api_key"]["user_id"], own, "billed to root's own account");
    let (s, _) = root
        .call(Method::POST, "/users", Some(json!({"name": "platform", "owner": {"username": "platform-owner", "password": "long enough"}})))
        .await;
    assert_eq!(s, 400, "its name is reserved");

    // Everyone reads the account they pay from, and only that one, even
    // without access to accounts: a token for the logs alone.
    let (s, made) = root
        .call(
            Method::POST,
            "/me/tokens",
            Some(json!({"name": "logs", "scopes": ["logs:read"]})),
        )
        .await;
    assert_eq!(s, 201, "{made}");
    let secret = made["secret"].as_str().unwrap().to_owned();
    let c = reqwest::Client::new();
    let get = |path: &str| {
        c.get(format!("{base}/api/admin{path}"))
            .bearer_auth(&secret)
            .send()
    };
    assert_eq!(get("/users").await.unwrap().status(), 403);
    let r = get("/me/account").await.unwrap();
    assert_eq!(r.status(), 200);
    let mine: Value = r.json().await.unwrap();
    assert_eq!(
        (mine["id"].clone(), mine["name"].as_str()),
        (own, Some("root"))
    );
    assert_eq!(mine["billing"], "postpaid");
    assert_eq!(mine["balance"], 0, "postpaid too: nothing paid or owed yet");
    assert!(
        mine.get("remark").is_none(),
        "nothing the platform keeps to itself"
    );
}

#[tokio::test]
async fn personal_access_tokens_act_as_their_owner_within_their_scopes() {
    let addr = gateway().await;
    let base = format!("http://{addr}");
    let root = Session::setup(
        &base,
        json!({"username": "root", "password": "long enough"}),
    )
    .await
    .unwrap();
    root.call(
        Method::POST,
        "/members",
        Some(json!({"username": "ops", "password": "long enough", "role": "operator"})),
    )
    .await;
    let ops = Session::login(&base, json!({"username": "ops", "password": "long enough"}))
        .await
        .unwrap();

    // An operator cannot give a token what their role cannot do.
    let (s, e) = ops
        .call(
            Method::POST,
            "/me/tokens",
            Some(json!({"name": "x", "scopes": ["upstreams:write"]})),
        )
        .await;
    assert_eq!(s, 400, "{e}");
    let (s, made) = ops
        .call(
            Method::POST,
            "/me/tokens",
            Some(json!({"name": "deploy", "scopes": ["accounts:write", "logs:read"]})),
        )
        .await;
    assert_eq!(s, 201, "{made}");
    let secret = made["secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("fl-pat-"));
    let (_, list) = ops.call(Method::GET, "/me/tokens", None).await;
    assert!(list[0].get("secret").is_none(), "shown once");

    let c = reqwest::Client::new();
    let call = |m: Method, path: &str, body: Option<Value>| {
        let mut r = c
            .request(m, format!("{base}/api/admin{path}"))
            .bearer_auth(&secret)
            .header("x-fastllm-client", "cli");
        if let Some(b) = body {
            r = r.json(&b);
        }
        async move {
            let r = r.send().await.unwrap();
            (
                r.status().as_u16(),
                r.json::<Value>().await.unwrap_or(Value::Null),
            )
        }
    };
    // Within its scopes it acts as ops; outside them it is refused.
    let (s, me) = call(Method::GET, "/me", None).await;
    assert_eq!((s, me["member"]["username"].as_str()), (200, Some("ops")));
    let made_user = call(
        Method::POST,
        "/users",
        Some(
            json!({"name": "acme", "owner": {"username": "acme-owner", "password": "long enough"}}),
        ),
    )
    .await;
    assert_eq!(made_user.0, 201);
    assert_eq!(call(Method::GET, "/logs", None).await.0, 200);
    let (s, e) = call(Method::GET, "/api-keys", None).await;
    assert_eq!(s, 403, "no tokens scope: {e}");
    // A token cannot mint another token or change the password.
    let (s, _) = call(
        Method::POST,
        "/me/tokens",
        Some(json!({"name": "more", "scopes": ["logs:read"]})),
    )
    .await;
    assert_eq!(s, 403);
    let (s, _) = call(
        Method::PATCH,
        "/me",
        Some(json!({"current_password": "long enough", "new_password": "another one"})),
    )
    .await;
    assert_eq!(s, 403);

    // The audit log names the member, the token and the command line.
    let (_, log) = root.call(Method::GET, "/audit?type=user", None).await;
    assert_eq!(log[0]["member"]["username"], "ops");
    assert_eq!(
        (
            log[0]["actor"].as_str(),
            log[0]["actor_detail"].as_str(),
            log[0]["source"].as_str()
        ),
        (Some("access_token"), Some("deploy"), Some("cli"))
    );

    // Demoting the owner narrows the token at once; disabling ends it.
    let ops_id = me["member"]["id"].as_i64().unwrap();
    root.call(
        Method::PATCH,
        &format!("/members/{ops_id}"),
        Some(json!({"role": "viewer"})),
    )
    .await;
    assert_eq!(
        call(
            Method::POST,
            "/users",
            Some(json!({"name": "b", "owner": {"username": "b-owner", "password": "long enough"}}))
        )
        .await
        .0,
        403
    );
    root.call(
        Method::PATCH,
        &format!("/members/{ops_id}"),
        Some(json!({"enabled": false})),
    )
    .await;
    let (s, e) = call(Method::GET, "/logs", None).await;
    assert_eq!((s, e["error"]["code"].as_str()), (401, Some("bad_token")));
    // An API key is not an admin credential.
    let r = c
        .get(format!("{base}/api/admin/info"))
        .bearer_auth("sk-fastllm-not-an-admin-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn a_login_in_no_account_can_be_made_a_platform_member() {
    let store = common::memory_store().await;
    // Logins in no account yet, and one that is a customer's.
    let members = store.members();
    let hash = fastllm_core::password::hash("long enough").unwrap();
    members
        .create_identity("drifter", Some("Dee"), &hash)
        .await
        .unwrap();
    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    let addr = common::serve(fastllm_server::app(state)).await;
    let base = format!("http://{addr}");
    let root = Session::setup(
        &base,
        json!({"username": "alice", "password": "long enough"}),
    )
    .await
    .unwrap();
    let (s, _) = root
        .call(
            Method::POST,
            "/users",
            Some(json!({"name": "acme", "owner": {"username": "acme-owner", "password": "long enough"}})),
        )
        .await;
    assert_eq!(s, 201);

    // Only the login in no account is offered.
    let (s, list) = root.call(Method::GET, "/members/candidates", None).await;
    assert_eq!(s, 200);
    let names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["username"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["drifter"]);

    // Added without a password, it signs in with its own.
    let (s, m) = root
        .call(
            Method::POST,
            "/members",
            Some(json!({"username": "drifter", "role": "viewer"})),
        )
        .await;
    assert_eq!(s, 201, "{m}");
    assert_eq!(m["role"], "viewer");
    Session::login(
        &base,
        json!({"username": "drifter", "password": "long enough"}),
    )
    .await
    .unwrap();
    let (_, list) = root.call(Method::GET, "/members/candidates", None).await;
    assert!(list.as_array().unwrap().is_empty());

    // A customer's login, or no such login, is refused.
    let (s, _) = root
        .call(
            Method::POST,
            "/members",
            Some(json!({"username": "acme-owner", "role": "viewer"})),
        )
        .await;
    assert_eq!(s, 400);
    let (s, _) = root
        .call(
            Method::POST,
            "/members",
            Some(json!({"username": "nobody", "role": "viewer"})),
        )
        .await;
    assert_eq!(s, 400);
}
