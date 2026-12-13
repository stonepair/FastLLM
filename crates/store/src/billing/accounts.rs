//! Accounts: creating, editing and deleting them, their balances, the
//! groups they may use, and the quota and owner of their API keys.

use std::collections::HashMap;

use sqlx::{Database, Encode, QueryBuilder, Type};

use super::*;
use crate::{query::Dialect, repository::RepositoryPool};

impl Billing {
    /// Creates a personal account and returns its id.
    ///
    /// # Errors
    /// Fails on an invalid or taken name.
    pub async fn create_user(&self, name: &str, role: Role) -> Result<i64, StoreError> {
        self.create_account(name, role, AccountKind::Personal).await
    }

    /// Creates an account of `kind` and returns its id.
    ///
    /// # Errors
    /// Fails on an invalid or taken name.
    pub async fn create_account(
        &self,
        name: &str,
        role: Role,
        kind: AccountKind,
    ) -> Result<i64, StoreError> {
        self.accounts.create_account(name, role, kind).await
    }

    /// Makes a personal account a team's, so its owner can invite others.
    /// Balances, API keys and history stay where they are. A team cannot
    /// become personal again: its other members would have to go.
    ///
    /// # Errors
    /// Fails when the account does not exist.
    pub async fn upgrade_to_team(&self, id: i64) -> Result<(), StoreError> {
        self.accounts.upgrade_to_team(id).await
    }

    /// Every user, by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn users(&self) -> Result<Vec<UserRecord>, StoreError> {
        self.accounts.users().await
    }

    /// The user with `id`.
    ///
    /// # Errors
    /// Fails when it does not exist.
    pub async fn user(&self, id: i64) -> Result<UserRecord, StoreError> {
        self.accounts.user(id).await
    }

    /// Whether no account is named `name` (accounts are told apart by
    /// exact name).
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn account_name_free(&self, name: &str) -> Result<bool, StoreError> {
        self.accounts.account_name_free(name).await
    }

    /// Resolves a user named by id or name.
    ///
    /// # Errors
    /// Fails when it does not exist.
    pub async fn resolve_user(&self, s: &str) -> Result<i64, StoreError> {
        self.accounts.resolve_user(s).await
    }

    /// Adds `delta` micro-USD (negative to deduct) to a user's balance and
    /// returns the new balance.
    ///
    /// # Errors
    /// Fails when the user does not exist.
    pub async fn adjust_balance(&self, id: i64, delta: i64) -> Result<i64, StoreError> {
        self.accounts.adjust_balance(id, delta).await
    }

    /// Enables or disables a user. A disabled user's API keys are refused.
    ///
    /// # Errors
    /// Fails when the user does not exist.
    pub async fn set_user_enabled(&self, id: i64, enabled: bool) -> Result<(), StoreError> {
        self.accounts.set_user_enabled(id, enabled).await
    }

    /// Deletes a user and its API keys: an API key is never left billed to
    /// nobody.
    ///
    /// # Errors
    /// Fails when the user does not exist.
    pub async fn delete_user(&self, id: i64) -> Result<(), StoreError> {
        self.accounts.delete_user(id).await
    }

    /// Changes an account's settings in one transaction.
    ///
    /// Changing the period or its length starts a fresh period count, so
    /// a daily quota made monthly does not inherit today's spend as the
    /// month's.
    ///
    /// # Errors
    /// Fails when the account does not exist, or on an invalid or taken
    /// name, a negative quota, or an alert threshold outside 1..=100.
    pub async fn update_account(&self, id: i64, u: &AccountUpdate) -> Result<(), StoreError> {
        self.accounts.update_account(id, u).await
    }

    /// Sets API key `api_key`'s period quota (or removes it with `None`).
    /// Like an account's, a changed period starts a fresh count.
    ///
    /// # Errors
    /// Fails when the API key does not exist or the quota is negative.
    pub async fn set_api_key_period_quota(
        &self,
        api_key: i64,
        period_quota: Option<(Period, i64)>,
    ) -> Result<(), StoreError> {
        crate::api_keys::storage::set_period_quota_on(
            &RepositoryPool::Sqlite(self.pool.clone(), self.monitor.clone()),
            api_key,
            period_quota,
        )
        .await
    }

    /// Bills API key `api_key` to account `user`, and sets its spend limit.
    ///
    /// # Errors
    /// Fails when the API key or account does not exist, or the API key's
    /// groups are outside the account's.
    pub async fn set_api_key_owner(
        &self,
        api_key: i64,
        user: i64,
        spend_limit: Option<i64>,
    ) -> Result<(), StoreError> {
        self.user(user).await?;
        crate::api_keys::storage::change_scope_owner_on(
            &RepositoryPool::Sqlite(self.pool.clone(), self.monitor.clone()),
            api_key,
            None,
            Some((user, spend_limit)),
        )
        .await
        .map(|_| ())
    }

    /// The groups assigned account `id`, ascending (public groups it may
    /// use too are not listed; see [`usable_groups`](Self::usable_groups)).
    ///
    /// # Errors
    /// Fails when the account does not exist.
    pub async fn account_groups(&self, id: i64) -> Result<Vec<i64>, StoreError> {
        self.accounts.account_groups(id).await
    }

    /// The groups account `id` may use, ascending: those assigned it and
    /// every public group.
    ///
    /// # Errors
    /// Fails when the account does not exist.
    pub async fn usable_groups(&self, id: i64) -> Result<Vec<i64>, StoreError> {
        self.accounts.usable_groups(id).await
    }

    /// Group id -> the ratio it charges account `id`, where not the
    /// group's own: the account's assignment first, else its
    /// organization's.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn group_ratios_for(&self, id: i64) -> Result<HashMap<i64, i64>, StoreError> {
        self.accounts.group_ratios_for(id).await
    }

    /// Account id -> the groups assigned it, for every account with any.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn all_account_groups(&self) -> Result<HashMap<i64, Vec<i64>>, StoreError> {
        self.accounts.all_account_groups().await
    }

    /// Sets the groups assigned account `id`. A private group taken away
    /// is also unbound from the account's API keys (public ones stay open
    /// to it), which then lose its upstreams
    /// (an API key left with no group can use none). Returns the API keys that
    /// lost a group.
    ///
    /// # Errors
    /// Fails when the account or a group does not exist.
    pub async fn set_account_groups(
        &self,
        id: i64,
        groups: &[i64],
    ) -> Result<Vec<i64>, StoreError> {
        self.accounts.set_account_groups(id, groups).await
    }
}

/// Group ids available to an account through its own grants, its
/// organization's grants, or public visibility.
pub(crate) fn usable_groups_query<Db: Database>(account: i64, dialect: Dialect) -> QueryBuilder<Db>
where
    for<'a> i64: Encode<'a, Db> + Type<Db>,
{
    let mut query = QueryBuilder::new("SELECT group_id FROM account_groups WHERE account_id = ");
    query
        .push_bind(account)
        .push(" UNION SELECT o.group_id FROM org_groups o JOIN users u ON u.org_id = o.org_id WHERE u.id = ")
        .push_bind(account)
        .push(" UNION SELECT id FROM ")
        .push(dialect.groups_table())
        .push(" WHERE visibility = 'public' ORDER BY 1");
    query
}

/// Gives platform admin `identity` their own account, if they have none:
/// personal and postpaid, named after them (or `admin-<name>` when taken).
/// Returns its id.
#[cfg(test)]
async fn ensure_admin_account(
    conn: &mut sqlx::SqliteConnection,
    identity: i64,
    username: &str,
) -> Result<i64, StoreError> {
    if let Some(id) = sqlx::query_scalar("SELECT id FROM users WHERE admin_id = ?")
        .bind(identity)
        .fetch_optional(&mut *conn)
        .await?
    {
        return Ok(id);
    }
    let mut attempt = 0;
    let name = loop {
        let candidate = admin_account_name(username, attempt);
        let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE name = ?)")
            .bind(&candidate)
            .fetch_one(&mut *conn)
            .await?;
        if !taken {
            break candidate;
        }
        attempt += 1;
    };
    Ok(sqlx::query_scalar(
        "INSERT INTO users (name, role, billing, kind, admin_id)
         VALUES (?, 'user', 'postpaid', 'personal', ?) RETURNING id",
    )
    .bind(name)
    .bind(identity)
    .fetch_one(&mut *conn)
    .await?)
}

pub(crate) fn admin_account_name(username: &str, attempt: usize) -> String {
    let base = username.trim();
    if attempt == 0 {
        return base.to_owned();
    }
    let suffix = if attempt == 1 {
        String::new()
    } else {
        format!("-{attempt}")
    };
    let base: String = base
        .chars()
        .take(64 - "admin-".len() - suffix.len())
        .collect();
    format!("admin-{base}{suffix}")
}

pub(crate) fn personal_account_name(username: &str, attempt: usize) -> String {
    let base = username.trim();
    if attempt == 0 {
        return base.to_owned();
    }
    let suffix = if attempt == 1 {
        "-personal".to_owned()
    } else {
        format!("-personal-{attempt}")
    };
    let base: String = base.chars().take(64 - suffix.len()).collect();
    format!("{base}{suffix}")
}

pub(crate) fn valid_account_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(StoreError::Invalid(
            "account name must be 1 to 64 characters".into(),
        ));
    }
    if name.parse::<i64>().is_ok() {
        return Err(StoreError::Invalid(format!(
            "account name `{name}` looks like an id; pick a name with letters"
        )));
    }
    if name.eq_ignore_ascii_case("platform") {
        return Err(StoreError::Invalid(
            "`platform` is reserved for the gateway's own account".into(),
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::ApiKeyScope;
    use crate::billing::tests::store;

    #[tokio::test]
    async fn taking_a_group_from_an_account_unbinds_it_from_its_api_keys() {
        let s = store().await;
        let b = s.billing();
        let groups = s.groups();
        let (g1, g2) = (
            groups.create("g1", None).await.unwrap(),
            groups.create("g2", None).await.unwrap(),
        );
        let acme = b.create_user("acme", Role::User).await.unwrap();
        b.set_account_groups(acme, &[g1, g2]).await.unwrap();
        let api_keys = s.api_keys();
        let t = api_keys
            .create_scoped("t", None, &ApiKeyScope::Groups(vec![g1, g2]), acme)
            .await
            .unwrap()
            .record
            .id;
        assert_eq!(b.set_account_groups(acme, &[g1]).await.unwrap(), [t]);
        assert_eq!(b.account_groups(acme).await.unwrap(), [g1]);
        assert_eq!(
            api_keys.list().await.unwrap()[0].scope,
            ApiKeyScope::Groups(vec![g1])
        );
        // A billed API key cannot be bound back to it.
        assert!(matches!(
            api_keys.set_scope(t, &ApiKeyScope::Groups(vec![g2])).await,
            Err(StoreError::Invalid(_))
        ));
        // An admin's own account may use any group.
        let mut conn = b.pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO identities (username, password_hash) VALUES ('ops', 'x')")
            .execute(&mut *conn)
            .await
            .unwrap();
        let ops = ensure_admin_account(&mut conn, 1, "ops").await.unwrap();
        drop(conn);
        assert!(
            api_keys
                .create_scoped("ops", None, &ApiKeyScope::Groups(vec![g1, g2]), ops)
                .await
                .is_ok()
        );
        assert!(matches!(
            b.set_account_groups(acme, &[999]).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn account_settings_and_period_counts() {
        let s = store().await;
        let b = s.billing();
        let id = b.create_user("acme", Role::User).await.unwrap();
        let utc = fastllm_core::ledger::utc();
        b.update_account(
            id,
            &AccountUpdate {
                billing: Some(BillingMode::Postpaid),
                period_quota: Some(Some((Period::Month, 500 * MICRO_USD))),
                alert_at: Some(90),
                remark: Some(Some("  finance ".into())),
                ..AccountUpdate::default()
            },
        )
        .await
        .unwrap();
        let u = b.user(id).await.unwrap();
        assert_eq!(u.billing, BillingMode::Postpaid);
        assert_eq!(u.quota.period, Some((Period::Month, 500 * MICRO_USD)));
        assert_eq!((u.alert_at, u.remark.as_deref()), (90, Some("finance")));

        // Two charges in November count together; one in December starts
        // the count again.
        let nov = chrono::DateTime::parse_from_rfc3339("2026-11-10T00:00:00Z")
            .unwrap()
            .timestamp();
        let dec = chrono::DateTime::parse_from_rfc3339("2026-12-02T00:00:00Z")
            .unwrap()
            .timestamp();
        let charge = |at: i64| Settlement {
            id: format!("test-{at}"),
            by_account: [(id, 10)].into(),
            by_member: HashMap::new(),
            by_api_key: HashMap::new(),
            by_project: HashMap::new(),
            at,
            tz: utc,
        };
        b.settle(&charge(nov), utc).await.unwrap();
        b.settle(&charge(nov + 60), utc).await.unwrap();
        assert_eq!(b.user(id).await.unwrap().quota.period_spent, 20);
        b.settle(&charge(dec), utc).await.unwrap();
        let u = b.user(id).await.unwrap();
        assert_eq!((u.quota.period_spent, u.spent), (10, 30));

        // Changing the period starts a fresh count; keeping it does not.
        b.update_account(
            id,
            &AccountUpdate {
                period_quota: Some(Some((Period::Month, 1))),
                ..AccountUpdate::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(b.user(id).await.unwrap().quota.period_spent, 10);
        b.update_account(
            id,
            &AccountUpdate {
                period_quota: Some(Some((Period::Day, 1))),
                ..AccountUpdate::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(b.user(id).await.unwrap().quota.period_spent, 0);

        for bad in [
            AccountUpdate {
                quota: Some(Some(-1)),
                ..AccountUpdate::default()
            },
            AccountUpdate {
                alert_at: Some(0),
                ..AccountUpdate::default()
            },
            AccountUpdate {
                name: Some("42".into()),
                ..AccountUpdate::default()
            },
        ] {
            assert!(matches!(
                b.update_account(id, &bad).await,
                Err(StoreError::Invalid(_))
            ));
        }
    }
}
