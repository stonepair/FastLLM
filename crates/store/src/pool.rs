//! SQLx pool settings and observations for latency-sensitive acquisitions.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use sqlx::pool::{PoolConnection, PoolOptions};
use sqlx::{Database, Pool};

use crate::StoreError;

/// Per-process settings for a database runtime pool.
#[derive(Debug, Clone, Copy)]
pub struct DatabasePoolConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
    pub acquire_slow_threshold: Duration,
    pub idle_timeout: Option<Duration>,
    pub max_lifetime: Option<Duration>,
    /// Optional execution deadline for the read-only runtime revision query.
    pub revision_query_timeout: Option<Duration>,
}

impl Default for DatabasePoolConfig {
    fn default() -> Self {
        Self {
            max_connections: crate::DEFAULT_NETWORK_POOL_LIMIT,
            min_connections: 0,
            acquire_timeout: Duration::from_secs(5),
            acquire_slow_threshold: Duration::from_secs(2),
            idle_timeout: Some(Duration::from_secs(600)),
            max_lifetime: Some(Duration::from_secs(1800)),
            revision_query_timeout: None,
        }
    }
}

impl DatabasePoolConfig {
    /// SQLite keeps one connection per process.
    #[must_use]
    pub fn sqlite() -> Self {
        Self {
            max_connections: 1,
            ..Self::default()
        }
    }

    pub(crate) fn options<DB: Database>(self) -> Result<PoolOptions<DB>, StoreError> {
        if self.max_connections == 0 || self.min_connections > self.max_connections {
            return Err(StoreError::Invalid(
                "database pool requires 0 <= min <= max and max > 0".into(),
            ));
        }
        if self.acquire_timeout.is_zero() {
            return Err(StoreError::Invalid(
                "database pool acquire timeout must be positive".into(),
            ));
        }
        if self
            .revision_query_timeout
            .is_some_and(|timeout| timeout.is_zero())
        {
            return Err(StoreError::Invalid(
                "revision query timeout must be positive".into(),
            ));
        }
        Ok(PoolOptions::new()
            .max_connections(self.max_connections)
            .min_connections(self.min_connections)
            .acquire_timeout(self.acquire_timeout)
            .acquire_slow_threshold(self.acquire_slow_threshold)
            .idle_timeout(self.idle_timeout)
            .max_lifetime(self.max_lifetime))
    }
}

pub(crate) async fn read_revision<T>(
    timeout: Option<Duration>,
    query: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, StoreError> {
    match timeout {
        Some(timeout) => Ok(tokio::time::timeout(timeout, query)
            .await
            .map_err(|_| StoreError::RevisionQueryTimedOut)??),
        None => Ok(query.await?),
    }
}

/// Finite upper bounds for the acquisition latency histogram, in seconds.
pub const DATABASE_ACQUIRE_BUCKETS: [f64; 11] = [
    0.000_1, 0.000_5, 0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 1.0, 2.0, 5.0,
];

/// Observations for acquisitions measured explicitly by the store.
#[derive(Debug, Clone, Copy, Default)]
pub struct DatabaseAcquireStats {
    /// Cumulative histogram counts at the finite bounds.
    pub buckets: [u64; DATABASE_ACQUIRE_BUCKETS.len()],
    pub seconds_sum: f64,
    pub count: u64,
    pub timeouts: u64,
}

/// Live connection counts and sampled acquire timings for a single pool.
#[derive(Debug, Clone, Copy)]
pub struct DatabasePoolStats {
    pub backend: &'static str,
    pub connections: u32,
    pub idle_connections: usize,
    pub max_connections: u32,
    pub acquire: DatabaseAcquireStats,
}

#[derive(Debug, Default)]
pub(crate) struct PoolMonitor(Mutex<DatabaseAcquireStats>);

impl PoolMonitor {
    fn lock(&self) -> std::sync::MutexGuard<'_, DatabaseAcquireStats> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn acquire<DB: Database>(
        &self,
        pool: &Pool<DB>,
    ) -> Result<PoolConnection<DB>, sqlx::Error> {
        let started = Instant::now();
        let result = pool.acquire().await;
        let elapsed = started.elapsed().as_secs_f64();
        let mut stats = self.lock();
        stats.count += 1;
        stats.seconds_sum += elapsed;
        stats.timeouts += u64::from(matches!(result, Err(sqlx::Error::PoolTimedOut)));
        let first = DATABASE_ACQUIRE_BUCKETS.partition_point(|&upper| upper < elapsed);
        for count in &mut stats.buckets[first..] {
            *count += 1;
        }
        result
    }

    pub(crate) fn snapshot<DB: Database>(
        &self,
        backend: &'static str,
        pool: &Pool<DB>,
    ) -> DatabasePoolStats {
        DatabasePoolStats {
            backend,
            connections: pool.size(),
            idle_connections: pool.num_idle(),
            max_connections: pool.options().get_max_connections(),
            acquire: *self.lock(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn reports_acquire_timeout_and_closes_after_a_borrowed_connection_returns() {
        let pool = DatabasePoolConfig {
            acquire_timeout: Duration::from_millis(30),
            ..DatabasePoolConfig::sqlite()
        }
        .options::<sqlx::Sqlite>()
        .unwrap()
        .connect("sqlite::memory:")
        .await
        .unwrap();
        let monitor = PoolMonitor::default();
        let held = monitor.acquire(&pool).await.unwrap();
        assert!(matches!(
            monitor.acquire(&pool).await,
            Err(sqlx::Error::PoolTimedOut)
        ));
        let stats = monitor.snapshot("sqlite", &pool);
        assert_eq!(
            (
                stats.connections,
                stats.idle_connections,
                stats.max_connections
            ),
            (1, 0, 1)
        );
        assert_eq!(stats.acquire.count, 2);
        assert_eq!(stats.acquire.timeouts, 1);
        let closing = pool.close();
        tokio::pin!(closing);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut closing)
                .await
                .is_err()
        );
        drop(held);
        closing.await;
        assert!(pool.is_closed());
    }

    #[tokio::test]
    async fn sql_read_deadline_is_separate_from_pool_checkout() {
        let result = read_revision(
            Some(Duration::from_millis(10)),
            std::future::pending::<Result<(), sqlx::Error>>(),
        )
        .await;
        assert!(matches!(result, Err(StoreError::RevisionQueryTimedOut)));
    }
}
