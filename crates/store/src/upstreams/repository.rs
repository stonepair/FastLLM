//! Upstream administration on the shared, typed database pools.

use sqlx::{Connection, QueryBuilder};

use super::{
    NewUpstream, UpstreamRecord, UpstreamRef, assemble_upstreams, name_taken, numbered, validate,
    validate_config,
};
use crate::crypto::hint;
use crate::query::Dialect;
use crate::repository::{RepositoryPool, read_tx, with_db, write_tx};
use crate::suppliers::lock_supplier;
use crate::{NetworkStore, SecretKey, Store, StoreError};

/// Upstream configuration and credentials on SQLite, PostgreSQL and MySQL.
#[derive(Debug, Clone)]
pub struct Upstreams {
    pool: RepositoryPool,
    key: SecretKey,
}

macro_rules! upstream_ref {
    ($query:ident, $reference:expr) => {{
        match $reference {
            UpstreamRef::Id(id) => $query.push("id = ").push_bind(id),
            UpstreamRef::Uid(uid) => $query.push("uid = ").push_bind(uid),
            UpstreamRef::Name(name) => $query.push("name = ").push_bind(name),
        };
    }};
}

macro_rules! insert_upstream {
    ($db:ty, $tx:ident, $dialect:ident, $ch:ident, $upsert:expr) => {{
        let name = $ch.name.trim();
        let uid = uuid::Uuid::now_v7().to_string();
        let mut insert = QueryBuilder::<$db>::new(
            "INSERT INTO upstreams (uid, name, protocol, provider, base_url, proxy, enabled, settings, remark) ",
        );
        insert.push_values(std::iter::once(()), |mut row, ()| {
            row.push_bind(uid.clone())
                .push_bind(name)
                .push_bind($ch.protocol.as_str())
                .push_bind($ch.provider.as_str())
                .push_bind(&$ch.base_url)
                .push_bind(&$ch.proxy)
                .push_bind($ch.enabled)
                .push_bind(serde_json::Value::Object($ch.settings.clone()).to_string())
                .push_bind(&$ch.remark);
        });
        if matches!($dialect, Dialect::Mysql) {
            if $upsert {
                insert.push(" ON DUPLICATE KEY UPDATE id = upstreams.id");
            }
            insert.build().execute(&mut *$tx).await.map_err(|error| name_taken(error, name))?;
            let mut lookup = QueryBuilder::<$db>::new("SELECT id, uid FROM upstreams WHERE name = ");
            lookup.push_bind(name).push($dialect.for_update());
            let (id, stored_uid): (i64, String) = lookup.build_query_as().fetch_one(&mut *$tx).await?;
            if $upsert && stored_uid != uid {
                update_upstream!($db, $tx, $dialect, id, $ch, name);
            }
            id
        } else {
            if $upsert {
                insert.push(
                    " ON CONFLICT (name) DO UPDATE SET protocol = excluded.protocol,
                      provider = excluded.provider, base_url = excluded.base_url,
                      proxy = excluded.proxy, enabled = excluded.enabled,
                      settings = excluded.settings, remark = excluded.remark, updated_at = ",
                ).push($dialect.unix_seconds());
            }
            insert.push(" RETURNING id").build_query_scalar::<i64>()
                .fetch_one(&mut *$tx).await.map_err(|error| name_taken(error, name))?
        }
    }};
}

macro_rules! update_upstream {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident, $ch:ident, $name:expr) => {{
        let name = $name;
        let mut update = QueryBuilder::<$db>::new("UPDATE upstreams SET name = ");
        let changed = update
            .push_bind(name)
            .push(", protocol = ")
            .push_bind($ch.protocol.as_str())
            .push(", provider = ")
            .push_bind($ch.provider.as_str())
            .push(", base_url = ")
            .push_bind(&$ch.base_url)
            .push(", proxy = ")
            .push_bind(&$ch.proxy)
            .push(", enabled = ")
            .push_bind($ch.enabled)
            .push(", settings = ")
            .push_bind(serde_json::Value::Object($ch.settings.clone()).to_string())
            .push(", remark = ")
            .push_bind(&$ch.remark)
            .push(", updated_at = ")
            .push($dialect.unix_seconds())
            .push(" WHERE id = ")
            .push_bind($id)
            .build()
            .execute(&mut *$tx)
            .await
            .map_err(|error| name_taken(error, name))?;
        if changed.rows_affected() == 0 {
            return Err(StoreError::NotFound(UpstreamRef::Id($id).to_string()));
        }
    }};
}

macro_rules! write_upstream_children {
    ($db:ty, $tx:ident, $id:ident, $ch:ident, $master:expr) => {{
        let mut delete =
            QueryBuilder::<$db>::new("DELETE FROM upstream_models WHERE upstream_id = ");
        delete.push_bind($id).build().execute(&mut *$tx).await?;
        for (model, alias) in &$ch.models {
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO upstream_models (upstream_id, model, upstream_model) ",
            );
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind($id)
                    .push_bind(model)
                    .push_bind(alias.as_deref().filter(|alias| *alias != model));
            });
            insert.build().execute(&mut *$tx).await?;
        }

        let mut lookup =
            QueryBuilder::<$db>::new("SELECT secret FROM upstream_keys WHERE upstream_id = ");
        let existing = lookup
            .push_bind($id)
            .build_query_scalar::<Vec<u8>>()
            .fetch_optional(&mut *$tx)
            .await?;
        if let Some(secret) = &$ch.key {
            if existing
                .is_none_or(|sealed| $master.open(&sealed, $id).ok().as_deref() != Some(secret))
            {
                let sealed = $master
                    .seal(secret, $id)
                    .map_err(|source| StoreError::Secret {
                        upstream: $ch.name.clone(),
                        source,
                    })?;
                let mut delete =
                    QueryBuilder::<$db>::new("DELETE FROM upstream_keys WHERE upstream_id = ");
                delete.push_bind($id).build().execute(&mut *$tx).await?;
                let mut insert = QueryBuilder::<$db>::new(
                    "INSERT INTO upstream_keys (upstream_id, secret, hint) ",
                );
                insert.push_values(std::iter::once(()), |mut row, ()| {
                    row.push_bind($id)
                        .push_bind(sealed.as_slice())
                        .push_bind(hint(secret));
                });
                insert.build().execute(&mut *$tx).await?;
            }
        } else if existing.is_none() {
            return Err(StoreError::Invalid(format!(
                "upstream `{}`: has no upstream key",
                $ch.name
            )));
        }
    }};
}

macro_rules! select_upstream_rows {
    ($db:ty, $tx:ident, $dialect:expr, $ids:expr) => {{
        let filter: Option<&str> = $ids;
        let mut upstreams = sqlx::QueryBuilder::<$db>::new(
            "SELECT id, uid, sid, name, protocol, provider, base_url, proxy, enabled, settings,
                    remark, created_at, updated_at, cost_ratio_ppm, origin_supplier_id,
                    origin_gone_at FROM upstreams",
        );
        let mut models = sqlx::QueryBuilder::<$db>::new(
            "SELECT upstream_id, model, upstream_model FROM upstream_models",
        );
        let mut keys = sqlx::QueryBuilder::<$db>::new(
            "SELECT id, upstream_id, secret, hint FROM upstream_keys",
        );
        if let Some(ids) = filter {
            for (query, column) in [
                (&mut upstreams, "id"),
                (&mut models, "upstream_id"),
                (&mut keys, "upstream_id"),
            ] {
                query.push(" WHERE ").push(column).push(" IN (");
                $dialect.push_json_list(query, ids.to_owned(), true);
                query.push(")");
            }
        }
        (
            upstreams
                .push(" ORDER BY name")
                .build_query_as()
                .fetch_all(&mut *$tx)
                .await?,
            models
                .push(" ORDER BY upstream_id, model")
                .build_query_as()
                .fetch_all(&mut *$tx)
                .await?,
            keys.push(" ORDER BY upstream_id, id")
                .build_query_as()
                .fetch_all(&mut *$tx)
                .await?,
        )
    }};
}

pub(crate) use select_upstream_rows;

impl Upstreams {
    /// Inserts an upstream or updates the upstream of the same name.
    ///
    /// # Errors
    /// Fails on invalid configuration, encryption or a database error.
    pub async fn upsert(&self, ch: &NewUpstream) -> Result<i64, StoreError> {
        validate(ch)?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut lookup = QueryBuilder::<Db>::new("SELECT id FROM upstreams WHERE name = ");
            lookup.push_bind(ch.name.trim()).push(dialect.for_update());
            // Existing edits take the upstream lock before touching the
            // revision counter, like other updates to the same row.
            let existing = lookup
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?;
            let id = if let Some(id) = existing {
                update_upstream!(Db, tx, dialect, id, ch, ch.name.trim());
                id
            } else {
                insert_upstream!(Db, tx, dialect, ch, true)
            };
            write_upstream_children!(Db, tx, id, ch, self.key);
            tx.commit().await?;
            Ok(id)
        })
    }

    /// Creates an upstream with a unique name.
    ///
    /// # Errors
    /// Fails on invalid configuration, a taken name, encryption or a database error.
    pub async fn create(&self, ch: &NewUpstream) -> Result<i64, StoreError> {
        let ids = self
            .create_many(
                ch,
                std::slice::from_ref(ch.key.as_ref().unwrap_or(&String::new())),
            )
            .await?;
        Ok(ids[0])
    }

    /// Creates one upstream per key, in input order, in one transaction.
    /// The first gets the configured name and the others get numbered suffixes.
    ///
    /// # Errors
    /// Fails on invalid configuration, repeated keys, a taken name, encryption or a database error.
    pub async fn create_many(
        &self,
        ch: &NewUpstream,
        keys: &[String],
    ) -> Result<Vec<i64>, StoreError> {
        if keys.is_empty() {
            return Err(StoreError::Invalid(format!(
                "upstream `{}`: has no upstream key",
                ch.name
            )));
        }
        let mut seen = std::collections::HashSet::new();
        if keys.iter().any(|key| !seen.insert(key.trim())) {
            return Err(StoreError::Invalid("the same key is given twice".into()));
        }
        let batch = keys
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let upstream = NewUpstream {
                    name: numbered(&ch.name, i + 1),
                    key: Some(key.clone()),
                    ..ch.clone()
                };
                validate(&upstream)?;
                Ok(upstream)
            })
            .collect::<Result<Vec<_>, StoreError>>()?;

        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            // Reject existing names before any insert takes the revision lock.
            let mut lookup = QueryBuilder::<Db>::new("SELECT name FROM upstreams WHERE name IN (");
            let names: Vec<_> = batch
                .iter()
                .map(|upstream| upstream.name.as_str())
                .collect();
            dialect.push_json_list(&mut lookup, serde_json::json!(names).to_string(), false);
            let taken = lookup
                .push(") ORDER BY name LIMIT 1")
                .build_query_scalar::<String>()
                .fetch_optional(&mut *tx)
                .await?;
            if let Some(taken) = taken {
                return Err(StoreError::Invalid(format!(
                    "upstream `{taken}` already exists"
                )));
            }
            let mut ids = Vec::with_capacity(batch.len());
            for ch in &batch {
                let id = insert_upstream!(Db, tx, dialect, ch, false);
                write_upstream_children!(Db, tx, id, ch, self.key);
                ids.push(id);
            }
            tx.commit().await?;
            Ok(ids)
        })
    }

    /// Replaces configuration and models by id. Omitting the key keeps its stored value.
    ///
    /// # Errors
    /// Fails on invalid configuration, a missing upstream, encryption or a database error.
    pub async fn update(&self, id: i64, ch: &NewUpstream) -> Result<(), StoreError> {
        validate_config(ch)?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            update_upstream!(Db, tx, dialect, id, ch, &ch.name);
            write_upstream_children!(Db, tx, id, ch, self.key);
            tx.commit().await?;
            Ok(())
        })
    }

    /// Enables or disables an upstream.
    ///
    /// # Errors
    /// Fails on a missing upstream or a database error.
    pub async fn set_enabled(
        &self,
        upstream: &UpstreamRef,
        enabled: bool,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut update = QueryBuilder::<Db>::new("UPDATE upstreams SET enabled = ");
            update
                .push_bind(enabled)
                .push(", updated_at = ")
                .push(dialect.unix_seconds())
                .push(" WHERE ");
            upstream_ref!(update, upstream);
            if update.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(upstream.to_string()));
            }
            Ok(())
        })
    }

    /// Changes one runtime setting while preserving other keys and the upstream's update time.
    ///
    /// # Errors
    /// Fails on a missing upstream or a database error.
    pub async fn set_setting(
        &self,
        id: i64,
        name: &str,
        value: Option<&serde_json::Value>,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query = QueryBuilder::<Db>::new("SELECT settings FROM upstreams WHERE id = ");
            let settings = query
                .push_bind(id)
                .push(dialect.for_update())
                .build_query_scalar::<String>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(UpstreamRef::Id(id).to_string()))?;
            let mut settings: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&settings)
                    .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
            if settings.get(name) != value {
                match value {
                    Some(value) => {
                        settings.insert(name.to_owned(), value.clone());
                    }
                    None => {
                        settings.remove(name);
                    }
                }
                let mut update = QueryBuilder::<Db>::new("UPDATE upstreams SET settings = ");
                update
                    .push_bind(serde_json::Value::Object(settings).to_string())
                    .push(" WHERE id = ")
                    .push_bind(id)
                    .build()
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Reads an upstream's cost multiplier in parts per million.
    ///
    /// # Errors
    /// Fails on a missing upstream or a database error.
    pub async fn upstream_cost_ratio(&self, id: i64) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT cost_ratio_ppm FROM upstreams WHERE id = ");
            query
                .push_bind(id)
                .build_query_scalar()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound(UpstreamRef::Id(id).to_string()))
        })
    }

    /// Sets an upstream's cost multiplier in parts per million.
    ///
    /// # Errors
    /// Fails on a negative multiplier, missing upstream or database error.
    pub async fn set_upstream_cost_ratio(&self, id: i64, ratio: i64) -> Result<(), StoreError> {
        if ratio < 0 {
            return Err(StoreError::Invalid(
                "cost multiplier must be non-negative".into(),
            ));
        }
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE upstreams SET cost_ratio_ppm = ");
            if query
                .push_bind(ratio)
                .push(" WHERE id = ")
                .push_bind(id)
                .build()
                .execute(&mut *conn)
                .await?
                .rows_affected()
                == 0
            {
                return Err(StoreError::NotFound(UpstreamRef::Id(id).to_string()));
            }
            Ok(())
        })
    }

    /// Deletes an upstream along with its credentials and models.
    ///
    /// # Errors
    /// Fails on a missing upstream or a database error.
    pub async fn delete(&self, upstream: &UpstreamRef) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query =
                QueryBuilder::<Db>::new("SELECT id, origin_supplier_id FROM upstreams WHERE ");
            upstream_ref!(query, upstream);
            let (id, supplier) = query
                .build_query_as::<(i64, Option<i64>)>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(upstream.to_string()))?;
            // The delete trigger records a supplier skip. Take the supplier
            // lock before the upstream lock, in the same order as imports.
            if let Some(supplier) = supplier {
                lock_supplier!(Db, tx, dialect, supplier);
            }
            let mut delete = QueryBuilder::<Db>::new("DELETE FROM upstreams WHERE id = ");
            delete.push_bind(id).push(" AND ");
            upstream_ref!(delete, upstream);
            if delete.build().execute(&mut *tx).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(upstream.to_string()));
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Loads all upstreams with their models and decrypted credentials in name order.
    ///
    /// # Errors
    /// Fails on a database error or an unreadable configuration or credential.
    pub async fn load(&self) -> Result<Vec<UpstreamRecord>, StoreError> {
        self.load_where(None).await
    }

    /// Loads the existing upstreams among the supplied ids in name order.
    ///
    /// # Errors
    /// Fails on a database error or an unreadable configuration or credential.
    pub async fn load_ids(&self, ids: &[i64]) -> Result<Vec<UpstreamRecord>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.load_where(Some(serde_json::json!(ids).to_string()))
            .await
    }

    async fn load_where(&self, ids: Option<String>) -> Result<Vec<UpstreamRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let (upstreams, models, keys) = select_upstream_rows!(Db, tx, dialect, ids.as_deref());
            tx.commit().await?;
            assemble_upstreams(upstreams, models, keys, &self.key)
        })
    }
}

impl Store {
    /// Upstream configuration and credentials.
    #[must_use]
    pub fn upstreams(&self) -> Upstreams {
        Upstreams {
            pool: self.repository_pool(),
            key: self.key.clone(),
        }
    }
}

impl NetworkStore {
    /// Upstream configuration and credentials sealed with the deployment's master key.
    #[must_use]
    pub fn upstreams(&self, key: &SecretKey) -> Upstreams {
        Upstreams {
            pool: self.repository_pool(),
            key: key.clone(),
        }
    }

    /// Adds an upstream or updates the upstream with the same name.
    ///
    /// # Errors
    /// Fails on invalid configuration, encryption or a database error.
    pub async fn upsert_upstream(
        &self,
        upstream: &NewUpstream,
        key: &SecretKey,
    ) -> Result<i64, StoreError> {
        self.upstreams(key).upsert(upstream).await
    }
}
