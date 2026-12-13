//! Transactional supplier imports shared by manual sync and subscription pages.

use sqlx::{Connection, FromRow, QueryBuilder};

use super::missing_supplier;
use crate::crypto::{SecretKey, hint};
use crate::query::Dialect;
use crate::repository::{with_db, write_tx};
use crate::{NewUpstream, StoreError};

/// How an upstream from a supplier landed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Imported {
    /// New here.
    Created(i64),
    /// Synced before from the same supplier and updated in place.
    Updated(i64),
    /// Synced before with the same configuration.
    Unchanged(i64),
}

impl Imported {
    #[must_use]
    pub fn id(self) -> i64 {
        match self {
            Self::Created(id) | Self::Updated(id) | Self::Unchanged(id) => id,
        }
    }
}

/// Settings distributed by a supplier.
pub const SHARED_SETTINGS: [&str; 5] = [
    "max_concurrency",
    "max_sessions",
    "first_byte_timeout_secs",
    "allow_conversion",
    "test_model",
];

#[derive(FromRow)]
struct ImportedRow {
    id: i64,
    name: String,
    origin_supplier_id: Option<i64>,
    origin_gone_at: Option<i64>,
    protocol: String,
    provider: String,
    base_url: String,
    proxy: Option<String>,
    settings: String,
}

fn uid_conflict(upstream: &NewUpstream) -> StoreError {
    StoreError::Invalid(format!(
        "upstream `{}` is already here, not from this supplier",
        upstream.name
    ))
}

fn merged_settings(current: &str, upstream: &NewUpstream) -> String {
    let mut merged: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(current).unwrap_or_default();
    for key in SHARED_SETTINGS {
        merged.remove(key);
    }
    merged.extend(upstream.settings.clone());
    serde_json::Value::Object(merged).to_string()
}

fn routing_settings_match(row: &ImportedRow, upstream: &NewUpstream, settings: &str) -> bool {
    let previous: serde_json::Value =
        serde_json::from_str(&row.settings).unwrap_or(serde_json::Value::Null);
    let next: serde_json::Value = serde_json::from_str(settings).unwrap_or(serde_json::Value::Null);
    row.protocol == upstream.protocol.as_str()
        && row.provider == upstream.provider.as_str()
        && row.base_url == upstream.base_url
        && row.proxy == upstream.proxy
        && previous == next
        && row.origin_gone_at.is_none()
}

type Models = Vec<(String, Option<String>)>;

fn canonical_models(upstream: &NewUpstream) -> Models {
    let mut models: Models = upstream
        .models
        .iter()
        .map(|(model, alias)| {
            (
                model.clone(),
                alias.as_ref().filter(|alias| *alias != model).cloned(),
            )
        })
        .collect();
    models.sort();
    models
}

fn name_candidates(name: &str, supplier: &str) -> impl Iterator<Item = String> {
    let name = name.trim().to_owned();
    let qualified = format!("{name}-{}", supplier.trim());
    std::iter::once(name)
        .chain(std::iter::once(qualified.clone()))
        .chain((2..100).map(move |suffix| format!("{qualified}-{suffix}")))
}

macro_rules! find_upstream {
    ($db:ty, $tx:ident, $dialect:ident, $uid:ident) => {{
        let mut query = QueryBuilder::<$db>::new(
            "SELECT id, name, origin_supplier_id, origin_gone_at, protocol, provider, base_url, proxy, settings
             FROM upstreams WHERE uid = ",
        );
        query.push_bind(&$uid).push($dialect.for_update());
        query.build_query_as::<ImportedRow>().fetch_optional(&mut *$tx).await?
    }};
}

macro_rules! replace_models {
    ($db:ty, $tx:ident, $id:ident, $models:ident) => {{
        let mut delete =
            QueryBuilder::<$db>::new("DELETE FROM upstream_models WHERE upstream_id = ");
        delete.push_bind($id).build().execute(&mut *$tx).await?;
        for (model, alias) in &$models {
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO upstream_models (upstream_id, model, upstream_model) ",
            );
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind($id).push_bind(model).push_bind(alias);
            });
            insert.build().execute(&mut *$tx).await?;
        }
    }};
}

macro_rules! replace_secret {
    ($db:ty, $tx:ident, $id:ident, $name:expr, $master:ident, $secret:ident) => {{
        let sealed = $master
            .seal($secret, $id)
            .map_err(|source| StoreError::Secret {
                upstream: $name.to_owned(),
                source,
            })?;
        let mut delete = QueryBuilder::<$db>::new("DELETE FROM upstream_keys WHERE upstream_id = ");
        delete.push_bind($id).build().execute(&mut *$tx).await?;
        let mut insert =
            QueryBuilder::<$db>::new("INSERT INTO upstream_keys (upstream_id, secret, hint) ");
        insert.push_values(std::iter::once(()), |mut row, ()| {
            row.push_bind($id)
                .push_bind(sealed.as_slice())
                .push_bind(hint($secret));
        });
        insert.build().execute(&mut *$tx).await?;
    }};
}

macro_rules! update_import {
    ($db:ty, $tx:ident, $dialect:ident, $row:ident, $upstream:ident, $master:ident, $secret:ident, $models:ident) => {{
        let id = $row.id;
        let settings = merged_settings(&$row.settings, $upstream);
        let routing_matches = routing_settings_match(&$row, $upstream, &settings);

        let mut query = QueryBuilder::<$db>::new("SELECT model, upstream_model FROM upstream_models WHERE upstream_id = ");
        query.push_bind(id);
        let mut before: Models = query.build_query_as().fetch_all(&mut *$tx).await?;
        before.sort();
        let models_match = before == $models;
        let mut query = QueryBuilder::<$db>::new("SELECT secret FROM upstream_keys WHERE upstream_id = ");
        query.push_bind(id);
        let before: Vec<Vec<u8>> = query.build_query_scalar().fetch_all(&mut *$tx).await?;
        let key_matches = matches!(before.as_slice(), [sealed]
            if $master.open(sealed, id).ok().as_deref() == Some($secret));
        if routing_matches && models_match && key_matches {
            Imported::Unchanged(id)
        } else {
            let mut update = QueryBuilder::<$db>::new("UPDATE upstreams SET ");
            if !routing_matches {
                update.push("protocol = ").push_bind($upstream.protocol.as_str())
                    .push(", provider = ").push_bind($upstream.provider.as_str())
                    .push(", base_url = ").push_bind(&$upstream.base_url)
                    .push(", proxy = ").push_bind(&$upstream.proxy)
                    .push(", settings = ").push_bind(settings)
                    .push(", origin_gone_at = NULL, ");
            }
            update.push("updated_at = ").push($dialect.unix_seconds()).push(" WHERE id = ").push_bind(id);
            update.build().execute(&mut *$tx).await?;
            if !models_match {
                replace_models!($db, $tx, id, $models);
            }
            if !key_matches {
                replace_secret!($db, $tx, id, &$row.name, $master, $secret);
            }
            Imported::Updated(id)
        }
    }};
}

macro_rules! insert_import {
    ($db:ty, $tx:ident, $dialect:ident, $supplier:ident, $supplier_name:ident, $uid:ident, $upstream:ident) => {{
        let settings = serde_json::Value::Object($upstream.settings.clone()).to_string();
        let mut created = None;
        for name in name_candidates(&$upstream.name, $supplier_name) {
            // Avoid touching the revision counter for an already taken name.
            let mut lookup = QueryBuilder::<$db>::new("SELECT id FROM upstreams WHERE name = ");
            lookup.push_bind(&name);
            if lookup.build_query_scalar::<i64>().fetch_optional(&mut *$tx).await?.is_some() {
                continue;
            }
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO upstreams (uid, name, protocol, provider, base_url, proxy, enabled, settings, origin_supplier_id) ",
            );
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind(&$uid).push_bind(&name).push_bind($upstream.protocol.as_str())
                    .push_bind($upstream.provider.as_str()).push_bind(&$upstream.base_url)
                    .push_bind(&$upstream.proxy).push_bind(true).push_bind(&settings).push_bind($supplier);
            });
            if matches!($dialect, Dialect::Mysql) {
                insert.push(" ON DUPLICATE KEY UPDATE id = upstreams.id");
            } else {
                insert.push(" ON CONFLICT DO NOTHING");
            }
            insert.build().execute(&mut *$tx).await?;
            if let Some(row) = find_upstream!($db, $tx, $dialect, $uid) {
                if row.origin_supplier_id != Some($supplier) {
                    return Err(uid_conflict($upstream));
                }
                created = Some((row.id, row.name));
                break;
            }
        }
        created.ok_or_else(|| StoreError::Invalid(format!("no free name for upstream `{}`", $upstream.name.trim())))?
    }};
}

macro_rules! import_in {
    ($db:ty, $tx:ident, $dialect:ident, $master:ident, $supplier:ident, $supplier_name:ident, $raw_uid:expr, $upstream:ident) => {{
        let raw_uid = $raw_uid;
        let uid = uuid::Uuid::parse_str(raw_uid)
            .map_err(|_| StoreError::Invalid(format!("`{raw_uid}` is not an upstream uid")))?
            .hyphenated()
            .to_string();
        crate::upstreams::validate_config($upstream)?;
        let secret = $upstream
            .key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| {
                StoreError::Invalid(format!("upstream `{}`: has no key", $upstream.name))
            })?;
        let models = canonical_models($upstream);
        if let Some(row) = find_upstream!($db, $tx, $dialect, uid) {
            if row.origin_supplier_id != Some($supplier) {
                return Err(uid_conflict($upstream));
            }
            update_import!($db, $tx, $dialect, row, $upstream, $master, secret, models)
        } else {
            let (id, name) = insert_import!(
                $db,
                $tx,
                $dialect,
                $supplier,
                $supplier_name,
                uid,
                $upstream
            );
            replace_models!($db, $tx, id, models);
            replace_secret!($db, $tx, id, &name, $master, secret);
            let mut restore =
                QueryBuilder::<$db>::new("DELETE FROM supplier_skips WHERE supplier_id = ");
            restore
                .push_bind($supplier)
                .push(" AND upstream_uid = ")
                .push_bind(&uid);
            restore.build().execute(&mut *$tx).await?;
            Imported::Created(id)
        }
    }};
}

macro_rules! lock_supplier {
    ($db:ty, $tx:ident, $dialect:expr, $supplier:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT id FROM suppliers WHERE id = ");
        query.push_bind($supplier).push($dialect.for_update());
        query
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
    }};
}

pub(crate) use lock_supplier;

// The caller must hold the supplier row lock or a SQLite write transaction.
pub(crate) trait ImportConnection {
    async fn import_upstream_in(
        &mut self,
        master: &SecretKey,
        supplier: i64,
        supplier_name: &str,
        uid: &str,
        upstream: &NewUpstream,
    ) -> Result<Imported, StoreError>;
}

macro_rules! impl_import_connection {
    ($connection:ty, $db:ty, $dialect:expr) => {
        impl ImportConnection for $connection {
            async fn import_upstream_in(
                &mut self,
                master: &SecretKey,
                supplier: i64,
                supplier_name: &str,
                uid: &str,
                upstream: &NewUpstream,
            ) -> Result<Imported, StoreError> {
                let tx = self;
                let dialect = $dialect;
                Ok(import_in!(
                    $db,
                    tx,
                    dialect,
                    master,
                    supplier,
                    supplier_name,
                    uid,
                    upstream
                ))
            }
        }
    };
}

impl_import_connection!(sqlx::SqliteConnection, sqlx::Sqlite, Dialect::Sqlite);
impl_import_connection!(sqlx::PgConnection, sqlx::Postgres, Dialect::Postgres);
impl_import_connection!(sqlx::MySqlConnection, sqlx::MySql, Dialect::Mysql);

impl crate::Store {
    /// Imports an upstream from a supplier. An existing import keeps its local identity.
    ///
    /// # Errors
    /// Fails for invalid configuration or a UID already owned by a local upstream or another supplier.
    pub async fn import_upstream(
        &self,
        supplier: i64,
        supplier_name: &str,
        uid: &str,
        upstream: &NewUpstream,
    ) -> Result<Imported, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        lock_supplier!(sqlx::Sqlite, tx, Dialect::Sqlite, supplier)
            .ok_or_else(|| missing_supplier(supplier))?;
        let result = tx
            .import_upstream_in(&self.key, supplier, supplier_name, uid, upstream)
            .await?;
        tx.commit().await?;
        Ok(result)
    }
}

impl crate::NetworkStore {
    /// Supplier storage using the deployment's master key to seal distribution credentials.
    #[must_use]
    pub fn suppliers(&self, master: &SecretKey) -> super::Suppliers {
        super::Suppliers::new(self.repository_pool(), master)
    }

    /// Imports an upstream from a supplier. An existing import keeps its local identity.
    ///
    /// # Errors
    /// Fails for invalid configuration or a UID already owned by a local upstream or another supplier.
    pub async fn import_upstream(
        &self,
        supplier: i64,
        supplier_name: &str,
        uid: &str,
        upstream: &NewUpstream,
        master: &SecretKey,
    ) -> Result<Imported, StoreError> {
        with_db!(&self.repository_pool(), |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_supplier!(Db, tx, dialect, supplier).ok_or_else(|| missing_supplier(supplier))?;
            let result = tx
                .import_upstream_in(master, supplier, supplier_name, uid, upstream)
                .await?;
            tx.commit().await?;
            Ok(result)
        })
    }
}
