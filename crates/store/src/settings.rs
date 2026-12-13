//! Stored settings of the platform, customer accounts and people
//! (SQLite migration 0033). Only values that differ from the
//! default are stored; the registry in `fastllm_core::settings` says what
//! each setting is and checks every value written.

use std::collections::HashMap;

use fastllm_core::settings::{self, Level, Values};
use serde_json::Value;
use sqlx::{Connection, SqlitePool};

use crate::{NetworkStore, StoreError};

/// Whose settings: the platform's, an account's or a person's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Platform,
    Account(i64),
    Identity(i64),
}

impl Scope {
    #[must_use]
    pub fn level(self) -> Level {
        match self {
            Self::Platform => Level::Platform,
            Self::Account(_) => Level::Account,
            Self::Identity(_) => Level::Identity,
        }
    }

    pub(crate) fn table(self) -> &'static str {
        match self {
            Self::Platform => "platform_settings",
            Self::Account(_) => "account_settings",
            Self::Identity(_) => "identity_settings",
        }
    }

    pub(crate) fn owner(self) -> Option<(&'static str, i64)> {
        match self {
            Self::Platform => None,
            Self::Account(id) => Some(("account_id", id)),
            Self::Identity(id) => Some(("identity_id", id)),
        }
    }
}

/// One setting whose stored value a write changed: what it was and is
/// now (`None` for the default), for the audit log.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingChange {
    pub key: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

#[derive(Debug, Clone)]
enum SettingsBackend {
    Sqlite(SqlitePool),
    Network(NetworkStore),
}

/// Platform, account and identity settings, with the same API for all databases.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    backend: SettingsBackend,
}

// Scope supplies closed table and column names. All values use driver binds.
macro_rules! read_settings {
    ($db:ty, $conn:expr, $scope:expr, $key:expr) => {{
        let scope: $crate::settings::Scope = $scope;
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT ");
        query.push($key).push(", value FROM ").push(scope.table());
        if let Some((column, id)) = scope.owner() {
            query.push(" WHERE ").push(column).push(" = ").push_bind(id);
        }
        let rows: Vec<(String, String)> = query.build_query_as().fetch_all($conn).await?;
        $crate::settings::decode_settings(rows)
    }};
}
pub(crate) use read_settings;

macro_rules! write_settings {
    ($db:ty, $conn:expr, $scope:ident, $changes:ident, $key:literal, $mysql:literal) => {{
        let now = fastllm_core::clock::unix_secs();
        for change in &$changes {
            if let Some(value) = &change.after {
                let mut query = sqlx::QueryBuilder::<$db>::new("INSERT INTO ");
                query.push($scope.table()).push(" (");
                if let Some((column, _)) = $scope.owner() {
                    query.push(column).push(", ");
                }
                query.push(concat!($key, ", value, updated_at) VALUES ("));
                if let Some((_, id)) = $scope.owner() {
                    query.push_bind(id).push(", ");
                }
                query
                    .push_bind(&change.key)
                    .push(", ")
                    .push_bind(value.to_string())
                    .push(", ")
                    .push_bind(now)
                    .push(")");
                if $mysql {
                    query.push(
                        " AS incoming ON DUPLICATE KEY UPDATE
                                value = incoming.value, updated_at = incoming.updated_at",
                    );
                } else {
                    query.push(" ON CONFLICT (");
                    if let Some((column, _)) = $scope.owner() {
                        query.push(column).push(", ");
                    }
                    query.push(concat!(
                        $key,
                        ") DO UPDATE SET
                               value = excluded.value, updated_at = excluded.updated_at"
                    ));
                }
                query.build().execute($conn).await?;
            } else {
                let mut query = sqlx::QueryBuilder::<$db>::new("DELETE FROM ");
                query.push($scope.table()).push(" WHERE ");
                if let Some((column, id)) = $scope.owner() {
                    query.push(column).push(" = ").push_bind(id).push(" AND ");
                }
                query.push(concat!($key, " = ")).push_bind(&change.key);
                query.build().execute($conn).await?;
            }
        }
    }};
}
pub(crate) use write_settings;

impl SettingsStore {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self {
            backend: SettingsBackend::Sqlite(pool),
        }
    }

    pub(crate) fn network(store: NetworkStore) -> Self {
        Self {
            backend: SettingsBackend::Network(store),
        }
    }

    /// Reads stored settings with registry defaults for missing values.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn values(&self, scope: Scope) -> Result<Values, StoreError> {
        // Keep driver-specific state out of the gateway's reload future.
        let stored = match &self.backend {
            SettingsBackend::Sqlite(pool) => {
                Box::pin(load(&mut *pool.acquire().await?, scope)).await?
            }
            SettingsBackend::Network(store) => Box::pin(store.settings_rows(scope)).await?,
        };
        Ok(Values::new(scope.level(), stored))
    }

    /// Applies all validated settings in one transaction. A setting equal to
    /// its default is reset, so no row is kept.
    ///
    /// # Errors
    /// Returns `StoreError::Invalid` for invalid keys or values and a database
    /// error if the changes cannot be committed.
    pub async fn set(
        &self,
        scope: Scope,
        changes: &[(String, Option<Value>)],
    ) -> Result<Vec<SettingChange>, StoreError> {
        let checked = check_changes(scope, changes)?;
        if checked.is_empty() {
            return Ok(Vec::new());
        }
        match &self.backend {
            SettingsBackend::Sqlite(pool) => {
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                let defaults = default_groups_to_validate(scope, &checked);
                validate_default_groups!(
                    sqlx::Sqlite,
                    &mut *tx,
                    crate::query::Dialect::Sqlite,
                    &defaults
                );
                let actual = actual_changes(load(&mut tx, scope).await?, checked);
                write_settings!(sqlx::Sqlite, &mut *tx, scope, actual, "key", false);
                tx.commit().await?;
                Ok(actual)
            }
            SettingsBackend::Network(store) => store.write_settings(scope, checked).await,
        }
    }
}

pub(crate) type CheckedChanges = Vec<(String, Option<Value>)>;

pub(crate) const DEFAULT_API_KEY_GROUPS: &str = "default_api_key_groups";

pub(crate) fn default_groups_to_validate(
    scope: Scope,
    changes: &CheckedChanges,
) -> Option<(i64, Vec<i64>)> {
    let Scope::Account(account) = scope else {
        return None;
    };
    let groups: Vec<_> = changes
        .iter()
        .filter(|(key, _)| key == DEFAULT_API_KEY_GROUPS)
        .filter_map(|(_, value)| value.as_ref()?.as_array())
        .flatten()
        .filter_map(Value::as_i64)
        .collect();
    (!groups.is_empty()).then_some((account, groups))
}

macro_rules! validate_default_groups {
    ($db:ty, $conn:expr, $dialect:expr, $defaults:expr) => {{
        if let Some((account, groups)) = $defaults {
            let allowed: Vec<i64> = crate::billing::usable_groups_query::<$db>(*account, $dialect)
                .build_query_scalar()
                .fetch_all($conn)
                .await?;
            if let Some(bad) = groups
                .iter()
                .find(|group| allowed.binary_search(group).is_err())
            {
                return Err(StoreError::Invalid(format!(
                    "`default_api_key_groups` names group {bad}, which the account may not use"
                )));
            }
        }
    }};
}
pub(crate) use validate_default_groups;

fn check_changes(
    scope: Scope,
    changes: &[(String, Option<Value>)],
) -> Result<CheckedChanges, StoreError> {
    changes
        .iter()
        .map(|(key, value)| {
            let def = settings::find(scope.level(), key)
                .ok_or_else(|| StoreError::Invalid(format!("unknown setting `{key}`")))?;
            let value = value
                .as_ref()
                .map(|v| {
                    def.check(v)
                        .map_err(|why| StoreError::Invalid(format!("`{key}` {why}")))
                })
                .transpose()?
                .filter(|v| *v != def.default_value());
            Ok((key.clone(), value))
        })
        .collect()
}

pub(crate) fn actual_changes(
    mut stored: HashMap<String, Value>,
    checked: CheckedChanges,
) -> Vec<SettingChange> {
    checked
        .into_iter()
        .filter_map(|(key, after)| {
            // Repeated keys in one batch see the preceding update.
            let before = match &after {
                Some(value) => stored.insert(key.clone(), value.clone()),
                None => stored.remove(&key),
            };
            (before != after).then_some(SettingChange { key, before, after })
        })
        .collect()
}

pub(crate) fn decode_settings(rows: Vec<(String, String)>) -> HashMap<String, Value> {
    rows.into_iter()
        .filter_map(|(key, text)| serde_json::from_str(&text).ok().map(|value| (key, value)))
        .collect()
}

async fn load(
    conn: &mut sqlx::SqliteConnection,
    scope: Scope,
) -> Result<HashMap<String, Value>, StoreError> {
    Ok(read_settings!(sqlx::Sqlite, &mut *conn, scope, "key"))
}

macro_rules! prune_default_groups_on {
    ($db:ty, $conn:expr, $dialect:expr, $account:expr) => {{
        let dialect = $dialect;
        let account = $account;
        let key = crate::settings::DEFAULT_API_KEY_GROUPS;
        let mut read = sqlx::QueryBuilder::<$db>::new(
            "SELECT value FROM account_settings WHERE account_id = ",
        );
        read.push_bind(account)
            .push(" AND ")
            .push(dialect.setting_key())
            .push(" = ")
            .push_bind(key)
            .push(dialect.for_update());
        let stored: Option<String> = read.build_query_scalar().fetch_optional($conn).await?;
        if let Some(stored) = stored {
            let wanted: Vec<i64> = serde_json::from_str(&stored).unwrap_or_default();
            let allowed: Vec<i64> = crate::billing::usable_groups_query::<$db>(account, dialect)
                .build_query_scalar()
                .fetch_all($conn)
                .await?;
            let kept: Vec<i64> = wanted
                .into_iter()
                .filter(|group| allowed.binary_search(group).is_ok())
                .collect();
            let mut write = if kept.is_empty() {
                sqlx::QueryBuilder::<$db>::new("DELETE FROM account_settings")
            } else {
                let mut update =
                    sqlx::QueryBuilder::<$db>::new("UPDATE account_settings SET value = ");
                update.push_bind(serde_json::json!(kept).to_string());
                update
            };
            write
                .push(" WHERE account_id = ")
                .push_bind(account)
                .push(" AND ")
                .push(dialect.setting_key())
                .push(" = ")
                .push_bind(key);
            write.build().execute($conn).await?;
        }
    }};
}
pub(crate) use prune_default_groups_on;

pub(crate) fn retention_cutoffs(stored: HashMap<String, Value>) -> [Option<i64>; 2] {
    let values = Values::new(Level::Platform, stored);
    let settings = fastllm_core::settings::PlatformSettings::from_values(&values);
    let now = fastllm_core::clock::unix_millis();
    [settings.log_retention_days, settings.audit_retention_days]
        .map(|days| (days != 0).then(|| now - i64::from(days) * 86_400_000))
}

macro_rules! prune_logs {
    ($db:ty, $conn:expr, $dialect:expr, $cutoffs:expr, $batch:expr, $audit_sql:expr) => {{
        let [requests, audit] = $cutoffs;
        let requests = if let Some(cutoff) = requests {
            let archived: bool = sqlx::query_scalar(
                "SELECT outbox_active FROM request_log_delivery_identity WHERE singleton = 1",
            )
            .fetch_one($conn)
            .await?;
            if archived {
                0
            } else {
                $crate::request_logs::retention::retire_log_weeks!($db, $conn, cutoff);
                $crate::request_logs::routing::prune_request_log_rows!(
                    $db, $conn, $dialect, cutoff, $batch
                )
            }
        } else {
            0
        };
        let audit = if let Some(cutoff) = audit {
            sqlx::query($audit_sql)
                .bind(cutoff)
                .bind(i64::from($batch))
                .execute($conn)
                .await?
                .rows_affected()
        } else {
            0
        };
        (requests, audit)
    }};
}
pub(crate) use prune_logs;

impl crate::Store {
    /// Prunes a batch under the retention policy committed when the write begins.
    ///
    /// # Errors
    /// Returns a store error if the current policy or either batch cannot be read or written.
    pub async fn prune_retained_logs(&self, batch: u32) -> Result<(u64, u64), crate::StoreError> {
        let mut conn = self.monitor.acquire(&self.pool).await?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let cutoffs = retention_cutoffs(load(&mut tx, Scope::Platform).await?);
        let deleted = prune_logs!(
            sqlx::Sqlite,
            &mut *tx,
            crate::query::Dialect::Sqlite,
            cutoffs,
            batch,
            "DELETE FROM audit_log WHERE id IN
             (SELECT id FROM audit_log WHERE created_at < ? ORDER BY id LIMIT ?)"
        );
        tx.commit().await?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;
    use crate::{SecretKey, Store};

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    fn set(pairs: &[(&str, Option<Value>)]) -> Vec<(String, Option<Value>)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    #[tokio::test]
    async fn platform_settings_store_only_what_differs() {
        let s = store().await.settings();
        let p = Scope::Platform;
        assert!(!s.values(p).await.unwrap().bool("signup"));

        let changed = s
            .set(
                p,
                &set(&[
                    ("signup", Some(json!(true))),
                    ("time_zone", Some(json!("+8"))),
                ]),
            )
            .await
            .unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(changed[1].after, Some(json!("+08:00")));
        let v = s.values(p).await.unwrap();
        assert!(v.bool("signup") && v.is_set("signup"));

        // Writing the default, or the same value again, changes nothing
        // stored; resetting removes the row.
        let again = s
            .set(
                p,
                &set(&[
                    ("signup", Some(json!(true))),
                    ("builtin_prices", Some(json!(true))),
                ]),
            )
            .await
            .unwrap();
        assert!(again.is_empty());
        let reset = s.set(p, &set(&[("signup", None)])).await.unwrap();
        assert_eq!(reset[0].before, Some(json!(true)));
        assert!(!s.values(p).await.unwrap().is_set("signup"));
    }

    #[tokio::test]
    async fn unknown_keys_and_bad_values_write_nothing() {
        let s = store().await.settings();
        let e = s
            .set(
                Scope::Platform,
                &set(&[
                    ("signup", Some(json!(true))),
                    ("log_retention_days", Some(json!(-1))),
                ]),
            )
            .await
            .unwrap_err();
        assert!(matches!(e, StoreError::Invalid(m) if m.contains("log_retention_days")));
        assert!(!s.values(Scope::Platform).await.unwrap().is_set("signup"));
        // A key of another level is unknown here.
        let e = s
            .set(Scope::Platform, &set(&[("theme", Some(json!("dark")))]))
            .await
            .unwrap_err();
        assert!(matches!(e, StoreError::Invalid(m) if m.contains("unknown setting `theme`")));
    }

    #[tokio::test]
    async fn losing_a_group_drops_it_from_the_defaults() {
        let st = store().await;
        let s = st.settings();
        let acct = st
            .billing()
            .create_user("acme", crate::Role::User)
            .await
            .unwrap();
        let g = st.groups();
        let (a, b) = (
            g.create("a", None).await.unwrap(),
            g.create("b", None).await.unwrap(),
        );
        st.billing()
            .set_account_groups(acct, &[a, b])
            .await
            .unwrap();
        s.set(
            Scope::Account(acct),
            &set(&[("default_api_key_groups", Some(json!([a, b])))]),
        )
        .await
        .unwrap();
        // Taken from the account.
        st.billing().set_account_groups(acct, &[b]).await.unwrap();
        let v = s.values(Scope::Account(acct)).await.unwrap();
        assert_eq!(v.ids("default_api_key_groups"), [b]);
        // Deleted: the last default goes, and with it the row.
        g.delete(&crate::GroupRef::Id(b), true).await.unwrap();
        let v = s.values(Scope::Account(acct)).await.unwrap();
        assert!(!v.is_set("default_api_key_groups"));
    }

    #[tokio::test]
    async fn account_and_identity_settings_go_with_their_owner() {
        let st = store().await;
        let s = st.settings();
        let acct = st
            .billing()
            .create_user("acme", crate::Role::User)
            .await
            .unwrap();
        s.set(
            Scope::Account(acct),
            &set(&[("default_invite_role", Some(json!("viewer")))]),
        )
        .await
        .unwrap();
        assert_eq!(
            s.values(Scope::Account(acct))
                .await
                .unwrap()
                .string("default_invite_role"),
            "viewer"
        );
        // Another account sees its own defaults.
        assert!(
            !s.values(Scope::Account(acct + 1))
                .await
                .unwrap()
                .is_set("default_invite_role")
        );
        st.billing().delete_user(acct).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM account_settings")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
