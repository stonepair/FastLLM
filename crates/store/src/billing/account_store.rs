//! Account records and balance operations shared by the database backends.

use std::collections::HashMap;

use sqlx::{Connection, Database, FromRow, QueryBuilder};

use super::accounts::{usable_groups_query, valid_account_name};
use super::snapshot::QuotaRow;
use super::{AccountKind, AccountUpdate, BillingMode, Role, UserRecord};
use crate::StoreError;
use crate::groups::{lock_groups, unbind_lost_in};
use crate::repository::{RepositoryPool, read_tx, with_db, write_tx};

/// Customer and administrator billing accounts.
#[derive(Debug, Clone)]
pub struct Accounts {
    pub(super) pool: RepositoryPool,
}

#[derive(FromRow)]
struct AccountRow {
    id: i64,
    sid: String,
    name: String,
    role: String,
    kind: String,
    enabled: bool,
    billing: String,
    balance: i64,
    spent: i64,
    #[sqlx(flatten)]
    quota: QuotaRow,
    alert_at: i64,
    remark: Option<String>,
    rpm_limit: Option<i64>,
    tpm_limit: Option<i64>,
    member_limit: Option<i64>,
    admin_id: Option<i64>,
    org_id: Option<i64>,
    created_at: i64,
}

impl From<AccountRow> for UserRecord {
    fn from(row: AccountRow) -> Self {
        let u32_limit = |value: Option<i64>| value.map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        Self {
            id: row.id,
            sid: row.sid,
            name: row.name,
            role: Role::from_name(&row.role).unwrap_or(Role::User),
            kind: AccountKind::from_name(&row.kind).unwrap_or_default(),
            enabled: row.enabled,
            billing: BillingMode::from_name(&row.billing).unwrap_or_default(),
            balance: row.balance,
            spent: row.spent,
            quota: row.quota.into(),
            alert_at: u8::try_from(row.alert_at).unwrap_or(80),
            remark: row.remark,
            rpm_limit: u32_limit(row.rpm_limit),
            tpm_limit: row.tpm_limit.map(|n| u64::try_from(n).unwrap_or(u64::MAX)),
            member_limit: u32_limit(row.member_limit),
            admin_id: row.admin_id,
            org_id: row.org_id,
            created_at: row.created_at,
        }
    }
}

fn user_rows<Db: Database>() -> QueryBuilder<Db> {
    QueryBuilder::new("SELECT u.*, u.quota AS total FROM users u WHERE NOT u.platform")
}

fn missing_user(id: i64) -> StoreError {
    StoreError::NotFound(format!("user {id}"))
}

pub(crate) fn account_insert_error(error: sqlx::Error, name: &str) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("account `{name}` already exists"))
        }
        _ => error.into(),
    }
}

macro_rules! insert_account_in {
    ($db:ty, $tx:ident, $name:expr, $role:expr, $kind:expr, $billing:expr, $owner:expr) => {{
        let name: &str = $name;
        let mut insert = sqlx::QueryBuilder::<$db>::new(
            "INSERT INTO users (name, role, kind, billing, admin_id) ",
        );
        insert.push_values(std::iter::once(name), |mut values, name| {
            values
                .push_bind(name)
                .push_bind($role.as_str())
                .push_bind($kind.as_str())
                .push_bind($billing.as_str())
                .push_bind($owner);
        });
        insert
            .build()
            .execute(&mut *$tx)
            .await
            .map_err(|e| $crate::billing::account_store::account_insert_error(e, name))?;
        let mut find = sqlx::QueryBuilder::<$db>::new("SELECT id FROM users WHERE name = ");
        find.push_bind(name);
        find.build_query_scalar::<i64>()
            .fetch_one(&mut *$tx)
            .await?
    }};
}
pub(crate) use insert_account_in;

macro_rules! require_account {
    ($db:ty, $tx:ident, $id:ident, $lock:expr) => {{
        let mut query =
            QueryBuilder::<$db>::new("SELECT id FROM users WHERE NOT platform AND id = ");
        query
            .push_bind($id)
            .push($lock)
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_user($id))?;
    }};
}

macro_rules! direct_group_ids {
    ($db:ty, $tx:ident, $id:ident) => {{
        let mut query =
            QueryBuilder::<$db>::new("SELECT group_id FROM account_groups WHERE account_id = ");
        query
            .push_bind($id)
            .push(" ORDER BY group_id")
            .build_query_scalar::<i64>()
            .fetch_all(&mut *$tx)
            .await?
    }};
}

impl Accounts {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates a customer account with the database defaults for billing.
    ///
    /// # Errors
    /// Fails on an invalid or taken name, or a database error.
    pub async fn create_account(
        &self,
        name: &str,
        role: Role,
        kind: AccountKind,
    ) -> Result<i64, StoreError> {
        let name = valid_account_name(name)?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id =
                insert_account_in!(Db, tx, name, role, kind, BillingMode::Prepaid, None::<i64>);
            tx.commit().await?;
            Ok(id)
        })
    }

    /// Lists billing accounts by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn users(&self) -> Result<Vec<UserRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = user_rows::<Db>();
            query.push(" ORDER BY u.name");
            let records = query
                .build_query_as::<AccountRow>()
                .fetch_all(&mut *conn)
                .await?;
            Ok(records.into_iter().map(UserRecord::from).collect())
        })
    }

    /// Looks up a billing account by its id.
    ///
    /// # Errors
    /// Fails when the account does not exist or the database fails.
    pub async fn user(&self, id: i64) -> Result<UserRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = user_rows::<Db>();
            query.push(" AND u.id = ").push_bind(id);
            query
                .build_query_as::<AccountRow>()
                .fetch_optional(&mut *conn)
                .await?
                .map(UserRecord::from)
                .ok_or_else(|| missing_user(id))
        })
    }

    /// Whether an exact account name is available.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn account_name_free(&self, name: &str) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT NOT EXISTS (SELECT 1 FROM users WHERE name = ");
            query.push_bind(name.trim()).push(")");
            Ok(query.build_query_scalar().fetch_one(&mut *conn).await?)
        })
    }

    /// Resolves an account by id or name.
    ///
    /// # Errors
    /// Fails when the account is not found or the database fails.
    pub async fn resolve_user(&self, name_or_id: &str) -> Result<i64, StoreError> {
        let name = name_or_id.trim();
        let id: Option<i64> = name.parse().ok();
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT id FROM users WHERE NOT platform AND (id = ");
            query
                .push_bind(id)
                .push(" OR name = ")
                .push_bind(name)
                .push(")");
            query
                .build_query_scalar()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("user `{name}`")))
        })
    }

    /// Atomically adds `delta` micro-USD and returns the balance after the update.
    ///
    /// # Errors
    /// Fails when the account is missing or the database fails.
    pub async fn adjust_balance(&self, id: i64, delta: i64) -> Result<i64, StoreError> {
        self.record_manual_adjustment(id, delta).await
    }

    /// Enables or disables a customer account.
    ///
    /// # Errors
    /// Fails when the account is missing or the database fails.
    pub async fn set_user_enabled(&self, id: i64, enabled: bool) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut update = QueryBuilder::<Db>::new("UPDATE users SET enabled = ");
            update
                .push_bind(enabled)
                .push(" WHERE NOT platform AND id = ")
                .push_bind(id);
            if update.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(missing_user(id));
            }
            Ok(())
        })
    }

    /// Changes only the supplied account fields. A changed quota period resets its counters.
    ///
    /// # Errors
    /// Fails if the account is missing, the settings are invalid, the name is taken,
    /// or the database write fails.
    pub async fn update_account(&self, id: i64, changes: &AccountUpdate) -> Result<(), StoreError> {
        if changes.is_empty() {
            return self.user(id).await.map(|_| ());
        }
        if let Some(Some(quota)) = changes.quota
            && quota < 0
        {
            return Err(StoreError::Invalid("quota cannot be negative".into()));
        }
        if let Some(Some((_, quota))) = changes.period_quota
            && quota < 0
        {
            return Err(StoreError::Invalid(
                "period quota cannot be negative".into(),
            ));
        }
        if changes.member_limit == Some(Some(0)) {
            return Err(StoreError::Invalid(
                "a member limit must be at least 1".into(),
            ));
        }
        if changes.rpm_limit == Some(Some(0)) || changes.tpm_limit == Some(Some(0)) {
            return Err(StoreError::Invalid("rate limits must be at least 1".into()));
        }
        if changes
            .alert_at
            .is_some_and(|alert| !(1..=100).contains(&alert))
        {
            return Err(StoreError::Invalid(
                "alert threshold must be 1 to 100 percent".into(),
            ));
        }
        let tpm = match changes.tpm_limit {
            Some(Some(limit)) => {
                let limit = i64::try_from(limit)
                    .map_err(|_| StoreError::Invalid("tpm limit is too large".into()))?;
                Some(Some(limit))
            }
            Some(None) => Some(None),
            None => None,
        };
        let name = changes
            .name
            .as_deref()
            .map(valid_account_name)
            .transpose()?;
        let remark = changes.remark.as_ref().map(|value| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|remark| !remark.is_empty())
        });

        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE users SET ");
            let mut set = query.separated(", ");
            if let Some(period_quota) = changes.period_quota {
                let period = period_quota.map(|(period, _)| period.as_str());
                let cap = period_quota.map(|(_, cap)| cap);
                // MySQL evaluates assignments left to right. Read the old
                // period before replacing it, in the same update as the counters.
                // A legacy row missing either field has no effective period.
                for column in ["period_spent", "period_start"] {
                    set.push(column)
                        .push_unseparated(
                            " = CASE WHEN (CASE WHEN period_quota IS NOT NULL THEN period END)",
                        )
                        .push_unseparated(dialect.nullable_eq())
                        .push_bind_unseparated(period)
                        .push_unseparated(" THEN ")
                        .push_unseparated(column)
                        .push_unseparated(" ELSE 0 END");
                }
                set.push("period = ").push_bind_unseparated(period);
                set.push("period_quota = ").push_bind_unseparated(cap);
            }
            for (column, value) in [
                ("name = ", name.map(Some)),
                (
                    "billing = ",
                    changes.billing.map(|mode| Some(mode.as_str())),
                ),
                ("remark = ", remark),
            ] {
                if let Some(value) = value {
                    set.push(column).push_bind_unseparated(value);
                }
            }
            for (column, value) in [
                ("quota = ", changes.quota),
                (
                    "alert_at = ",
                    changes.alert_at.map(|alert| Some(i64::from(alert))),
                ),
                (
                    "rpm_limit = ",
                    changes.rpm_limit.map(|limit| limit.map(i64::from)),
                ),
                (
                    "member_limit = ",
                    changes.member_limit.map(|limit| limit.map(i64::from)),
                ),
                ("tpm_limit = ", tpm),
            ] {
                if let Some(value) = value {
                    set.push(column).push_bind_unseparated(value);
                }
            }
            if let Some(enabled) = changes.enabled {
                set.push("enabled = ").push_bind_unseparated(enabled);
            }
            let done = query
                .push(" WHERE NOT platform AND id = ")
                .push_bind(id)
                .build()
                .execute(&mut *conn)
                .await
                .map_err(|error| match name {
                    Some(name) => account_insert_error(error, name),
                    None => error.into(),
                })?;
            if done.rows_affected() == 0 {
                return Err(missing_user(id));
            }
            Ok(())
        })
    }

    /// Converts a personal account to a team while keeping its identity and data.
    ///
    /// # Errors
    /// Fails if the account does not exist or the database write fails.
    pub async fn upgrade_to_team(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "UPDATE users SET kind = 'team' WHERE NOT platform AND id = ",
            );
            if query
                .push_bind(id)
                .build()
                .execute(&mut *conn)
                .await?
                .rows_affected()
                == 0
            {
                return Err(StoreError::NotFound(format!("account {id}")));
            }
            Ok(())
        })
    }

    /// Direct group grants for an account, in group ID order.
    ///
    /// # Errors
    /// Fails if the account is missing or the database cannot be read.
    pub async fn account_groups(&self, id: i64) -> Result<Vec<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            require_account!(Db, tx, id, "");
            let groups = direct_group_ids!(Db, tx, id);
            tx.commit().await?;
            Ok(groups)
        })
    }

    /// Groups available through direct grants, organization grants or public visibility.
    ///
    /// # Errors
    /// Fails if the account is missing or the database cannot be read.
    pub async fn usable_groups(&self, id: i64) -> Result<Vec<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            require_account!(Db, tx, id, "");
            let groups = usable_groups_query::<Db>(id, dialect)
                .build_query_scalar()
                .fetch_all(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(groups)
        })
    }

    /// The account's effective group price overrides, including organization defaults.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn group_ratios_for(&self, id: i64) -> Result<HashMap<i64, i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT group_id, price_ratio FROM account_ratios WHERE account_id = ",
            );
            let rows: Vec<(i64, i64)> = query
                .push_bind(id)
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows.into_iter().collect())
        })
    }

    /// Lists direct group grants by account, with each account's groups in ID order.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn all_account_groups(&self) -> Result<HashMap<i64, Vec<i64>>, StoreError> {
        with_db!(&self.pool, |_Db, conn, _dialect| {
            let rows: Vec<(i64, i64)> =
                sqlx::query_as("SELECT account_id, group_id FROM account_groups ORDER BY group_id")
                    .fetch_all(&mut *conn)
                    .await?;
            let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
            for (account, group) in rows {
                groups.entry(account).or_default().push(group);
            }
            Ok(groups)
        })
    }

    /// Replaces direct group grants, preserving the price overrides for groups kept.
    /// Prunes access lost by API keys and default group bindings in the same transaction.
    ///
    /// # Errors
    /// Fails when the account or a requested group is missing, or the update fails.
    pub async fn set_account_groups(
        &self,
        id: i64,
        groups: &[i64],
    ) -> Result<Vec<i64>, StoreError> {
        let mut wanted = groups.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        with_db!(&self.pool, |Db, conn, dialect| {
            loop {
                let mut tx = write_tx!(conn, dialect);
                let mut groups = direct_group_ids!(Db, tx, id);
                groups.extend_from_slice(&wanted);
                let locked = lock_groups!(Db, tx, dialect, groups);
                require_account!(Db, tx, id, dialect.for_update());

                // Group-centric grant changes and API key edits take group locks
                // first. Restart if we missed a group granted while waiting.
                let current = direct_group_ids!(Db, tx, id);
                if current
                    .iter()
                    .any(|group| locked.binary_search(group).is_err())
                {
                    tx.rollback().await?;
                    continue;
                }
                if current
                    .iter()
                    .any(|group| wanted.binary_search(group).is_err())
                {
                    let mut delete =
                        QueryBuilder::<Db>::new("DELETE FROM account_groups WHERE account_id = ");
                    delete.push_bind(id).push(" AND group_id NOT IN (");
                    dialect.push_json_list(
                        &mut delete,
                        serde_json::json!(wanted).to_string(),
                        true,
                    );
                    delete.push(")").build().execute(&mut *tx).await?;
                }
                for &group in wanted
                    .iter()
                    .filter(|group| current.binary_search(group).is_err())
                {
                    let mut insert = QueryBuilder::<Db>::new(
                        "INSERT INTO account_groups (account_id, group_id) SELECT ",
                    );
                    let result = insert
                        .push_bind(id)
                        .push(", id FROM ")
                        .push(dialect.groups_table())
                        .push(" WHERE id = ")
                        .push_bind(group)
                        .build()
                        .execute(&mut *tx)
                        .await?;
                    if result.rows_affected() == 0 {
                        return Err(StoreError::NotFound(format!("group {group}")));
                    }
                }
                let unbound = unbind_lost_in!(Db, tx, dialect, id);
                tx.commit().await?;
                return Ok(unbound);
            }
        })
    }

    /// Deletes the account and the API keys billed to it in one transaction.
    ///
    /// # Errors
    /// Fails when the account is missing or the transaction cannot be committed.
    pub async fn delete_user(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut lock =
                QueryBuilder::<Db>::new("SELECT id FROM users WHERE NOT platform AND id = ");
            lock.push_bind(id).push(dialect.for_update());
            if lock
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
            {
                return Err(missing_user(id));
            }
            let mut active_subscriptions = QueryBuilder::<Db>::new(
                "SELECT order_id FROM wallet_subscriptions WHERE status NOT IN ('canceled', 'incomplete_expired') AND account_id = ",
            );
            if active_subscriptions
                .push_bind(id)
                .push(" LIMIT 1")
                .build_query_scalar::<String>()
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
            {
                return Err(StoreError::Invalid(
                    "end the account's active subscriptions before deleting it".into(),
                ));
            }
            let mut pending = QueryBuilder::<Db>::new(
                "SELECT id FROM payment_orders WHERE status = 'pending' AND account_id = ",
            );
            if pending
                .push_bind(id)
                .push(" AND (provider_reference IS NOT NULL OR stripe_session IS NOT NULL OR expires_at > ")
                .push(dialect.unix_seconds())
                .push(") LIMIT 1")
                .build_query_scalar::<String>()
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
            {
                return Err(StoreError::Invalid(
                    "resolve the account's pending payment orders before deleting it".into(),
                ));
            }
            let mut refunds = QueryBuilder::<Db>::new(
                "SELECT r.order_id FROM wallet_refunds r JOIN payment_orders p ON p.id = r.order_id
                 WHERE r.status = 'pending' AND p.account_id = ",
            );
            if refunds
                .push_bind(id)
                .push(" LIMIT 1")
                .build_query_scalar::<String>()
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
            {
                return Err(StoreError::Invalid(
                    "resolve the account's pending refunds before deleting it".into(),
                ));
            }
            let mut keys = QueryBuilder::<Db>::new("DELETE FROM api_keys WHERE user_id = ");
            keys.push_bind(id);
            keys.build().execute(&mut *tx).await?;
            let mut account = QueryBuilder::<Db>::new("DELETE FROM users WHERE id = ");
            account.push_bind(id);
            account.build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        })
    }
}
