//! Groups following a supplier's group on a schedule (SQLite migration 0055).

use sqlx::{Connection, FromRow, QueryBuilder};

use crate::groups::{add_member, current_place, lock_groups};
use crate::query::Dialect;
use crate::repository::{RepositoryPool, with_db, write_tx};
use crate::suppliers::{ImportConnection, lock_supplier};
use crate::{Imported, NetworkStore, NewUpstream, Place, SecretKey, Store, StoreError};

/// The frequencies offered, in seconds: 15 minutes, an hour, 6 hours, a day.
pub const SUBSCRIPTION_INTERVALS: [i64; 4] = [900, 3600, 21_600, 86_400];

/// A subscription, as listed.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SubscriptionRecord {
    pub id: i64,
    pub group_id: i64,
    pub supplier_id: i64,
    pub supplier_name: String,
    pub remote_group_uid: String,
    pub remote_group_name: String,
    /// The level of the local group new upstreams join.
    pub priority: i64,
    pub interval_secs: i64,
    /// The supplier's revision read up to.
    pub cursor: i64,
    /// Which claimed run may update the cursor and result.
    pub run_version: i64,
    pub enabled: bool,
    pub last_run_at: Option<i64>,
    pub next_run_at: i64,
    pub last_error: Option<String>,
    /// The supplier no longer shares the group.
    pub stopped: bool,
    pub created_at: i64,
}

/// Subscription storage shared by SQLite, PostgreSQL and MySQL.
#[derive(Debug, Clone)]
pub struct Subscriptions {
    pool: RepositoryPool,
}

/// Changes committed for one page of a subscription.
#[derive(Debug, Default)]
pub struct SubscriptionPage {
    pub created: usize,
    pub updated: usize,
    pub gone: usize,
    pub failed: Vec<(String, String)>,
}

fn check_interval(secs: i64) -> Result<i64, StoreError> {
    if SUBSCRIPTION_INTERVALS.contains(&secs) {
        Ok(secs)
    } else {
        Err(StoreError::Invalid(format!(
            "a subscription runs every {SUBSCRIPTION_INTERVALS:?} seconds"
        )))
    }
}

const SUBSCRIPTION_SELECT: &str = "SELECT s.*, p.name AS supplier_name
    FROM group_subscriptions s JOIN suppliers p ON p.id = s.supplier_id";

macro_rules! read_subscription {
    ($db:ty, $conn:expr, $id:expr) => {{
        let mut query = QueryBuilder::<$db>::new(SUBSCRIPTION_SELECT);
        query.push(" WHERE s.id = ").push_bind($id);
        query
            .build_query_as::<SubscriptionRecord>()
            .fetch_optional($conn)
            .await?
            .ok_or_else(|| missing_subscription($id))
    }};
}

fn missing_subscription(id: i64) -> StoreError {
    StoreError::NotFound(format!("subscription {id}"))
}

fn subscription_insert_error(error: sqlx::Error) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid("the group already follows that group".into())
        }
        sqlx::Error::Database(db) if db.is_foreign_key_violation() => {
            StoreError::NotFound("group or supplier".into())
        }
        _ => error.into(),
    }
}

impl Subscriptions {
    /// Group `group`'s subscriptions, or every one, oldest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, group: Option<i64>) -> Result<Vec<SubscriptionRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(SUBSCRIPTION_SELECT);
            if let Some(group) = group {
                query.push(" WHERE s.group_id = ").push_bind(group);
            }
            Ok(query
                .push(" ORDER BY s.id")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Subscription `id`.
    ///
    /// # Errors
    /// Fails when it does not exist.
    pub async fn get(&self, id: i64) -> Result<SubscriptionRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            read_subscription!(Db, &mut *conn, id)
        })
    }

    /// Group `group` follows `remote` at supplier `supplier`, every
    /// `interval` seconds, starting now. What it brings joins the group
    /// after its last level as it is now.
    ///
    /// # Errors
    /// Fails on an unknown group or supplier, an interval not offered, or
    /// when the group already follows it.
    pub async fn create(
        &self,
        group: i64,
        supplier: i64,
        remote_uid: &str,
        remote_name: &str,
        interval: i64,
    ) -> Result<SubscriptionRecord, StoreError> {
        let interval = check_interval(interval)?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_groups!(Db, tx, dialect, vec![group]);
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO group_subscriptions
                   (group_id, supplier_id, remote_group_uid, remote_group_name, interval_secs, priority)
                 VALUES (",
            );
            insert
                .push_bind(group)
                .push(", ")
                .push_bind(supplier)
                .push(", ")
                .push_bind(remote_uid)
                .push(", ")
                .push_bind(remote_name)
                .push(", ")
                .push_bind(interval)
                .push(", coalesce((SELECT min(priority) - 1 FROM group_members WHERE group_id = ")
                .push_bind(group)
                .push("), 0))");
            let id: i64 = if matches!(dialect, Dialect::Mysql) {
                insert
                    .build()
                    .execute(&mut *tx)
                    .await
                    .map_err(subscription_insert_error)?;
                sqlx::query_scalar("SELECT CAST(LAST_INSERT_ID() AS SIGNED)")
                    .fetch_one(&mut *tx)
                    .await?
            } else {
                insert
                    .push(" RETURNING id")
                    .build_query_scalar()
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(subscription_insert_error)?
            };
            let sub = read_subscription!(Db, &mut *tx, id)?;
            tx.commit().await?;
            Ok(sub)
        })
    }

    /// Changes its frequency or pauses it; a resumed one runs now.
    ///
    /// # Errors
    /// Fails on an unknown subscription or an interval not offered.
    pub async fn update(
        &self,
        id: i64,
        interval: Option<i64>,
        enabled: Option<bool>,
    ) -> Result<SubscriptionRecord, StoreError> {
        let interval = interval.map(check_interval).transpose()?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query =
                QueryBuilder::<Db>::new("UPDATE group_subscriptions SET next_run_at = CASE WHEN ");
            // MySQL evaluates assignments in order. Read the prior enabled
            // value before assigning the new one.
            let now = dialect.unix_seconds();
            query
                .push_bind(enabled)
                .push(" AND NOT enabled THEN ")
                .push(now)
                .push(" WHEN ")
                .push_bind(interval.is_some())
                .push(" THEN coalesce(last_run_at, ")
                .push(now)
                .push(") + ")
                .push_bind(interval)
                .push(" ELSE next_run_at END, stopped = CASE WHEN ")
                .push_bind(enabled)
                .push(" THEN FALSE ELSE stopped END, interval_secs = coalesce(")
                .push_bind(interval)
                .push(", interval_secs), enabled = coalesce(")
                .push_bind(enabled)
                .push(", enabled) WHERE id = ")
                .push_bind(id);
            query.build().execute(&mut *tx).await?;
            let sub = read_subscription!(Db, &mut *tx, id)?;
            tx.commit().await?;
            Ok(sub)
        })
    }

    /// Stops following; the upstreams it brought stay.
    ///
    /// # Errors
    /// Fails when it does not exist.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM group_subscriptions WHERE id = ");
            if query
                .push_bind(id)
                .build()
                .execute(&mut *conn)
                .await?
                .rows_affected()
                == 0
            {
                return Err(missing_subscription(id));
            }
            Ok(())
        })
    }

    /// The enabled, unstopped subscriptions due now, the most overdue
    /// first, of enabled suppliers.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn due(&self) -> Result<Vec<SubscriptionRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(SUBSCRIPTION_SELECT);
            Ok(query
                .push(" WHERE s.enabled AND NOT s.stopped AND p.enabled AND s.next_run_at <= ")
                .push(dialect.unix_seconds())
                .push(" ORDER BY s.next_run_at, s.id")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Registers a new run if the subscription has not been claimed again
    /// since it was read. A successful run owns `previous + 1`.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn begin_run(&self, id: i64, previous: i64) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "UPDATE group_subscriptions SET run_version = run_version + 1 WHERE id = ",
            );
            let result = query
                .push_bind(id)
                .push(" AND run_version = ")
                .push_bind(previous)
                .build()
                .execute(&mut *conn)
                .await?;
            Ok(result.rows_affected() != 0)
        })
    }

    /// Notes that a run ended: `error` when it failed, `stopped` when the
    /// supplier no longer shares the group, `again_now` when it read all
    /// it may in one run and more is waiting. Returns false if superseded.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn finish(
        &self,
        id: i64,
        version: i64,
        error: Option<&str>,
        stopped: bool,
        again_now: bool,
    ) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = dialect.unix_seconds();
            let mut query =
                QueryBuilder::<Db>::new("UPDATE group_subscriptions SET last_run_at = ");
            let result = query
                .push(now)
                .push(", last_error = ")
                .push_bind(error)
                .push(", stopped = ")
                .push_bind(stopped)
                .push(", next_run_at = CASE WHEN ")
                .push_bind(again_now)
                .push(" THEN ")
                .push(now)
                .push(" ELSE ")
                .push(now)
                .push(" + interval_secs END WHERE id = ")
                .push_bind(id)
                .push(" AND run_version = ")
                .push_bind(version)
                .build()
                .execute(&mut *conn)
                .await?;
            Ok(result.rows_affected() != 0)
        })
    }

    async fn apply_page(
        &self,
        master: &SecretKey,
        sub: &SubscriptionRecord,
        next: i64,
        upstreams: &[(String, NewUpstream)],
        removed: &[String],
    ) -> Result<Option<SubscriptionPage>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            // Lock the parent rows before the subscription, in the same order
            // as edits to group members and deletes that cascade into subscriptions.
            lock_groups!(Db, tx, dialect, vec![sub.group_id]);
            if lock_supplier!(Db, tx, dialect, sub.supplier_id).is_none() {
                return Ok(None);
            }
            let (cursor, singleton) = if matches!(dialect, Dialect::Mysql) {
                ("`cursor`", "`only`")
            } else {
                ("\"cursor\"", "\"only\"")
            };
            // A page may keep its cursor. SQLx's MySQL pool reports matched rows.
            let mut advance = QueryBuilder::<Db>::new("UPDATE group_subscriptions SET ");
            let advanced = advance
                .push(cursor)
                .push(" = ")
                .push_bind(next)
                .push(" WHERE id = ")
                .push_bind(sub.id)
                .push(" AND group_id = ")
                .push_bind(sub.group_id)
                .push(" AND supplier_id = ")
                .push_bind(sub.supplier_id)
                .push(" AND run_version = ")
                .push_bind(sub.run_version)
                .push(" AND ")
                .push(cursor)
                .push(" <= ")
                .push_bind(next)
                .build()
                .execute(&mut *tx)
                .await?;
            if advanced.rows_affected() == 0 {
                return Ok(None);
            }

            let mut page = SubscriptionPage::default();
            let mut placement_changed = false;
            for (uid, upstream) in upstreams {
                let mut skip = QueryBuilder::<Db>::new(
                    "SELECT EXISTS(SELECT 1 FROM supplier_skips WHERE supplier_id = ",
                );
                skip.push_bind(sub.supplier_id)
                    .push(" AND upstream_uid = ")
                    .push_bind(uid)
                    .push(") AND NOT EXISTS(SELECT 1 FROM upstreams WHERE uid = ")
                    .push_bind(uid)
                    .push(")");
                if skip
                    .build_query_scalar::<bool>()
                    .fetch_one(&mut *tx)
                    .await?
                {
                    continue;
                }
                // An individual bad import must leave no writes behind.
                let mut entry = tx.begin().await?;
                let result = async {
                    let imported = entry
                        .import_upstream_in(
                            master,
                            sub.supplier_id,
                            &sub.supplier_name,
                            uid,
                            upstream,
                        )
                        .await?;
                    let mut query = QueryBuilder::<Db>::new(
                        "SELECT EXISTS(SELECT 1 FROM subscription_removed WHERE subscription_id = ",
                    );
                    query
                        .push_bind(sub.id)
                        .push(" AND upstream_id = ")
                        .push_bind(imported.id())
                        .push(")");
                    let removed_here = query
                        .build_query_scalar::<bool>()
                        .fetch_one(&mut *entry)
                        .await?;
                    let joined = !removed_here
                        && current_place!(Db, entry, sub.group_id, imported.id()).is_none();
                    if joined {
                        let place = Place {
                            priority: sub.priority,
                            weight: crate::DEFAULT_PLACE.weight,
                        };
                        add_member!(Db, entry, sub.group_id, imported.id(), place);
                    }
                    Ok::<_, StoreError>((imported, joined))
                }
                .await;
                match result {
                    Ok((imported, joined)) => {
                        entry.commit().await?;
                        placement_changed |= joined;
                        match imported {
                            Imported::Created(_) => page.created += 1,
                            Imported::Updated(_) => page.updated += 1,
                            Imported::Unchanged(_) => {}
                        }
                    }
                    Err(error @ StoreError::Database(_)) => return Err(error),
                    Err(error) => {
                        entry.rollback().await?;
                        page.failed.push((uid.clone(), error.to_string()));
                    }
                }
            }
            if !removed.is_empty() {
                let mut gone = QueryBuilder::<Db>::new("UPDATE upstreams SET origin_gone_at = ");
                gone.push(dialect.unix_seconds())
                    .push(" WHERE origin_supplier_id = ")
                    .push_bind(sub.supplier_id)
                    .push(" AND origin_gone_at IS NULL AND uid IN (");
                dialect.push_json_list(&mut gone, serde_json::json!(removed).to_string(), false);
                page.gone = gone
                    .push(")")
                    .build()
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as usize;
            }
            if placement_changed || page.created + page.updated + page.gone > 0 {
                let mut revision = QueryBuilder::<Db>::new(
                    "UPDATE runtime_versions SET subscription_routes = subscription_routes + 1 WHERE ",
                );
                revision
                    .push(singleton)
                    .push(" = 1")
                    .build()
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(Some(page))
        })
    }
}

impl Store {
    /// Applies a supplier page and advances its cursor in one write transaction.
    /// Returns `None` if the subscription has been deleted or superseded.
    ///
    /// # Errors
    /// Fails when opening, writing, or committing the transaction fails.
    pub async fn apply_subscription_page(
        &self,
        sub: &SubscriptionRecord,
        next: i64,
        upstreams: &[(String, NewUpstream)],
        removed: &[String],
    ) -> Result<Option<SubscriptionPage>, StoreError> {
        self.subscriptions()
            .apply_page(&self.key, sub, next, upstreams, removed)
            .await
    }

    /// Revisions of the auth and subscription routing snapshots.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn runtime_versions(&self, all_routes: bool) -> Result<(i64, i64), StoreError> {
        let mut connection = self.monitor.acquire(&self.pool).await?;
        crate::pool::read_revision(self.revision_query_timeout,
            sqlx::query_as(
                "SELECT auth, subscription_routes + CASE WHEN ? THEN routing_config + sync_counter.rev ELSE 0 END
                 FROM runtime_versions CROSS JOIN sync_counter WHERE runtime_versions.only = 1",
            ).bind(all_routes)
                .fetch_one(&mut *connection)
        ).await
    }

    /// Subscription storage.
    #[must_use]
    pub fn subscriptions(&self) -> Subscriptions {
        Subscriptions {
            pool: self.repository_pool(),
        }
    }
}

impl NetworkStore {
    /// Subscription storage.
    #[must_use]
    pub fn subscriptions(&self) -> Subscriptions {
        Subscriptions {
            pool: self.repository_pool(),
        }
    }

    /// Applies a supplier page and its cursor in the same transaction.
    /// Returns `None` if the subscription is missing, superseded or past this page.
    ///
    /// # Errors
    /// Fails when opening, writing, or committing the transaction fails.
    pub async fn apply_subscription_page(
        &self,
        sub: &SubscriptionRecord,
        next: i64,
        upstreams: &[(String, NewUpstream)],
        removed: &[String],
        master: &SecretKey,
    ) -> Result<Option<SubscriptionPage>, StoreError> {
        self.subscriptions()
            .apply_page(master, sub, next, upstreams, removed)
            .await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    #[tokio::test]
    async fn superseded_run_cannot_apply_a_page_or_write_its_result() {
        let (key, _) = crate::SecretKey::generate().unwrap();
        let store = crate::Store::in_memory(key).await.unwrap();
        let group = store.groups().create("consumer", None).await.unwrap();
        let supplier = store
            .suppliers()
            .create("supplier", "https://example.com", "fl-sync-test-key")
            .await
            .unwrap();
        let subscriptions = store.subscriptions();
        let sub = subscriptions
            .create(group, supplier.id, "remote", "remote", 900)
            .await
            .unwrap();

        let id = sub.id;
        assert!(subscriptions.begin_run(id, 0).await.unwrap());
        assert!(!subscriptions.begin_run(id, 0).await.unwrap());
        assert!(subscriptions.begin_run(id, 1).await.unwrap());
        let current = subscriptions.get(id).await.unwrap();
        let uid = uuid::Uuid::now_v7().to_string();
        let mut upstream = crate::NewUpstream {
            name: "imported".to_owned(),
            protocol: fastllm_protocol::relay::Protocol::OpenAiChat,
            provider: fastllm_providers::Provider::Generic,
            base_url: "https://new.example.com".to_owned(),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: vec![("new-model".to_owned(), None)],
            key: Some("test".to_owned()),
        };
        let page = store
            .apply_subscription_page(&current, 20, &[(uid.clone(), upstream.clone())], &[])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.created, 1);
        assert_eq!(store.runtime_versions(false).await.unwrap().1, 1);
        let mut stale = current;
        stale.run_version = 1;
        upstream.base_url = "https://old.example.com".to_owned();
        assert!(
            store
                .apply_subscription_page(
                    &stale,
                    30,
                    &[(uid.clone(), upstream)],
                    std::slice::from_ref(&uid)
                )
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            !subscriptions
                .finish(id, 1, Some("stale"), true, false)
                .await
                .unwrap()
        );
        assert!(
            subscriptions
                .finish(id, 2, None, false, false)
                .await
                .unwrap()
        );
        let sub = subscriptions.get(id).await.unwrap();
        assert_eq!(sub.cursor, 20);
        assert!(!sub.stopped);
        assert_eq!(sub.last_error, None);
        let upstreams = store.load().await.unwrap();
        assert_eq!(upstreams[0].base_url, "https://new.example.com");
        assert_eq!(store.runtime_versions(false).await.unwrap().1, 1);
    }
    #[tokio::test]
    async fn storage_failure_rolls_back_the_whole_page_and_cursor() {
        let (key, _) = crate::SecretKey::generate().unwrap();
        let store = crate::Store::in_memory(key).await.unwrap();
        let group = store.groups().create("consumer", None).await.unwrap();
        let suppliers = store.suppliers();
        let supplier = suppliers
            .create("supplier", "https://example.com", "fl-sync-test-key")
            .await
            .unwrap();
        let subscriptions = store.subscriptions();
        let sub = subscriptions
            .create(group, supplier.id, "remote", "remote", 900)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_import_key BEFORE INSERT ON upstream_keys
             WHEN EXISTS (SELECT 1 FROM upstreams WHERE id = NEW.upstream_id AND name = 'broken')
             BEGIN SELECT RAISE(ABORT, 'fixture write failed'); END",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        let config = crate::NewUpstream {
            name: "valid".into(),
            protocol: fastllm_protocol::relay::Protocol::OpenAiChat,
            provider: fastllm_providers::Provider::Generic,
            base_url: "https://example.com".into(),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: vec![("model".into(), None)],
            key: Some("test".into()),
        };
        let entries = [
            (uuid::Uuid::now_v7().to_string(), config.clone()),
            (
                uuid::Uuid::now_v7().to_string(),
                crate::NewUpstream {
                    name: "broken".into(),
                    ..config
                },
            ),
        ];
        assert!(matches!(
            store.apply_subscription_page(&sub, 1, &entries, &[]).await,
            Err(crate::StoreError::Database(_))
        ));
        assert_eq!(subscriptions.get(sub.id).await.unwrap().cursor, 0);
        assert!(suppliers.synced(supplier.id).await.unwrap().is_empty());
        assert_eq!(store.runtime_versions(false).await.unwrap().1, 0);
    }
}
