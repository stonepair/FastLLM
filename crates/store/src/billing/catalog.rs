//! Transactional storage for the installed price catalog and rollback target.

use fastllm_core::catalog::{Document, Entry};
use sqlx::{Connection, QueryBuilder};

use crate::query::Dialect;
use crate::repository::{read_tx, with_db, write_tx};
use crate::{Pricing, StoreError};

use super::prices::lock_price_writes;

#[derive(Debug, Clone)]
pub struct CatalogVersion {
    pub version: String,
    pub source_date: String,
    pub etag: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CatalogState {
    pub generation: i32,
    pub active: Option<CatalogVersion>,
    pub previous: Option<CatalogVersion>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct OfficialCatalogState {
    pub generation: i64,
    pub checked_at: i64,
    pub etag: Option<String>,
}

macro_rules! read_state {
    ($db:ty, $conn:expr) => {{
        let (generation, active, active_date, active_etag, previous, previous_date, previous_etag):
            (i32, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>) =
            sqlx::query_as::<$db, _>(
                "SELECT s.generation, a.version, a.source_date, a.etag,
                        p.version, p.source_date, p.etag
                 FROM price_catalog_state s
                 LEFT JOIN price_catalog_versions a ON a.version = s.active_version
                 LEFT JOIN price_catalog_versions p ON p.version = s.previous_version
                 WHERE s.id = 1",
            ).fetch_one($conn).await?;
        CatalogState {
            generation,
            active: active.zip(active_date).map(|(version, source_date)| CatalogVersion {
                version, source_date, etag: active_etag,
            }),
            previous: previous.zip(previous_date).map(|(version, source_date)| CatalogVersion {
                version, source_date, etag: previous_etag,
            }),
        }
    }};
}

// Read the pointer and its models in one statement. For shared admission,
// the composite primary key limits the read to one model.
macro_rules! read_active_catalog {
    ($db:ty, $conn:expr, $model:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new(
            "SELECT s.active_version, m.entry FROM price_catalog_state s
             LEFT JOIN price_catalog_models m ON m.version = s.active_version",
        );
        if let Some(model) = $model {
            query.push(" AND m.model = ").push_bind(model);
        }
        let rows = query
            .push(" WHERE s.id = 1")
            .build_query_as::<(Option<String>, Option<String>)>()
            .fetch_all($conn)
            .await?;
        if rows.first().is_some_and(|(version, _)| version.is_some()) {
            Some(
                rows.into_iter()
                    .filter_map(|(_, entry)| entry)
                    .map(|entry| {
                        serde_json::from_str::<fastllm_core::catalog::Entry>(&entry)
                            .map_err(|e| sqlx::Error::Decode(Box::new(e)))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            )
        } else {
            None
        }
    }};
}
pub(crate) use read_active_catalog;

macro_rules! insert_catalog_version {
    ($db:ty, $tx:ident, $document:ident, $etag:expr) => {{
        let version = $document.version.as_str();
        let mut insert = QueryBuilder::<$db>::new(
            "INSERT INTO price_catalog_versions (version, source_date, etag) ",
        );
        insert.push_values(
            [(version, $document.date.as_str(), $etag)],
            |mut row, (v, date, etag): (_, _, Option<&str>)| {
                row.push_bind(v).push_bind(date).push_bind(etag);
            },
        );
        insert.build().execute(&mut *$tx).await?;
        for entries in $document.models.chunks(100) {
            let rows = entries
                .iter()
                .map(|entry| serde_json::to_string(entry).map(|json| (&entry.price.model, json)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO price_catalog_models (version, model, entry) ",
            );
            insert.push_values(rows, |mut row, (model, json)| {
                row.push_bind(version).push_bind(model).push_bind(json);
            });
            insert.build().execute(&mut *$tx).await?;
        }
    }};
}

impl Pricing {
    /// Reads the locally synchronized supplier publication.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn official_catalog(&self) -> Result<Option<String>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(sqlx::query_scalar::<Db, _>(
                "SELECT synced_publication FROM price_catalog_state WHERE id = 1",
            )
            .fetch_one(&mut *conn)
            .await?)
        })
    }

    /// Reads synchronization metadata without loading the supplier publication.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn official_catalog_state(&self) -> Result<OfficialCatalogState, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(sqlx::query_as::<Db, _>(
                "SELECT synced_generation AS generation, synced_at AS checked_at, synced_etag AS etag FROM price_catalog_state WHERE id = 1",
            )
            .fetch_one(&mut *conn)
            .await?)
        })
    }

    /// Commits a verified publication, or records a successful unchanged check.
    /// The generation prevents overlapping syncs from replacing a newer result.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn save_official_catalog(
        &self,
        generation: i64,
        publication: Option<(&str, Option<&str>)>,
        checked_at: i64,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "UPDATE price_catalog_state SET synced_generation = synced_generation + 1, synced_at = ",
            );
            query.push_bind(checked_at);
            if let Some((body, etag)) = publication {
                query
                    .push(", synced_publication = ")
                    .push_bind(body)
                    .push(", synced_etag = ")
                    .push_bind(etag);
            }
            query
                .push(" WHERE id = 1 AND synced_generation = ")
                .push_bind(generation);
            query.build().execute(&mut *conn).await?;
            Ok(())
        })
    }

    /// Reads the current version pointers without loading their model rows.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn catalog_state(&self) -> Result<CatalogState, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(read_state!(Db, &mut *conn))
        })
    }

    /// Reads the installed catalog and rollback target together.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn catalog(&self) -> Result<(CatalogState, Option<Vec<Entry>>), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let state = read_state!(Db, &mut *tx);
            let entries = read_active_catalog!(Db, &mut *tx, None::<&str>);
            tx.commit().await?;
            Ok((state, entries))
        })
    }

    /// Applies a publication, or swaps the installed and previous versions.
    /// A stale preview changes nothing.
    ///
    /// # Errors
    /// Fails on an invalid publication or a database error.
    pub async fn change_catalog(
        &self,
        generation: i32,
        publication: Option<(&Document, Option<&str>)>,
    ) -> Result<Option<(CatalogState, CatalogState)>, StoreError> {
        if let Some((document, _)) = publication {
            document.validate().map_err(StoreError::Invalid)?;
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_price_writes!(tx, dialect);
            let before = read_state!(Db, &mut *tx);
            if before.generation != generation
                || (publication.is_none() && before.previous.is_none())
            {
                return Ok(None);
            }
            let active = before.active.as_ref().map(|v| v.version.as_str());
            let previous = before.previous.as_ref().map(|v| v.version.as_str());
            let next = if let Some((document, etag)) = publication {
                let version = document.version.as_str();
                if active == Some(version) {
                    return Ok(None);
                }
                if previous != Some(version) {
                    insert_catalog_version!(Db, tx, document, etag);
                }
                Some(version)
            } else {
                previous
            };
            let mut update = QueryBuilder::<Db>::new(
                "UPDATE price_catalog_state SET generation = generation + 1, active_version = ",
            );
            update
                .push_bind(next)
                .push(", previous_version = ")
                .push_bind(active)
                .push(" WHERE id = 1");
            update.build().execute(&mut *tx).await?;
            if let Some(obsolete) =
                previous.filter(|version| Some(*version) != next && Some(*version) != active)
            {
                let mut delete =
                    QueryBuilder::<Db>::new("DELETE FROM price_catalog_versions WHERE version = ");
                delete.push_bind(obsolete).build().execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE runtime_versions SET auth = auth + 1")
                .execute(&mut *tx)
                .await?;
            let after = read_state!(Db, &mut *tx);
            tx.commit().await?;
            Ok(Some((before, after)))
        })
    }
}
