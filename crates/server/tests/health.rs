mod common;

use fastllm_server::{AppState, Settings, app};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn database_failure_only_affects_readiness() -> anyhow::Result<()> {
    let store = common::memory_store().await;
    let state = AppState::new(store.clone(), Settings::from_lookup(|_| None)?).await?;
    let addr = common::serve(app(Arc::new(state))).await;
    let client = Client::new();
    let ready = format!("http://{addr}/readyz");

    let response = client.get(&ready).send().await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.json::<Value>().await?, json!({"status": "ready"}));

    store.close().await;
    let response = client.get(&ready).send().await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.json::<Value>().await?,
        json!({"status": "unavailable"})
    );

    let response = client.get(format!("http://{addr}/health")).send().await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.json::<Value>().await?, json!({"status": "ok"}));
    Ok(())
}

#[tokio::test]
async fn draining_only_affects_readiness() -> anyhow::Result<()> {
    let store = common::memory_store().await;
    let state = Arc::new(AppState::new(store, Settings::from_lookup(|_| None)?).await?);
    let addr = common::serve(app(state.clone())).await;
    let client = Client::new();
    let ready = format!("http://{addr}/readyz");

    assert_eq!(client.get(&ready).send().await?.status(), StatusCode::OK);
    state.begin_shutdown();
    assert_eq!(
        client.get(&ready).send().await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        client
            .get(format!("http://{addr}/health"))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    Ok(())
}
