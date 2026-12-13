//! Scaffolding shared by the server's integration tests: an in-memory
//! store, serving a router on a free port, and the replies a fake
//! upstream sends. Each test file builds its own fake upstream from these,
//! since each scripts different behaviour.

#![allow(dead_code, clippy::unwrap_used)]

use std::net::SocketAddr;

use fastllm_store::{SecretKey, Store};
use serde_json::{Value, json};

/// A fresh in-memory store with a new master key.
pub(crate) async fn memory_store() -> Store {
    Store::in_memory(SecretKey::generate().unwrap().0)
        .await
        .unwrap()
}

/// Makes `username` a platform owner whose personal access token is
/// `token` (it must start with `fl-pat-`), allowed everything: what
/// scripts use for the admin API. Returns the membership id.
pub(crate) async fn owner_with_token(store: &Store, username: &str, token: &str) -> i64 {
    let members = store.members();
    let platform = members.platform_account().await.unwrap();
    let id = members
        .create(
            platform,
            username,
            None,
            "unusable",
            fastllm_store::MemberRole::Owner,
        )
        .await
        .unwrap();
    let all: Vec<String> = fastllm_core::access::Area::ALL
        .iter()
        .map(|a| format!("{}:write", a.as_str()))
        .collect();
    store
        .access_tokens()
        .insert_for_test(id, token, &all.join(","))
        .await
        .unwrap();
    id
}

/// Serves `app` on a free local port, for the rest of the test.
pub(crate) async fn serve(app: axum::Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // With the client address, as `fastllm serve` does.
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    addr
}

/// A non-streamed OpenAI Chat completion saying `content`.
pub(crate) fn chat_reply(model: impl Into<Value>, content: impl Into<Value>) -> Value {
    json!({
        "id": "c", "object": "chat.completion", "created": 0, "model": model.into(),
        "choices": [{"index": 0, "finish_reason": "stop",
                     "message": {"role": "assistant", "content": content.into()}}],
    })
}

/// An address nothing listens on.
pub(crate) fn dead_address() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

/// The API key [`client_key`] and [`group_key`] make, for tests that
/// send a fixed string.
pub(crate) const CLIENT_KEY: &str = "client-key";

/// An API key, [`CLIENT_KEY`], over every upstream in `store` now, billed
/// to an account of its own with the upstreams' models priced at zero
/// (see `ApiKeys::create_for_test`): the relay serves only API keys, and
/// every request is billed. Call it after adding the upstreams.
pub(crate) async fn client_key(store: &Store) -> &'static str {
    let keys = store.api_keys();
    let made = keys.create_for_test("client", None).await.unwrap();
    keys.set_secret_for_test(made.record.id, CLIENT_KEY)
        .await
        .unwrap();
    CLIENT_KEY
}

/// [`CLIENT_KEY`] bound to the groups `groups` (ids), billed to a postpaid
/// account that may use them, every model in `models` priced at zero:
/// for tests that put upstreams in groups of their own, or add them later.
pub(crate) async fn group_key(store: &Store, groups: &[i64], models: &[&str]) -> &'static str {
    let keys = store.api_keys();
    let made = keys
        .create_in_groups_for_test("client", "client-account", groups, models)
        .await
        .unwrap();
    keys.set_secret_for_test(made.record.id, CLIENT_KEY)
        .await
        .unwrap();
    CLIENT_KEY
}
