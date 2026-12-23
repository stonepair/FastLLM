//! `fastllm serve`: run the gateway until a shutdown signal.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::serve::ListenerExt;
use fastllm_server::{AppState, Settings};
use fastllm_store::{
    DEFAULT_NETWORK_POOL_LIMIT, DatabaseTls, GatewayStore, NetworkStore, RequestLogDeliveryWorker,
    SecretKey, Store,
};
use tokio::{sync::watch, task::JoinSet};

use crate::secret::secret_key;

pub(crate) async fn serve(database: Option<&Path>, database_url: Option<&str>) -> Result<()> {
    let target_url = crate::log_delivery::target_url()?;
    let mut settings = Settings::from_env()?;
    let store = if let Some(url) = database_url {
        let key = std::env::var("FASTLLM_SECRET_KEY")
            .context("FASTLLM_SECRET_KEY is required for a network database")?;
        let key = SecretKey::from_base64(&key).context("FASTLLM_SECRET_KEY is invalid")?;
        settings.database_pool.max_connections =
            connection_limit("FASTLLM_DB_MAX_CONNECTIONS", DEFAULT_NETWORK_POOL_LIMIT)?;
        settings.database_pool.min_connections = connection_limit("FASTLLM_DB_MIN_CONNECTIONS", 0)?;
        let store =
            NetworkStore::open_with_config(url, settings.database_pool, DatabaseTls::FromUrl)
                .await
                .context("opening the network database")?;
        GatewayStore::Network(store, key)
    } else {
        settings.database = crate::sqlite_database(database)?;
        Store::open_with_pool_config(
            &settings.database,
            secret_key(&settings.database)?,
            settings.database_pool,
        )
        .await
        .with_context(|| format!("opening {}", settings.database.display()))?
        .into()
    };
    let log_store = if let Some(url) = target_url {
        Some(
            crate::log_delivery::OpenLogDestination::open(&url)
                .await
                .context("opening the independent request log database")?,
        )
    } else {
        None
    };
    let target = log_store.as_ref().map(|store| store.target.clone());
    let admins = store.members();
    let state = Arc::new(
        Box::pin(AppState::new_with_log_destination(
            store.clone(),
            settings.clone(),
            target.clone(),
        ))
        .await?,
    );
    state.start_request_log();
    if state.upstream_count() == 0 {
        tracing::warn!("no enabled upstreams; add one in the admin console");
    }

    let (stop, stopped) = watch::channel(false);
    let mut workers = JoinSet::new();
    {
        let state = state.clone();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            loop {
                let delay = tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    result = state.sync_price_catalog() => match result {
                        Ok(delay) => delay,
                        Err(error) => {
                            tracing::warn!(%error, "synchronizing the official price catalog failed");
                            Duration::from_secs(15 * 60)
                        }
                    },
                };
                tokio::select! {
                    () = wait_for_stop(&mut stopped) => break,
                    () = tokio::time::sleep(delay) => {}
                }
            }
        });
    }
    if let Some(fastllm_store::LogDestination::ClickHouse(logs)) = target.clone() {
        let source = store.request_logs();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    _ = every.tick() => {}
                }
                let result = tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    result = async {
                        if let Some(until) = source.claim_clickhouse_hourly_refresh().await? {
                            let refreshed = logs.refresh_hourly(fastllm_core::clock::unix_millis()).await;
                            let released = source.finish_clickhouse_hourly_refresh(until).await;
                            refreshed?;
                            released?;
                        } else {
                            logs.detect_hourly().await?;
                        }
                        Ok::<_, fastllm_store::StoreError>(())
                    } => result,
                };
                if let Err(error) = result {
                    tracing::warn!(%error, "refreshing ClickHouse request log hours failed");
                }
            }
        });
    }
    if let Some(target) = target {
        let worker = Box::pin(RequestLogDeliveryWorker::connect_destination(
            &store.request_logs(),
            target,
        ))
        .await?;
        let mut stopped = stopped.clone();
        let delivery_state = state.clone();
        workers.spawn(async move {
            crate::log_delivery::run_until(
                worker,
                async move {
                    wait_for_stop(&mut stopped).await;
                },
                Some(&delivery_state),
            )
            .await;
        });
    }
    if log_store.is_some() {
        let state = state.clone();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(15));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    _ = every.tick() => {}
                }
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    () = state.sample_request_log_outbox() => {}
                }
            }
        });
    }
    {
        let state = state.clone();
        let mut stopped = stopped.clone();
        let independent = log_store.is_some();
        workers.spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
            let mut minutes = 0u32;
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    _ = every.tick() => {}
                }
                if let Err(e) = state.flush_api_key_usage().await {
                    tracing::warn!(error = %format!("{e:#}"), "writing API key usage failed; will retry");
                }

                let probed = state.probe_cooled_keys().await;
                if probed > 0 {
                    tracing::debug!(probed, "checked upstream keys whose cooldown ended");
                }
                minutes = minutes.wrapping_add(1);
                if (independent || state.has_shared_runtime() || minutes % 60 == 1)
                    && let Err(e) = state.run_maintenance().await
                {
                    tracing::warn!(error = %format!("{e:#}"), "pruning expired records failed");
                }
            }
        });
    }

    // Charges are kept in memory per user and written every few seconds;
    // requests see pending charges immediately either way.
    {
        let state = state.clone();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    _ = every.tick() => {}
                }
                if let Err(e) = state.settle_billing().await {
                    tracing::warn!(error = %format!("{e:#}"), "settling charges failed; will retry");
                }
            }
        });
    }

    {
        let state = state.clone();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(30));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    _ = every.tick() => {}
                }
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    result = state.reconcile_payment_orders() => {
                        if let Err(error) = result {
                            tracing::warn!(%error, "loading payment orders for reconciliation failed");
                        }
                    }
                }
            }
        });
    }

    // Group subscriptions to suppliers' groups, one at a time; a slow
    // supplier holds up only the next check.
    {
        let state = state.clone();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    _ = every.tick() => {}
                }
                state.run_due_subscriptions().await;
            }
        });
    }

    #[cfg(unix)]
    {
        let state = state.clone();
        let mut stopped = stopped.clone();
        workers.spawn(async move {
            let Ok(mut hup) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
            else {
                return;
            };
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_stop(&mut stopped) => break,
                    result = hup.recv() => {
                        if result.is_none() { break; }
                    }
                }
                match state.reload().await {
                    Ok(n) => tracing::info!(
                        upstreams = n,
                        api_keys = state.api_key_count(),
                        "upstreams and API keys reloaded"
                    ),
                    Err(e) => {
                        tracing::error!(error = %format!("{e:#}"), "reload failed; keeping previous upstreams")
                    }
                }
            }
        });
    }

    let listener = tokio::net::TcpListener::bind(&settings.listen)
        .await
        .with_context(|| format!("binding {}", settings.listen))?;
    tracing::info!(
        listen = %settings.listen,
        database = store.pool_stats().backend,
        upstreams = state.upstream_count(),
        "fastllm gateway started"
    );
    if !admins.platform_has_members().await.unwrap_or(true) {
        tracing::warn!(
            "no administrator yet: run `fastllm init-admin USERNAME` or open http://{}/ to create the first owner",
            settings.listen
        );
    }
    // Streamed responses are many small writes; without TCP_NODELAY, Nagle's
    // algorithm and the client's delayed ACK stall each one by ~40 ms.
    let listener = listener.tap_io(|tcp| {
        if let Err(e) = tcp.set_nodelay(true) {
            tracing::debug!(error = %e, "could not set TCP_NODELAY");
        }
    });
    // Connection info lets the audit log record the client address of
    // requests that do not come through a reverse proxy.
    let signal_state = state.clone();
    let deregister_delay = settings.shutdown_deregister_delay;
    let result = axum::serve(
        listener,
        fastllm_server::app(state.clone())
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        signal_state.begin_shutdown();
        tracing::info!(?deregister_delay, "gateway draining");
        if !deregister_delay.is_zero() {
            tokio::time::sleep(deregister_delay).await;
        }
    })
    .await;
    // Keep settlement and delivery running until the last HTTP request finishes.
    stop.send_replace(true);
    tokio::time::timeout(settings.database_shutdown_timeout, async {
        // Finish the current iteration before flushing. Cancelling a billing
        // commit here could resend the same pending charges under a new ID.
        while let Some(worker) = workers.join_next().await {
            if let Err(error) = worker {
                tracing::warn!(%error, "gateway background task stopped unexpectedly");
            }
        }
        if let Err(e) = state.flush_api_key_usage().await {
            tracing::warn!(error = %format!("{e:#}"), "writing API key usage on shutdown failed");
        }
        state.flush_request_log().await;
        if let Err(e) = state.settle_billing().await {
            tracing::error!(error = %format!("{e:#}"), "settling charges on shutdown failed");
        }
        if let Some(log_store) = &log_store {
            log_store.close().await;
        }
        store.close().await;
    })
    .await
    .context("database cleanup exceeded the shutdown deadline")?;
    result?;
    Ok(())
}

fn connection_limit(name: &str, default: u32) -> Result<u32> {
    match std::env::var(name) {
        Ok(value) => value
            .trim()
            .parse()
            .with_context(|| format!("{name} must be an unsigned integer")),
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error).with_context(|| format!("reading {name}")),
    }
}

async fn wait_for_stop(stopped: &mut watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

/// Resolves on Ctrl-C or, on Unix, SIGTERM (what systemd, Docker and
/// Kubernetes send to stop a service).
pub(crate) async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
    tracing::info!("shutting down");
}
