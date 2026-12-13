//! Tags on accounts (SQLite migration 0019) and
//! upstreams (`0020_channel_tags.sql`).
//! Checked and normalized in `fastllm_core::tags`.

use std::collections::HashMap;

use fastllm_core::tags::{Tag, normalize};
use sqlx::{Connection, QueryBuilder};

use crate::error::StoreError;
use crate::repository::{RepositoryPool, with_db, write_tx};

/// What carries tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tagged {
    /// Tagged by the platform.
    Account,
    /// Tagged by the platform; for sorting upstreams only.
    Upstream,
}

impl Tagged {
    fn tables(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Account => ("users", "account_tags", "account_id"),
            Self::Upstream => ("upstreams", "upstream_tags", "upstream_id"),
        }
    }
}

/// Account and upstream tags shared by the database backends.
#[derive(Debug, Clone)]
pub struct Tags {
    pool: RepositoryPool,
}

impl Tags {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Item ID to tags, sorted by key without regard to case.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn all(&self, kind: Tagged) -> Result<HashMap<i64, Vec<Tag>>, StoreError> {
        let (_, table, owner) = kind.tables();
        with_db!(&self.pool, |Db, conn, dialect| {
            let key = dialect.setting_key();
            let mut query = QueryBuilder::<Db>::new("SELECT ");
            query
                .push(owner)
                .push(", ")
                .push(key)
                .push(", value FROM ")
                .push(table);
            let rows: Vec<(i64, String, String)> =
                query.build_query_as().fetch_all(&mut *conn).await?;
            let mut out: HashMap<i64, Vec<Tag>> = HashMap::new();
            for (id, key, value) in rows {
                out.entry(id).or_default().push(Tag { key, value });
            }
            for tags in out.values_mut() {
                tags.sort_by_cached_key(|tag| (tag.key.to_lowercase(), tag.key.clone()));
            }
            Ok(out)
        })
    }

    /// Replaces an item's tags as one operation.
    ///
    /// # Errors
    /// Fails on invalid tags, or a database error such as a missing tagged item.
    pub async fn set(
        &self,
        kind: Tagged,
        id: i64,
        tags: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Vec<Tag>, StoreError> {
        let tags = normalize(tags).map_err(|error| StoreError::Invalid(error.to_string()))?;
        let (parent, table, owner) = kind.tables();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            // Lock the item even if it currently has no tags. Otherwise
            // concurrent replacements could both insert into an empty list.
            let mut lock = QueryBuilder::<Db>::new("SELECT id FROM ");
            lock.push(parent)
                .push(" WHERE id = ")
                .push_bind(id)
                .push(dialect.for_update());
            lock.build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?;

            let mut delete = QueryBuilder::<Db>::new("DELETE FROM ");
            delete
                .push(table)
                .push(" WHERE ")
                .push(owner)
                .push(" = ")
                .push_bind(id);
            delete.build().execute(&mut *tx).await?;
            if !tags.is_empty() {
                let mut insert = QueryBuilder::<Db>::new("INSERT INTO ");
                insert
                    .push(table)
                    .push(" (")
                    .push(owner)
                    .push(", ")
                    .push(dialect.setting_key())
                    .push(", value) ");
                insert.push_values(&tags, |mut row, tag| {
                    row.push_bind(id).push_bind(&tag.key).push_bind(&tag.value);
                });
                insert.build().execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(tags)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{Role, SecretKey, Store};

    #[tokio::test]
    async fn tags_replace_and_stay_one_per_key() {
        let s = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let acme = s.billing().create_user("acme", Role::User).await.unwrap();
        let tags = s.tags();
        let kv = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        tags.set(Tagged::Account, acme, [kv("dept", "eng"), kv("cc", "1001")])
            .await
            .unwrap();
        tags.set(Tagged::Account, acme, [kv("dept", "research")])
            .await
            .unwrap();
        let all = tags.all(Tagged::Account).await.unwrap();
        assert_eq!(all[&acme].len(), 1);
        assert_eq!(all[&acme][0].value, "research");
        assert!(
            tags.set(Tagged::Account, acme, [kv("a", "1"), kv("A", "2")])
                .await
                .is_err()
        );
        tags.set(Tagged::Account, acme, [kv("industry", "retail")])
            .await
            .unwrap();
        assert!(tags.all(Tagged::Account).await.unwrap().contains_key(&acme));
        // Tags on an upstream that does not exist are refused.
        assert!(
            tags.set(Tagged::Upstream, 999, [kv("region", "us")])
                .await
                .is_err()
        );
        // Deleting the account takes its tags.
        s.billing().delete_user(acme).await.unwrap();
        assert!(tags.all(Tagged::Account).await.unwrap().is_empty());
    }
}
