//! Standalone worker for the durable request log outbox.

use std::{path::Path, time::Duration};

use anyhow::{Context, Result, anyhow};
use fastllm_server::AppState;
use fastllm_store::{
    ClickHouseLogs, LogDestination, LogRetry, NetworkStore, RequestLogDeliveryWorker,
};

const LEASE: Duration = Duration::from_secs(60);
const POLL_DELAY: Duration = Duration::from_millis(500);
const ERROR_DELAY: Duration = Duration::from_secs(5);

pub(crate) fn target_url() -> Result<Option<String>> {
    match std::env::var("FASTLLM_LOG_DATABASES") {
        Ok(value) => match value.trim() {
            "main" => Ok(None),
            value => value
                .strip_prefix("logs=")
                .map(str::trim)
                .filter(|url| {
                    url.starts_with("postgres://")
                        || url.starts_with("postgresql://")
                        || url.starts_with("mysql://")
                        || url.starts_with("clickhouse://")
                        || url.starts_with("clickhouses://")
                })
                .map(|url| Some(url.to_owned()))
                .ok_or_else(|| {
                    anyhow!("FASTLLM_LOG_DATABASES must be main or logs=<database URL>")
                }),
        },
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error).context("reading FASTLLM_LOG_DATABASES"),
    }
}

pub(crate) struct OpenLogDestination {
    pub(crate) target: LogDestination,
    sql: Option<NetworkStore>,
}

impl OpenLogDestination {
    pub(crate) async fn open(url: &str) -> Result<Self> {
        if url.starts_with("clickhouse://") || url.starts_with("clickhouses://") {
            return Ok(Self {
                target: LogDestination::ClickHouse(ClickHouseLogs::open(url)?),
                sql: None,
            });
        }
        let sql = NetworkStore::open(url).await?;
        Ok(Self {
            target: LogDestination::Sql(sql.request_logs()),
            sql: Some(sql),
        })
    }

    pub(crate) async fn close(&self) {
        if let Some(sql) = &self.sql {
            sql.close().await;
        }
    }
}

pub(crate) async fn run(database: Option<&Path>, database_url: Option<&str>) -> Result<()> {
    let url = target_url()?.context("set FASTLLM_LOG_DATABASES=logs=<database URL>")?;
    let source = crate::open_log_database(database, database_url)
        .await
        .context("opening the request log outbox database")?;
    let destination = OpenLogDestination::open(&url)
        .await
        .context("opening the request log delivery target")?;
    let worker = Box::pin(RequestLogDeliveryWorker::connect_destination(
        &source,
        destination.target.clone(),
    ))
    .await
    .context("binding the request log delivery databases")?;
    run_until(worker, crate::serve::shutdown_signal(), None).await;
    destination.close().await;
    Ok(())
}

pub(crate) async fn run_until(
    worker: RequestLogDeliveryWorker,
    shutdown: impl std::future::Future<Output = ()>,
    state: Option<&AppState>,
) {
    tracing::info!("request log delivery worker started");
    let limit = worker.batch_size();
    tokio::pin!(shutdown);
    loop {
        // Cancellation can leave only leased events. A new worker reclaims
        // them on expiry, including events committed by the target.
        let result = tokio::select! {
            biased;
            () = &mut shutdown => break,
            result = Box::pin(worker.deliver_batch_observed(limit, LEASE, |observation| {
                if let Some(state) = state {
                    state.record_request_log_delivery(observation);
                }
            })) => result,
        };
        let pause = match result {
            Ok(batch) => {
                if batch.retried > 0 || batch.lease_lost > 0 {
                    tracing::warn!(
                        acknowledged = batch.acknowledged,
                        retried = batch.retried,
                        lease_lost = batch.lease_lost,
                        "request log delivery batch deferred events"
                    );
                } else if batch.acknowledged > 0 {
                    tracing::debug!(
                        acknowledged = batch.acknowledged,
                        "delivered request log events"
                    );
                }
                if batch.acknowledged == limit as usize {
                    continue;
                }
                POLL_DELAY
            }
            Err(error) => {
                if let Some(state) = state {
                    state.record_request_log_delivery_source_error();
                }
                tracing::warn!(%error, "request log outbox operation failed; will retry");
                ERROR_DELAY
            }
        };
        tokio::select! {
            () = &mut shutdown => break,
            () = tokio::time::sleep(pause) => {}
        }
    }
}

#[derive(clap::Subcommand)]
pub(crate) enum OutboxCommand {
    /// Show the current backlog and shared admission capacity.
    Status,
    /// List pending events with a recorded delivery failure.
    Failed {
        /// Filter on the operation ID.
        #[arg(long)]
        operation: Option<String>,
        /// Maximum number of results (up to 500).
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Schedule an immediate retry for an unleased failed event.
    Retry { event_id: String },
}

pub(crate) async fn operate(
    database: Option<&Path>,
    database_url: Option<&str>,
    command: OutboxCommand,
) -> Result<()> {
    let outbox = crate::open_log_database(database, database_url)
        .await?
        .outbox();
    let result = match command {
        OutboxCommand::Status => {
            let status = outbox.status().await?;
            let mut output = serde_json::to_value(&status)?;
            output["oldest_age_seconds"] = status.oldest_age_seconds().into();
            output
        }
        OutboxCommand::Failed { operation, limit } => {
            serde_json::to_value(outbox.failed_events(operation.as_deref(), limit).await?)?
        }
        OutboxCommand::Retry { event_id } => {
            let state = match outbox.retry_failed_event(&event_id).await? {
                LogRetry::Scheduled => "scheduled",
                LogRetry::AlreadyReady => "already_ready",
                LogRetry::ActiveLease => anyhow::bail!("event {event_id} has an active lease"),
                LogRetry::NotFailed => anyhow::bail!("event {event_id} has no recorded failure"),
                LogRetry::NotFound => anyhow::bail!("pending event {event_id} does not exist"),
            };
            serde_json::json!({"event_id": event_id, "status": state})
        }
    };
    #[allow(clippy::print_stdout)]
    {
        println!("{}", serde_json::to_string_pretty(&result)?);
    }
    Ok(())
}
