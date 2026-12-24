#![allow(clippy::unwrap_used)]

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axum::{Json, Router, routing::post};
use fastllm_core::catalog::Document;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_store::{
    AccountKind, ApiKeyScope, GroupRef, LogQuery, NetworkStore, NewUpstream, Price, Role,
    SecretKey, UpstreamRef,
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};

#[path = "network_serve/request_log_cutover.rs"]
mod request_log_cutover;

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fastllm"));
    command
        .env_remove("FASTLLM_DATABASE")
        .env_remove("FASTLLM_DATABASE_URL")
        .env_remove("FASTLLM_LOG_DATABASES");
    command
}

fn migrate_database(direct: &str) {
    let result = cli()
        .arg("migrate-db")
        .env("FASTLLM_MIGRATION_DATABASE_URL", direct)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "migration failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

struct Gateway {
    child: Child,
    url: String,
}

impl Gateway {
    async fn start(
        client: &Client,
        database: &str,
        secret: &str,
        redis: Option<(&str, &str)>,
        logs: Option<&str>,
    ) -> Self {
        let address = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut command = cli();
        if let Some((redis, prefix)) = redis {
            command
                .env("FASTLLM_REDIS_URL", redis)
                .env("FASTLLM_REDIS_PREFIX", prefix);
        } else {
            command.env_remove("FASTLLM_REDIS_URL");
        }
        if let Some(logs) = logs {
            command.env("FASTLLM_LOG_DATABASES", format!("logs={logs}"));
        }
        let child = command
            .arg("serve")
            .env("FASTLLM_DATABASE_URL", database)
            .env("FASTLLM_SECRET_KEY", secret)
            .env("FASTLLM_LISTEN", address.to_string())
            .env("FASTLLM_DB_MAX_CONNECTIONS", "2")
            .env("RUST_LOG", "error")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut gateway = Self {
            child,
            url: format!("http://{address}"),
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                assert!(
                    gateway.child.try_wait().unwrap().is_none(),
                    "gateway exited during startup"
                );
                if client
                    .get(format!("{}/readyz", gateway.url))
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        gateway
    }

    fn stop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }

    async fn models(&self, client: &Client, key: &str) -> Value {
        client
            .get(format!("{}/v1/models", self.url))
            .bearer_auth(key)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn chat(&self, client: &Client, key: &str, attempt: &str) -> reqwest::Response {
        client
            .post(format!("{}/v1/chat/completions", self.url))
            .bearer_auth(key)
            .header("Idempotency-Key", attempt)
            .json(&json!({"model": "network-serve-model", "max_tokens": 16,
                          "messages": [{"role": "user", "content": "test"}]}))
            .send()
            .await
            .unwrap()
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop();
    }
}

const MODEL: &str = "network-serve-model";

/// Direct store writes send no Redis notification, so running replicas only
/// notice them on their next throttled shared configuration check. Wait a bit
/// longer than that check interval before asserting on another replica.
async fn await_replica_refresh() {
    tokio::time::sleep(Duration::from_millis(1_200)).await;
}

fn completion() -> Json<Value> {
    Json(json!({
        "id": "fixture", "object": "chat.completion", "created": 0, "model": MODEL,
        "choices": [{"index": 0, "finish_reason": "stop",
            "message": {"role": "assistant", "content": "shared"}}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
    }))
}

struct RelayFixture {
    account: i64,
    balance: i64,
    group: i64,
    upstream: i64,
    api_key: String,
    api_key_id: i64,
}

async fn configure_relay(
    store: &NetworkStore,
    secret: &SecretKey,
    prefix: &str,
    upstream_url: String,
) -> RelayFixture {
    let accounts = store.accounts();
    let account = accounts
        .create_account(prefix, Role::User, AccountKind::Personal)
        .await
        .unwrap();
    let balance = accounts.adjust_balance(account, 5_000_000).await.unwrap();
    let groups = store.routing_groups();
    let group = groups.create(prefix, None).await.unwrap();
    accounts
        .set_account_groups(account, &[group])
        .await
        .unwrap();
    let upstreams = store.upstreams(secret);
    let upstream_id = upstreams
        .create(&NewUpstream {
            name: prefix.into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: upstream_url,
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: vec![(MODEL.into(), None)],
            key: Some("fixture".into()),
        })
        .await
        .unwrap();
    groups
        .join(group, upstream_id, fastllm_store::DEFAULT_PLACE)
        .await
        .unwrap();
    store
        .pricing()
        .set_price(&Price {
            model: MODEL.into(),
            input: 1_000_000,
            output: 1_000_000,
            cache_read: None,
            cache_write: None,
            cache_write_long: None,
            per_request: 100,
            tiers: Vec::new(),
            service_tiers: Vec::new(),
            fast_ratio: None,
            extras: Default::default(),
            web_search: None,
            web_search_per_request: false,
            off_peak: None,
        })
        .await
        .unwrap();
    let made = store
        .api_keys(secret)
        .create_scoped(prefix, None, &ApiKeyScope::Groups(vec![group]), account)
        .await
        .unwrap();
    RelayFixture {
        account,
        balance,
        group,
        upstream: upstream_id,
        api_key: made.api_key,
        api_key_id: made.record.id,
    }
}

async fn exercise(direct: &str, runtime: &str) {
    migrate_database(direct);
    let redis = std::env::var("FASTLLM_TEST_REDIS_URL").unwrap();
    let client = Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let (secret, encoded) = SecretKey::generate().unwrap();
    let prefix = format!("network-serve-{}", fastllm_core::clock::unix_millis());
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", upstream.local_addr().unwrap());
    let upstream_task = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new().route("/v1/chat/completions", post(|| async { completion() })),
        )
        .await
        .unwrap();
    });

    let store = NetworkStore::open(direct).await.unwrap();
    let RelayFixture {
        account,
        balance,
        group,
        upstream: upstream_id,
        api_key,
        api_key_id,
    } = configure_relay(&store, &secret, &prefix, upstream_url).await;
    let upstreams = store.upstreams(&secret);
    let accounts = store.accounts();
    let groups = store.routing_groups();
    let pricing = store.pricing();
    let catalog = |date: &str, input, output| {
        Document::from_litellm(
            &json!({
                MODEL: {
                    "mode": "chat",
                    "input_cost_per_token": input,
                    "output_cost_per_token": output,
                }
            })
            .to_string(),
            date.into(),
        )
        .unwrap()
    };
    let baseline = catalog("2026-12-20", 0.000_001, 0.000_001);
    let (state, _) = pricing.catalog().await.unwrap();
    let (_, baseline_state) = pricing
        .change_catalog(state.generation, Some((&baseline, None)))
        .await
        .unwrap()
        .unwrap();
    let coordination = Some((redis.as_str(), prefix.as_str()));
    let mut first = Gateway::start(&client, runtime, &encoded, coordination, None).await;
    let mut second = Gateway::start(&client, runtime, &encoded, coordination, None).await;
    assert_eq!(
        first.models(&client, &api_key).await["data"][0]["id"],
        MODEL
    );
    assert_eq!(
        second.models(&client, &api_key).await["data"][0]["id"],
        MODEL
    );
    let result = first
        .chat(&client, &api_key, "attempt-1")
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["choices"][0]["message"]["content"], "shared");
    assert_eq!(
        second.chat(&client, &api_key, "attempt-1").await.status(),
        StatusCode::CONFLICT
    );

    upstreams
        .set_enabled(&UpstreamRef::Id(upstream_id), false)
        .await
        .unwrap();
    await_replica_refresh().await;
    assert_eq!(second.models(&client, &api_key).await["data"], json!([]));
    first.stop();
    upstreams
        .set_enabled(&UpstreamRef::Id(upstream_id), true)
        .await
        .unwrap();
    await_replica_refresh().await;
    second
        .chat(&client, &api_key, "attempt-2")
        .await
        .error_for_status()
        .unwrap();
    let remaining = accounts.user(account).await.unwrap().balance;
    assert_eq!(balance - remaining, 210);
    let logs = store
        .request_logs()
        .list(&LogQuery {
            api_key_id: Some(api_key_id),
            status: vec![200],
            limit: 10,
            ..LogQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(logs.len(), 2);

    let updated = catalog("2026-12-21", 0.000_002, 0.000_003);
    let (_, active) = pricing
        .change_catalog(baseline_state.generation, Some((&updated, None)))
        .await
        .unwrap()
        .unwrap();
    pricing.delete_price(MODEL).await.unwrap();
    await_replica_refresh().await;
    second
        .chat(&client, &api_key, "official-price")
        .await
        .error_for_status()
        .unwrap();
    let updated_balance = accounts.user(account).await.unwrap().balance;
    assert_eq!(remaining - updated_balance, 12);

    let (_, restored) = pricing
        .change_catalog(active.generation, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.active.unwrap().version, baseline.version);
    await_replica_refresh().await;
    second
        .chat(&client, &api_key, "restored-price")
        .await
        .error_for_status()
        .unwrap();
    assert_eq!(
        updated_balance - accounts.user(account).await.unwrap().balance,
        5
    );
    second.stop();

    accounts.delete_user(account).await.unwrap();
    groups.delete(&GroupRef::Id(group), true).await.unwrap();
    upstreams
        .delete(&UpstreamRef::Id(upstream_id))
        .await
        .unwrap();
    upstream_task.abort();
}

#[tokio::test]
#[ignore = "requires a disposable database in FASTLLM_TEST_POSTGRES_URL and FASTLLM_TEST_REDIS_URL"]
async fn postgres_replicas() {
    let url = std::env::var("FASTLLM_TEST_POSTGRES_URL").unwrap();
    exercise(&url, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable database in FASTLLM_TEST_MYSQL_URL and FASTLLM_TEST_REDIS_URL"]
async fn mysql_replicas() {
    let url = std::env::var("FASTLLM_TEST_MYSQL_URL").unwrap();
    exercise(&url, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database, its PgBouncer transaction pool, and Redis"]
async fn pgbouncer_replicas() {
    let direct = std::env::var("FASTLLM_TEST_PGBOUNCER_MIGRATION_URL").unwrap();
    let proxy = std::env::var("FASTLLM_TEST_PGBOUNCER_URL").unwrap();
    exercise(&direct, &proxy).await;
}
