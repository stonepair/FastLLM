//! Identities: the people who sign in, with their usernames and
//! password hashes. What an identity is in each account is its
//! membership, in the parent module.

use sqlx::{Connection, Database, Encode, FromRow, QueryBuilder, Type};

use super::Members;
use super::memberships::assert_owner;
use super::suggest::random_from;
use crate::error::StoreError;
use crate::query::Dialect;
use crate::refresh::revoke_subject_in;
use crate::repository::{RepositoryPool, with_db, write_tx};

/// A person who signs in, without the password hash.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct IdentityRecord {
    pub id: i64,
    pub username: String,
    pub display_name: Option<String>,
    /// A disabled identity signs in to no account.
    pub enabled: bool,
    pub created_at: i64,
    pub last_login_at: Option<i64>,
}

/// Console identities and credentials shared by all database backends.
#[derive(Debug, Clone)]
pub struct Identities {
    pool: RepositoryPool,
}

#[derive(FromRow)]
struct LoginIdentity {
    #[sqlx(flatten)]
    identity: IdentityRecord,
    password_hash: String,
}

macro_rules! insert_identity_in {
    ($db:ty, $tx:ident, $username:expr, $display_name:expr, $password_hash:expr) => {{
        let username = $crate::members::identities::valid_username($username)?;
        let name: Option<&str> = $display_name;
        let name = name.map(str::trim).filter(|d| !d.is_empty());
        let mut insert = sqlx::QueryBuilder::<$db>::new(
            "INSERT INTO identities (username, display_name, password_hash) ",
        );
        insert.push_values(std::iter::once(username), |mut values, username| {
            values
                .push_bind(username)
                .push_bind(name)
                .push_bind($password_hash);
        });
        insert
            .build()
            .execute(&mut *$tx)
            .await
            .map_err(|e| $crate::members::identities::identity_insert_error(e, username))?;
        let mut find =
            sqlx::QueryBuilder::<$db>::new("SELECT id FROM identities WHERE username = ");
        find.push_bind(username);
        find.build_query_scalar::<i64>()
            .fetch_one(&mut *$tx)
            .await?
    }};
}
pub(crate) use insert_identity_in;

impl Identities {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates an identity with an already hashed password.
    ///
    /// # Errors
    /// Fails on an invalid or taken username, or a database error.
    pub async fn create_identity(
        &self,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = insert_identity_in!(Db, tx, username, display_name, password_hash);
            tx.commit().await?;
            Ok(id)
        })
    }

    /// The identity with `id`, without the password hash.
    ///
    /// # Errors
    /// Fails when the identity does not exist or the query fails.
    pub async fn identity(&self, id: i64) -> Result<IdentityRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT * FROM identities WHERE id = ");
            query.push_bind(id);
            query
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("identity {id}")))
        })
    }

    /// Enabled identities with no membership, ordered by username.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn unattached_identities(&self) -> Result<Vec<IdentityRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT i.* FROM identities i WHERE i.enabled
                 AND NOT EXISTS (SELECT 1 FROM members m WHERE m.identity_id = i.id)
                 ORDER BY ",
            );
            query.push(username_order(dialect)).push(", i.id");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Finds an identity by username, including the database's case folding.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn identity_by_name(
        &self,
        username: &str,
    ) -> Result<Option<IdentityRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = by_username::<Db>(dialect, username);
            Ok(query.build_query_as().fetch_optional(&mut *conn).await?)
        })
    }

    /// Whether `username` is valid and available.
    ///
    /// # Errors
    /// Fails for a malformed username or a database error.
    pub async fn username_free(&self, username: &str) -> Result<bool, StoreError> {
        let name = valid_username(username)?;
        Ok(self.identity_by_name(name).await?.is_none())
    }

    /// Suggests an available username.
    ///
    /// # Errors
    /// Fails if no free name turns up or on an RNG or database error.
    pub async fn suggest_username(&self) -> Result<String, StoreError> {
        for _ in 0..16 {
            let name = format!("u{}", random_from(b"abcdefghijkmnpqrstuvwxyz23456789", 6)?);
            if self.identity_by_name(&name).await?.is_none() {
                return Ok(name);
            }
        }
        Err(StoreError::Invalid("could not find a free username".into()))
    }

    /// Looks up the identity and its password hash for login.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn for_login(
        &self,
        username: &str,
    ) -> Result<Option<(IdentityRecord, String)>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = by_username::<Db>(dialect, username);
            let row = query
                .build_query_as::<LoginIdentity>()
                .fetch_optional(&mut *conn)
                .await?;
            Ok(row.map(|row| (row.identity, row.password_hash)))
        })
    }

    /// Records a successful login.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn touch_login(&self, identity: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE identities SET last_login_at = ");
            query
                .push(dialect.unix_seconds())
                .push(" WHERE id = ")
                .push_bind(identity);
            query.build().execute(&mut *conn).await?;
        });
        Ok(())
    }

    /// Changes an identity and atomically ends its other sessions when its
    /// password changes or the identity is disabled.
    ///
    /// # Errors
    /// Fails if the identity does not exist, an affected account would lose
    /// its last enabled owner, or the transaction cannot commit.
    pub async fn update_identity(
        &self,
        id: i64,
        display_name: Option<Option<&str>>,
        enabled: Option<bool>,
        password_hash: Option<&str>,
        keep: Option<&str>,
    ) -> Result<Vec<String>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut person = QueryBuilder::<Db>::new("SELECT id FROM identities WHERE id = ");
            person.push_bind(id).push(dialect.for_update());
            if person
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
            {
                return Err(StoreError::NotFound(format!("identity {id}")));
            }
            let mut memberships =
                QueryBuilder::<Db>::new("SELECT account_id FROM members WHERE identity_id = ");
            memberships.push_bind(id).push(" ORDER BY account_id");
            let accounts = memberships
                .build_query_scalar::<i64>()
                .fetch_all(&mut *tx)
                .await?;
            // Serialize owner checks across changes to different identities.
            // Shared accounts are always locked in ascending id order.
            for account in &accounts {
                let mut lock = QueryBuilder::<Db>::new("SELECT id FROM users WHERE id = ");
                lock.push_bind(account).push(dialect.for_update());
                lock.build_query_scalar::<i64>().fetch_one(&mut *tx).await?;
            }
            if display_name.is_some() || enabled.is_some() || password_hash.is_some() {
                let mut update = QueryBuilder::<Db>::new("UPDATE identities SET ");
                let mut fields = update.separated(", ");
                if let Some(name) = display_name {
                    fields
                        .push("display_name = ")
                        .push_bind_unseparated(name.map(str::trim).filter(|n| !n.is_empty()));
                }
                if let Some(enabled) = enabled {
                    fields.push("enabled = ").push_bind_unseparated(enabled);
                }
                if let Some(hash) = password_hash {
                    fields.push("password_hash = ").push_bind_unseparated(hash);
                }
                update.push(" WHERE id = ").push_bind(id);
                update.build().execute(&mut *tx).await?;
            }
            for account in accounts {
                assert_owner!(Db, tx, account);
            }
            let ended = if password_hash.is_some() || enabled == Some(false) {
                let subject = crate::identity_subject(id);
                revoke_subject_in!(Db, tx, dialect, &subject, keep)
            } else {
                Vec::new()
            };
            tx.commit().await?;
            Ok(ended)
        })
    }

    /// Whether the identity holds a platform membership.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn is_platform_identity(&self, identity: i64) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT EXISTS (SELECT 1 FROM members m JOIN users u ON u.id = m.account_id
                 WHERE u.platform AND m.identity_id = ",
            );
            query.push_bind(identity).push(")");
            Ok(query.build_query_scalar().fetch_one(&mut *conn).await?)
        })
    }
}

// Keep the existing membership API while identity queries move behind the
// separately selectable repository.
impl Members {
    /// Creates an identity with an already hashed password.
    ///
    /// # Errors
    /// Fails on an invalid or taken username, or a database error.
    pub async fn create_identity(
        &self,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<i64, StoreError> {
        self.identities
            .create_identity(username, display_name, password_hash)
            .await
    }

    /// The identity with `id`.
    ///
    /// # Errors
    /// Fails if the identity is missing or the query fails.
    pub async fn identity(&self, id: i64) -> Result<IdentityRecord, StoreError> {
        self.identities.identity(id).await
    }

    /// Enabled identities with no membership.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn unattached_identities(&self) -> Result<Vec<IdentityRecord>, StoreError> {
        self.identities.unattached_identities().await
    }

    /// Finds an identity by username.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn identity_by_name(
        &self,
        username: &str,
    ) -> Result<Option<IdentityRecord>, StoreError> {
        self.identities.identity_by_name(username).await
    }

    /// Whether `username` is valid and available.
    ///
    /// # Errors
    /// Fails for malformed usernames or a database error.
    pub async fn username_free(&self, username: &str) -> Result<bool, StoreError> {
        self.identities.username_free(username).await
    }

    /// Suggests an available username.
    ///
    /// # Errors
    /// Fails if no name can be generated or the database cannot check it.
    pub async fn suggest_username(&self) -> Result<String, StoreError> {
        self.identities.suggest_username().await
    }

    /// The identity and its password hash.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn for_login(
        &self,
        username: &str,
    ) -> Result<Option<(IdentityRecord, String)>, StoreError> {
        self.identities.for_login(username).await
    }

    /// Records a successful login.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn touch_login(&self, identity: i64) -> Result<(), StoreError> {
        self.identities.touch_login(identity).await
    }

    /// Updates an identity and revokes sessions as required.
    ///
    /// # Errors
    /// Fails if the identity is missing, an owner would be lost, or the database fails.
    pub async fn update_identity(
        &self,
        id: i64,
        display_name: Option<Option<&str>>,
        enabled: Option<bool>,
        password_hash: Option<&str>,
        keep: Option<&str>,
    ) -> Result<Vec<String>, StoreError> {
        self.identities
            .update_identity(id, display_name, enabled, password_hash, keep)
            .await
    }

    /// Whether the identity holds a platform membership.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn is_platform_identity(&self, identity: i64) -> Result<bool, StoreError> {
        self.identities.is_platform_identity(identity).await
    }
}

fn username_order(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Sqlite => "username COLLATE NOCASE",
        Dialect::Postgres => r#"lower(username COLLATE "C")"#,
        Dialect::Mysql => "lower(username)",
    }
}

fn by_username<Db: Database>(dialect: Dialect, username: &str) -> QueryBuilder<Db>
where
    for<'a> &'a str: Encode<'a, Db> + Type<Db>,
{
    let mut query = QueryBuilder::<Db>::new("SELECT * FROM identities WHERE ");
    match dialect {
        Dialect::Sqlite => {
            query
                .push("username = ")
                .push_bind(username.trim())
                .push(" COLLATE NOCASE");
        }
        Dialect::Postgres => {
            query
                .push(r#"lower(username COLLATE "C") = lower("#)
                .push_bind(username.trim())
                .push(r#" COLLATE "C")"#);
        }
        Dialect::Mysql => {
            query
                .push("lower(username) = lower(")
                .push_bind(username.trim())
                .push(") COLLATE utf8mb4_0900_bin");
        }
    }
    query
}

pub(crate) fn identity_insert_error(error: sqlx::Error, username: &str) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("username `{username}` is taken"))
        }
        _ => error.into(),
    }
}

pub(crate) fn valid_username(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    let ok_len = (2..=64).contains(&name.chars().count());
    let ok_chars = name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
    if !ok_len || !ok_chars {
        return Err(StoreError::Invalid(
            "username must be 2 to 64 letters, digits, `.`, `_`, `-` or `@`".into(),
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::members::suggest_password;
    use crate::{SecretKey, Store};

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn suggested_logins_are_free_and_well_formed() {
        let s = store().await;
        let m = s.members();
        let name = m.suggest_username().await.unwrap();
        assert!(name.starts_with('u') && name.len() == 7, "{name}");
        assert!(m.username_free(&name).await.unwrap());
        m.create_identity(&name, None, "h").await.unwrap();
        assert!(
            !m.username_free(&name.to_uppercase()).await.unwrap(),
            "any case"
        );
        assert!(m.username_free("a").await.is_err(), "malformed");
        let pw = suggest_password().unwrap();
        assert_eq!(pw.len(), 16);
        assert!(!pw.contains(['0', 'O', '1', 'l', 'I']), "{pw}");
        assert_ne!(pw, suggest_password().unwrap());
    }
}
