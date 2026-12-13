//! Settings end to end: who may read and
//! change the platform's, an account's and a person's settings; values
//! checked and reset; platform settings taking effect at once; and an
//! account's default groups following the groups it may use.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use fastllm_server::{AppState, Settings};
use fastllm_store::{MemberRole, Store};
use reqwest::Method as M;
use serde_json::{Value, json};

const ADMIN: &str = "fl-pat-test-owner";
const READER: &str = "fl-pat-test-reader";

struct Gw {
    base: String,
    c: reqwest::Client,
}

/// Who makes a request: a personal access token, or a console login
/// acting in an account.
enum By<'a> {
    Token(&'a str),
    Login(&'a str, Option<i64>),
}

impl Gw {
    async fn new() -> (Self, Store) {
        let store = common::memory_store().await;
        let owner = common::owner_with_token(&store, "root", ADMIN).await;
        store
            .access_tokens()
            .insert_for_test(owner, READER, "settings:read")
            .await
            .unwrap();
        let platform = store.members().platform_account().await.unwrap();
        let hash = fastllm_core::password::hash("long enough").unwrap();
        store
            .members()
            .create(platform, "opal", None, &hash, MemberRole::Operator)
            .await
            .unwrap();
        let settings = Settings::from_lookup(|k| match k {
            "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
            _ => None,
        })
        .unwrap();
        let state = Arc::new(AppState::new(store.clone(), settings).await.unwrap());
        let addr = common::serve(fastllm_server::app(state)).await;
        (
            Self {
                base: format!("http://{addr}"),
                c: reqwest::Client::new(),
            },
            store,
        )
    }

    /// A request; the status in `_status`.
    async fn call(&self, by: &By<'_>, m: M, path: &str, body: Option<Value>) -> Value {
        let mut r = self.c.request(m, format!("{}/api/admin{path}", self.base));
        r = match by {
            By::Token(t) => r.bearer_auth(t),
            By::Login(cookie, account) => {
                let r = r.header("cookie", *cookie);
                match account {
                    Some(a) => r.header("x-fastllm-account", a.to_string()),
                    None => r,
                }
            }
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
        self.call(&By::Token(ADMIN), m, path, body).await
    }

    /// Signs in; returns the access cookie.
    async fn sign_in(&self, username: &str) -> String {
        let r = self
            .c
            .post(format!("{}/api/admin/session", self.base))
            .json(&json!({"username": username, "password": "long enough"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 204, "{username}");
        cookie(&r)
    }
}

fn cookie(r: &reqwest::Response) -> String {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("fastllm_access="))
        .and_then(|v| v.split(';').next())
        .unwrap()
        .to_owned()
}

/// The setting `key` in a settings response.
fn setting<'a>(v: &'a Value, key: &str) -> &'a Value {
    v["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == key)
        .unwrap_or_else(|| panic!("no {key} in {v}"))
}

#[tokio::test]
async fn platform_settings_are_the_owners_and_apply_at_once() {
    let (gw, _) = Gw::new().await;

    let all = gw.admin(M::GET, "/settings", None).await;
    assert_eq!(all["_status"], 200, "{all}");
    assert_eq!(all["can_edit"], true);
    let days = setting(&all, "log_retention_days");
    assert_eq!(days["value"], 30);
    assert_eq!(days["default"], 30);
    assert_eq!(days["kind"], json!({"type": "int", "min": 0, "max": 36500}));
    assert_eq!(setting(&all, "time_zone")["kind"]["type"], "utc_offset");
    assert_eq!(setting(&all, "signup")["value"], false);

    // Operators and viewers read; only owners write.
    let opal = gw.sign_in("opal").await;
    let opal = By::Login(&opal, None);
    let seen = gw.call(&opal, M::GET, "/settings", None).await;
    assert_eq!(seen["_status"], 200, "{seen}");
    assert_eq!(seen["can_edit"], false);
    let r = gw
        .call(&opal, M::PATCH, "/settings", Some(json!({"signup": true})))
        .await;
    assert_eq!(r["_status"], 403, "{r}");

    // A token's scopes bound it as well.
    let reader = By::Token(READER);
    assert_eq!(
        gw.call(&reader, M::GET, "/settings", None).await["_status"],
        200
    );
    let r = gw
        .call(
            &reader,
            M::PATCH,
            "/settings",
            Some(json!({"signup": true})),
        )
        .await;
    assert_eq!(r["_status"], 403, "{r}");

    // Bad values and unknown keys are refused by name, and nothing of the
    // request is written.
    let r = gw
        .admin(
            M::PATCH,
            "/settings",
            Some(json!({"signup": true, "log_retention_days": -1})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    assert!(r.to_string().contains("log_retention_days"), "{r}");
    let r = gw
        .admin(M::PATCH, "/settings", Some(json!({"theme": "dark"})))
        .await;
    assert_eq!(r["_status"], 400, "an identity setting: {r}");
    assert!(r.to_string().contains("theme"), "{r}");
    let r = gw.admin(M::PATCH, "/settings", Some(json!({}))).await;
    assert_eq!(r["_status"], 400, "{r}");
    let info = gw.admin(M::GET, "/info", None).await;
    assert_eq!(info["log_retention_days"], 30);
    assert_eq!(
        gw.call(&By::Login("", None), M::GET, "/setup", None).await["signup"],
        false
    );

    // A change applies to the next request, no restart.
    let account = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "acme", "owner": {"username": "ann", "password": "long enough"}})),
        )
        .await;
    assert_eq!(account["_status"], 201, "{account}");
    let account = gw
        .admin(
            M::PATCH,
            &format!("/users/{}", account["id"]),
            Some(json!({"period_quota": {"period": "day", "quota": 1_000_000}})),
        )
        .await;
    assert_eq!(account["_status"], 200, "{account}");
    let ends = |v: &Value| v["period_ends_at"].as_i64().unwrap();
    assert_eq!(ends(&account) % 86_400, 0, "a UTC day: {account}");

    let r = gw
        .admin(
            M::PATCH,
            "/settings",
            Some(json!({"log_retention_days": 7, "builtin_prices": false,
                        "time_zone": "+08:00", "signup": true})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    assert_eq!(setting(&r, "log_retention_days")["value"], 7);
    assert_eq!(
        gw.admin(M::GET, "/info", None).await["log_retention_days"],
        7
    );
    let catalog = gw.admin(M::GET, "/price-catalog", None).await;
    assert_eq!(catalog["enabled"], false, "{catalog}");
    assert_eq!(
        gw.call(&By::Login("", None), M::GET, "/setup", None).await["signup"],
        true
    );
    let id = account["id"].as_i64().unwrap();
    let users = gw.admin(M::GET, "/users", None).await;
    let acme = users["body"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == id)
        .unwrap()
        .clone();
    assert_eq!(
        (ends(&acme) + 8 * 3600) % 86_400,
        0,
        "a day at +08:00: {acme}"
    );

    // `null` puts a setting back to its default.
    let r = gw
        .admin(
            M::PATCH,
            "/settings",
            Some(json!({"log_retention_days": null, "builtin_prices": null})),
        )
        .await;
    assert_eq!(setting(&r, "log_retention_days")["value"], 30);
    assert_eq!(
        gw.admin(M::GET, "/info", None).await["log_retention_days"],
        30
    );
    assert_eq!(
        gw.admin(M::GET, "/price-catalog", None).await["enabled"],
        true
    );

    // Each change is in the audit log, with only what changed.
    let audit = gw.admin(M::GET, "/audit?type=settings", None).await;
    let entries = audit["body"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{audit}");
    assert!(entries.iter().all(|e| e["action"] == "settings.update"));
    let reset = &entries[0];
    assert_eq!(
        reset["before"],
        json!({"builtin_prices": false, "log_retention_days": 7})
    );
    assert_eq!(
        reset["after"],
        json!({"builtin_prices": true, "log_retention_days": 30}),
        "a reset shows the default it went back to"
    );
}

#[tokio::test]
async fn account_and_personal_settings() {
    let (gw, _) = Gw::new().await;
    let group = |name: &'static str| {
        let gw = &gw;
        async move {
            gw.admin(M::POST, "/groups", Some(json!({"name": name})))
                .await["id"]
                .as_i64()
                .unwrap()
        }
    };
    let (red, blue, green) = (
        group("red").await,
        group("blue").await,
        group("green").await,
    );
    let team = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "acme", "kind": "team",
                        "owner": {"username": "olga", "password": "long enough"}})),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let r = gw
        .admin(
            M::PATCH,
            &format!("/users/{team}"),
            Some(json!({"groups": [red, blue]})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    let olga = gw.sign_in("olga").await;
    let olga = By::Login(&olga, Some(team));

    let s = gw.call(&olga, M::GET, "/portal/settings", None).await;
    assert_eq!(s["_status"], 200, "{s}");
    assert_eq!(s["can_edit"], true);
    assert_eq!(setting(&s, "default_api_key_groups")["value"], json!([]));
    assert_eq!(setting(&s, "default_invite_role")["value"], "member");

    // Only groups the account may use.
    let r = gw
        .call(
            &olga,
            M::PATCH,
            "/portal/settings",
            Some(json!({"default_api_key_groups": [green]})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    assert!(r.to_string().contains("default_api_key_groups"), "{r}");
    let r = gw
        .call(
            &olga,
            M::PATCH,
            "/portal/settings",
            Some(json!({"default_api_key_groups": [blue, red], "default_invite_role": "viewer"})),
        )
        .await;
    assert_eq!(r["_status"], 200, "{r}");
    let mut both = [red, blue];
    both.sort_unstable();
    assert_eq!(setting(&r, "default_api_key_groups")["value"], json!(both));

    // A member reads them but may not change them.
    let invite = gw
        .call(
            &olga,
            M::POST,
            "/portal/invites",
            Some(json!({"role": "member"})),
        )
        .await;
    assert_eq!(invite["_status"], 201, "{invite}");
    let r =
        gw.c.post(format!(
            "{}/api/admin/invites/{}",
            gw.base,
            invite["code"].as_str().unwrap()
        ))
        .json(&json!({"username": "max", "password": "long enough"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 204);
    let max = cookie(&r);
    let max_in = By::Login(&max, Some(team));
    let s = gw.call(&max_in, M::GET, "/portal/settings", None).await;
    assert_eq!(s["_status"], 200, "{s}");
    assert_eq!(s["can_edit"], false);
    let r = gw
        .call(
            &max_in,
            M::PATCH,
            "/portal/settings",
            Some(json!({"default_invite_role": "admin"})),
        )
        .await;
    assert_eq!(r["_status"], 403, "{r}");

    // The platform sees an account's settings; when the account loses a
    // group, the group leaves its defaults too.
    let s = gw
        .admin(M::GET, &format!("/users/{team}/settings"), None)
        .await;
    assert_eq!(s["_status"], 200, "{s}");
    assert_eq!(s["can_edit"], false);
    assert_eq!(setting(&s, "default_api_key_groups")["value"], json!(both));
    gw.admin(
        M::PATCH,
        &format!("/users/{team}"),
        Some(json!({"groups": [red]})),
    )
    .await;
    let s = gw.call(&olga, M::GET, "/portal/settings", None).await;
    assert_eq!(setting(&s, "default_api_key_groups")["value"], json!([red]));
    // And when the group is deleted outright.
    gw.admin(
        M::PATCH,
        &format!("/users/{team}"),
        Some(json!({"groups": []})),
    )
    .await;
    let r = gw.admin(M::DELETE, &format!("/groups/{red}"), None).await;
    assert!(matches!(r["_status"].as_u64(), Some(200 | 204)), "{r}");
    let s = gw.call(&olga, M::GET, "/portal/settings", None).await;
    assert_eq!(setting(&s, "default_api_key_groups")["value"], json!([]));
    assert_eq!(
        gw.admin(M::GET, "/users/999/settings", None).await["_status"],
        404
    );

    // One's own settings, the same in every account.
    let max_me = By::Login(&max, None);
    let s = gw.call(&max_me, M::GET, "/me/settings", None).await;
    assert_eq!(s["_status"], 200, "{s}");
    assert_eq!(setting(&s, "theme")["value"], "system");
    assert_eq!(
        setting(&s, "language")["kind"],
        json!({"type": "enum", "values": ["auto", "zh-CN", "en-US"]})
    );
    let r = gw
        .call(
            &max_me,
            M::PATCH,
            "/me/settings",
            Some(json!({"theme": "pink"})),
        )
        .await;
    assert_eq!(r["_status"], 400, "{r}");
    let r = gw
        .call(
            &max_in,
            M::PATCH,
            "/me/settings",
            Some(json!({"theme": "dark"})),
        )
        .await;
    assert_eq!(setting(&r, "theme")["value"], "dark");
    let s = gw.call(&max_me, M::GET, "/me/settings", None).await;
    assert_eq!(setting(&s, "theme")["value"], "dark");
    // Someone else's are their own.
    let s = gw.call(&olga, M::GET, "/me/settings", None).await;
    assert_eq!(setting(&s, "theme")["value"], "system");
}

#[tokio::test]
async fn only_the_platform_makes_teams_unless_it_lets_customers() {
    let (gw, _) = Gw::new().await;
    // A team admin, whose login came with a personal account.
    let team = gw
        .admin(
            M::POST,
            "/users",
            Some(json!({"name": "acme", "kind": "team",
                        "owner": {"username": "olga", "password": "long enough"}})),
        )
        .await;
    assert_eq!(team["_status"], 201, "{team}");
    let olga = gw.sign_in("olga").await;
    let olga = By::Login(&olga, None);
    let make = |kind: &'static str, name: &'static str| {
        let (gw, olga) = (&gw, &olga);
        async move {
            gw.call(
                olga,
                M::POST,
                "/me/accounts",
                Some(json!({"name": name, "kind": kind})),
            )
            .await["_status"]
                .clone()
        }
    };
    let me = gw.call(&olga, M::GET, "/me", None).await;
    assert_eq!(
        (
            me["can_create_accounts"].clone(),
            me["can_create_teams"].clone()
        ),
        (json!(false), json!(false))
    );
    assert_eq!(make("team", "lab").await, 403, "signup closed");

    // Signing up open: a personal account, but still no team.
    gw.admin(M::PATCH, "/settings", Some(json!({"signup": true})))
        .await;
    let me = gw.call(&olga, M::GET, "/me", None).await;
    assert_eq!(
        (
            me["can_create_accounts"].clone(),
            me["can_create_teams"].clone()
        ),
        (json!(true), json!(false))
    );
    assert_eq!(make("team", "lab").await, 403, "teams are the platform's");
    assert_eq!(make("personal", "side").await, 201);

    // The platform lets customers make teams.
    gw.admin(
        M::PATCH,
        "/settings",
        Some(json!({"customers_create_teams": true})),
    )
    .await;
    assert_eq!(
        gw.call(&olga, M::GET, "/me", None).await["can_create_teams"],
        true
    );
    assert_eq!(make("team", "lab").await, 201);
}
