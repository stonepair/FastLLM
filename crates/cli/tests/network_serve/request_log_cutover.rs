//! Stopped cutover and fault rehearsal against two disposable Docker databases.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use fastllm_core::access::Area;
use fastllm_store::{ClickHouseLogs, LogDestination, MemberRole, SettingsScope};
use tokio::sync::Semaphore;

use super::*;

const ADMIN_TOKEN: &str = "fl-pat-cutover-fixture";
const CHARGE: i64 = 105;

async fn until(message: &str, mut check: impl AsyncFnMut() -> bool) {
    let result = tokio::time::timeout(Duration::from_secs(45), async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(result.is_ok(), "{message}");
}

async fn admin(client: &Client, gateway: &Gateway, path: &str) -> Value {
    client
        .get(format!("{}/api/admin{path}", gateway.url))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn cutover_cli(source: &str, target: &str, arguments: &[&str]) -> std::process::Output {
    cli()
        .env("FASTLLM_DATABASE_URL", source)
        .env("FASTLLM_LOG_DATABASES", format!("logs={target}"))
        .args(arguments)
        .output()
        .unwrap()
}

fn checked_cli(source: &str, target: &str, arguments: &[&str]) {
    let output = cutover_cli(source, target, arguments);
    assert!(
        output.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn stop_gracefully(gateway: &mut Gateway) {
    let result = Command::new("kill")
        .arg("-TERM")
        .arg(gateway.child.id().to_string())
        .status()
        .unwrap();
    assert!(
        result.success(),
        "could not send SIGTERM to the gateway fixture"
    );
    until("gateway did not stop gracefully", async || {
        gateway.child.try_wait().unwrap().is_some_and(|status| {
            assert!(status.success(), "gateway shutdown failed: {status}");
            true
        })
    })
    .await;
}

struct PausedLogDatabase<'a>(&'a str);

impl<'a> PausedLogDatabase<'a> {
    fn pause(container: &'a str) -> Self {
        let status = Command::new("docker")
            .args(["pause", container])
            .status()
            .unwrap();
        assert!(status.success(), "could not pause the log database fixture");
        Self(container)
    }
}

impl Drop for PausedLogDatabase<'_> {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["unpause", self.0]).status();
    }
}

fn assert_rehearsal_container(container: &str) {
    assert!(container.starts_with("fastllm-store-") && container.ends_with("-log-db"));
    let label = Command::new("docker")
        .args([
            "inspect",
            "--format",
            r#"{{index .Config.Labels "fastllm.test"}}"#,
            container,
        ])
        .output()
        .unwrap();
    assert!(label.status.success());
    assert_eq!(
        String::from_utf8_lossy(&label.stdout).trim(),
        "request-log-cutover"
    );
}

#[tokio::test]
#[ignore = "run scripts/test-store.sh <backend> request-log-cutover with disposable Docker databases"]
async fn rehearse_request_log_cutover() {
    let source_direct = std::env::var("FASTLLM_TEST_CUTOVER_SOURCE_DIRECT").unwrap();
    let source_runtime = std::env::var("FASTLLM_TEST_CUTOVER_SOURCE_RUNTIME").unwrap();
    let target_direct = std::env::var("FASTLLM_TEST_CUTOVER_TARGET_DIRECT").unwrap();
    let target_runtime = std::env::var("FASTLLM_TEST_CUTOVER_TARGET_RUNTIME").unwrap();
    let log_container = std::env::var("FASTLLM_TEST_CUTOVER_LOG_CONTAINER").unwrap();
    assert_rehearsal_container(&log_container);
    assert_ne!(source_direct, target_direct);
    migrate_database(&source_direct);
    let clickhouse = target_direct.starts_with("clickhouse://");
    if !clickhouse {
        migrate_database(&target_direct);
    }
    match std::env::var("FASTLLM_TEST_CUTOVER_LAYOUT").as_deref() {
        Ok("single") => {}
        Ok("weekly") => {
            let databases = [&source_runtime, &target_runtime];
            for database in databases.iter().take(if clickhouse { 1 } else { 2 }) {
                checked_cli(
                    database,
                    &target_runtime,
                    &["backfill-request-logs", "--activate"],
                );
            }
        }
        other => panic!("unexpected cutover layout: {other:?}"),
    }

    let source = NetworkStore::open(&source_direct).await.unwrap();
    let source_logs = source.request_logs();
    let target_logs = if clickhouse {
        LogDestination::ClickHouse(ClickHouseLogs::open(&target_direct).unwrap())
    } else {
        LogDestination::Sql(
            NetworkStore::open(&target_direct)
                .await
                .unwrap()
                .request_logs(),
        )
    };
    let outbox = source_logs.outbox();
    outbox.set_capacity(4).await.unwrap();
    source
        .settings()
        .set(
            SettingsScope::Platform,
            &[("time_zone".into(), Some(json!("+05:30")))],
        )
        .await
        .unwrap();
    let members = source.members();
    let owner = members
        .create(
            members.platform_account().await.unwrap(),
            "cutover-owner",
            None,
            "unusable",
            MemberRole::Owner,
        )
        .await
        .unwrap();
    let scopes = Area::ALL
        .iter()
        .map(|area| format!("{}:write", area.as_str()))
        .collect::<Vec<_>>();
    source
        .access_tokens()
        .insert_for_test(owner, ADMIN_TOKEN, &scopes.join(","))
        .await
        .unwrap();

    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", upstream.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let reached = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let upstream_task = tokio::spawn({
        let (calls, reached, release) = (calls.clone(), reached.clone(), release.clone());
        async move {
            let app = Router::new().route(
                "/v1/chat/completions",
                post(move || {
                    let (calls, reached, release) =
                        (calls.clone(), reached.clone(), release.clone());
                    async move {
                        // The two requests immediately after the baseline stay
                        // in flight until the log database is unavailable.
                        if matches!(calls.fetch_add(1, Ordering::Relaxed), 1 | 2) {
                            reached.add_permits(1);
                            release.acquire().await.unwrap().forget();
                        }
                        completion()
                    }
                }),
            );
            axum::serve(upstream, app).await.unwrap();
        }
    });
    let (key, encoded) = SecretKey::generate().unwrap();
    let fixture = configure_relay(&source, &key, "cutover-fixture", upstream_url).await;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let log_path = format!("/logs?api_key={}&status=200", fixture.api_key_id);
    let spend_path = format!("/reports/spend?account={}", fixture.account);

    let mut before = Gateway::start(&client, &source_runtime, &encoded, None, None).await;
    assert_eq!(
        before
            .chat(&client, &fixture.api_key, "before")
            .await
            .status(),
        StatusCode::OK
    );
    until("baseline log was not visible", async || {
        admin(&client, &before, &log_path)
            .await
            .as_array()
            .unwrap()
            .len()
            == 1
    })
    .await;
    let baseline_logs = admin(&client, &before, &log_path).await;
    let baseline_report = admin(&client, &before, &spend_path).await;
    assert_eq!(baseline_report["total"]["cost"], CHARGE);
    assert_eq!(baseline_report["total"]["requests"], 1);
    stop_gracefully(&mut before).await;
    let accounts = source.accounts();
    assert_eq!(
        fixture.balance - accounts.user(fixture.account).await.unwrap().balance,
        CHARGE
    );
    assert_eq!(outbox.status().await.unwrap().slots_used, 0);

    checked_cli(&source_runtime, &target_runtime, &["migrate-request-logs"]);
    checked_cli(&source_runtime, &target_runtime, &["cutover-request-logs"]);
    checked_cli(&source_runtime, &target_runtime, &["cutover-request-logs"]);
    let mut first = Gateway::start(
        &client,
        &source_runtime,
        &encoded,
        None,
        Some(&target_runtime),
    )
    .await;
    let mut second = Gateway::start(
        &client,
        &source_runtime,
        &encoded,
        None,
        Some(&target_runtime),
    )
    .await;
    assert_eq!(admin(&client, &first, &log_path).await, baseline_logs);
    assert_eq!(admin(&client, &second, &spend_path).await, baseline_report);

    let (one, two, paused) = tokio::join!(
        first.chat(&client, &fixture.api_key, "in-flight-one"),
        second.chat(&client, &fixture.api_key, "in-flight-two"),
        async {
            tokio::time::timeout(Duration::from_secs(10), reached.acquire_many(2))
                .await
                .unwrap()
                .unwrap()
                .forget();
            assert_eq!(outbox.status().await.unwrap().slots_used, 4);
            let paused = PausedLogDatabase::pause(&log_container);
            for gateway in [&first, &second] {
                assert_eq!(
                    client
                        .get(format!("{}/readyz", gateway.url))
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::OK,
                );
            }
            assert_eq!(
                first
                    .chat(&client, &fixture.api_key, "at-capacity")
                    .await
                    .status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
            release.add_permits(2);
            paused
        }
    );
    assert_eq!(one.status(), StatusCode::OK);
    assert_eq!(two.status(), StatusCode::OK);
    assert_eq!(outbox.status().await.unwrap().pending_events, 2);
    assert_eq!(
        first
            .chat(&client, &fixture.api_key, "accepted-during-outage")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        second
            .chat(&client, &fixture.api_key, "outage-capacity")
            .await
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    let blocked = outbox.status().await.unwrap();
    assert_eq!((blocked.pending_events, blocked.slots_used), (3, 3));
    assert!(blocked.pending_payload_bytes > 0);
    assert_eq!(
        admin(&client, &first, &spend_path).await["total"]["cost"],
        4 * CHARGE
    );
    drop(paused);

    until("automatic delivery did not clear the backlog", async || {
        let status = outbox.status().await.unwrap();
        status.pending_events == 0 && status.slots_used == 0
    })
    .await;
    let outage_rows = admin(&client, &second, &log_path).await;
    assert_eq!(outage_rows.as_array().unwrap().len(), 4);
    assert_eq!(
        second
            .chat(&client, &fixture.api_key, "after-recovery")
            .await
            .status(),
        StatusCode::OK,
    );
    until("the post-recovery request was not delivered", async || {
        outbox.status().await.unwrap().pending_events == 0
    })
    .await;
    let rows = admin(&client, &second, &log_path).await;
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows.contains(&baseline_logs[0]));
    let ids = rows
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 5);
    let query = LogQuery {
        api_key_id: Some(fixture.api_key_id),
        status: vec![200],
        limit: 10,
        ..Default::default()
    };
    assert_eq!(source_logs.list(&query).await.unwrap().len(), 1);
    let delivered = target_logs.list(&query).await.unwrap();
    assert_eq!(delivered.len(), 5);
    assert_eq!(
        delivered.iter().map(|log| log.cost.unwrap()).sum::<i64>(),
        5 * CHARGE
    );
    assert_eq!(
        fixture.balance - accounts.user(fixture.account).await.unwrap().balance,
        5 * CHARGE
    );
    assert_eq!(
        admin(&client, &second, &spend_path).await["total"]["cost"],
        5 * CHARGE
    );
    let upstreams = admin(&client, &second, "/upstreams").await;
    let upstream = upstreams.as_array().unwrap().first().unwrap();
    assert_eq!(upstream["usage"]["requests"], 5);
    assert_eq!(upstream["usage"]["failed"], 0);
    let health = upstream["model_health"].as_array().unwrap();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0]["requests"], 5);
    assert_eq!(health[0]["last_status"], 200);

    if clickhouse {
        let accounts = admin(&client, &second, "/logs/accounts").await;
        assert!(
            accounts
                .as_array()
                .unwrap()
                .iter()
                .any(|account| { account["id"] == fixture.account && account["requests"] == 5 })
        );
        let facets_path = format!("/logs/facets?api_key={}", fixture.api_key_id);
        let facets = admin(&client, &second, &facets_path).await;
        assert!(
            facets
                .as_array()
                .unwrap()
                .iter()
                .any(|facet| { facet["status"] == 200 && facet["count"] == 5 })
        );
    }
    stop_gracefully(&mut first).await;
    stop_gracefully(&mut second).await;
    upstream_task.abort();
}
