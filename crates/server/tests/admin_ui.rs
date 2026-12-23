//! Admin API auth and the embedded web UI fallback.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use fastllm_server::{AppState, Settings};
use fastllm_store::{SecretKey, Store};

async fn gateway() -> SocketAddr {
    serve(common::memory_store().await).await
}

/// The member every login here signs in as.
const PASSWORD: &str = "long enough";

/// A script's personal access token for `ann`, the owner.
const TOKEN: &str = "fl-pat-ann-script";

async fn serve(store: Store) -> SocketAddr {
    // An owner to sign in as, once per database.
    let members = store.members();
    if !members.platform_has_members().await.unwrap() {
        let p = members.platform_account().await.unwrap();
        let hash = fastllm_core::password::hash(PASSWORD).unwrap();
        let ann = members
            .create(p, "ann", None, &hash, fastllm_store::MemberRole::Owner)
            .await
            .unwrap();
        store
            .access_tokens()
            .insert_for_test(ann, TOKEN, "logs:read")
            .await
            .unwrap();
    }
    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    common::serve(fastllm_server::app(state)).await
}

#[tokio::test]
async fn admin_api_requires_token() {
    let addr = gateway().await;
    let url = format!("http://{addr}/api/admin/info");
    let c = reqwest::Client::new();

    let r = c.get(&url).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["error"]["code"], "unauthorized");

    let r = c.get(&url).bearer_auth("wrong").send().await.unwrap();
    assert_eq!(r.status(), 401);

    let r = c.get(&url).bearer_auth(TOKEN).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["upstreams"], 0);
    // The console's live status: nothing serving, nothing failing.
    assert_eq!(
        (v["tripped"].as_u64(), v["configured"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(v["cooling"], 0);
    assert_eq!(v["log_retention_days"], 30);
    assert_eq!(v["audit_retention_days"], 365);
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
}

/// The shared `FASTLLM_ADMIN_TOKEN` is gone: setting it opens nothing.
#[tokio::test]
async fn the_old_shared_admin_token_is_not_a_credential() {
    let settings = Settings::from_lookup(|k| match k {
        "FASTLLM_ADMIN_TOKEN" => Some("secret".to_owned()),
        "FASTLLM_LISTEN" => Some("127.0.0.1:0".to_owned()),
        _ => None,
    })
    .unwrap();
    let state = AppState::new(common::memory_store().await, settings)
        .await
        .unwrap();
    let addr = common::serve(fastllm_server::app(Arc::new(state))).await;
    let c = reqwest::Client::new();
    let r = c
        .get(format!("http://{addr}/api/admin/info"))
        .bearer_auth("secret")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = c
        .get(format!("http://{addr}/metrics"))
        .bearer_auth("secret")
        .header("x-forwarded-for", "203.0.113.9")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // Without it, the console still works: first-run setup is open.
    let r: serde_json::Value = c
        .get(format!("http://{addr}/api/admin/setup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["needed"], true);
}

#[tokio::test]
async fn unknown_api_paths_are_json_404() {
    let addr = gateway().await;
    for path in ["/api/admin/nope", "/api/other", "/v1/not-a-real-endpoint"] {
        let r = reqwest::get(format!("http://{addr}{path}")).await.unwrap();
        assert_eq!(r.status(), 404, "{path}");
        let v: serde_json::Value = r.json().await.unwrap();
        assert_eq!(v["error"]["code"], "not_found", "{path}");
    }
}

#[tokio::test]
async fn ui_routes_fall_back_to_index() {
    let addr = gateway().await;
    for path in ["/", "/upstreams", "/upstreams/abc"] {
        let r = reqwest::get(format!("http://{addr}{path}")).await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        assert_eq!(
            r.headers()["content-type"],
            "text/html; charset=utf-8",
            "{path}"
        );
        assert_eq!(r.headers()["cache-control"], "no-cache", "{path}");
    }
    let r = reqwest::get(format!("http://{addr}/assets/missing-0000.js"))
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

/// Cookies a login or refresh set, by name: `(name=value, attributes)`.
fn cookies(r: &reqwest::Response) -> HashMap<String, (String, String)> {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| {
            let v = v.to_str().unwrap();
            let (pair, attrs) = v.split_once(';').unwrap();
            let name = pair.split_once('=').unwrap().0.to_owned();
            (name, (pair.to_owned(), attrs.to_owned()))
        })
        .collect()
}

struct Login {
    access: String,
    refresh: String,
}

#[tokio::test]
async fn admin_prices_returns_original_cny_rates_from_the_applied_catalog() {
    use fastllm_core::catalog::{CnyQuote, Document};
    let store = common::memory_store().await;
    let mut native = Document::from_litellm(
        r#"{"glm-5-turbo":{"mode":"chat","input_cost_per_token":0.000005,"output_cost_per_token":0.000022}}"#,
        "2026-12-23".into(),
    ).unwrap().models;
    let quote = CnyQuote {
        cny_per_usd_micros: 6_708_100,
        rate_date: "2026-12-23".into(),
        rate_source: "https://example.com/exchange".into(),
        price_source: "https://example.com/prices".into(),
        rates: native.remove(0).price,
    };
    let rates = serde_json::json!({
        "glm-5-turbo": {
            "mode": "chat",
            "input_cost_per_token": 0.000000745368,
            "output_cost_per_token": 0.000003279618,
            "price_setter": "zai",
            "cny_quote": quote
        }
    });
    let catalog = Document::from_litellm(&rates.to_string(), "2026-12-23".into()).unwrap();
    let pricing = store.pricing();
    let (state, _) = pricing.catalog().await.unwrap();
    pricing
        .change_catalog(state.generation, Some((&catalog, None)))
        .await
        .unwrap()
        .unwrap();
    let addr = serve(store).await;
    let base = format!("http://{addr}/api/admin");
    let client = reqwest::Client::new();
    let session = login(&client, &base).await;
    let response = client
        .get(format!("{base}/prices"))
        .header("cookie", &session.access)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let prices: Vec<serde_json::Value> = response.json().await.unwrap();
    let price = prices
        .iter()
        .find(|price| price["model"] == "glm-5-turbo")
        .unwrap();
    assert_eq!(price["input"], 745368);
    assert_eq!(price["cny_rates"]["input"], 5_000_000);
    assert_eq!(price["cny_rates"]["output"], 22_000_000);
}

async fn login(c: &reqwest::Client, base: &str) -> Login {
    let r = c
        .post(format!("{base}/session"))
        .json(&serde_json::json!({ "username": "ann", "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    tokens_of(&r)
}

fn tokens_of(r: &reqwest::Response) -> Login {
    let set = cookies(r);
    let (access, a_attrs) = set["fastllm_access"].clone();
    let (refresh, r_attrs) = set["fastllm_refresh"].clone();
    for attrs in [&a_attrs, &r_attrs] {
        assert!(attrs.contains("HttpOnly"), "{attrs}");
        assert!(attrs.contains("SameSite=Strict"), "{attrs}");
        assert!(!attrs.contains("Secure"), "plain HTTP: {attrs}");
    }
    assert!(a_attrs.contains("Path=/api/admin;"), "{a_attrs}");
    assert!(a_attrs.contains("Max-Age=900"), "{a_attrs}");
    // Only the session endpoints ever see the refresh token.
    assert!(r_attrs.contains("Path=/api/admin/session;"), "{r_attrs}");
    Login { access, refresh }
}

async fn info_status(c: &reqwest::Client, base: &str, cookie: &str) -> u16 {
    c.get(format!("{base}/info"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn refresh(c: &reqwest::Client, base: &str, cookie: &str) -> reqwest::Response {
    c.post(format!("{base}/session/refresh"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
}

async fn error_code(r: reqwest::Response) -> String {
    let v: serde_json::Value = r.json().await.unwrap();
    v["error"]["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn login_refresh_logout() {
    let addr = gateway().await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();

    let r = c
        .post(format!("{base}/session"))
        .json(&serde_json::json!({ "username": "ann", "password": "wrong password" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().get("set-cookie").is_none());

    let first = login(&c, &base).await;
    assert_eq!(info_status(&c, &base, &first.access).await, 200);
    // The refresh token is not an access token.
    let as_access = first.refresh.replace("fastllm_refresh", "fastllm_access");
    assert_eq!(info_status(&c, &base, &as_access).await, 401);
    assert_eq!(info_status(&c, &base, "fastllm_access=forged").await, 401);

    let r = refresh(&c, &base, &first.refresh).await;
    assert_eq!(r.status(), 204);
    let second = tokens_of(&r);
    assert_ne!(second.refresh, first.refresh, "rotated");
    assert_eq!(info_status(&c, &base, &second.access).await, 200);

    let r = c
        .delete(format!("{base}/session"))
        .header("cookie", &second.refresh)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let cleared = cookies(&r);
    assert!(cleared["fastllm_access"].1.contains("Max-Age=0"));
    assert!(cleared["fastllm_refresh"].1.contains("Max-Age=0"));
    // Access tokens of the ended login stop working at once.
    assert_eq!(info_status(&c, &base, &second.access).await, 401);
    assert_eq!(info_status(&c, &base, &first.access).await, 401);
    let r = refresh(&c, &base, &second.refresh).await;
    assert_eq!(r.status(), 401);
    assert_eq!(error_code(r).await, "session_expired");
}

#[tokio::test]
async fn reused_refresh_token_revokes_the_login() {
    let addr = gateway().await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();

    let stolen = login(&c, &base).await;
    let r = refresh(&c, &base, &stolen.refresh).await;
    let owner = tokens_of(&r);

    // Within the grace window a replay looks like a second tab: refused
    // with a conflict, no cookies touched, and the owner keeps the login.
    let r = refresh(&c, &base, &stolen.refresh).await;
    assert_eq!(r.status(), 409);
    assert!(r.headers().get("set-cookie").is_none());
    assert_eq!(error_code(r).await, "refresh_conflict");
    assert_eq!(info_status(&c, &base, &owner.access).await, 200);

    // Once past the window, the replay is theft and ends the login for
    // everyone, including the owner's live access token.
    tokio::time::sleep(std::time::Duration::from_secs(11)).await;
    let r = refresh(&c, &base, &stolen.refresh).await;
    assert_eq!(r.status(), 401);
    assert!(cookies(&r)["fastllm_refresh"].1.contains("Max-Age=0"));
    assert_eq!(error_code(r).await, "session_expired");
    assert_eq!(info_status(&c, &base, &owner.access).await, 401);
    assert_eq!(refresh(&c, &base, &owner.refresh).await.status(), 401);
}

#[tokio::test]
async fn refresh_without_cookie_asks_for_login() {
    let addr = gateway().await;
    let r = reqwest::Client::new()
        .post(format!("http://{addr}/api/admin/session/refresh"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(error_code(r).await, "session_expired");
}

#[tokio::test]
async fn cross_origin_requests_are_rejected() {
    let addr = gateway().await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();
    let tokens = login(&c, &base).await;

    for (method, path, cookie) in [
        (reqwest::Method::POST, "/session", ""),
        (
            reqwest::Method::POST,
            "/session/refresh",
            tokens.refresh.as_str(),
        ),
        (reqwest::Method::DELETE, "/session", tokens.refresh.as_str()),
    ] {
        let r = c
            .request(method.clone(), format!("{base}{path}"))
            .header("origin", "https://evil.example")
            .header("cookie", cookie)
            .json(&serde_json::json!({ "username": "ann", "password": PASSWORD }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{method} {path}");
    }
    // Same origin passes.
    let r = refresh_with_origin(&c, &base, &tokens.refresh, &format!("http://{addr}")).await;
    assert_eq!(r.status(), 204);
}

async fn refresh_with_origin(
    c: &reqwest::Client,
    base: &str,
    cookie: &str,
    origin: &str,
) -> reqwest::Response {
    c.post(format!("{base}/session/refresh"))
        .header("cookie", cookie)
        .header("origin", origin)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_token_does_not_sign_in_to_the_console() {
    let addr = gateway().await;
    let c = reqwest::Client::new();
    let r = c
        .post(format!("http://{addr}/api/admin/session"))
        .json(&serde_json::json!({ "token": TOKEN }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.headers().get("set-cookie").is_none());
    // Scripts send it on every request instead.
    let r = c
        .get(format!("http://{addr}/api/admin/info"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // The console is set up already, so the first-run page is closed.
    let r = c
        .post(format!("http://{addr}/api/admin/setup"))
        .json(&serde_json::json!({ "username": "eve", "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
}

#[tokio::test]
async fn access_tokens_survive_restart_and_work_on_other_instances() {
    let master = SecretKey::generate().unwrap().0;
    let store = Store::in_memory(master.clone()).await.unwrap();
    let first = serve(store.clone()).await;
    let c = reqwest::Client::new();
    let tokens = login(&c, &format!("http://{first}/api/admin")).await;

    // A second gateway on the same database and master key, as after a
    // restart or behind a load balancer, accepts the access token as-is.
    let second = serve(store).await;
    assert_eq!(
        info_status(&c, &format!("http://{second}/api/admin"), &tokens.access).await,
        200
    );

    // A different master key derives a different signing key.
    let other = common::memory_store().await;
    let third = serve(other).await;
    assert_eq!(
        info_status(&c, &format!("http://{third}/api/admin"), &tokens.access).await,
        401
    );
}

async fn try_login(
    c: &reqwest::Client,
    base: &str,
    username: &str,
    password: &str,
    forwarded: Option<&str>,
) -> reqwest::Response {
    let mut r = c
        .post(format!("{base}/session"))
        .json(&serde_json::json!({ "username": username, "password": password }));
    if let Some(ip) = forwarded {
        r = r.header("x-forwarded-for", ip);
    }
    r.send().await.unwrap()
}

#[tokio::test]
async fn wrong_passwords_lock_that_username_only() {
    let addr = gateway().await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();
    // Guesses at `ann` from many addresses (behind a proxy on this
    // machine, so the proxy's X-Forwarded-For counts).
    for i in 0..5 {
        let ip = format!("203.0.113.{i}");
        let r = try_login(&c, &base, "ann", "guess guess", Some(&ip)).await;
        assert_eq!(r.status(), 401);
    }
    let r = try_login(&c, &base, "ANN", PASSWORD, Some("198.51.100.1")).await;
    assert_eq!(r.status(), 429, "locked, even with the right password");
    let wait: u64 = r.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(error_code(r).await, "rate_limited");
    // Another name is not held back.
    let r = try_login(&c, &base, "nobody", "guess guess", Some("198.51.100.1")).await;
    assert_eq!(r.status(), 401, "another name is not locked");
}

#[tokio::test]
async fn one_address_cannot_try_many_names() {
    let addr = gateway().await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();
    let mut statuses = Vec::new();
    for i in 0..21 {
        let r = try_login(&c, &base, &format!("user{i}"), "guess guess", None).await;
        statuses.push(r.status().as_u16());
    }
    assert!(statuses[..20].iter().all(|s| *s == 401), "{statuses:?}");
    assert_eq!(statuses[20], 429);
    // Another address, through the proxy, is not held back.
    let r = try_login(&c, &base, "ann", PASSWORD, Some("203.0.113.50")).await;
    assert_eq!(r.status(), 204);
}

/// The `Cookie` header a login or refresh response asks to keep.
fn cookie_header(r: &reqwest::Response) -> String {
    cookies(r)
        .into_values()
        .map(|(pair, _)| pair)
        .collect::<Vec<_>>()
        .join("; ")
}

async fn sessions(c: &reqwest::Client, base: &str, cookie: &str) -> Vec<serde_json::Value> {
    let r = c
        .get(format!("{base}/me/sessions"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

#[tokio::test]
async fn people_see_and_end_their_own_sign_ins() {
    let addr = gateway().await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();
    let laptop = c
        .post(format!("{base}/session"))
        .header("user-agent", "Laptop")
        .json(&serde_json::json!({ "username": "ann", "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    let laptop = cookie_header(&laptop);
    let phone = c
        .post(format!("{base}/session"))
        .header("user-agent", "Phone")
        .json(&serde_json::json!({ "username": "ann", "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    let phone = cookie_header(&phone);
    let tablet = cookie_header(&try_login(&c, &base, "ann", PASSWORD, None).await);

    let list = sessions(&c, &base, &laptop).await;
    assert_eq!(list.len(), 3);
    let mine: Vec<_> = list.iter().filter(|s| s["current"] == true).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["user_agent"], "Laptop");
    assert_eq!(mine[0]["ip"], "127.0.0.1");
    let phone_id = list.iter().find(|s| s["user_agent"] == "Phone").unwrap()["id"]
        .as_i64()
        .unwrap();

    // Signing the phone out stops it at its next request.
    let r = c
        .delete(format!("{base}/me/sessions/{phone_id}"))
        .header("cookie", &laptop)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(info_status(&c, &base, &phone).await, 401);
    let r = c
        .delete(format!("{base}/me/sessions/{phone_id}"))
        .header("cookie", &laptop)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "already ended");

    // "Sign out everywhere else" keeps this one.
    let r = c
        .delete(format!("{base}/me/sessions"))
        .header("cookie", &laptop)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["ended"], 1);
    assert_eq!(info_status(&c, &base, &tablet).await, 401);
    assert_eq!(info_status(&c, &base, &laptop).await, 200);
    assert_eq!(sessions(&c, &base, &laptop).await.len(), 1);

    // Not with an access token: it is not a login.
    let r = c
        .get(format!("{base}/me/sessions"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
}

#[tokio::test]
async fn a_new_password_or_disabling_signs_out_everywhere() {
    let store = common::memory_store().await;
    let addr = serve(store.clone()).await;
    let base = format!("http://{addr}/api/admin");
    let c = reqwest::Client::new();
    // An operator who signs in twice.
    let members = store.members();
    let p = members.platform_account().await.unwrap();
    let hash = fastllm_core::password::hash(PASSWORD).unwrap();
    let bob = members
        .create(p, "bob", None, &hash, fastllm_store::MemberRole::Operator)
        .await
        .unwrap();
    let bob_login = |c: reqwest::Client, base: String| async move {
        let r = try_login(&c, &base, "bob", PASSWORD, None).await;
        assert_eq!(r.status(), 204);
        cookie_header(&r)
    };
    let here = bob_login(c.clone(), base.clone()).await;
    let there = bob_login(c.clone(), base.clone()).await;

    // Bob changes his own password: the other device is signed out,
    // this one stays.
    let r = c
        .patch(format!("{base}/me"))
        .header("cookie", &here)
        .json(&serde_json::json!({
            "current_password": PASSWORD, "new_password": "another long one"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(info_status(&c, &base, &there).await, 401);
    assert_eq!(info_status(&c, &base, &here).await, 200);

    // An owner sets a new password for him: every login of his ends.
    let ann = cookie_header(&try_login(&c, &base, "ann", PASSWORD, None).await);
    let r = c
        .patch(format!("{base}/members/{bob}"))
        .header("cookie", &ann)
        .json(&serde_json::json!({ "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(info_status(&c, &base, &here).await, 401);
    assert_eq!(info_status(&c, &base, &ann).await, 200, "not the owner's");

    // Disabling ends them too, and a refresh cannot bring them back.
    let again = bob_login(c.clone(), base.clone()).await;
    let r = c
        .patch(format!("{base}/members/{bob}"))
        .header("cookie", &ann)
        .json(&serde_json::json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(info_status(&c, &base, &again).await, 401);
    let refresh_cookie = again
        .split("; ")
        .find(|p| p.starts_with("fastllm_refresh="))
        .unwrap()
        .to_owned();
    assert_eq!(refresh(&c, &base, &refresh_cookie).await.status(), 401);

    // Logins ended outside this process (the command line, another
    // instance) stop at the next request as well.
    members
        .update_identity(
            members.get(bob).await.unwrap().identity_id,
            None,
            Some(true),
            None,
            None,
        )
        .await
        .unwrap();
    members.update(bob, None, Some(true)).await.unwrap();
    let fresh = bob_login(c.clone(), base.clone()).await;
    assert_eq!(info_status(&c, &base, &fresh).await, 200);
    store
        .refresh_tokens()
        .revoke_subject(
            &fastllm_store::identity_subject(members.get(bob).await.unwrap().identity_id),
            None,
        )
        .await
        .unwrap();
    assert_eq!(info_status(&c, &base, &fresh).await, 401);
}

#[tokio::test]
async fn session_cookies_are_secure_behind_tls_proxy() {
    let addr = gateway().await;
    let r = reqwest::Client::new()
        .post(format!("http://{addr}/api/admin/session"))
        .header("x-forwarded-proto", "https")
        .json(&serde_json::json!({ "username": "ann", "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    let set = cookies(&r);
    assert!(set["fastllm_access"].1.contains("; Secure"));
    assert!(set["fastllm_refresh"].1.contains("; Secure"));
}

#[tokio::test]
async fn login_rejects_malformed_body() {
    let addr = gateway().await;
    let r = reqwest::Client::new()
        .post(format!("http://{addr}/api/admin/session"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["error"]["code"], "bad_request");
}

#[tokio::test]
async fn ui_sends_strict_csp() {
    let addr = gateway().await;
    let r = reqwest::get(format!("http://{addr}/")).await.unwrap();
    let csp = r.headers()["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("script-src 'self';"), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
}
