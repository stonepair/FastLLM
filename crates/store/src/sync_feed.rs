//! What distribution keys read (SQLite migration 0054):
//! a group's upstreams page by page,
//! and what changed in it since a revision.
//!
//! An upstream is distributed when it is enabled and has a key; one that
//! is not, or that left the group, is reported as removed.

use sqlx::{Connection, Database, Encode, FromRow, QueryBuilder, Type};

use crate::error::StoreError;
use crate::query::{contains_pattern, push_contains};
use crate::repository::{RepositoryPool, read_tx, with_db};

/// Whether upstream `u` is given out: enabled, with a key.
macro_rules! distributed {
    () => {
        "(u.enabled AND EXISTS (SELECT 1 FROM upstream_keys k WHERE k.upstream_id = u.id))"
    };
}

/// A group as a distribution key sees it.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct FeedGroup {
    pub id: i64,
    pub uid: String,
    pub name: String,
    pub description: Option<String>,
    /// How many upstreams it gives out.
    pub upstreams: i64,
}

/// One page of a group's changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeedPage {
    /// Local ids of upstreams given out that changed, by revision.
    pub upstreams: Vec<i64>,
    /// Uids of upstreams no longer given out in the group, with the
    /// revision of that.
    pub removed: Vec<(String, i64)>,
    /// The revision to read on from.
    pub next: i64,
    /// More changes follow.
    pub more: bool,
}

/// One page of a group's upstreams, by name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeedBrowse {
    /// How many match in all.
    pub total: i64,
    /// Local ids of this page's, by name.
    pub upstreams: Vec<i64>,
}

/// Distribution feed storage shared by the database backends.
#[derive(Debug, Clone)]
pub struct SyncFeed {
    pool: RepositoryPool,
}

/// How long a removal is kept for readers that are behind.
pub const TOMBSTONE_DAYS: i64 = 30;

#[derive(FromRow)]
struct ChangeRow {
    id: Option<i64>,
    uid: String,
    rev: i64,
    live: bool,
}

fn browse_query<Db: Database>(
    columns: &'static str,
    group: i64,
    pattern: Option<&str>,
) -> QueryBuilder<Db>
where
    for<'q> i64: Encode<'q, Db> + Type<Db>,
    for<'q> &'q str: Encode<'q, Db> + Type<Db>,
{
    let mut query = QueryBuilder::new(columns);
    query
        .push(" FROM group_members m JOIN upstreams u ON u.id = m.upstream_id WHERE m.group_id = ")
        .push_bind(group)
        .push(" AND ")
        .push(distributed!());
    if let Some(pattern) = pattern {
        query.push(" AND (");
        push_contains(&mut query, "u.name", pattern);
        query.push(" OR ");
        push_contains(&mut query, "u.base_url", pattern);
        query.push(")");
    }
    query
}

impl SyncFeed {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Groups in the supplied scope, with their distributable upstream counts.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn groups(&self, ids: &[i64]) -> Result<Vec<FeedGroup>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(concat!(
                "SELECT g.id, g.uid, g.name, g.description,
                    (SELECT count(*) FROM group_members m JOIN upstreams u ON u.id = m.upstream_id
                     WHERE m.group_id = g.id AND ",
                distributed!(),
                ") AS upstreams FROM ",
            ));
            query
                .push(dialect.groups_table())
                .push(" g WHERE g.id IN (");
            dialect.push_json_list(&mut query, serde_json::json!(ids).to_string(), true);
            query.push(") ORDER BY g.name, g.id");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Changes in a group's upstreams after the given revision.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn changes(
        &self,
        group: i64,
        since: i64,
        limit: i64,
    ) -> Result<FeedPage, StoreError> {
        let limit = limit.clamp(1, 1000);
        let rows: Vec<ChangeRow> = with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(concat!(
                "SELECT u.id, u.uid, u.sync_rev AS rev, ",
                distributed!(),
                " AS live
                 FROM group_members m JOIN upstreams u ON u.id = m.upstream_id
                 WHERE m.group_id = ",
            ));
            query.push_bind(group).push(" AND u.sync_rev > ").push_bind(since)
                .push(" UNION ALL SELECT NULL, t.upstream_uid, t.rev, FALSE FROM sync_tombstones t WHERE t.group_id = ")
                .push_bind(group).push(" AND t.rev > ").push_bind(since)
                .push(" ORDER BY rev LIMIT ").push_bind(limit + 1);
            query.build_query_as().fetch_all(&mut *conn).await?
        });
        let mut page = FeedPage {
            next: since,
            more: rows.len() as i64 > limit,
            ..FeedPage::default()
        };
        for row in rows.into_iter().take(limit as usize) {
            page.next = row.rev;
            if let Some(id) = row.id.filter(|_| row.live) {
                page.upstreams.push(id);
            } else {
                page.removed.push((row.uid, row.rev));
            }
        }
        Ok(page)
    }

    /// Distributable upstreams whose name or address contains the search text.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn browse(
        &self,
        group: i64,
        query: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<FeedBrowse, StoreError> {
        let pattern = query
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map(contains_pattern);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let mut query =
                browse_query::<Db>("SELECT u.id, count(*) OVER ()", group, pattern.as_deref());
            query
                .push(" ORDER BY u.name, u.id LIMIT ")
                .push_bind(limit.clamp(1, 200))
                .push(" OFFSET ")
                .push_bind(offset.max(0));
            let rows: Vec<(i64, i64)> = query.build_query_as().fetch_all(&mut *tx).await?;
            let total = if let Some((_, total)) = rows.first() {
                *total
            } else {
                browse_query::<Db>("SELECT count(*)", group, pattern.as_deref())
                    .build_query_scalar()
                    .fetch_one(&mut *tx)
                    .await?
            };
            tx.commit().await?;
            Ok(FeedBrowse {
                total,
                upstreams: rows.into_iter().map(|(id, _)| id).collect(),
            })
        })
    }

    /// IDs of distributable upstreams with a listed UID in one of the scoped groups.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn lookup(&self, groups: &[i64], uids: &[String]) -> Result<Vec<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT DISTINCT u.id FROM group_members m JOIN upstreams u ON u.id = m.upstream_id
                 WHERE m.group_id IN (",
            );
            dialect.push_json_list(&mut query, serde_json::json!(groups).to_string(), true);
            query.push(") AND u.uid IN (");
            dialect.push_json_list(&mut query, serde_json::json!(uids).to_string(), false);
            query.push(") AND ").push(distributed!());
            Ok(query.build_query_scalar().fetch_all(&mut *conn).await?)
        })
    }

    /// Drops removals older than the feed's retention period.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune(&self) -> Result<u64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM sync_tombstones WHERE at < ");
            query
                .push(dialect.unix_seconds())
                .push(" - ")
                .push_bind(TOMBSTONE_DAYS * 86_400);
            Ok(query.build().execute(&mut *conn).await?.rows_affected())
        })
    }
}

impl crate::Store {
    /// The upstream feed read by distribution keys.
    #[must_use]
    pub fn sync_feed(&self) -> SyncFeed {
        SyncFeed::new(self.repository_pool())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{GroupRef, NewUpstream, Place, UpstreamRef};
    use fastllm_protocol::relay::Protocol;
    use fastllm_providers::Provider;

    fn up(name: &str) -> NewUpstream {
        NewUpstream {
            name: name.into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: "https://api.example.com".into(),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: vec![("m".into(), None)],
            key: Some(format!("sk-{name}")),
        }
    }

    #[tokio::test]
    async fn a_group_feed_reports_changes_and_removals_in_order() {
        let store = crate::Store::in_memory(crate::SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let groups = store.groups();
        let g = groups.create("g", None).await.unwrap();
        let gref = GroupRef::Id(g);
        let feed = store.sync_feed();
        let place = Place {
            priority: 0,
            weight: 1,
        };
        let a = store.create(&up("a")).await.unwrap();
        let b = store.create(&up("b")).await.unwrap();
        store.create(&up("outside")).await.unwrap();
        groups
            .add_upstream(&gref, &UpstreamRef::Id(a), place)
            .await
            .unwrap();
        groups
            .add_upstream(&gref, &UpstreamRef::Id(b), place)
            .await
            .unwrap();

        // From the start, one page at a time.
        let p1 = feed.changes(g, 0, 1).await.unwrap();
        assert_eq!(p1.upstreams, vec![a]);
        assert!(p1.more);
        let p2 = feed.changes(g, p1.next, 1).await.unwrap();
        assert_eq!(p2.upstreams, vec![b]);
        assert!(!p2.more);
        let idle = feed.changes(g, p2.next, 10).await.unwrap();
        assert_eq!(
            idle,
            FeedPage {
                next: p2.next,
                ..FeedPage::default()
            }
        );

        // A change brings it back; a removal is reported once.
        let mut changed = up("a");
        changed.base_url = "https://api2.example.com".into();
        store.update(a, &changed).await.unwrap();
        groups
            .remove_upstream(&gref, &UpstreamRef::Id(b))
            .await
            .unwrap();
        let p3 = feed.changes(g, p2.next, 10).await.unwrap();
        assert_eq!(p3.upstreams, vec![a]);
        let b_uid: String = sqlx::query_scalar("SELECT uid FROM upstreams WHERE id = ?")
            .bind(b)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(p3.removed.len(), 1);
        assert_eq!(p3.removed[0].0, b_uid);

        // Turned off is gone too; deleted leaves a removal.
        store.set_enabled(&UpstreamRef::Id(a), false).await.unwrap();
        let p4 = feed.changes(g, p3.next, 10).await.unwrap();
        assert!(p4.upstreams.is_empty());
        assert_eq!(p4.removed.len(), 1);
        store.set_enabled(&UpstreamRef::Id(a), true).await.unwrap();
        store.delete(&UpstreamRef::Id(a)).await.unwrap();
        let p5 = feed.changes(g, p4.next, 10).await.unwrap();
        assert!(p5.upstreams.is_empty());
        assert_eq!(p5.removed.len(), 1);

        // Browsing and looking up see only what is given out.
        groups
            .add_upstream(&gref, &UpstreamRef::Id(b), place)
            .await
            .unwrap();
        let seen = feed.browse(g, Some("b"), 0, 10).await.unwrap();
        assert_eq!(
            seen,
            FeedBrowse {
                total: 1,
                upstreams: vec![b]
            }
        );
        assert_eq!(feed.browse(g, None, 5, 10).await.unwrap().total, 1);
        assert_eq!(feed.lookup(&[g], &[b_uid]).await.unwrap(), vec![b]);
        assert_eq!(feed.groups(&[g]).await.unwrap()[0].upstreams, 1);
    }
}
