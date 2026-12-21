//! Shared management and relay reads for client API keys.

use std::collections::HashMap;

use sqlx::{Connection, Database, FromRow, QueryBuilder};

use super::{
    ActiveApiKey, ApiKeyHolder, ApiKeyRecord, ApiKeyScope, ApiKeys, CreatedApiKey, check_scope,
    generate, hint, scope_of,
};
use crate::groups::lock_groups;
use crate::query::{contains_pattern, push_contains};
use crate::repository::{RepositoryPool, database_seconds, read_tx, with_db, write_tx};
use crate::secret::hash;
use crate::{Period, StoreError};

#[derive(FromRow)]
struct KeyRow {
    id: i64,
    sid: String,
    name: String,
    hint: String,
    enabled: bool,
    expires_at: Option<i64>,
    created_at: i64,
    last_used_at: Option<i64>,
    user_id: Option<i64>,
    spend_limit: Option<i64>,
    spent: i64,
    rpm_limit: Option<i64>,
    tpm_limit: Option<i64>,
    period: Option<String>,
    period_quota: Option<i64>,
    period_spent: i64,
    period_start: i64,
    member_id: Option<i64>,
    copyable: bool,
    project_id: Option<i64>,
}

impl KeyRow {
    fn record(self, groups: &HashMap<i64, Vec<i64>>) -> ApiKeyRecord {
        ApiKeyRecord {
            id: self.id,
            sid: self.sid,
            name: self.name,
            hint: self.hint,
            enabled: self.enabled,
            expires_at: self.expires_at,
            created_at: self.created_at,
            last_used_at: self.last_used_at,
            scope: scope_of(groups, self.id),
            user_id: self.user_id,
            spend_limit: self.spend_limit,
            spent: self.spent,
            rpm_limit: self.rpm_limit.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            tpm_limit: self.tpm_limit.map(|n| u64::try_from(n).unwrap_or(u64::MAX)),
            period_quota: self
                .period
                .as_deref()
                .and_then(Period::from_name)
                .zip(self.period_quota),
            period_spent: self.period_spent,
            period_start: self.period_start,
            member_id: self.member_id,
            copyable: self.copyable,
            project_id: self.project_id,
        }
    }
}

type GroupBindings = HashMap<i64, Vec<i64>>;

pub(crate) fn group_bindings(rows: Vec<(i64, i64)>) -> GroupBindings {
    let mut groups = GroupBindings::new();
    for (key, group) in rows {
        groups.entry(key).or_default().push(group);
    }
    groups
}

fn missing_key(id: i64) -> StoreError {
    StoreError::NotFound(format!("API key {id}"))
}

fn valid_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(StoreError::Invalid(
            "API key name must be 1 to 100 characters".into(),
        ));
    }
    Ok(name)
}

fn key_rows<Db: Database>() -> QueryBuilder<Db> {
    QueryBuilder::new(
        "SELECT id, sid, name, hint, enabled, expires_at, created_at, last_used_at,
                user_id, spend_limit, spent, rpm_limit, tpm_limit, period, period_quota,
                period_spent, period_start, member_id, project_id, secret IS NOT NULL AS copyable
         FROM api_keys",
    )
}

macro_rules! read_groups {
    ($db:ty, $conn:expr, $id:expr) => {{
        let key: Option<i64> = $id;
        let mut query =
            sqlx::QueryBuilder::<$db>::new("SELECT api_key_id, group_id FROM api_key_groups");
        if let Some(key) = key {
            query.push(" WHERE api_key_id = ").push_bind(key);
        }
        query.push(" ORDER BY api_key_id, group_id");
        let rows = query.build_query_as().fetch_all($conn).await?;
        $crate::api_keys::storage::group_bindings(rows)
    }};
}

macro_rules! read_record {
    ($db:ty, $conn:expr, $id:expr) => {{
        let id = $id;
        let mut query = key_rows::<$db>();
        query.push(" WHERE id = ").push_bind(id);
        let row = query
            .build_query_as::<KeyRow>()
            .fetch_optional($conn)
            .await?
            .ok_or_else(|| missing_key(id))?;
        row.record(&read_groups!($db, $conn, Some(id)))
    }};
}

macro_rules! load_active_keys {
    ($db:ty, $conn:expr, $dialect:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new(
            "SELECT t.id, t.token_hash, t.expires_at, t.rpm_limit, t.tpm_limit,
                    t.user_id, t.project_id, u.rpm_limit AS user_rpm, u.tpm_limit AS user_tpm
             FROM api_keys t LEFT JOIN users u ON u.id = t.user_id
             WHERE t.enabled AND (t.expires_at IS NULL OR t.expires_at > ",
        );
        query.push($dialect.unix_seconds()).push(") ORDER BY t.id");
        let keys: Vec<$crate::api_keys::ActiveApiKeyRow> =
            query.build_query_as().fetch_all($conn).await?;
        let groups = $crate::api_keys::storage::read_groups!($db, $conn, None);
        keys.into_iter()
            .map(|key| key.into_active(&groups))
            .collect::<Result<Vec<_>, _>>()?
    }};
}
pub(crate) use load_active_keys;
pub(crate) use read_groups;

// Account rows are always locked before keys, in the same order as billing.
macro_rules! lock_account {
    ($db:ty, $tx:ident, $dialect:ident, $account:expr) => {{
        let account = $account;
        let mut query = QueryBuilder::<$db>::new("SELECT platform FROM users WHERE id = ");
        query.push_bind(account).push($dialect.for_update());
        match query
            .build_query_scalar::<bool>()
            .fetch_optional(&mut *$tx)
            .await?
        {
            Some(false) => {}
            Some(true) => {
                return Err(StoreError::Invalid(
                    "an API key cannot be billed to the platform account; bill it to an account"
                        .into(),
                ));
            }
            None => return Err(StoreError::NotFound(format!("account {account}"))),
        }
    }};
}

macro_rules! key_owner {
    ($db:ty, $tx:ident, $id:ident, $suffix:expr) => {{
        let mut query =
            QueryBuilder::<$db>::new("SELECT user_id, project_id FROM api_keys WHERE id = ");
        query.push_bind($id).push($suffix);
        query
            .build_query_as::<(Option<i64>, Option<i64>)>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_key($id))?
    }};
}

macro_rules! lock_owners {
    ($db:ty, $tx:ident, $dialect:ident, $before:expr, $after:expr) => {{
        let mut ids = [$before, $after];
        ids.sort_unstable();
        for (index, id) in ids.into_iter().enumerate() {
            if let Some(account) = id
                && (index == 0 || ids[index - 1] != id)
            {
                lock_account!($db, $tx, $dialect, account);
            }
        }
    }};
}

fn check_owner_unchanged(before: Option<i64>, locked: Option<i64>) -> Result<(), StoreError> {
    if before != locked {
        return Err(StoreError::Invalid(
            "API key billing account changed concurrently; retry".into(),
        ));
    }
    Ok(())
}

macro_rules! check_groups {
    ($db:ty, $tx:ident, $dialect:ident, $account:expr, $groups:expr) => {{
        let account: Option<i64> = $account;
        let groups: &[i64] = $groups;
        if let Some(account) = account && !groups.is_empty() {
            let mut unrestricted = QueryBuilder::<$db>::new("SELECT admin_id IS NOT NULL FROM users WHERE id = ");
            unrestricted.push_bind(account);
            let unrestricted = unrestricted.build_query_scalar::<bool>()
                .fetch_optional(&mut *$tx).await?.unwrap_or(false);
            if !unrestricted {
                let allowed = crate::billing::usable_groups_query::<$db>(account, $dialect)
                    .build_query_scalar::<i64>().fetch_all(&mut *$tx).await?;
                let missing = fastllm_core::access::outside_groups(groups, &allowed);
                if !missing.is_empty() {
                    let mut names = Vec::with_capacity(missing.len());
                    for group in missing {
                        let mut name = QueryBuilder::<$db>::new("SELECT name FROM ");
                        name.push($dialect.groups_table()).push(" WHERE id = ").push_bind(group);
                        names.push(name.build_query_scalar::<String>().fetch_optional(&mut *$tx).await?
                            .unwrap_or_else(|| group.to_string()));
                    }
                    return Err(StoreError::Invalid(format!(
                        "the API key's account may not use private group {}; assign it to the account first",
                        names.join(", ")
                    )));
                }
            }
        }
    }};
}

fn check_groups_unchanged(locked: &[i64], current: &[i64]) -> Result<(), StoreError> {
    if current
        .iter()
        .any(|group| locked.binary_search(group).is_err())
    {
        return Err(StoreError::Invalid(
            "API key groups changed concurrently; retry".into(),
        ));
    }
    Ok(())
}

macro_rules! replace_groups {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident, $scope:expr, $account:expr) => {{
        let ApiKeyScope::Groups(groups) = $scope;
        let mut groups = groups.clone();
        groups.sort_unstable();
        groups.dedup();
        let mut unbind = QueryBuilder::<$db>::new("DELETE FROM api_key_groups WHERE api_key_id = ");
        unbind.push_bind($id);
        unbind.build().execute(&mut *$tx).await?;
        for group in &groups {
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO api_key_groups (api_key_id, group_id) SELECT ",
            );
            insert
                .push_bind($id)
                .push(", id FROM ")
                .push($dialect.groups_table())
                .push(" WHERE id = ")
                .push_bind(group);
            if insert.build().execute(&mut *$tx).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(format!("group {group}")));
            }
        }
        check_groups!($db, $tx, $dialect, $account, &groups);
    }};
}

macro_rules! update_field {
    ($db:ty, $conn:expr, $column:literal, $value:expr, $id:ident) => {{
        let mut update = QueryBuilder::<$db>::new(concat!("UPDATE api_keys SET ", $column, " = "));
        update.push_bind($value).push(" WHERE id = ").push_bind($id);
        if update.build().execute($conn).await?.rows_affected() == 0 {
            return Err(missing_key($id));
        }
    }};
}

impl ApiKeys {
    /// Creates a key with an encrypted secret, explicit group scope and a billing account.
    ///
    /// # Errors
    /// Fails on invalid input, unavailable groups, or a database or encryption error.
    pub async fn create_scoped(
        &self,
        name: &str,
        expires_at: Option<i64>,
        scope: &ApiKeyScope,
        account: i64,
    ) -> Result<CreatedApiKey, StoreError> {
        check_scope(scope)?;
        let name = valid_name(name)?;
        let api_key = generate()?;
        let digest = hash(&api_key);
        let record = with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let ApiKeyScope::Groups(groups) = scope;
            lock_groups!(Db, tx, dialect, groups.clone());
            lock_account!(Db, tx, dialect, account);
            let now = database_seconds!(Db, &mut *tx, dialect);
            if expires_at.is_some_and(|expiry| expiry <= now) {
                return Err(StoreError::Invalid("expiry must be in the future".into()));
            }
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO api_keys (name, token_hash, hint, expires_at, scope, user_id) ",
            );
            insert.push_values(std::iter::once(name), |mut values, name| {
                values
                    .push_bind(name)
                    .push_bind(digest.as_slice())
                    .push_bind(hint(&api_key))
                    .push_bind(expires_at)
                    .push_bind("groups")
                    .push_bind(account);
            });
            insert.build().execute(&mut *tx).await?;
            let mut find = QueryBuilder::<Db>::new("SELECT id FROM api_keys WHERE token_hash = ");
            find.push_bind(digest.as_slice());
            let id: i64 = find.build_query_scalar().fetch_one(&mut *tx).await?;
            replace_groups!(Db, tx, dialect, id, scope, Some(account));
            let sealed = self.seal(&api_key, id)?;
            update_field!(Db, &mut *tx, "secret", sealed, id);
            let record = read_record!(Db, &mut *tx, id);
            tx.commit().await?;
            record
        });
        Ok(CreatedApiKey { record, api_key })
    }

    /// Changes a key's group scope.
    ///
    /// # Errors
    /// Fails when the key or a group is missing, the account cannot use a group,
    /// or the transaction cannot commit.
    pub async fn set_scope(
        &self,
        id: i64,
        scope: &ApiKeyScope,
    ) -> Result<ApiKeyRecord, StoreError> {
        change_scope_owner_on(&self.pool, id, Some(scope), None).await
    }

    /// Associates a key with the member who created it and their account.
    ///
    /// # Errors
    /// Fails if the key or membership does not exist, or the account cannot use the key's groups.
    pub async fn set_member(&self, id: i64, member: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut lookup = QueryBuilder::<Db>::new("SELECT account_id FROM members WHERE id = ");
            lookup.push_bind(member);
            let account: i64 = lookup
                .build_query_scalar()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("API key {id} or member {member}")))?;
            let (before, _) = key_owner!(Db, tx, id, "");
            let groups = read_groups!(Db, &mut *tx, Some(id));
            let locked_groups = lock_groups!(
                Db,
                tx,
                dialect,
                groups.get(&id).cloned().unwrap_or_default()
            );
            lock_owners!(Db, tx, dialect, before, Some(account));
            lookup.reset().push_bind(member).push(dialect.for_update());
            if lookup
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                != Some(account)
            {
                return Err(StoreError::NotFound(format!(
                    "API key {id} or member {member}"
                )));
            }
            let (locked, _) = key_owner!(Db, tx, id, dialect.for_update());
            check_owner_unchanged(before, locked)?;
            let groups = read_groups!(Db, &mut *tx, Some(id));
            let current = groups.get(&id).map_or(&[] as &[i64], Vec::as_slice);
            check_groups_unchanged(&locked_groups, current)?;
            check_groups!(Db, tx, dialect, Some(account), current);
            let mut update = QueryBuilder::<Db>::new("UPDATE api_keys SET member_id = ");
            update
                .push_bind(member)
                .push(", user_id = ")
                .push_bind(account)
                .push(" WHERE id = ")
                .push_bind(id);
            update.build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Associates a key with a project that its account is authorized to use.
    ///
    /// # Errors
    /// Fails if the project cannot be used or was already set.
    pub async fn set_project(&self, id: i64, project: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let (before, _) = key_owner!(Db, tx, id, "");
            lock_owners!(Db, tx, dialect, before, None);
            let (account, current) = key_owner!(Db, tx, id, dialect.for_update());
            check_owner_unchanged(before, account)?;
            if current.is_some() {
                return Err(StoreError::Invalid(
                    "an API key's project is set when it is made".into(),
                ));
            }
            let mut project_row =
                QueryBuilder::<Db>::new("SELECT enabled FROM projects WHERE id = ");
            project_row.push_bind(project).push(dialect.for_update());
            let enabled = project_row
                .build_query_scalar::<bool>()
                .fetch_optional(&mut *tx)
                .await?;
            let mut team = QueryBuilder::<Db>::new(
                "SELECT EXISTS (SELECT 1 FROM project_teams WHERE project_id = ",
            );
            team.push_bind(project)
                .push(" AND account_id = ")
                .push_bind(account)
                .push(")");
            if enabled != Some(true)
                || !team
                    .build_query_scalar::<bool>()
                    .fetch_one(&mut *tx)
                    .await?
            {
                return Err(StoreError::Invalid(
                    "this account's team does not have that project, or it is disabled".into(),
                ));
            }
            update_field!(Db, &mut *tx, "project_id", project, id);
            tx.commit().await?;
            Ok(())
        })
    }

    /// Changes the scope and billing owner in the same transaction.
    ///
    /// # Errors
    /// Fails when the resulting scope is invalid for the billing account or
    /// the database cannot commit the edit.
    pub async fn set_scope_and_owner(
        &self,
        id: i64,
        scope: Option<&ApiKeyScope>,
        owner: Option<(i64, Option<i64>)>,
    ) -> Result<(), StoreError> {
        change_scope_owner_on(&self.pool, id, scope, owner)
            .await
            .map(|_| ())
    }

    /// Sets a period quota, resetting counters only when the period changes.
    ///
    /// # Errors
    /// Fails if the key is missing, the quota is negative, or the database fails.
    pub async fn set_period_quota(
        &self,
        id: i64,
        period_quota: Option<(Period, i64)>,
    ) -> Result<(), StoreError> {
        set_period_quota_on(&self.pool, id, period_quota).await
    }

    /// Whether the API key exists.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn exists(&self, id: i64) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT EXISTS (SELECT 1 FROM api_keys WHERE id = ");
            query.push_bind(id).push(")");
            Ok(query.build_query_scalar().fetch_one(&mut *conn).await?)
        })
    }

    /// The member who owns a key billed to `account`. `Some(None)` is a shared
    /// key, and `None` means the key does not belong to this account.
    /// # Errors
    /// Fails on a database error.
    pub async fn member_in_account(
        &self,
        id: i64,
        account: i64,
    ) -> Result<Option<Option<i64>>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT member_id FROM api_keys WHERE id = ");
            query
                .push_bind(id)
                .push(" AND user_id = ")
                .push_bind(account);
            Ok(query
                .build_query_scalar()
                .fetch_optional(&mut *conn)
                .await?)
        })
    }

    /// Lists keys newest first, with their group bindings from the same snapshot.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self) -> Result<Vec<ApiKeyRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let mut query = key_rows::<Db>();
            query.push(" ORDER BY id DESC");
            let keys = query.build_query_as::<KeyRow>().fetch_all(&mut *tx).await?;
            let groups = read_groups!(Db, &mut *tx, None);
            tx.commit().await?;
            Ok(keys.into_iter().map(|key| key.record(&groups)).collect())
        })
    }

    /// Accounts with keys matching the name filter, ordered by key count.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn accounts(
        &self,
        name: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<ApiKeyHolder>, StoreError> {
        self.holders(true, name, offset, limit).await
    }

    /// Groups with keys matching the name filter, ordered by key count.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn groups(
        &self,
        name: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<ApiKeyHolder>, StoreError> {
        self.holders(false, name, offset, limit).await
    }

    async fn holders(
        &self,
        accounts: bool,
        name: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<ApiKeyHolder>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let (column, group, id) = if accounts {
                ("u.name", "u.id, u.name, u.kind", "u.id")
            } else {
                ("g.name", "g.id, g.name", "g.id")
            };
            let mut query = if accounts {
                QueryBuilder::<Db>::new(
                    "SELECT u.id, u.name, u.kind, count(*) AS n FROM api_keys k JOIN users u ON u.id = k.user_id",
                )
            } else {
                let mut query = QueryBuilder::<Db>::new(
                    "SELECT g.id, g.name, NULL AS kind, count(*) AS n FROM api_key_groups b JOIN ",
                );
                query
                    .push(dialect.groups_table())
                    .push(" g ON g.id = b.group_id");
                query
            };
            if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                query.push(" WHERE ");
                push_contains(&mut query, column, &contains_pattern(name));
            }
            query
                .push(" GROUP BY ")
                .push(group)
                .push(" ORDER BY n DESC, ")
                .push(column)
                .push(", ")
                .push(id)
                .push(" LIMIT ")
                .push_bind(i64::from(limit.clamp(1, 100)))
                .push(" OFFSET ")
                .push_bind(i64::from(offset));
            let rows = query
                .build_query_as::<(i64, String, Option<String>, i64)>()
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(|(id, name, kind, api_keys)| ApiKeyHolder {
                    id,
                    name,
                    kind,
                    api_keys,
                })
                .collect())
        })
    }

    /// Rotates the secret and keeps the key's settings and accounting intact.
    ///
    /// # Errors
    /// Fails if the key is missing or the new secret cannot be stored.
    pub async fn regenerate(&self, id: i64) -> Result<CreatedApiKey, StoreError> {
        let api_key = generate()?;
        let digest = hash(&api_key);
        let sealed = self.seal(&api_key, id)?;
        let record = with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query = QueryBuilder::<Db>::new("UPDATE api_keys SET token_hash = ");
            query
                .push_bind(digest.as_slice())
                .push(", hint = ")
                .push_bind(hint(&api_key))
                .push(", secret = ")
                .push_bind(sealed)
                .push(" WHERE id = ")
                .push_bind(id);
            if query.build().execute(&mut *tx).await?.rows_affected() == 0 {
                return Err(missing_key(id));
            }
            let record = read_record!(Db, &mut *tx, id);
            tx.commit().await?;
            record
        });
        Ok(CreatedApiKey { record, api_key })
    }

    /// Opens a key's copyable secret under this deployment's master key.
    ///
    /// # Errors
    /// Fails if the key is missing, the database fails, or the encrypted secret cannot be opened.
    pub async fn secret(&self, id: i64) -> Result<Option<String>, StoreError> {
        let sealed = with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT secret FROM api_keys WHERE id = ");
            query.push_bind(id);
            query
                .build_query_scalar::<Option<Vec<u8>>>()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| missing_key(id))?
        });
        sealed
            .map(|bytes| {
                self.secrets
                    .open(&bytes, id)
                    .map_err(|source| StoreError::Secret {
                        upstream: format!("API key {id}"),
                        source,
                    })
            })
            .transpose()
    }

    fn seal(&self, api_key: &str, id: i64) -> Result<Vec<u8>, StoreError> {
        self.secrets
            .seal(api_key, id)
            .map_err(|source| StoreError::Secret {
                upstream: format!("API key {id}"),
                source,
            })
    }

    /// Sets the per-minute request limit, or resets it with `None`.
    ///
    /// # Errors
    /// Fails if the key is missing, the limit is zero, or the database fails.
    pub async fn set_rpm_limit(&self, id: i64, limit: Option<u32>) -> Result<(), StoreError> {
        if limit == Some(0) {
            return Err(StoreError::Invalid("rpm limit must be at least 1".into()));
        }
        with_db!(&self.pool, |Db, conn, _dialect| {
            update_field!(Db, &mut *conn, "rpm_limit", limit.map(i64::from), id);
        });
        Ok(())
    }

    /// Sets the per-minute token limit, or resets it with `None`.
    ///
    /// # Errors
    /// Fails if the key is missing, the limit is zero or too large, or the database fails.
    pub async fn set_tpm_limit(&self, id: i64, limit: Option<u64>) -> Result<(), StoreError> {
        let limit = limit
            .map(|n| match i64::try_from(n) {
                Ok(n) if n > 0 => Ok(n),
                _ => Err(StoreError::Invalid("tpm limit must be at least 1".into())),
            })
            .transpose()?;
        with_db!(&self.pool, |Db, conn, _dialect| {
            update_field!(Db, &mut *conn, "tpm_limit", limit, id);
        });
        Ok(())
    }

    /// Renames a key.
    ///
    /// # Errors
    /// Fails if the key is missing, the name is invalid, or the database fails.
    pub async fn rename(&self, id: i64, name: &str) -> Result<(), StoreError> {
        let name = valid_name(name)?;
        with_db!(&self.pool, |Db, conn, _dialect| {
            update_field!(Db, &mut *conn, "name", name, id);
        });
        Ok(())
    }

    /// Changes when a key expires. `None` allows it to be used indefinitely.
    ///
    /// # Errors
    /// Fails if the key is missing, the expiry is too far in the past, or the database fails.
    pub async fn set_expiry(&self, id: i64, expires_at: Option<i64>) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            key_owner!(Db, tx, id, dialect.for_update());
            let now = database_seconds!(Db, &mut *tx, dialect);
            if expires_at.is_some_and(|value| value < now.saturating_sub(60)) {
                return Err(StoreError::Invalid("expiry must not be in the past".into()));
            }
            update_field!(Db, &mut *tx, "expires_at", expires_at, id);
            tx.commit().await?;
            Ok(())
        })
    }

    /// Enables or disables a key and returns its saved settings.
    ///
    /// # Errors
    /// Fails if the key is missing or the database fails.
    pub async fn set_enabled(&self, id: i64, enabled: bool) -> Result<ApiKeyRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            update_field!(Db, &mut *tx, "enabled", enabled, id);
            let record = read_record!(Db, &mut *tx, id);
            tx.commit().await?;
            Ok(record)
        })
    }

    /// Deletes a key and its group bindings.
    ///
    /// # Errors
    /// Fails if the key is missing or the database fails.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM api_keys WHERE id = ");
            query.push_bind(id);
            if query.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(missing_key(id));
            }
            Ok(())
        })
    }

    /// Reads enabled, unexpired API keys with all their group bindings.
    ///
    /// # Errors
    /// Fails on a database error or if a stored key hash is malformed.
    pub async fn load_active(&self) -> Result<Vec<ActiveApiKey>, StoreError> {
        // Keep the driver-specific snapshot state out of gateway reload futures.
        Box::pin(async {
            with_db!(&self.pool, |Db, conn, dialect| {
                let mut tx = read_tx!(conn, dialect);
                let keys = load_active_keys!(Db, &mut *tx, dialect);
                tx.commit().await?;
                Ok(keys)
            })
        })
        .await
    }

    /// Records a key's last use at most once per minute across replicas.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn record_shared_usage(&self, id: i64, at: i64) -> Result<(), StoreError> {
        let cutoff = at.saturating_sub(60);
        with_db!(&self.pool, |Db, conn, _dialect| {
            // Most calls do not need a write lock.
            let mut check =
                QueryBuilder::<Db>::new("SELECT EXISTS (SELECT 1 FROM api_keys WHERE id = ");
            check
                .push_bind(id)
                .push(" AND (last_used_at IS NULL OR last_used_at <= ")
                .push_bind(cutoff)
                .push("))");
            if check
                .build_query_scalar::<bool>()
                .fetch_one(&mut *conn)
                .await?
            {
                let mut update = QueryBuilder::<Db>::new("UPDATE api_keys SET last_used_at = ");
                update
                    .push_bind(at)
                    .push(" WHERE id = ")
                    .push_bind(id)
                    .push(" AND (last_used_at IS NULL OR last_used_at <= ")
                    .push_bind(cutoff)
                    .push(")");
                update.build().execute(&mut *conn).await?;
            }
            Ok(())
        })
    }

    /// Applies a batch of last-use timestamps without moving any key backwards.
    ///
    /// # Errors
    /// Fails if the batch cannot be committed.
    pub async fn record_usage(&self, used: &[(i64, i64)]) -> Result<(), StoreError> {
        if used.is_empty() {
            return Ok(());
        }
        let mut sorted = used.to_vec();
        sorted.sort_unstable_by_key(|&(id, _)| id);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            for &(id, at) in &sorted {
                let at = at.max(0);
                let mut update = QueryBuilder::<Db>::new("UPDATE api_keys SET last_used_at = ");
                update
                    .push_bind(at)
                    .push(" WHERE id = ")
                    .push_bind(id)
                    .push(" AND (last_used_at IS NULL OR last_used_at < ")
                    .push_bind(at)
                    .push(")");
                update.build().execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }
}

pub(crate) async fn change_scope_owner_on(
    pool: &RepositoryPool,
    id: i64,
    scope: Option<&ApiKeyScope>,
    owner: Option<(i64, Option<i64>)>,
) -> Result<ApiKeyRecord, StoreError> {
    if let Some(scope) = scope {
        check_scope(scope)?;
    }
    with_db!(pool, |Db, conn, dialect| {
        let mut tx = write_tx!(conn, dialect);
        let (before, _) = key_owner!(Db, tx, id, "");
        let new_account = owner.map(|(account, _)| account).or(before);
        let mut previous = read_groups!(Db, &mut *tx, Some(id));
        let mut groups = previous.remove(&id).unwrap_or_default();
        if let Some(ApiKeyScope::Groups(wanted)) = scope {
            groups.extend_from_slice(wanted);
        }
        let locked_groups = lock_groups!(Db, tx, dialect, groups);
        lock_owners!(Db, tx, dialect, before, new_account);
        let (locked, _) = key_owner!(Db, tx, id, dialect.for_update());
        check_owner_unchanged(before, locked)?;
        let groups = read_groups!(Db, &mut *tx, Some(id));
        let current = groups.get(&id).map_or(&[] as &[i64], Vec::as_slice);
        check_groups_unchanged(&locked_groups, current)?;
        if let Some((account, spend_limit)) = owner {
            let mut query = QueryBuilder::<Db>::new("UPDATE api_keys SET ");
            if before != Some(account) {
                query.push("member_id = NULL, ");
            }
            query
                .push("user_id = ")
                .push_bind(account)
                .push(", spend_limit = ")
                .push_bind(spend_limit)
                .push(" WHERE id = ")
                .push_bind(id);
            query.build().execute(&mut *tx).await?;
        }
        if let Some(scope) = scope {
            replace_groups!(Db, tx, dialect, id, scope, new_account);
        } else {
            check_groups!(Db, tx, dialect, new_account, current);
        }
        let result = read_record!(Db, &mut *tx, id);
        tx.commit().await?;
        Ok(result)
    })
}

pub(crate) async fn set_period_quota_on(
    pool: &RepositoryPool,
    id: i64,
    period_quota: Option<(Period, i64)>,
) -> Result<(), StoreError> {
    if period_quota.is_some_and(|(_, cap)| cap < 0) {
        return Err(StoreError::Invalid(
            "period quota cannot be negative".into(),
        ));
    }
    let period = period_quota.map(|(period, _)| period.as_str());
    let cap = period_quota.map(|(_, cap)| cap);
    with_db!(pool, |Db, conn, dialect| {
        // MySQL evaluates SET fields left to right. Test the old period
        // before replacing it, just as the other drivers do.
        let equals = dialect.nullable_eq();
        let mut query =
            QueryBuilder::<Db>::new("UPDATE api_keys SET period_spent = CASE WHEN period");
        query
            .push(equals)
            .push_bind(period)
            .push(" THEN period_spent ELSE 0 END, ")
            .push("period_start = CASE WHEN period")
            .push(equals)
            .push_bind(period)
            .push(" THEN period_start ELSE 0 END, period = ")
            .push_bind(period)
            .push(", period_quota = ")
            .push_bind(cap)
            .push(" WHERE id = ")
            .push_bind(id);
        if query.build().execute(&mut *conn).await?.rows_affected() == 0 {
            return Err(missing_key(id));
        }
        Ok(())
    })
}
