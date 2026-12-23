//! Provider adapters end to end. A fake upstream records the URL,
//! authentication and body, and handles the Google token exchange.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::post;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings};
use fastllm_store::NewUpstream;

type Seen = Arc<Mutex<Vec<(String, HeaderMap, Bytes)>>>;

const MESSAGE: &str = r#"{"id":"m1","type":"message","role":"assistant","model":"x","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":1}}"#;

/// A fake upstream recording each request; it answers token requests like
/// Google's token endpoint and everything else with an Anthropic message
/// or a Chat completion, by path.
async fn mock() -> (SocketAddr, Seen, Arc<AtomicUsize>) {
    let seen: Seen = Arc::default();
    let tokens = Arc::new(AtomicUsize::new(0));
    let (s, t) = (seen.clone(), tokens.clone());
    let app = Router::new().fallback(post(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let (s, t) = (s.clone(), t.clone());
        async move {
            let path = uri.path_and_query().unwrap().as_str().to_owned();
            s.lock().unwrap().push((path.clone(), headers, body));
            let json = if path == "/token" {
                let n = t.fetch_add(1, Ordering::SeqCst);
                format!(
                    r#"{{"access_token":"ya29.token-{n}","expires_in":3600,"token_type":"Bearer"}}"#
                )
            } else if path.contains("chat/completions") {
                common::chat_reply("x", "hi").to_string()
            } else {
                MESSAGE.to_owned()
            };
            Response::builder()
                .header("content-type", "application/json")
                .body(Body::from(json))
                .unwrap()
        }
    }));
    (common::serve(app).await, seen, tokens)
}

async fn gateway(upstreams: Vec<NewUpstream>) -> SocketAddr {
    let store = common::memory_store().await;
    for ch in upstreams {
        store.upsert(&ch).await.unwrap();
    }
    common::client_key(&store).await;
    let settings =
        Settings::from_lookup(|k| (k == "FASTLLM_LISTEN").then(|| "127.0.0.1:0".to_owned()))
            .unwrap();
    let state = Arc::new(AppState::new(store, settings).await.unwrap());
    common::serve(fastllm_server::app(state)).await
}

fn upstream(provider: Provider, protocol: Protocol, base_url: String, key: &str) -> NewUpstream {
    NewUpstream {
        name: format!("{}-{}", provider.as_str(), protocol.as_str()),
        protocol,
        provider,
        base_url,
        proxy: None,
        enabled: true,
        settings: serde_json::Map::new(),
        remark: None,
        models: vec![("m".into(), Some("upstream-m".into()))],
        key: Some(key.into()),
    }
}

async fn messages(gw: SocketAddr) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("http://{gw}/v1/messages"))
        .header("x-api-key", common::CLIENT_KEY)
        // Its own session, so the API key's affinity does not send it to
        // the upstream the Chat request used.
        .header("x-session-id", "messages")
        .header("anthropic-version", "2023-06-01")
        .body(r#"{"model":"m","max_tokens":10,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
}

async fn chat(gw: SocketAddr) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("http://{gw}/v1/chat/completions"))
        .header("authorization", format!("Bearer {}", common::CLIENT_KEY))
        .header("x-session-id", "chat")
        .body(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn azure_takes_its_key_in_api_key_on_the_v1_paths() {
    let (up, seen, _) = mock().await;
    let gw = gateway(vec![
        upstream(
            Provider::Azure,
            Protocol::OpenAiChat,
            format!("http://{up}/openai/v1"),
            "az-key",
        ),
        upstream(
            Provider::Azure,
            Protocol::Anthropic,
            format!("http://{up}"),
            "az-key",
        ),
    ])
    .await;
    // Anthropic goes to the Anthropic upstream, Chat to the Chat one.
    assert_eq!(chat(gw).await.status(), 200);
    assert_eq!(messages(gw).await.status(), 200);
    let reqs = seen.lock().unwrap();
    let (path, h, body) = &reqs[0];
    assert_eq!(path, "/openai/v1/chat/completions");
    assert_eq!(h["api-key"], "az-key");
    assert!(h.get("authorization").is_none());
    let sent: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(sent["model"], "upstream-m", "the deployment name");
    let (path, h, _) = &reqs[1];
    assert_eq!(path, "/anthropic/v1/messages");
    assert_eq!(h["x-api-key"], "az-key");
    assert_eq!(h["anthropic-version"], "2023-06-01");
}

#[tokio::test]
async fn tokenspeed_authenticates_messages_with_the_upstream_bearer_key() {
    let (up, seen, _) = mock().await;
    let gw = gateway(vec![upstream(
        Provider::TokenSpeed,
        Protocol::Anthropic,
        format!("http://{up}"),
        "tokenspeed-key",
    )])
    .await;

    assert_eq!(messages(gw).await.status(), 200);
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let (path, headers, _) = &reqs[0];
    assert_eq!(path, "/v1/messages");
    assert_eq!(headers["authorization"], "Bearer tokenspeed-key");
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    assert!(headers.get("x-api-key").is_none());
}

#[tokio::test]
async fn bedrock_signs_with_sigv4_or_sends_its_api_key() {
    let (up, seen, _) = mock().await;
    let mut signed = upstream(
        Provider::Bedrock,
        Protocol::Anthropic,
        format!("http://{up}"),
        "AKIDEXAMPLE|wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY|us-east-1",
    );
    signed.models = vec![("m".into(), Some("us.anthropic.claude-x".into()))];
    let bearer = upstream(
        Provider::Bedrock,
        Protocol::OpenAiChat,
        format!("http://{up}"),
        "ABSKbedrockkey",
    );
    let gw = gateway(vec![signed, bearer]).await;
    assert_eq!(messages(gw).await.status(), 200);
    assert_eq!(chat(gw).await.status(), 200);
    let reqs = seen.lock().unwrap();
    let (path, h, body) = &reqs[0];
    assert_eq!(path, "/anthropic/v1/messages");
    let auth = h["authorization"].to_str().unwrap();
    assert!(
        auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/")
            && auth.contains("/us-east-1/bedrock/aws4_request"),
        "{auth}"
    );
    assert!(h.contains_key("x-amz-date"));
    assert!(
        h.get("x-api-key").is_none(),
        "no other credential beside SigV4"
    );
    assert_eq!(h["anthropic-version"], "2023-06-01");
    let sent: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(sent["model"], "us.anthropic.claude-x");
    let (path, h, _) = &reqs[1];
    assert_eq!(path, "/openai/v1/chat/completions");
    assert_eq!(h["authorization"], "Bearer ABSKbedrockkey");
}

#[tokio::test]
async fn vertex_service_accounts_get_one_token_and_claude_its_version() {
    let (up, seen, tokens) = mock().await;
    let sa = serde_json::json!({
        "type": "service_account",
        "project_id": "p1",
        "private_key_id": "kid1",
        "private_key": include_str!("../../providers/testdata/rsa.pem"),
        "client_email": "gw@p1.iam.gserviceaccount.com",
        "token_uri": format!("http://{up}/token"),
    })
    .to_string();
    // A local stand-in names the location in the URL.
    let base = format!("http://{up}/v1/projects/p1/locations/us-east5");
    let gw = gateway(vec![upstream(
        Provider::Vertex,
        Protocol::Anthropic,
        base,
        &sa,
    )])
    .await;
    assert_eq!(messages(gw).await.status(), 200);
    assert_eq!(messages(gw).await.status(), 200);
    assert_eq!(tokens.load(Ordering::SeqCst), 1, "the token is reused");
    let reqs = seen.lock().unwrap();
    let (path, _, form) = &reqs[0];
    assert_eq!(path, "/token");
    let form = std::str::from_utf8(form).unwrap();
    assert!(form.starts_with(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion="
    ));
    let (path, h, body) = &reqs[1];
    assert_eq!(
        path,
        "/v1/projects/p1/locations/us-east5/publishers/anthropic/models/upstream-m:rawPredict"
    );
    assert_eq!(h["authorization"], "Bearer ya29.token-0");
    let sent: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert!(sent.get("model").is_none(), "the model is in the URL");
    assert_eq!(sent["anthropic_version"], "vertex-2023-10-16");
    assert_eq!(reqs[2].1["authorization"], "Bearer ya29.token-0");
}

#[tokio::test]
async fn keys_that_cannot_work_are_refused_when_saved() {
    let store = common::memory_store().await;
    let bad = [
        // An express-mode key serves Gemini only.
        upstream(
            Provider::Vertex,
            Protocol::Anthropic,
            "https://aiplatform.googleapis.com".into(),
            "AQ.key",
        ),
        // No region anywhere.
        upstream(
            Provider::Bedrock,
            Protocol::Anthropic,
            "http://127.0.0.1:9".into(),
            "AKID|secret",
        ),
        upstream(
            Provider::Vertex,
            Protocol::Gemini,
            "https://aiplatform.googleapis.com".into(),
            r#"{"type":"service_account"}"#,
        ),
    ];
    for ch in bad {
        let e = store.upsert(&ch).await.unwrap_err().to_string();
        assert!(e.contains("key: "), "{e}");
    }
}
