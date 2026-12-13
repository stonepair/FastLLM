//! Personal access tokens for the admin API
//! (SQLite migration 0021).
//!
//! A token belongs to a member and acts as them, within its scopes. Only
//! its SHA-256 is stored; it is shown once, when created. Unlike relay
//! tokens, which the relay checks against an in-memory snapshot, these
//! are looked up per request: admin requests are few, and a deleted
//! token must stop working at once.

use sqlx::{Connection, FromRow, QueryBuilder};

use crate::error::StoreError;
use crate::query::Dialect;
use crate::repository::{RepositoryPool, database_seconds, with_db, write_tx};
use crate::secret::{generate_with, hash, hint_with};

/// Every personal access token starts with this.
pub const PAT_PREFIX: &str = "fl-pat-";

/// A personal access token, as listed. Never includes the secret.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct AccessTokenRecord {
    pub id: i64,
    pub member_id: i64,
    pub name: String,
    pub hint: String,
    /// As stored, e.g. `api_keys:write,logs:read`.
    pub scopes: String,
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

/// A token just created: its record and the secret, shown once.
#[derive(Clone)]
pub struct CreatedAccessToken {
    pub record: AccessTokenRecord,
    pub token: String,
}

impl std::fmt::Debug for CreatedAccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedAccessToken")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

/// Personal access token storage, on the [`Store`](crate::Store) database.
#[derive(Debug, Clone)]
pub struct AccessTokens {
    pool: RepositoryPool,
}

/// Whether `token` looks like a personal access token.
#[must_use]
pub fn is_access_token(token: &str) -> bool {
    token.starts_with(PAT_PREFIX)
}

impl AccessTokens {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates a token for `member` with `scopes` (already checked).
    ///
    /// # Errors
    /// Fails on an empty or overlong name, an expiry in the past, an
    /// unknown member, or when the RNG is unavailable.
    pub async fn create(
        &self,
        member: i64,
        name: &str,
        scopes: &str,
        expires_at: Option<i64>,
    ) -> Result<CreatedAccessToken, StoreError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(StoreError::Invalid(
                "token name must be 1 to 100 characters".into(),
            ));
        }
        let token = generate_with(PAT_PREFIX)?;
        let digest = hash(&token);
        let record = with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let now = database_seconds!(Db, &mut *tx, dialect);
            if expires_at.is_some_and(|expires| expires <= now) {
                return Err(invalid_owner_or_expiry());
            }
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO access_tokens
                 (member_id, name, token_hash, hint, scopes, expires_at, created_at)
                 SELECT ",
            );
            let mut values = insert.separated(", ");
            values
                .push_bind(member)
                .push_bind(name)
                .push_bind(digest.as_slice())
                .push_bind(hint_with(PAT_PREFIX, &token))
                .push_bind(scopes)
                .push_bind(expires_at)
                .push_bind(now);
            insert
                .push(" WHERE EXISTS (SELECT 1 FROM members WHERE id = ")
                .push_bind(member)
                .push(")");
            if insert.build().execute(&mut *tx).await?.rows_affected() == 0 {
                return Err(invalid_owner_or_expiry());
            }
            let mut read =
                QueryBuilder::<Db>::new("SELECT * FROM access_tokens WHERE token_hash = ");
            read.push_bind(digest.as_slice());
            let record = read.build_query_as().fetch_one(&mut *tx).await?;
            tx.commit().await?;
            record
        });
        Ok(CreatedAccessToken { record, token })
    }

    /// For tests: stores `token`, chosen by the caller, as `member`'s
    /// token with `scopes`, so a test can name it in a constant. Real
    /// tokens come from [`create`](Self::create).
    ///
    /// # Errors
    /// Fails when `token` lacks [`PAT_PREFIX`], the member is unknown, or
    /// on a database error.
    #[doc(hidden)]
    pub async fn insert_for_test(
        &self,
        member: i64,
        token: &str,
        scopes: &str,
    ) -> Result<(), StoreError> {
        if !is_access_token(token) {
            return Err(StoreError::Invalid(format!(
                "an access token starts with {PAT_PREFIX}"
            )));
        }
        let digest = hash(token);
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "INSERT INTO access_tokens (member_id, name, token_hash, hint, scopes) ",
            );
            query.push_values(std::iter::once(member), |mut values, member| {
                values
                    .push_bind(member)
                    .push_bind("test")
                    .push_bind(digest.as_slice())
                    .push_bind(hint_with(PAT_PREFIX, token))
                    .push_bind(scopes);
            });
            query.build().execute(&mut *conn).await?;
        });
        Ok(())
    }

    /// `member`'s tokens, newest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, member: i64) -> Result<Vec<AccessTokenRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT * FROM access_tokens WHERE member_id = ");
            query.push_bind(member).push(" ORDER BY id DESC");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Deletes `member`'s token `id`.
    ///
    /// # Errors
    /// Fails when the member has no such token.
    pub async fn delete(&self, member: i64, id: i64) -> Result<(), StoreError> {
        let deleted = with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM access_tokens WHERE id = ");
            query
                .push_bind(id)
                .push(" AND member_id = ")
                .push_bind(member);
            query.build().execute(&mut *conn).await?.rows_affected()
        });
        if deleted == 0 {
            return Err(StoreError::NotFound(format!("access token {id}")));
        }
        Ok(())
    }

    /// The unexpired token presented as `token`, and marks it used. `None`
    /// for anything else, including an expired token.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn authenticate(&self, token: &str) -> Result<Option<AccessTokenRecord>, StoreError> {
        if !is_access_token(token) {
            return Ok(None);
        }
        let digest = hash(token);
        with_db!(&self.pool, |Db, conn, dialect| {
            if !matches!(dialect, Dialect::Mysql) {
                let now = dialect.unix_seconds();
                let mut update =
                    QueryBuilder::<Db>::new("UPDATE access_tokens SET last_used_at = ");
                update
                    .push(now)
                    .push(" WHERE token_hash = ")
                    .push_bind(digest.as_slice())
                    .push(" AND (expires_at IS NULL OR expires_at > ")
                    .push(now)
                    .push(") RETURNING *");
                return Ok(update.build_query_as().fetch_optional(&mut *conn).await?);
            }
            let mut tx = write_tx!(conn, dialect);
            let mut query =
                QueryBuilder::<Db>::new("SELECT * FROM access_tokens WHERE token_hash = ");
            query
                .push_bind(digest.as_slice())
                .push(dialect.for_update());
            let Some(mut record) = query
                .build_query_as::<AccessTokenRecord>()
                .fetch_optional(&mut *tx)
                .await?
            else {
                return Ok(None);
            };
            let now = database_seconds!(Db, &mut *tx, dialect);
            if record.expires_at.is_some_and(|expiry| expiry <= now) {
                return Ok(None);
            }
            let mut update = QueryBuilder::<Db>::new("UPDATE access_tokens SET last_used_at = ");
            update
                .push_bind(now)
                .push(" WHERE id = ")
                .push_bind(record.id);
            update.build().execute(&mut *tx).await?;
            tx.commit().await?;
            record.last_used_at = Some(now);
            Ok(Some(record))
        })
    }
}

fn invalid_owner_or_expiry() -> StoreError {
    StoreError::Invalid("unknown member, or an expiry in the past".into())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{MemberRole, SecretKey, Store};

    #[tokio::test]
    async fn tokens_belong_to_a_member_and_are_shown_once() {
        let s = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let p = s.members().platform_account().await.unwrap();
        let ann = s
            .members()
            .create(p, "ann", None, "h", MemberRole::Owner)
            .await
            .unwrap();
        let t = s.access_tokens();
        let made = t
            .create(ann, "deploy", "api_keys:write", None)
            .await
            .unwrap();
        assert!(made.token.starts_with(PAT_PREFIX));
        assert!(!format!("{made:?}").contains(&made.token), "never logged");
        let found = t.authenticate(&made.token).await.unwrap().unwrap();
        assert_eq!(
            (found.member_id, found.scopes.as_str()),
            (ann, "api_keys:write")
        );
        assert!(found.last_used_at.is_some());
        // Relay tokens and guesses are not access tokens.
        assert!(t.authenticate("sk-fastllm-x").await.unwrap().is_none());
        assert!(t.authenticate("fl-pat-guess").await.unwrap().is_none());
        // Another member cannot delete it; its owner can.
        assert!(t.delete(ann + 1, made.record.id).await.is_err());
        t.delete(ann, made.record.id).await.unwrap();
        assert!(t.authenticate(&made.token).await.unwrap().is_none());
        // Past expiries are refused.
        assert!(t.create(ann, "old", "logs:read", Some(1)).await.is_err());
    }
}
