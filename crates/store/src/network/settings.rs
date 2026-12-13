//! Network database implementations of the shared settings repository.

use std::collections::HashMap;

use serde_json::Value;
use sqlx::Connection;

use super::{NetworkPool, NetworkStore};
use crate::groups::lock_groups;
use crate::query::Dialect;
use crate::repository::write_tx;
use crate::settings::{
    CheckedChanges, Scope, actual_changes, default_groups_to_validate, prune_logs, read_settings,
    retention_cutoffs, validate_default_groups, write_settings,
};
use crate::{SettingChange, SettingsStore, StoreError};

macro_rules! lock_scope {
    ($db:ty, $tx:ident, $scope:ident, $platform_lock:literal) => {{
        let mut query = match $scope {
            Scope::Platform => sqlx::QueryBuilder::<$db>::new($platform_lock),
            Scope::Account(id) => {
                let mut query = sqlx::QueryBuilder::<$db>::new("SELECT id FROM users WHERE id = ");
                query.push_bind(id);
                query
            }
            Scope::Identity(id) => {
                let mut query =
                    sqlx::QueryBuilder::<$db>::new("SELECT id FROM identities WHERE id = ");
                query.push_bind(id);
                query
            }
        };
        query
            .push(" FOR UPDATE")
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?;
    }};
}

impl NetworkStore {
    /// Platform, account and identity settings.
    #[must_use]
    pub fn settings(&self) -> SettingsStore {
        SettingsStore::network(self.clone())
    }

    pub(crate) async fn settings_rows(
        &self,
        scope: Scope,
    ) -> Result<HashMap<String, Value>, StoreError> {
        let rows = match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                read_settings!(sqlx::Postgres, &mut *conn, scope, "key")
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                read_settings!(sqlx::MySql, &mut *conn, scope, "`key`")
            }
        };
        Ok(rows)
    }

    pub(crate) async fn write_settings(
        &self,
        scope: Scope,
        checked: CheckedChanges,
    ) -> Result<Vec<SettingChange>, StoreError> {
        // Serialize changes for a scope before loading its before-values,
        // including the first write, when the setting row does not yet exist.
        let defaults = default_groups_to_validate(scope, &checked);
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let dialect = Dialect::Postgres;
                let mut tx = write_tx!(conn, dialect);
                if let Some((_, groups)) = &defaults {
                    lock_groups!(sqlx::Postgres, tx, dialect, groups.clone());
                }
                lock_scope!(
                    sqlx::Postgres,
                    tx,
                    scope,
                    r#"SELECT auth FROM runtime_versions WHERE "only" = 1"#
                );
                validate_default_groups!(sqlx::Postgres, &mut *tx, dialect, &defaults);
                let before = read_settings!(sqlx::Postgres, &mut *tx, scope, "key");
                let actual = actual_changes(before, checked);
                write_settings!(sqlx::Postgres, &mut *tx, scope, actual, "key", false);
                tx.commit().await?;
                Ok(actual)
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let dialect = Dialect::Mysql;
                let mut tx = write_tx!(conn, dialect);
                if let Some((_, groups)) = &defaults {
                    lock_groups!(sqlx::MySql, tx, dialect, groups.clone());
                }
                lock_scope!(
                    sqlx::MySql,
                    tx,
                    scope,
                    "SELECT auth FROM runtime_versions WHERE `only` = 1"
                );
                validate_default_groups!(sqlx::MySql, &mut *tx, dialect, &defaults);
                let before = read_settings!(sqlx::MySql, &mut *tx, scope, "`key`");
                let actual = actual_changes(before, checked);
                write_settings!(sqlx::MySql, &mut *tx, scope, actual, "`key`", true);
                tx.commit().await?;
                Ok(actual)
            }
        }
    }

    /// Prunes a batch under the committed platform retention policy.
    ///
    /// # Errors
    /// Returns an error if the policy or a deletion cannot be committed.
    pub async fn prune_retained_logs(&self, batch: u32) -> Result<(u64, u64), StoreError> {
        let deleted = match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn
                    .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
                    .await?;
                sqlx::query(r#"SELECT auth FROM runtime_versions WHERE "only" = 1 FOR SHARE"#)
                    .fetch_one(&mut *tx)
                    .await?;
                let settings = read_settings!(sqlx::Postgres, &mut *tx, Scope::Platform, "key");
                let cutoffs = retention_cutoffs(settings);
                let deleted = prune_logs!(
                    sqlx::Postgres,
                    &mut *tx,
                    crate::query::Dialect::Postgres,
                    cutoffs,
                    batch,
                    "WITH expired AS MATERIALIZED (
                         SELECT id FROM audit_log WHERE created_at < $1
                         ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED
                     )
                     DELETE FROM audit_log l USING expired WHERE l.id = expired.id"
                );
                tx.commit().await?;
                deleted
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                sqlx::query("SELECT auth FROM runtime_versions WHERE `only` = 1 FOR SHARE")
                    .fetch_one(&mut *tx)
                    .await?;
                let settings = read_settings!(sqlx::MySql, &mut *tx, Scope::Platform, "`key`");
                let cutoffs = retention_cutoffs(settings);
                let deleted = prune_logs!(
                    sqlx::MySql,
                    &mut *tx,
                    crate::query::Dialect::Mysql,
                    cutoffs,
                    batch,
                    "DELETE FROM audit_log WHERE created_at < ? ORDER BY id LIMIT ?"
                );
                tx.commit().await?;
                deleted
            }
        };
        Ok(deleted)
    }
}
