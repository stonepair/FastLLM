//! Membership reads and mutations shared by the database backends.

use std::collections::HashMap;

use sqlx::{Connection, Database, FromRow, QueryBuilder};

use super::identities::insert_identity_in;
use super::{MemberRecord, MemberRole, NewOwner, validate_addition, validate_quota};
use crate::billing::{insert_account_in, valid_account_name};
use crate::query::Dialect;
use crate::repository::{RepositoryPool, with_db, write_tx};
use crate::{AccountKind, BillingMode, Period, Quota, Role, StoreError};

/// Memberships and the account information needed for authorization.
#[derive(Debug, Clone)]
pub struct Memberships {
    pool: RepositoryPool,
}

#[derive(FromRow)]
struct MembershipRow {
    id: i64,
    identity_id: i64,
    account_id: i64,
    platform: bool,
    account_name: String,
    kind: String,
    username: String,
    display_name: Option<String>,
    role: String,
    enabled: bool,
    created_at: i64,
    last_login_at: Option<i64>,
    quota: Option<i64>,
    spent: i64,
    period: Option<String>,
    period_quota: Option<i64>,
    period_spent: i64,
    period_start: i64,
}

impl From<MembershipRow> for MemberRecord {
    fn from(row: MembershipRow) -> Self {
        Self {
            id: row.id,
            identity_id: row.identity_id,
            account_id: row.account_id,
            platform: row.platform,
            account_name: row.account_name,
            kind: AccountKind::from_name(&row.kind).unwrap_or_default(),
            username: row.username,
            display_name: row.display_name,
            role: MemberRole::from_name(&row.role).unwrap_or(MemberRole::Viewer),
            enabled: row.enabled,
            created_at: row.created_at,
            last_login_at: row.last_login_at,
            quota: Quota {
                total: row.quota,
                spent: row.spent,
                period: row
                    .period
                    .as_deref()
                    .and_then(Period::from_name)
                    .zip(row.period_quota),
                period_spent: row.period_spent,
                period_start: row.period_start,
            },
        }
    }
}

fn member_rows<Db: Database>() -> QueryBuilder<Db> {
    QueryBuilder::new(
        "SELECT m.id, m.identity_id, m.account_id, u.platform, u.name AS account_name,
                u.kind, i.username, i.display_name, m.role, m.enabled, m.created_at,
                i.last_login_at, m.quota, m.spent, m.period, m.period_quota,
                m.period_spent, m.period_start
         FROM members m JOIN users u ON u.id = m.account_id
                        JOIN identities i ON i.id = m.identity_id",
    )
}

fn missing_member(id: i64) -> StoreError {
    StoreError::NotFound(format!("member {id}"))
}

// Account first, then membership. This serializes owner checks and
// keeps the lock order consistent with billing transactions.
macro_rules! lock_member {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident) => {{
        let mut lookup = QueryBuilder::<$db>::new("SELECT account_id FROM members WHERE id = ");
        lookup.push_bind($id);
        let account: i64 = lookup
            .build_query_scalar()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_member($id))?;
        let mut lock = QueryBuilder::<$db>::new("SELECT platform FROM users WHERE id = ");
        lock.push_bind(account).push($dialect.for_update());
        let platform: bool = lock
            .build_query_scalar()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_member($id))?;
        let mut member =
            QueryBuilder::<$db>::new("SELECT identity_id, period FROM members WHERE id = ");
        member
            .push_bind($id)
            .push(" AND account_id = ")
            .push_bind(account)
            .push($dialect.for_update());
        let (identity, period) = member
            .build_query_as::<(i64, Option<String>)>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_member($id))?;
        (account, platform, identity, period)
    }};
}

macro_rules! assert_owner {
    ($db:ty, $tx:ident, $account:expr) => {{
        let mut count = sqlx::QueryBuilder::<$db>::new(
            "SELECT count(m.id),
                    count(CASE WHEN m.role = 'owner' AND m.enabled AND i.enabled THEN 1 END),
                    u.platform
             FROM users u LEFT JOIN members m ON m.account_id = u.id
                          LEFT JOIN identities i ON i.id = m.identity_id
             WHERE u.id = ",
        );
        count.push_bind($account).push(" GROUP BY u.id, u.platform");
        let (members, owners, platform) = count
            .build_query_as::<(i64, i64, bool)>()
            .fetch_one(&mut *$tx)
            .await?;
        $crate::members::check_owner_counts(members, owners, platform)?;
    }};
}
pub(super) use assert_owner;

pub(crate) fn member_insert_error(error: sqlx::Error) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid("already a member of this account".into())
        }
        _ => error.into(),
    }
}

macro_rules! insert_membership {
    ($db:ty, $tx:ident, $identity:expr, $account:expr, $role:expr) => {{
        let identity = $identity;
        let account = $account;
        let mut insert =
            QueryBuilder::<$db>::new("INSERT INTO members (identity_id, account_id, role) ");
        insert.push_values(std::iter::once(identity), |mut values, identity| {
            values
                .push_bind(identity)
                .push_bind(account)
                .push_bind($role.as_str());
        });
        insert
            .build()
            .execute(&mut *$tx)
            .await
            .map_err($crate::members::memberships::member_insert_error)?;
        let mut find = QueryBuilder::<$db>::new("SELECT id FROM members WHERE identity_id = ");
        find.push_bind(identity)
            .push(" AND account_id = ")
            .push_bind(account);
        find.build_query_scalar::<i64>()
            .fetch_one(&mut *$tx)
            .await?
    }};
}

pub(crate) use insert_membership;

macro_rules! ensure_admin_account {
    ($db:ty, $tx:ident, $id:expr, $username:expr) => {{
        let mut find = QueryBuilder::<$db>::new("SELECT id FROM users WHERE admin_id = ");
        find.push_bind($id);
        if find
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .is_none()
        {
            let mut attempt = 0;
            let name = loop {
                let candidate = $crate::billing::admin_account_name($username, attempt);
                let mut lookup =
                    QueryBuilder::<$db>::new("SELECT EXISTS (SELECT 1 FROM users WHERE name = ");
                lookup.push_bind(&candidate).push(")");
                if !lookup
                    .build_query_scalar::<bool>()
                    .fetch_one(&mut *$tx)
                    .await?
                {
                    break candidate;
                }
                attempt += 1;
            };
            $crate::billing::insert_account_in!(
                $db,
                $tx,
                &name,
                $crate::Role::User,
                $crate::AccountKind::Personal,
                $crate::BillingMode::Postpaid,
                Some($id)
            );
        }
    }};
}

pub(crate) use ensure_admin_account;

macro_rules! add_membership {
    ($db:ty, $tx:ident, $dialect:ident, $identity:expr, $account:expr, $role:expr) => {{
        let (identity, account, role) = ($identity, $account, $role);
            let mut person = QueryBuilder::<$db>::new("SELECT username FROM identities WHERE id = ");
            person.push_bind(identity).push($dialect.for_update());
            let username = person
                .build_query_scalar::<String>()
                .fetch_optional(&mut *$tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("identity {identity}")))?;
            let mut owner = QueryBuilder::<$db>::new(
                "SELECT platform, kind, member_limit FROM users WHERE id = ",
            );
            owner.push_bind(account).push($dialect.for_update());
            let (platform, kind, limit) = owner
                .build_query_as::<(bool, String, Option<i64>)>()
                .fetch_optional(&mut *$tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("account {account}")))?;
            let mut count =
                QueryBuilder::<$db>::new("SELECT count(*) FROM members WHERE account_id = ");
            count.push_bind(account);
            let count = count
                .build_query_scalar::<i64>()
                .fetch_one(&mut *$tx)
                .await?;
            let mut other = QueryBuilder::<$db>::new(
                "SELECT u.platform FROM members m JOIN users u ON u.id = m.account_id WHERE m.identity_id = ",
            );
            other.push_bind(identity);
            let roles = other
                .build_query_scalar::<bool>()
                .fetch_all(&mut *$tx)
                .await?;
            $crate::members::validate_addition(platform, &kind, count, limit, &roles, role)?;
            let id = $crate::members::memberships::insert_membership!($db, $tx, identity, account, role);
            if platform {
                $crate::members::memberships::ensure_admin_account!($db, $tx, identity, &username);
            }
        id
    }};
}

pub(crate) use add_membership;

macro_rules! create_personal_in {
    ($db:ty, $tx:ident, $identity:ident, $username:ident) => {{
        let mut attempt = 0;
        let name = loop {
            let candidate = $crate::billing::personal_account_name($username, attempt);
            let mut lookup =
                sqlx::QueryBuilder::<$db>::new("SELECT EXISTS (SELECT 1 FROM users WHERE name = ");
            lookup.push_bind(&candidate).push(")");
            if !lookup
                .build_query_scalar::<bool>()
                .fetch_one(&mut *$tx)
                .await?
            {
                break candidate;
            }
            attempt += 1;
        };
        let name = $crate::billing::valid_account_name(&name)?;
        let personal = $crate::billing::insert_account_in!(
            $db,
            $tx,
            name,
            $crate::Role::User,
            $crate::AccountKind::Personal,
            $crate::BillingMode::Prepaid,
            None::<i64>
        );
        $crate::members::memberships::insert_membership!(
            $db,
            $tx,
            $identity,
            personal,
            $crate::MemberRole::Owner
        );
    }};
}
pub(crate) use create_personal_in;

macro_rules! with_personal_account {
    ($db:ty, $tx:ident, $identity:ident, $account:ident, $username:ident) => {{
        let mut team = QueryBuilder::<$db>::new(
            "SELECT NOT platform AND kind = 'team' FROM users WHERE id = ",
        );
        team.push_bind($account);
        if team
            .build_query_scalar::<bool>()
            .fetch_one(&mut *$tx)
            .await?
        {
            $crate::members::memberships::create_personal_in!($db, $tx, $identity, $username);
        }
    }};
}

pub(crate) use with_personal_account;

impl Memberships {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// The platform administrator's billing account.
    ///
    /// # Errors
    /// Fails if there is no account for the identity or the database fails.
    pub async fn admin_account(&self, identity: i64) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT id FROM users WHERE admin_id = ");
            query.push_bind(identity);
            query
                .build_query_scalar()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("account of admin {identity}")))
        })
    }

    /// The platform account's id.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn platform_account(&self) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT id FROM users WHERE platform");
            Ok(query.build_query_scalar().fetch_one(&mut *conn).await?)
        })
    }

    /// Whether the platform has a member.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn platform_has_members(&self) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT EXISTS (SELECT 1 FROM members m JOIN users u ON u.id = m.account_id
                 WHERE u.platform)",
            );
            Ok(query.build_query_scalar().fetch_one(&mut *conn).await?)
        })
    }

    /// Lists memberships in the given account or across all accounts.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, account: Option<i64>) -> Result<Vec<MemberRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = member_rows::<Db>();
            if let Some(account) = account {
                query.push(" WHERE m.account_id = ").push_bind(account);
            }
            query
                .push(" ORDER BY ")
                .push(case_order(dialect, "i.username"))
                .push(", m.id");
            let rows = query
                .build_query_as::<MembershipRow>()
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows.into_iter().map(MemberRecord::from).collect())
        })
    }

    /// Lists memberships of an identity, platform first and then by account.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn of_identity(&self, identity: i64) -> Result<Vec<MemberRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = member_rows::<Db>();
            query
                .push(" WHERE m.identity_id = ")
                .push_bind(identity)
                .push(" ORDER BY u.platform DESC, ")
                .push(case_order(dialect, "u.name"))
                .push(", m.id");
            let rows = query
                .build_query_as::<MembershipRow>()
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows.into_iter().map(MemberRecord::from).collect())
        })
    }

    /// Accounts of an identity with their membership counts.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn member_counts(&self, identity: i64) -> Result<HashMap<i64, u32>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT m.account_id, count(*) FROM members m
                 WHERE m.account_id IN (SELECT account_id FROM members WHERE identity_id = ",
            );
            query.push_bind(identity).push(") GROUP BY m.account_id");
            let counts = query
                .build_query_as::<(i64, i64)>()
                .fetch_all(&mut *conn)
                .await?;
            Ok(counts
                .into_iter()
                .map(|(account, n)| (account, u32::try_from(n).unwrap_or(u32::MAX)))
                .collect())
        })
    }

    /// Finds an identity's membership in an account.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn membership(
        &self,
        identity: i64,
        account: i64,
    ) -> Result<Option<MemberRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = member_rows::<Db>();
            query
                .push(" WHERE m.identity_id = ")
                .push_bind(identity)
                .push(" AND m.account_id = ")
                .push_bind(account);
            let row = query
                .build_query_as::<MembershipRow>()
                .fetch_optional(&mut *conn)
                .await?;
            Ok(row.map(MemberRecord::from))
        })
    }

    /// Gets a membership by its id.
    ///
    /// # Errors
    /// Fails when the membership is not found or the database fails.
    pub async fn get(&self, id: i64) -> Result<MemberRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = member_rows::<Db>();
            query.push(" WHERE m.id = ").push_bind(id);
            query
                .build_query_as::<MembershipRow>()
                .fetch_optional(&mut *conn)
                .await?
                .map(MemberRecord::from)
                .ok_or_else(|| missing_member(id))
        })
    }

    /// Adds an existing identity to an account under the identity and account locks.
    ///
    /// # Errors
    /// Fails if either record is missing, the role is unavailable on the
    /// account, or its membership rules would be violated.
    pub async fn add(
        &self,
        identity: i64,
        account: i64,
        role: MemberRole,
    ) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = add_membership!(Db, tx, dialect, identity, account, role);
            tx.commit().await?;
            Ok(id)
        })
    }

    /// Creates an identity and its membership in one transaction.
    ///
    /// # Errors
    /// Fails on an invalid or taken username, a refused membership, or a database error.
    pub async fn create(
        &self,
        account: i64,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
        role: MemberRole,
    ) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let identity = insert_identity_in!(Db, tx, username, display_name, password_hash);
            let member = add_membership!(Db, tx, dialect, identity, account, role);
            with_personal_account!(Db, tx, identity, account, username);
            tx.commit().await?;
            Ok(member)
        })
    }

    /// Creates an account and its owner membership atomically.
    ///
    /// # Errors
    /// Fails if the name is invalid or taken, or the owner cannot join the account.
    pub async fn create_account_with_owner(
        &self,
        name: &str,
        role: Role,
        kind: AccountKind,
        owner: NewOwner<'_>,
    ) -> Result<MemberRecord, StoreError> {
        let name = valid_account_name(name)?;
        let member = with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let account =
                insert_account_in!(Db, tx, name, role, kind, BillingMode::Prepaid, None::<i64>);
            let identity = match owner {
                NewOwner::Existing(identity) => identity,
                NewOwner::New {
                    username,
                    display_name,
                    password_hash,
                } => {
                    insert_identity_in!(Db, tx, username, display_name, password_hash)
                }
            };
            let member = add_membership!(Db, tx, dialect, identity, account, MemberRole::Owner);
            if let NewOwner::New { username, .. } = owner {
                with_personal_account!(Db, tx, identity, account, username);
            }
            tx.commit().await?;
            member
        });
        self.get(member).await
    }

    /// Creates a customer account owned by an existing identity.
    ///
    /// # Errors
    /// Fails if the account name is unavailable or the owner cannot join.
    pub async fn create_owned_account(
        &self,
        identity: i64,
        name: &str,
        kind: AccountKind,
    ) -> Result<MemberRecord, StoreError> {
        self.create_account_with_owner(name, Role::User, kind, NewOwner::Existing(identity))
            .await
    }

    /// Creates the platform's first owner and billing account atomically.
    ///
    /// # Errors
    /// Returns `AlreadySetUp` if another owner has already been created.
    pub async fn create_first(
        &self,
        platform: i64,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut lock =
                QueryBuilder::<Db>::new("SELECT member_limit FROM users WHERE platform AND id = ");
            lock.push_bind(platform).push(dialect.for_update());
            let limit = lock
                .build_query_scalar::<Option<i64>>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("platform account {platform}")))?;
            let mut find =
                QueryBuilder::<Db>::new("SELECT count(*) FROM members WHERE account_id = ");
            find.push_bind(platform);
            let count = find.build_query_scalar::<i64>().fetch_one(&mut *tx).await?;
            if count != 0 {
                return Err(StoreError::AlreadySetUp);
            }
            validate_addition(true, "personal", count, limit, &[], MemberRole::Owner)?;
            let identity = insert_identity_in!(Db, tx, username, display_name, password_hash);
            let member = insert_membership!(Db, tx, identity, platform, MemberRole::Owner);
            ensure_admin_account!(Db, tx, identity, username);
            tx.commit().await?;
            Ok(member)
        })
    }

    /// Creates a new identity, its personal account and its owner membership.
    ///
    /// # Errors
    /// Fails if the account or username is invalid or taken, or the write fails.
    pub async fn sign_up(
        &self,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<MemberRecord, StoreError> {
        let id = with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let identity = insert_identity_in!(Db, tx, username, display_name, password_hash);
            let name = valid_account_name(username)?;
            let account = insert_account_in!(
                Db,
                tx,
                name,
                Role::User,
                AccountKind::Personal,
                BillingMode::Prepaid,
                None::<i64>
            );
            let id = insert_membership!(Db, tx, identity, account, MemberRole::Owner);
            tx.commit().await?;
            id
        });
        self.get(id).await
    }

    /// Updates a membership's role or enabled state under the account lock.
    ///
    /// # Errors
    /// Fails if the membership is missing, the role is invalid for this
    /// account, or the account would lose its last enabled owner.
    pub async fn update(
        &self,
        id: i64,
        role: Option<MemberRole>,
        enabled: Option<bool>,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let (account, platform, _, _) = lock_member!(Db, tx, dialect, id);
            if let Some(role) = role
                && !role.fits(platform)
            {
                return Err(StoreError::Invalid(format!(
                    "role `{}` is not available on this account",
                    role.as_str()
                )));
            }
            if role.is_some() || enabled.is_some() {
                let mut query = QueryBuilder::<Db>::new("UPDATE members SET ");
                let mut fields = query.separated(", ");
                if let Some(role) = role {
                    fields.push("role = ").push_bind_unseparated(role.as_str());
                }
                if let Some(enabled) = enabled {
                    fields.push("enabled = ").push_bind_unseparated(enabled);
                }
                query.push(" WHERE id = ").push_bind(id);
                query.build().execute(&mut *tx).await?;
            }
            assert_owner!(Db, tx, account);
            tx.commit().await?;
            Ok(())
        })
    }

    /// Updates the total or recurring quota. Changing the period starts a new count.
    ///
    /// # Errors
    /// Fails if the membership is missing, a quota is negative, or the database fails.
    pub async fn set_quota(
        &self,
        id: i64,
        total: Option<Option<i64>>,
        period: Option<Option<(Period, i64)>>,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let (_, _, _, old_period) = lock_member!(Db, tx, dialect, id);
            validate_quota(total, period)?;
            if total.is_some() || period.is_some() {
                let mut query = QueryBuilder::<Db>::new("UPDATE members SET ");
                let mut fields = query.separated(", ");
                if let Some(total) = total {
                    fields.push("quota = ").push_bind_unseparated(total);
                }
                if let Some(period) = period {
                    let new_period = period.map(|(p, _)| p.as_str());
                    fields.push("period = ").push_bind_unseparated(new_period);
                    fields
                        .push("period_quota = ")
                        .push_bind_unseparated(period.map(|(_, cap)| cap));
                    if new_period != old_period.as_deref() {
                        fields.push("period_spent = 0").push("period_start = 0");
                    }
                }
                query.push(" WHERE id = ").push_bind(id);
                query.build().execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Ends a membership and disables the API keys that belonged to it.
    ///
    /// # Errors
    /// Fails if the membership is missing or the account would lose its last enabled owner.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let (account, platform, identity, _) = lock_member!(Db, tx, dialect, id);
            let mut keys =
                QueryBuilder::<Db>::new("UPDATE api_keys SET enabled = FALSE WHERE member_id = ");
            keys.push_bind(id);
            keys.build().execute(&mut *tx).await?;
            let mut membership = QueryBuilder::<Db>::new("DELETE FROM members WHERE id = ");
            membership.push_bind(id);
            membership.build().execute(&mut *tx).await?;
            assert_owner!(Db, tx, account);
            if platform {
                let mut admin = QueryBuilder::<Db>::new("DELETE FROM users WHERE admin_id = ");
                admin.push_bind(identity).push(
                    " AND NOT platform
                      AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.user_id = users.id)
                      AND balance = 0 AND spent = 0",
                );
                admin.build().execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }
}

fn case_order(dialect: Dialect, column: &str) -> &'static str {
    match (dialect, column) {
        (Dialect::Sqlite, "i.username") => "i.username COLLATE NOCASE",
        (Dialect::Sqlite, _) => "u.name COLLATE NOCASE",
        (Dialect::Postgres, "i.username") => r#"lower(i.username COLLATE "C")"#,
        (Dialect::Postgres, _) => r#"lower(u.name COLLATE "C")"#,
        (Dialect::Mysql, "i.username") => "lower(i.username)",
        (Dialect::Mysql, _) => "lower(u.name)",
    }
}
