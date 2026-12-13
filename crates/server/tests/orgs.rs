//! Organizations end to end: the
//! platform makes them and moves teams in and out; an organization's
//! admins make teams in theirs and manage those teams' members, and reach
//! nothing outside it.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use fastllm_server::{AppState, Settings};
use reqwest::Method as M;
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";

struct Gw {
    base: String,
    c: reqwest::Client,
}

impl Gw {
    async fn new() -> Self {
        let store = common::memory_store().await;
        common::owner_with_token(&store, "root", ADMIN).await;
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

    /// A request, as the platform (`cookie` empty) or a signed-in login;
    /// the status in `_status`.
    async fn call(&self, cookie: &str, m: M, path: &str, body: Option<Value>) -> Value {
        let mut r = self.c.request(m, format!("{}/api/admin{path}", self.base));
        r = if cookie.is_empty() {
            r.bearer_auth(ADMIN)
        } else {
            r.header("cookie", cookie)
        };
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

    async fn admin(&self, m: M, path: &str, body: Option<Value>) -> Value {
        self.call("", m, path, body).await
    }

    async fn sign_in(&self, username: &str) -> String {
        let r = self
            .c
            .post(format!("{}/api/admin/session", self.base))
            .json(&json!({"username": username, "password": "long enough"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 204, "{username}");
        r.headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with("fastllm_access="))
            .and_then(|v| v.split(';').next())
            .unwrap()
            .to_owned()
    }
}

/// Account `id` as the platform's list shows it.
async fn account(gw: &Gw, id: i64) -> Value {
    gw.admin(M::GET, "/users", None).await["body"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

fn login(name: &str) -> Value {
    json!({"username": name, "password": "long enough"})
}

#[tokio::test]
async fn organizations_and_who_runs_them() {
    let gw = Gw::new().await;
    // The platform makes an organization with a new admin.
    let acme = gw
        .admin(
            M::POST,
            "/orgs",
            Some(json!({"name": "Acme", "admin": login("ada")})),
        )
        .await;
    assert_eq!(acme["_status"], 201, "{acme}");
    assert_eq!(
        (acme["teams"].clone(), acme["admins"].clone()),
        (json!(0), json!(1))
    );
    let acme = acme["id"].as_i64().unwrap();
    // And a team outside it, run by someone else.
    let other = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "other", "kind": "team", "owner": login("oz")})),
        )
        .await["id"]
        .as_i64()
        .unwrap();

    let ada = gw.sign_in("ada").await;
    // Ada sees her organization, and is in it through no team yet.
    let me = gw.call(&ada, M::GET, "/me", None).await;
    assert_eq!(
        me["orgs"],
        json!([{"id": acme, "name": "Acme", "admin": true}])
    );
    let mine = gw.call(&ada, M::GET, "/portal/orgs", None).await;
    assert_eq!(mine["body"].as_array().unwrap().len(), 1);
    // Not the platform's list.
    assert_eq!(gw.call(&ada, M::GET, "/orgs", None).await["_status"], 403);

    // She makes a team in it, for a new owner.
    let lab = gw
        .call(
            &ada,
            M::POST,
            &format!("/portal/orgs/{acme}/teams"),
            Some(json!({"name": "lab", "owner": login("lee")})),
        )
        .await;
    assert_eq!(lab["_status"], 201, "{lab}");
    let lab = lab["id"].as_i64().unwrap();
    let teams = gw
        .call(&ada, M::GET, &format!("/portal/orgs/{acme}/teams"), None)
        .await;
    assert_eq!(teams["body"][0]["owners"], json!(["lee"]));

    // She manages its members, owners included.
    let r = gw
        .call(
            &ada,
            M::POST,
            &format!("/portal/orgs/{acme}/teams/{lab}/members"),
            Some(json!({"username": "liz", "password": "long enough", "role": "owner"})),
        )
        .await;
    assert_eq!(r["_status"], 201, "{r}");
    let liz = r["id"].as_i64().unwrap();
    let r = gw
        .call(
            &ada,
            M::PATCH,
            &format!("/portal/orgs/{acme}/teams/{lab}/members/{liz}"),
            Some(json!({"role": "member"})),
        )
        .await;
    assert_eq!(r["role"], "member", "{r}");

    // Nothing outside her organization: another team, another org.
    let r = gw
        .call(
            &ada,
            M::GET,
            &format!("/portal/orgs/{acme}/teams/{other}/members"),
            None,
        )
        .await;
    assert_eq!(r["_status"], 404, "{r}");
    let beta = gw
        .admin(
            M::POST,
            "/orgs",
            Some(json!({"name": "Beta", "admin": {"username": "oz"}})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    for path in [
        format!("/portal/orgs/{beta}/teams"),
        format!("/portal/orgs/{beta}/admins"),
    ] {
        assert_eq!(
            gw.call(&ada, M::GET, &path, None).await["_status"],
            404,
            "{path}"
        );
    }
    // A member of a team in the organization does not run it.
    let lee = gw.sign_in("lee").await;
    assert_eq!(
        gw.call(&lee, M::GET, &format!("/portal/orgs/{acme}/teams"), None)
            .await["_status"],
        404
    );
    let me = gw.call(&lee, M::GET, "/me", None).await;
    assert_eq!(
        me["orgs"],
        json!([{"id": acme, "name": "Acme", "admin": false}])
    );

    // Only the platform moves an existing team in, from the team's side,
    // and a team is in one.
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{lab}"),
            Some(json!({"org_id": beta})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    let teams = gw.admin(M::GET, &format!("/orgs/{acme}/teams"), None).await;
    assert_eq!(teams["body"], json!([]));
    assert_eq!(account(&gw, lab).await["org"]["name"], "Beta");
    // A personal account cannot join.
    let personal = gw.call(&lee, M::GET, "/me", None).await["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "personal")
        .unwrap()["account_id"]
        .as_i64()
        .unwrap();
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{personal}"),
            Some(json!({"org_id": beta})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    // A new team can be made in an organization directly.
    let made = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "ops", "kind": "team", "org_id": beta,
                        "owner": {"username": "oz"}})),
        )
        .await;
    assert_eq!(made["org"]["name"], "Beta", "{made}");

    // Deleting an organization leaves its teams.
    assert_eq!(
        gw.admin(M::DELETE, &format!("/orgs/{beta}"), None).await["_status"],
        204
    );
    let r = account(&gw, lab).await;
    assert_eq!(
        (r["name"].clone(), r["org"].clone()),
        (json!("lab"), Value::Null)
    );

    // Admins: add an existing login, take one off.
    let r = gw
        .admin(
            M::POST,
            &format!("/orgs/{acme}/admins"),
            Some(json!({"admin": {"username": "lee"}})),
        )
        .await;
    assert_eq!(r["_status"], 201, "{r}");
    let lee_id = r["id"].as_i64().unwrap();
    assert_eq!(
        gw.call(&lee, M::GET, &format!("/portal/orgs/{acme}/teams"), None)
            .await["_status"],
        200
    );
    gw.admin(M::DELETE, &format!("/orgs/{acme}/admins/{lee_id}"), None)
        .await;
    assert_eq!(
        gw.call(&lee, M::GET, &format!("/portal/orgs/{acme}/teams"), None)
            .await["_status"],
        404
    );
}
