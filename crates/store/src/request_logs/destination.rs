//! Selects the operational log backend. SQL remains the billing source.

use std::collections::HashMap;

use sqlx::Connection;

use super::{
    ApiKeyUsage, ClickHouseLogs, DailyUsage, GroupUsage, LogAccount, LogFacet, LogQuery,
    ModelUsage, RequestLogRecord, RequestLogs, UpstreamModelUsage, UpstreamUsage,
    UpstreamUsageReport, UsageReport, UsageSubject, usage::group_totals, write_spend_deltas,
};
use crate::StoreError;
use crate::repository::{with_db, write_tx};

/// The configured operational request log destination.
#[derive(Debug, Clone)]
pub enum LogDestination {
    Sql(RequestLogs),
    ClickHouse(ClickHouseLogs),
}

macro_rules! reads {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $output:ty;)*) => {
        $(
            /// Query operational logs using the selected backend.
            ///
            /// # Errors
            /// Fails if the storage backend cannot complete the query.
            pub async fn $name(&self, $($arg: $ty),*) -> Result<$output, StoreError> {
                match self {
                    Self::Sql(logs) => Box::pin(logs.$name($($arg),*)).await,
                    Self::ClickHouse(logs) => Box::pin(logs.$name($($arg),*)).await,
                }
            }
        )*
    };
}

impl LogDestination {
    reads! {
        fn list(q: &LogQuery) -> Vec<RequestLogRecord>;
        fn facets(q: &LogQuery) -> Vec<LogFacet>;
        fn usage_buckets(window: super::UsageWindow) -> Vec<super::UsageBucket>;
        fn daily_usage(since: i64, offset: i32, account: Option<i64>) -> Vec<DailyUsage>;
        fn usage_by_model(since: i64, subject: Option<UsageSubject>) -> Vec<ModelUsage>;
        fn usage_report(subject: UsageSubject, since: i64, offset: i32, sample: u32) -> UsageReport;
        fn upstream_usage_report(since: i64) -> UpstreamUsageReport;
        fn upstream_hourly_requests(since: i64) -> Vec<(i64, i64, u64)>;
        fn usage_by_upstream(since: i64) -> Vec<UpstreamUsage>;
        fn usage_by_upstream_model(since: i64) -> Vec<UpstreamModelUsage>;
        fn usage_by_api_key(since: i64) -> Vec<ApiKeyUsage>;
    }

    /// Join operational counts with the current business account directory.
    ///
    /// # Errors
    /// Fails on an operational or business database error.
    pub async fn accounts(
        &self,
        source: &RequestLogs,
        since: Option<i64>,
        until: Option<i64>,
        name: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<LogAccount>, StoreError> {
        match self {
            Self::Sql(logs) => Box::pin(logs.accounts(since, until, name, offset, limit)).await,
            Self::ClickHouse(logs) => {
                let counts = logs.account_counts(since, until).await?;
                let counts = serde_json::to_string(&counts).map_err(|_| {
                    StoreError::Invalid("could not encode request counts by account".into())
                })?;
                Box::pin(source.accounts_with_counts(None, None, name, offset, limit, Some(counts)))
                    .await
            }
        }
    }

    /// Aggregate usage using current business group membership.
    ///
    /// # Errors
    /// Fails if operational counts cannot be loaded.
    pub async fn usage_by_current_groups(
        &self,
        since: i64,
        memberships: HashMap<i64, Vec<i64>>,
    ) -> Result<Vec<GroupUsage>, StoreError> {
        match self {
            Self::Sql(logs) => Box::pin(logs.usage_by_current_groups(since, memberships)).await,
            Self::ClickHouse(logs) => Ok(group_totals(
                logs.upstream_counts(since).await?,
                memberships,
            )),
        }
    }

    /// Persist business spend effects and write best-effort diagnostic detail.
    ///
    /// # Errors
    /// Fails if either destination cannot commit.
    pub async fn insert_diagnostics(
        &self,
        source: &RequestLogs,
        rows: &[RequestLogRecord],
    ) -> Result<(), StoreError> {
        let target = match self {
            Self::Sql(target) => return Box::pin(source.insert_diagnostics_to(target, rows)).await,
            Self::ClickHouse(target) => target,
        };
        let Some(first) = source.reserve_delivery_ids(rows.len()).await? else {
            return Ok(());
        };
        with_db!(&source.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            write_spend_deltas!(Db, &mut *tx, rows, dialect);
            super::spend::write_spend_edges!(Db, &mut *tx, rows, None::<&str>);
            tx.commit().await?;
        });
        let rows: Vec<_> = rows
            .iter()
            .cloned()
            .zip(first..)
            .map(|(mut row, id)| {
                row.id = id;
                row
            })
            .collect();
        target.insert_history(&rows).await
    }

    /// Checks that every gateway uses the persisted destination.
    ///
    /// # Errors
    /// Fails if the databases are missing or the configured pair does not match.
    pub async fn check(source: &RequestLogs, target: Option<&Self>) -> Result<(), StoreError> {
        match target {
            None => Box::pin(source.check_log_destination(None)).await,
            Some(Self::Sql(target)) => Box::pin(source.check_log_destination(Some(target))).await,
            Some(Self::ClickHouse(target)) => source.check_clickhouse_destination(target).await,
        }
    }

    /// Prepare the current and next segment in a weekly SQL deployment.
    ///
    /// # Errors
    /// Fails if the SQL backend cannot prepare its segments.
    pub async fn prepare_active_log_segments(&self, now: i64) -> Result<(), StoreError> {
        if let Self::Sql(logs) = self {
            Box::pin(logs.prepare_active_log_segments(now)).await?;
        }
        Ok(())
    }

    /// Retire expired SQL segments.
    ///
    /// # Errors
    /// Fails if a retired segment cannot be dropped.
    pub async fn drop_retired_segments(&self) -> Result<u64, StoreError> {
        match self {
            Self::Sql(logs) => Box::pin(logs.drop_retired_segments()).await,
            Self::ClickHouse(_) => Ok(0),
        }
    }

    /// Apply the current retention policy to the independent log database.
    ///
    /// # Errors
    /// Fails if the configured backend cannot apply retention.
    pub async fn retain(&self, days: u32, now: i64) -> Result<u64, StoreError> {
        match self {
            Self::Sql(logs) if days != 0 => {
                let cutoff = now - i64::from(days) * 86_400_000;
                let mut total = 0;
                loop {
                    let deleted =
                        Box::pin(logs.prune_at_retention_boundary(cutoff, 10_000)).await?;
                    total += deleted;
                    if deleted < 10_000 {
                        return Ok(total);
                    }
                    tokio::task::yield_now().await;
                }
            }
            Self::Sql(_) => Ok(0),
            Self::ClickHouse(logs) => {
                logs.sync_retention(days).await?;
                Ok(0)
            }
        }
    }

    /// Run an explicit expiration pass.
    ///
    /// # Errors
    /// Fails if the deletion cannot complete.
    pub async fn prune(&self, cutoff: i64, batch: u32) -> Result<u64, StoreError> {
        match self {
            Self::Sql(logs) => Box::pin(logs.prune(cutoff, batch)).await,
            Self::ClickHouse(logs) => logs.prune(cutoff).await,
        }
    }
}
