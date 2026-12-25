//! Writes request logs to the database in batches, off the request path.
//!
//! Each finished request pushes one row into a bounded channel; a
//! background task takes up to [`BATCH`] rows, or whatever has arrived
//! after [`LINGER`], and writes them in one transaction. A request never
//! waits on the database:
//!
//! - When the queue is full (the database is stuck or far behind), the
//!   row is dropped and counted, never awaited. The count is reported in
//!   the log so the loss is visible.
//! - A failed write is retried once after a pause, then dropped and
//!   counted, so one bad moment does not grow the backlog forever.
//! - Dropping the [`RequestLogWriter`] closes the queue, and
//!   [`WriterTask::finish`] waits for the task to write what is left
//!   (sub2api drains the same way), so a graceful stop loses nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use fastllm_store::{LogDestination, RequestLogRecord, RequestLogs};
use tokio::sync::mpsc;

/// Rows held in memory waiting to be written.
const QUEUE: usize = 10_000;
/// Most rows per write.
const BATCH: usize = 500;
/// Longest a row waits for companions before a partial batch is written.
const LINGER: Duration = Duration::from_millis(500);

/// Handle for queueing rows. Cheap to clone.
#[derive(Debug, Clone)]
pub(crate) struct RequestLogWriter {
    tx: Option<mpsc::Sender<RequestLogRecord>>,
    durable: Option<RequestLogs>,
    dropped: Arc<AtomicU64>,
}

impl RequestLogWriter {
    /// Starts the background writer. Must be called inside a Tokio runtime.
    pub(crate) fn spawn(store: RequestLogs) -> (Self, WriterTask) {
        Self::spawn_to(store, None)
    }

    pub(crate) fn spawn_independent(
        source: RequestLogs,
        target: LogDestination,
    ) -> (Self, WriterTask) {
        Self::spawn_to(source, Some(target))
    }

    fn spawn_to(store: RequestLogs, target: Option<LogDestination>) -> (Self, WriterTask) {
        let (tx, rx) = mpsc::channel(QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(run(store, target, rx, dropped.clone()));
        (
            Self {
                tx: Some(tx),
                durable: None,
                dropped,
            },
            WriterTask(task),
        )
    }

    pub(crate) fn durable(store: RequestLogs) -> Self {
        Self {
            tx: None,
            durable: Some(store),
            dropped: Arc::default(),
        }
    }

    pub(crate) fn is_durable(&self) -> bool {
        self.durable.is_some()
    }

    /// In shared mode the caller waits for the write before finishing the response.
    pub(crate) fn record(
        &self,
        row: RequestLogRecord,
    ) -> Option<tokio::task::JoinHandle<Result<(), crate::error::RelayError>>> {
        let Some(store) = self.durable.clone() else {
            self.push(row);
            return None;
        };
        let dropped = self.dropped.clone();
        Some(tokio::spawn(async move {
            store
                .insert(std::slice::from_ref(&row))
                .await
                .map_err(|error| {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    tracing::error!(%error, "writing a durable diagnostic request log failed");
                    crate::error::RelayError::internal(error)
                })
        }))
    }

    /// Queues a row; never waits.
    fn push(&self, row: RequestLogRecord) {
        if self.tx.as_ref().is_some_and(|tx| tx.try_send(row).is_err()) {
            let n = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            // One warning per thousand, not one per request.
            if n % 1000 == 1 {
                tracing::warn!(dropped = n, "request log queue full; dropping rows");
            }
        }
    }

    /// Rows lost so far (queue full or write failed).
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// The background task; await [`WriterTask::finish`] after dropping every
/// writer handle to flush what is queued.
#[derive(Debug)]
pub(crate) struct WriterTask(tokio::task::JoinHandle<()>);

impl WriterTask {
    pub(crate) async fn finish(self) {
        let _ = self.0.await;
    }
}

async fn run(
    store: RequestLogs,
    target: Option<LogDestination>,
    mut rx: mpsc::Receiver<RequestLogRecord>,
    dropped: Arc<AtomicU64>,
) {
    let mut batch = Vec::with_capacity(BATCH);
    loop {
        // Wait for the first row of a batch; `None` means every sender is
        // gone and the queue is empty: flush done, stop.
        let Some(first) = rx.recv().await else {
            return;
        };
        batch.push(first);
        let deadline = tokio::time::Instant::now() + LINGER;
        while batch.len() < BATCH {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(row)) => batch.push(row),
                // Closed or lingered long enough: write what we have.
                Ok(None) | Err(_) => break,
            }
        }
        if let Some(target) = &target {
            // The business transaction may have committed even if delivery
            // failed. Retrying the entire diagnostic batch could count it twice.
            if let Err(error) = Box::pin(target.insert_diagnostics(&store, &batch)).await {
                dropped.fetch_add(batch.len() as u64, Ordering::Relaxed);
                tracing::warn!(%error, rows = batch.len(), "writing independent diagnostic logs failed");
            }
            batch.clear();
        } else {
            write(&store, &mut batch, &dropped).await;
        }
    }
}

async fn write(store: &RequestLogs, batch: &mut Vec<RequestLogRecord>, dropped: &AtomicU64) {
    for attempt in 0..2 {
        match store.insert(batch).await {
            Ok(()) => {
                batch.clear();
                return;
            }
            Err(e) if attempt == 0 => {
                tracing::warn!(error = %e, rows = batch.len(), "writing request logs failed; retrying");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => {
                tracing::error!(error = %e, rows = batch.len(), "writing request logs failed; rows dropped");
            }
        }
    }
    dropped.fetch_add(batch.len() as u64, Ordering::Relaxed);
    batch.clear();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use fastllm_store::{LogQuery, Outcome, SecretKey, Store};

    use super::*;

    fn row(i: i64) -> RequestLogRecord {
        RequestLogRecord {
            id: 0,
            created_at: i,
            api_key_id: None,
            upstream_id: None,
            upstream_name: None,
            model: "m".into(),
            protocol: "openai_chat".into(),
            upstream_protocol: None,
            status: 200,
            outcome: Outcome::Complete,
            stream: false,
            attempts: 1,
            hops: 1,
            first_byte_ms: None,
            overhead_us: None,
            duration_ms: 1,
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_write_long_tokens: 0,
            output_tokens: 0,
            audio_input_tokens: 0,
            audio_output_tokens: 0,
            web_searches: 0,
            web_fetches: 0,
            client_web_fetches: 0,
            client_agent: None,
            user_agent: None,
            client_hint: None,
            reasoning_tokens: 0,
            user_id: None,
            member_id: None,
            project_id: None,
            org_id: None,
            cost: None,
            upstream_cost: None,
            upstream_cost_ratio_ppm: None,
            original_charge: None,
            approval_id: None,
            route_groups: None,
            route_trace: None,
            service_tier: None,
            usage_estimated: false,
            request_id: None,
            origin: fastllm_store::Origin::Client,
        }
    }

    #[tokio::test]
    async fn shutdown_flushes_everything_queued() {
        let logs = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
            .request_logs();
        let (w, task) = RequestLogWriter::spawn(logs.clone());
        for i in 0..1234 {
            w.push(row(i));
        }
        assert_eq!(w.dropped(), 0);
        drop(w);
        task.finish().await;
        let all = logs
            .list(&LogQuery {
                limit: 1000,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(all.len(), 1000);
        assert_eq!(all[0].created_at, 1233);
        let rest = logs
            .list(&LogQuery {
                before_id: Some(all[999].id),
                limit: 1000,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(rest.len(), 234);
    }

    #[tokio::test]
    async fn a_lone_row_is_written_without_waiting_for_a_full_batch() {
        let logs = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
            .request_logs();
        let (w, _task) = RequestLogWriter::spawn(logs.clone());
        w.push(row(1));
        tokio::time::sleep(LINGER * 3).await;
        let all = logs
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(all.len(), 1);
    }
}
