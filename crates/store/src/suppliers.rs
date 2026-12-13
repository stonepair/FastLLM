//! Upstream suppliers (SQLite migration 0053): other sites this
//! one syncs upstreams from. A supplier is
//! the other site's address and the distribution key it gave this one,
//! sealed like an upstream key.
//!
//! A synced upstream keeps the uid it has at the supplier and remembers
//! the supplier, so syncing it again updates it in place.

use sqlx::{Connection, FromRow, QueryBuilder};

use crate::crypto::{SecretKey, hint};
use crate::error::StoreError;
use crate::repository::{RepositoryPool, with_db, write_tx};

mod import;

pub(crate) use import::{ImportConnection, lock_supplier};
pub use import::{Imported, SHARED_SETTINGS};

/// Associated data for a supplier's sealed key, apart from upstream ids.
const SEAL_PURPOSE: &[u8] = b"supplier-key";

/// A supplier, as listed. Never includes its key.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SupplierRecord {
    pub id: i64,
    /// Short public id, `sup_` and ten hex digits.
    pub sid: String,
    pub name: String,
    /// The other site's address, e.g. `https://b.example.com`.
    pub base_url: String,
    /// The key's start and end.
    pub hint: String,
    pub enabled: bool,
    pub created_at: i64,
    /// Unix seconds of the last sync from it.
    pub last_synced_at: Option<i64>,
    /// What went wrong the last time it was read; cleared once it works.
    pub last_error: Option<String>,
    /// How many local upstreams came from it.
    pub upstreams: i64,
}

/// What to change on a supplier; `None` leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct SupplierUpdate {
    pub name: Option<String>,
    pub base_url: Option<String>,
    /// A new distribution key.
    pub key: Option<String>,
    pub enabled: Option<bool>,
}

/// Supplier storage shared by all database backends.
#[derive(Debug, Clone)]
pub struct Suppliers {
    pool: RepositoryPool,
    key: SecretKey,
}

/// The columns of [`SupplierRecord`], over `suppliers s`.
macro_rules! supplier_columns {
    () => {
        "s.*, (SELECT count(*) FROM upstreams u WHERE u.origin_supplier_id = s.id) AS upstreams"
    };
}

/// A supplier's address, checked: http(s), a host, no credentials,
/// query or fragment. Plain http only for this machine, so the key does
/// not cross a network in the clear.
fn check_base_url(raw: &str) -> Result<String, StoreError> {
    let url = raw.trim().trim_end_matches('/');
    let bad = || StoreError::Invalid(format!("`{}` is not a valid address", raw.trim()));
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || url.contains('?')
        || url.contains('#')
        || url.chars().any(char::is_whitespace)
    {
        return Err(bad());
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    match scheme {
        "https" => {}
        "http" if local => {}
        _ => {
            return Err(StoreError::Invalid(
                "a supplier's address must be https (http only for this machine)".into(),
            ));
        }
    }
    Ok(url.to_owned())
}

fn check_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(StoreError::Invalid(
            "supplier name must be 1 to 64 characters".into(),
        ));
    }
    Ok(name)
}

fn check_key(key: &str) -> Result<&str, StoreError> {
    let key = key.trim();
    if !crate::is_sync_key(key) {
        return Err(StoreError::Invalid(format!(
            "a distribution key starts with {}",
            crate::SYNC_PREFIX
        )));
    }
    Ok(key)
}

fn taken(e: sqlx::Error, name: &str) -> StoreError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            StoreError::Invalid(format!("supplier `{name}` already exists"))
        }
        _ => e.into(),
    }
}

fn missing_supplier(id: i64) -> StoreError {
    StoreError::NotFound(format!("supplier {id}"))
}

macro_rules! supplier_row {
    ($db:ty, $conn:expr, $id:expr) => {{
        let id = $id;
        let mut query = QueryBuilder::<$db>::new(concat!(
            "SELECT ",
            supplier_columns!(),
            " FROM suppliers s WHERE s.id = ",
        ));
        query.push_bind(id);
        query
            .build_query_as::<SupplierRecord>()
            .fetch_optional($conn)
            .await?
            .ok_or_else(|| missing_supplier(id))?
    }};
}

impl Suppliers {
    pub(crate) fn new(pool: RepositoryPool, key: &SecretKey) -> Self {
        Self {
            pool,
            key: key.derived(SEAL_PURPOSE),
        }
    }

    /// Every supplier, by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self) -> Result<Vec<SupplierRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(sqlx::query_as::<Db, _>(concat!(
                "SELECT ",
                supplier_columns!(),
                " FROM suppliers s ORDER BY lower(s.name), s.id"
            ))
            .fetch_all(&mut *conn)
            .await?)
        })
    }

    /// Reads the supplier's public configuration.
    ///
    /// # Errors
    /// Fails if the supplier is missing or cannot be read.
    pub async fn get(&self, id: i64) -> Result<SupplierRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(supplier_row!(Db, &mut *conn, id))
        })
    }

    /// Reads and decrypts a supplier's distribution key.
    ///
    /// # Errors
    /// Fails if the supplier is missing or if the key cannot be decrypted.
    pub async fn key_of(&self, id: i64) -> Result<String, StoreError> {
        let sealed = with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT secret FROM suppliers WHERE id = ");
            query.push_bind(id);
            query
                .build_query_scalar::<Vec<u8>>()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| missing_supplier(id))?
        });
        self.key
            .open(&sealed, id)
            .map_err(|source| StoreError::Secret {
                upstream: format!("supplier {id}"),
                source,
            })
    }

    /// Adds a supplier, encrypting its key before committing its configuration.
    ///
    /// # Errors
    /// Fails on a bad or taken name, invalid address or key, or a database failure.
    pub async fn create(
        &self,
        name: &str,
        base_url: &str,
        key: &str,
    ) -> Result<SupplierRecord, StoreError> {
        let name = check_name(name)?;
        let base_url = check_base_url(base_url)?;
        let key = check_key(key)?;
        let hint = hint(key);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut insert =
                QueryBuilder::<Db>::new("INSERT INTO suppliers (name, base_url, secret, hint) ");
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind(name)
                    .push_bind(&base_url)
                    .push_bind(&[] as &[u8])
                    .push_bind(&hint);
            });
            insert
                .build()
                .execute(&mut *tx)
                .await
                .map_err(|error| taken(error, name))?;
            let mut find = QueryBuilder::<Db>::new("SELECT id FROM suppliers WHERE name = ");
            find.push_bind(name);
            let id: i64 = find.build_query_scalar().fetch_one(&mut *tx).await?;
            let mut update = QueryBuilder::<Db>::new("UPDATE suppliers SET secret = ");
            update
                .push_bind(self.seal(key, id)?)
                .push(" WHERE id = ")
                .push_bind(id);
            update.build().execute(&mut *tx).await?;
            let result = supplier_row!(Db, &mut *tx, id);
            tx.commit().await?;
            Ok(result)
        })
    }

    fn seal(&self, key: &str, id: i64) -> Result<Vec<u8>, StoreError> {
        self.key.seal(key, id).map_err(|source| StoreError::Secret {
            upstream: format!("supplier {id}"),
            source,
        })
    }

    /// Updates a supplier's configuration and optionally rotates its distribution key.
    ///
    /// # Errors
    /// Fails on a missing supplier, a bad or taken name, or an invalid address or key.
    pub async fn update(
        &self,
        id: i64,
        update: &SupplierUpdate,
    ) -> Result<SupplierRecord, StoreError> {
        let name = update.name.as_deref().map(check_name).transpose()?;
        let url = update.base_url.as_deref().map(check_base_url).transpose()?;
        let key = update.key.as_deref().map(check_key).transpose()?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut lock = QueryBuilder::<Db>::new("SELECT id FROM suppliers WHERE id = ");
            lock.push_bind(id).push(dialect.for_update());
            lock.build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| missing_supplier(id))?;
            if name.is_some() || url.is_some() || key.is_some() || update.enabled.is_some() {
                let mut query = QueryBuilder::<Db>::new("UPDATE suppliers SET ");
                let mut fields = query.separated(", ");
                if let Some(name) = name {
                    fields.push("name = ").push_bind_unseparated(name);
                }
                if let Some(url) = url {
                    fields.push("base_url = ").push_bind_unseparated(url);
                }
                if let Some(key) = key {
                    fields
                        .push("secret = ")
                        .push_bind_unseparated(self.seal(key, id)?);
                    fields.push("hint = ").push_bind_unseparated(hint(key));
                    fields.push("last_error = NULL");
                }
                if let Some(enabled) = update.enabled {
                    fields.push("enabled = ").push_bind_unseparated(enabled);
                }
                query.push(" WHERE id = ").push_bind(id);
                query
                    .build()
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| taken(error, name.unwrap_or_default()))?;
            }
            let result = supplier_row!(Db, &mut *tx, id);
            tx.commit().await?;
            Ok(result)
        })
    }

    /// Deletes a supplier. Its upstreams remain as local ones.
    ///
    /// # Errors
    /// Fails when the supplier is missing or the database rejects the deletion.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM suppliers WHERE id = ");
            query.push_bind(id);
            if query.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(missing_supplier(id));
            }
            Ok(())
        })
    }

    /// Records the result of the latest read from a supplier.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn note_read(&self, id: i64, error: Option<&str>) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE suppliers SET last_error = ");
            query.push_bind(error);
            if error.is_none() {
                query
                    .push(", last_synced_at = ")
                    .push(dialect.unix_seconds());
            }
            query.push(" WHERE id = ").push_bind(id);
            query.build().execute(&mut *conn).await?;
            Ok(())
        })
    }

    /// UIDs that already belong to a local upstream or to another supplier.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn elsewhere(&self, id: i64, uids: &[String]) -> Result<Vec<String>, StoreError> {
        let uids: Vec<_> = uids.iter().map(|uid| uid.to_ascii_lowercase()).collect();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT uid FROM upstreams WHERE uid IN (");
            dialect.push_json_list(&mut query, serde_json::json!(uids).to_string(), false);
            query
                .push(") AND NOT (origin_supplier_id")
                .push(dialect.nullable_eq())
                .push_bind(id)
                .push(")");
            Ok(query.build_query_scalar().fetch_all(&mut *conn).await?)
        })
    }

    /// The local names of upstreams with these UIDs.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn local_names(&self, uids: &[String]) -> Result<Vec<(String, String)>, StoreError> {
        let uids: Vec<_> = uids.iter().map(|uid| uid.to_ascii_lowercase()).collect();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT uid, name FROM upstreams WHERE uid IN (");
            dialect.push_json_list(&mut query, serde_json::json!(uids).to_string(), false);
            query.push(") ORDER BY uid");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// The ID and supplier of a local upstream, looked up by UID.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn local_of(&self, uid: &str) -> Result<Option<(i64, Option<i64>)>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, origin_supplier_id FROM upstreams WHERE uid = ",
            );
            query.push_bind(uid.to_ascii_lowercase());
            Ok(query.build_query_as().fetch_optional(&mut *conn).await?)
        })
    }

    /// The IDs and UIDs of upstreams that came from the supplier.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn synced(&self, id: i64) -> Result<Vec<(i64, String)>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, uid FROM upstreams WHERE origin_supplier_id = ",
            );
            query.push_bind(id);
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }
}

impl crate::Store {
    /// Supplier storage.
    #[must_use]
    pub fn suppliers(&self) -> Suppliers {
        Suppliers::new(self.repository_pool(), &self.key)
    }
}
