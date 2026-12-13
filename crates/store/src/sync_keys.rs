//! Distribution keys (SQLite migration 0052): what another site
//! uses to read the upstreams in the groups a key is given.
//!
//! Only the key's SHA-256 is stored; it is shown once, when created. A
//! key is looked up per request, like a personal access token: reads are
//! few, and a deleted key must stop working at once.

use std::collections::HashMap;

use sqlx::{Connection, FromRow, QueryBuilder};

use crate::error::StoreError;
use crate::groups::lock_groups;
use crate::repository::{RepositoryPool, database_seconds, read_tx, with_db, write_tx};
use crate::secret::{generate_with, hash, hint_with};

/// Every distribution key starts with this.
pub const SYNC_PREFIX: &str = "fl-sync-";

/// A distribution key, as listed. Never includes the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncKeyRecord {
    pub id: i64,
    /// Short public id, `syn_` and ten hex digits.
    pub sid: String,
    pub name: String,
    pub hint: String,
    pub enabled: bool,
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    /// The groups whose upstreams it may read, by id ascending.
    pub groups: Vec<i64>,
}

/// A key just created: its record and the secret, shown once.
#[derive(Clone)]
pub struct CreatedSyncKey {
    pub record: SyncKeyRecord,
    pub key: String,
}

impl std::fmt::Debug for CreatedSyncKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedSyncKey")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

/// What to change on a key; `None` leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct SyncKeyUpdate {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    /// `Some(None)` clears the expiry.
    pub expires_at: Option<Option<i64>>,
    /// Replaces the groups.
    pub groups: Option<Vec<i64>>,
}

/// Whether `key` looks like a distribution key.
#[must_use]
pub fn is_sync_key(key: &str) -> bool {
    key.starts_with(SYNC_PREFIX)
}

/// Distribution keys shared by the database backends.
#[derive(Debug, Clone)]
pub struct SyncKeys {
    pool: RepositoryPool,
}

#[derive(FromRow)]
struct SyncKeyRow {
    id: i64,
    sid: String,
    name: String,
    hint: String,
    enabled: bool,
    expires_at: Option<i64>,
    created_at: i64,
    last_used_at: Option<i64>,
}

impl SyncKeyRow {
    fn record(self, groups: Vec<i64>) -> SyncKeyRecord {
        SyncKeyRecord {
            id: self.id,
            sid: self.sid,
            name: self.name,
            hint: self.hint,
            enabled: self.enabled,
            expires_at: self.expires_at,
            created_at: self.created_at,
            last_used_at: self.last_used_at,
            groups,
        }
    }
}

fn check_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(StoreError::Invalid(
            "key name must be 1 to 100 characters".into(),
        ));
    }
    Ok(name)
}

fn missing_key(id: i64) -> StoreError {
    StoreError::NotFound(format!("distribution key {id}"))
}

fn check_expiry(expiry: Option<i64>, now: i64) -> Result<(), StoreError> {
    if expiry.is_some_and(|expiry| expiry <= now) {
        return Err(StoreError::Invalid("the expiry is in the past".into()));
    }
    Ok(())
}

macro_rules! read_key_groups {
    ($db:ty, $tx:ident, $id:expr) => {{
        let mut query =
            QueryBuilder::<$db>::new("SELECT group_id FROM sync_key_groups WHERE sync_key_id = ");
        query.push_bind($id).push(" ORDER BY group_id");
        query.build_query_scalar().fetch_all(&mut *$tx).await?
    }};
}

macro_rules! read_key {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident, $lock:expr) => {{
        let mut query = QueryBuilder::<$db>::new("SELECT * FROM sync_keys WHERE id = ");
        query.push_bind($id);
        if $lock {
            query.push($dialect.for_update());
        }
        query
            .build_query_as::<SyncKeyRow>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_key($id))?
    }};
}

// The caller locks the target groups before inserting or locking the key.
macro_rules! replace_key_groups {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident, $groups:expr) => {{
        let mut delete =
            QueryBuilder::<$db>::new("DELETE FROM sync_key_groups WHERE sync_key_id = ");
        delete.push_bind($id).build().execute(&mut *$tx).await?;
        for group in $groups {
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO sync_key_groups (sync_key_id, group_id) SELECT ",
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
    }};
}

impl SyncKeys {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates a key that may read the given groups' upstreams.
    ///
    /// # Errors
    /// Fails when the name, expiry or a group is invalid, or when a secret cannot be generated.
    pub async fn create(
        &self,
        name: &str,
        groups: &[i64],
        expires_at: Option<i64>,
    ) -> Result<CreatedSyncKey, StoreError> {
        let name = check_name(name)?;
        let key = generate_with(SYNC_PREFIX)?;
        let digest = hash(&key);
        let hint = hint_with(SYNC_PREFIX, &key);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let groups = lock_groups!(Db, tx, dialect, groups.to_vec());
            check_expiry(expires_at, database_seconds!(Db, &mut *tx, dialect))?;
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO sync_keys (name, token_hash, hint, expires_at) ",
            );
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind(name)
                    .push_bind(digest.as_slice())
                    .push_bind(&hint)
                    .push_bind(expires_at);
            });
            insert.build().execute(&mut *tx).await?;
            let mut query = QueryBuilder::<Db>::new("SELECT * FROM sync_keys WHERE token_hash = ");
            query.push_bind(digest.as_slice());
            let row: SyncKeyRow = query.build_query_as().fetch_one(&mut *tx).await?;
            let id = row.id;
            replace_key_groups!(Db, tx, dialect, id, &groups);
            tx.commit().await?;
            Ok(CreatedSyncKey {
                record: row.record(groups),
                key,
            })
        })
    }

    /// Every key, newest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self) -> Result<Vec<SyncKeyRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let rows: Vec<SyncKeyRow> =
                sqlx::query_as::<Db, _>("SELECT * FROM sync_keys ORDER BY id DESC")
                    .fetch_all(&mut *tx)
                    .await?;
            let bindings: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT sync_key_id, group_id FROM sync_key_groups ORDER BY sync_key_id, group_id",
            )
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
            for (key, group) in bindings {
                groups.entry(key).or_default().push(group);
            }
            Ok(rows
                .into_iter()
                .map(|row| {
                    let groups = groups.remove(&row.id).unwrap_or_default();
                    row.record(groups)
                })
                .collect())
        })
    }

    /// Returns the key and its group scope.
    ///
    /// # Errors
    /// Fails when the key is missing or cannot be read.
    pub async fn get(&self, id: i64) -> Result<SyncKeyRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let row = read_key!(Db, tx, dialect, id, false);
            let groups = read_key_groups!(Db, tx, id);
            tx.commit().await?;
            Ok(row.record(groups))
        })
    }

    /// Changes a key's metadata and its scope atomically.
    ///
    /// # Errors
    /// Fails on an unknown key or group, an invalid name or an expiry in the past.
    pub async fn update(
        &self,
        id: i64,
        update: &SyncKeyUpdate,
    ) -> Result<SyncKeyRecord, StoreError> {
        let name = update.name.as_deref().map(check_name).transpose()?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let groups = if let Some(groups) = &update.groups {
                Some(lock_groups!(Db, tx, dialect, groups.clone()))
            } else {
                None
            };
            let mut row = read_key!(Db, tx, dialect, id, true);
            if let Some(expiry) = update.expires_at {
                check_expiry(expiry, database_seconds!(Db, &mut *tx, dialect))?;
                row.expires_at = expiry;
            }
            if let Some(name) = name {
                row.name = name.to_owned();
            }
            if let Some(enabled) = update.enabled {
                row.enabled = enabled;
            }
            if name.is_some() || update.enabled.is_some() || update.expires_at.is_some() {
                let mut query = QueryBuilder::<Db>::new("UPDATE sync_keys SET name = ");
                query
                    .push_bind(&row.name)
                    .push(", enabled = ")
                    .push_bind(row.enabled)
                    .push(", expires_at = ")
                    .push_bind(row.expires_at)
                    .push(" WHERE id = ")
                    .push_bind(id);
                query.build().execute(&mut *tx).await?;
            }
            let groups = if let Some(groups) = groups {
                replace_key_groups!(Db, tx, dialect, id, &groups);
                groups
            } else {
                read_key_groups!(Db, tx, id)
            };
            tx.commit().await?;
            Ok(row.record(groups))
        })
    }

    /// Deletes a key and revokes its access.
    ///
    /// # Errors
    /// Fails when the key is missing or deletion fails.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM sync_keys WHERE id = ");
            query.push_bind(id);
            if query.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(missing_key(id));
            }
            Ok(())
        })
    }

    /// Returns an enabled, unexpired key's scope and records its use.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn authenticate(&self, key: &str) -> Result<Option<SyncKeyRecord>, StoreError> {
        if !is_sync_key(key) {
            return Ok(None);
        }
        let digest = hash(key);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query = QueryBuilder::<Db>::new("SELECT * FROM sync_keys WHERE token_hash = ");
            query
                .push_bind(digest.as_slice())
                .push(dialect.for_update());
            let Some(mut row) = query
                .build_query_as::<SyncKeyRow>()
                .fetch_optional(&mut *tx)
                .await?
            else {
                return Ok(None);
            };
            let now = database_seconds!(Db, &mut *tx, dialect);
            if !row.enabled || row.expires_at.is_some_and(|expiry| expiry <= now) {
                return Ok(None);
            }
            let mut update = QueryBuilder::<Db>::new("UPDATE sync_keys SET last_used_at = ");
            update.push_bind(now).push(" WHERE id = ").push_bind(row.id);
            update.build().execute(&mut *tx).await?;
            row.last_used_at = Some(now);
            let groups = read_key_groups!(Db, tx, row.id);
            tx.commit().await?;
            Ok(Some(row.record(groups)))
        })
    }
}
