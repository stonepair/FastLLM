//! Native network database migrations and shared runtime operations.

mod billing;
pub(crate) mod logs;
mod reconciliation;
mod settings;
mod settlement;

use std::sync::Arc;

use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::{ConnectOptions, Connection, MySqlPool, PgPool};

use crate::pool::PoolMonitor;
use crate::runtime::lease_ttl;
use crate::{DatabasePoolConfig, DatabasePoolStats, StoreError};

/// Default maximum number of runtime database connections per gateway replica.
pub const DEFAULT_NETWORK_POOL_LIMIT: u32 = 5;

/// A PostgreSQL or MySQL database. Its migrations are independent of SQLite's.
#[derive(Debug, Clone)]
pub struct NetworkStore {
    pool: NetworkPool,
    monitor: Arc<PoolMonitor>,
    revision_query_timeout: Option<std::time::Duration>,
}

#[derive(Debug, Clone)]
enum NetworkPool {
    Postgres(PgPool),
    Mysql(MySqlPool),
}

/// TLS requirements for a network database runtime connection.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseTls {
    /// Use the connection URL and driver defaults.
    #[default]
    FromUrl,
    /// Require TLS with a trusted CA and a matching server hostname.
    VerifyIdentity,
}

enum NetworkOptions {
    Postgres(PgConnectOptions),
    Mysql(MySqlConnectOptions),
}

impl NetworkOptions {
    fn parse(url: &str) -> Result<Self, StoreError> {
        match url.split_once("://").map(|(scheme, _)| scheme) {
            Some("postgres" | "postgresql") => Ok(Self::Postgres(
                url.parse::<PgConnectOptions>()?.disable_statement_logging(),
            )),
            Some("mysql") => Ok(Self::Mysql(
                url.parse::<MySqlConnectOptions>()?
                    .disable_statement_logging(),
            )),
            _ => Err(StoreError::Invalid(
                "expected a PostgreSQL or MySQL database URL".to_owned(),
            )),
        }
    }
    fn runtime(url: &str, tls: DatabaseTls) -> Result<Self, StoreError> {
        Ok(match Self::parse(url)? {
            Self::Postgres(mut options) => {
                if tls == DatabaseTls::VerifyIdentity {
                    options = options.ssl_mode(PgSslMode::VerifyFull);
                }
                if options.get_application_name().is_none() {
                    options = options.application_name("fastllm");
                }
                Self::Postgres(options)
            }
            Self::Mysql(mut options) => {
                if tls == DatabaseTls::VerifyIdentity {
                    options = options.ssl_mode(MySqlSslMode::VerifyIdentity);
                }
                Self::Mysql(options)
            }
        })
    }
}

impl NetworkStore {
    /// Opens a runtime pool with the default per-replica limit.
    /// Apply schema migrations separately with [`Self::migrate`].
    ///
    /// # Errors
    /// Returns an error for an unsupported URL or connection failure.
    pub async fn open(url: &str) -> Result<Self, StoreError> {
        Self::open_with_config(url, DatabasePoolConfig::default(), DatabaseTls::FromUrl).await
    }

    /// Opens a runtime pool with an explicit per-replica connection budget.
    ///
    /// # Errors
    /// Returns an error for a zero limit, an unsupported URL, or connection failure.
    pub async fn open_with_limit(url: &str, max_connections: u32) -> Result<Self, StoreError> {
        Self::open_with_config(
            url,
            DatabasePoolConfig {
                max_connections,
                ..DatabasePoolConfig::default()
            },
            DatabaseTls::FromUrl,
        )
        .await
    }

    /// Opens a runtime pool with explicit connection lifecycle and TLS settings.
    ///
    /// # Errors
    /// Returns an error for invalid settings, an unsupported URL, or connection failure.
    pub async fn open_with_config(
        url: &str,
        config: DatabasePoolConfig,
        tls: DatabaseTls,
    ) -> Result<Self, StoreError> {
        let pool = match NetworkOptions::runtime(url, tls)? {
            NetworkOptions::Postgres(options) => {
                NetworkPool::Postgres(config.options()?.connect_with(options).await?)
            }
            NetworkOptions::Mysql(options) => {
                NetworkPool::Mysql(config.options()?.connect_with(options).await?)
            }
        };
        Ok(Self {
            pool,
            monitor: Arc::default(),
            revision_query_timeout: config.revision_query_timeout,
        })
    }

    pub(crate) fn repository_pool(&self) -> crate::repository::RepositoryPool {
        use crate::repository::RepositoryPool;
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                RepositoryPool::Postgres(pool.clone(), self.monitor.clone())
            }
            NetworkPool::Mysql(pool) => RepositoryPool::Mysql(pool.clone(), self.monitor.clone()),
        }
    }

    /// Billing account records and balances.
    #[must_use]
    pub fn accounts(&self) -> crate::Accounts {
        crate::Accounts::new(self.repository_pool())
    }

    /// Console identities and their account memberships.
    #[must_use]
    pub fn members(&self) -> crate::Members {
        crate::Members::new(self.identities(), self.memberships())
    }

    /// Organizations and their team accounts.
    #[must_use]
    pub fn orgs(&self) -> crate::Orgs {
        crate::Orgs::new(self.repository_pool())
    }

    /// Organization projects and team assignments.
    #[must_use]
    pub fn projects(&self) -> crate::Projects {
        crate::Projects::new(self.repository_pool())
    }

    /// Single-use invitations to team accounts.
    #[must_use]
    pub fn invites(&self) -> crate::Invites {
        crate::Invites::new(self.repository_pool())
    }

    /// Tags on accounts and upstreams.
    #[must_use]
    pub fn tags(&self) -> crate::Tags {
        crate::Tags::new(self.repository_pool())
    }

    /// Account memberships and authorization information.
    #[must_use]
    pub fn memberships(&self) -> crate::Memberships {
        crate::Memberships::new(self.repository_pool())
    }

    /// Console identities and their credentials.
    #[must_use]
    pub fn identities(&self) -> crate::Identities {
        crate::Identities::new(self.repository_pool())
    }

    /// Relay routing groups.
    #[must_use]
    pub fn routing_groups(&self) -> crate::RoutingGroups {
        crate::RoutingGroups::new(self.repository_pool())
    }

    /// Client API key repository, using the deployment's shared master key.
    #[must_use]
    pub fn api_keys(&self, master: &crate::SecretKey) -> crate::ApiKeys {
        crate::ApiKeys::new(self.repository_pool(), master)
    }

    /// Members' personal access tokens.
    #[must_use]
    pub fn access_tokens(&self) -> crate::AccessTokens {
        crate::AccessTokens::new(self.repository_pool())
    }

    /// Keys that authorize distribution feed access.
    #[must_use]
    pub fn sync_keys(&self) -> crate::SyncKeys {
        crate::SyncKeys::new(self.repository_pool())
    }

    /// The upstream feed read by distribution keys.
    #[must_use]
    pub fn sync_feed(&self) -> crate::SyncFeed {
        crate::SyncFeed::new(self.repository_pool())
    }

    /// Refresh tokens and session revocation for the admin UI.
    #[must_use]
    pub fn refresh_tokens(&self) -> crate::RefreshTokens {
        crate::RefreshTokens::new(self.repository_pool())
    }

    /// Administrative audit history.
    #[must_use]
    pub fn audit_log(&self) -> crate::AuditLog {
        crate::AuditLog::new(self.repository_pool())
    }

    /// Returns occupancy and acquisition timings for this pool.
    #[must_use]
    pub fn pool_stats(&self) -> DatabasePoolStats {
        match &self.pool {
            NetworkPool::Postgres(pool) => self.monitor.snapshot("postgres", pool),
            NetworkPool::Mysql(pool) => self.monitor.snapshot("mysql", pool),
        }
    }

    /// Closes the runtime pool and waits for borrowed connections to return.
    pub async fn close(&self) {
        match &self.pool {
            NetworkPool::Postgres(pool) => pool.close().await,
            NetworkPool::Mysql(pool) => pool.close().await,
        }
    }

    /// Applies schema migrations over one direct database connection.
    /// The migration lock belongs to this session, so the URL must bypass
    /// transaction pooling proxies.
    ///
    /// # Errors
    /// Returns an error for an unsupported URL, connection failure, or migration failure.
    pub async fn migrate(direct_url: &str) -> Result<(), StoreError> {
        match NetworkOptions::parse(direct_url)? {
            NetworkOptions::Postgres(options) => {
                let mut connection = options.connect().await?;
                crate::migrations::MigrationSet::Postgres
                    .migrator()?
                    .run(&mut connection)
                    .await?;
                sqlx::query("SELECT pg_advisory_lock(661540073729)")
                    .execute(&mut connection)
                    .await?;
                let result =
                    crate::migrations::upgrade_postgres_log_segments(&mut connection).await;
                sqlx::query("SELECT pg_advisory_unlock(661540073729)")
                    .execute(&mut connection)
                    .await?;
                result?;
            }
            NetworkOptions::Mysql(options) => {
                let mut connection = options.connect().await?;
                crate::migrations::MigrationSet::Mysql
                    .migrator()?
                    .run(&mut connection)
                    .await?;
                let locked: Option<i64> =
                    sqlx::query_scalar("SELECT GET_LOCK(CONCAT('fastllm_fetch_', DATABASE()), 60)")
                        .fetch_one(&mut connection)
                        .await?;
                if locked != Some(1) {
                    return Err(StoreError::Invalid(
                        "could not lock log segment upgrade".into(),
                    ));
                }
                let result = crate::migrations::upgrade_mysql_log_segments(&mut connection).await;
                sqlx::query("SELECT RELEASE_LOCK(CONCAT('fastllm_fetch_', DATABASE()))")
                    .execute(&mut connection)
                    .await?;
                result?;
            }
        }
        Ok(())
    }

    /// Reads the authentication and routing revisions from the database.
    ///
    /// # Errors
    /// Returns a store error if either revision cannot be read.
    pub async fn runtime_versions(&self, all_routes: bool) -> Result<(i64, i64), StoreError> {
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                crate::pool::read_revision(self.revision_query_timeout, sqlx::query_as(
                r#"SELECT auth, subscription_routes + CASE WHEN $1 THEN routing_config + sync_counter.rev ELSE 0 END
                   FROM runtime_versions CROSS JOIN sync_counter WHERE runtime_versions."only" = 1"#,
            )
            .bind(all_routes)
            .fetch_one(&mut *connection)
            ).await
            }
            NetworkPool::Mysql(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                crate::pool::read_revision(self.revision_query_timeout, sqlx::query_as(
                "SELECT auth, subscription_routes + CASE WHEN ? THEN routing_config + sync_counter.rev ELSE 0 END
                 FROM runtime_versions CROSS JOIN sync_counter WHERE runtime_versions.`only` = 1",
            )
            .bind(all_routes)
            .fetch_one(&mut *connection)
            ).await
            }
        }
    }

    /// Claims a lease for an existing upstream, provided it is below its cap.
    ///
    /// # Errors
    /// Returns a store error for an invalid duration or a database failure.
    pub async fn claim_upstream_slot(
        &self,
        upstream: i64,
        owner: &str,
        cap: u32,
        ttl_ms: u64,
    ) -> Result<bool, StoreError> {
        let ttl = lease_ttl(ttl_ms)?;
        let cap = i64::from(cap);
        if cap == 0 {
            return Ok(false);
        }
        // Serialize claims on the upstream row. Locking only existing leases
        // would allow concurrent claims to both see an empty set.
        let affected = match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                let mut tx = connection.begin().await?;
                let row: Option<i64> =
                    sqlx::query_scalar("SELECT id FROM upstreams WHERE id = $1 FOR UPDATE")
                        .bind(upstream)
                        .fetch_optional(&mut *tx)
                        .await?;
                if row.is_none() {
                    return Ok(false);
                }
                let now = pg_millis(&mut tx).await?;
                let result = sqlx::query(
                    "INSERT INTO upstream_slot_leases (owner, upstream_id, expires_at)
                     SELECT $1, $2, $3
                     WHERE (SELECT count(*) FROM upstream_slot_leases
                            WHERE upstream_id = $2 AND expires_at > $4) < $5",
                )
                .bind(owner)
                .bind(upstream)
                .bind(now.saturating_add(ttl))
                .bind(now)
                .bind(cap)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                result.rows_affected()
            }
            NetworkPool::Mysql(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                let mut tx = connection.begin().await?;
                let row: Option<i64> =
                    sqlx::query_scalar("SELECT id FROM upstreams WHERE id = ? FOR UPDATE")
                        .bind(upstream)
                        .fetch_optional(&mut *tx)
                        .await?;
                if row.is_none() {
                    return Ok(false);
                }
                let now = mysql_millis(&mut tx).await?;
                // The first table read after locking the parent establishes
                // the snapshot. A separate SELECT avoids locking the lease
                // index ranges of other upstreams through INSERT ... SELECT.
                let active: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM upstream_slot_leases WHERE upstream_id = ? AND expires_at > ?",
                )
                .bind(upstream)
                .bind(now)
                .fetch_one(&mut *tx)
                .await?;
                if active >= cap {
                    return Ok(false);
                }
                let result = sqlx::query(
                    "INSERT INTO upstream_slot_leases (owner, upstream_id, expires_at)
                     VALUES (?, ?, ?)",
                )
                .bind(owner)
                .bind(upstream)
                .bind(now.saturating_add(ttl))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                result.rows_affected()
            }
        };
        Ok(affected == 1)
    }

    /// Renews a lease that is still live.
    ///
    /// # Errors
    /// Returns a store error for an invalid duration or a database failure.
    pub async fn renew_upstream_slot(&self, owner: &str, ttl_ms: u64) -> Result<bool, StoreError> {
        let ttl = lease_ttl(ttl_ms)?;
        // Read the database clock after acquiring the row lock. A renewal
        // delayed behind another writer must not revive an expired owner.
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                let mut tx = connection.begin().await?;
                let expiry: Option<i64> = sqlx::query_scalar(
                    "SELECT expires_at FROM upstream_slot_leases WHERE owner = $1 FOR UPDATE",
                )
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await?;
                let now = pg_millis(&mut tx).await?;
                if expiry.is_none_or(|at| at <= now) {
                    return Ok(false);
                }
                sqlx::query("UPDATE upstream_slot_leases SET expires_at = $1 WHERE owner = $2")
                    .bind(now.saturating_add(ttl))
                    .bind(owner)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            NetworkPool::Mysql(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                let mut tx = connection.begin().await?;
                let expiry: Option<i64> = sqlx::query_scalar(
                    "SELECT expires_at FROM upstream_slot_leases WHERE owner = ? FOR UPDATE",
                )
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await?;
                let now = mysql_millis(&mut tx).await?;
                if expiry.is_none_or(|at| at <= now) {
                    return Ok(false);
                }
                sqlx::query("UPDATE upstream_slot_leases SET expires_at = ? WHERE owner = ?")
                    .bind(now.saturating_add(ttl))
                    .bind(owner)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
        }
        Ok(true)
    }

    /// Removes expired leases.
    ///
    /// # Errors
    /// Returns a store error if the cleanup fails.
    pub async fn prune_upstream_slots(&self) -> Result<(), StoreError> {
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                sqlx::query("DELETE FROM upstream_slot_leases WHERE expires_at <= floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint")
                    .execute(&mut *connection)
                    .await?;
            }
            NetworkPool::Mysql(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                sqlx::query("DELETE FROM upstream_slot_leases WHERE expires_at <= CAST(UNIX_TIMESTAMP(CURRENT_TIMESTAMP(3)) * 1000 AS SIGNED)")
                    .execute(&mut *connection)
                    .await?;
            }
        }
        Ok(())
    }

    /// Releases a slot by its unique owner.
    ///
    /// # Errors
    /// Returns a store error if the deletion fails.
    pub async fn release_upstream_slot(&self, owner: &str) -> Result<(), StoreError> {
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                sqlx::query("DELETE FROM upstream_slot_leases WHERE owner = $1")
                    .bind(owner)
                    .execute(&mut *connection)
                    .await?;
            }
            NetworkPool::Mysql(pool) => {
                let mut connection = self.monitor.acquire(pool).await?;
                sqlx::query("DELETE FROM upstream_slot_leases WHERE owner = ?")
                    .bind(owner)
                    .execute(&mut *connection)
                    .await?;
            }
        }
        Ok(())
    }
}

async fn pg_millis(conn: &mut sqlx::PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint")
        .fetch_one(conn)
        .await
}

async fn mysql_millis(conn: &mut sqlx::MySqlConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT CAST(UNIX_TIMESTAMP(CURRENT_TIMESTAMP(3)) * 1000 AS SIGNED)")
        .fetch_one(conn)
        .await
}

#[cfg(test)]
mod native_storage_tests;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    async fn assert_pool_limit<DB: sqlx::Database>(pool: &sqlx::Pool<DB>, expected: u32) {
        assert_eq!(pool.options().get_max_connections(), expected);
        let mut held = Vec::new();
        for _ in 0..expected {
            held.push(pool.acquire().await.unwrap());
        }
        assert!(pool.try_acquire().is_none());
    }

    async fn check_migrations_and_pools(env: &str) {
        let url = std::env::var(env).unwrap();
        let (first, second) =
            tokio::join!(NetworkStore::migrate(&url), NetworkStore::migrate(&url));
        first.unwrap();
        second.unwrap();
        let (a, b) = tokio::join!(
            NetworkStore::open(&url),
            NetworkStore::open_with_limit(&url, 3)
        );
        let a = a.unwrap();
        let b = b.unwrap();
        for (store, expected) in [(&a, DEFAULT_NETWORK_POOL_LIMIT), (&b, 3)] {
            match &store.pool {
                NetworkPool::Postgres(pool) => assert_pool_limit(pool, expected).await,
                NetworkPool::Mysql(pool) => assert_pool_limit(pool, expected).await,
            }
        }
        a.runtime_versions(true).await.unwrap();
        assert!(a.pool_stats().acquire.count > 0);
        a.close().await;
        assert!(matches!(
            a.runtime_versions(true).await,
            Err(StoreError::Database(sqlx::Error::PoolClosed))
        ));
        b.close().await;
    }

    async fn check_upstream_leases(env: &str) {
        let url = std::env::var(env).unwrap();
        NetworkStore::migrate(&url).await.unwrap();
        let (a, b) = tokio::join!(NetworkStore::open(&url), NetworkStore::open(&url));
        let a = a.unwrap();
        let b = b.unwrap();
        let initial = a.runtime_versions(true).await.unwrap();
        let uid = uuid::Uuid::now_v7().to_string();
        let upstream = match &a.pool {
            NetworkPool::Postgres(pool) => {
                assert_eq!(
                    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users WHERE platform")
                        .fetch_one(pool)
                        .await
                        .unwrap(),
                    1
                );
                sqlx::query_scalar(
                    "INSERT INTO upstreams(uid,name,protocol,base_url) VALUES ($1,$1,'openai_chat','http://localhost') RETURNING id",
                )
                .bind(&uid)
                .fetch_one(pool)
                .await
                .unwrap()
            }
            NetworkPool::Mysql(pool) => {
                assert_eq!(
                    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users WHERE platform")
                        .fetch_one(pool)
                        .await
                        .unwrap(),
                    1
                );
                let id = sqlx::query(
                    "INSERT INTO upstreams(uid,name,protocol,base_url) VALUES (?,?,'openai_chat','http://localhost')",
                )
                .bind(&uid)
                .bind(&uid)
                .execute(pool)
                .await
                .unwrap()
                .last_insert_id();
                i64::try_from(id).unwrap()
            }
        };
        assert_eq!(b.runtime_versions(true).await.unwrap().1, initial.1 + 1);
        let key = crate::SecretKey::generate().unwrap().0;
        let writer = crate::GatewayStore::Network(a.clone(), key.clone());
        let reader = crate::GatewayStore::Network(b.clone(), key);
        crate::runtime::tests::check_lease_duration(
            &writer,
            &a.repository_pool(),
            upstream,
            &format!("{uid}-duration"),
        )
        .await;
        let owners =
            crate::runtime::tests::claim_slots_concurrently(&writer, &reader, upstream, &uid).await;
        assert!(b.renew_upstream_slot(&owners[0], 30_000).await.unwrap());

        // Set the expiry explicitly so the test does not depend on elapsed time.
        match &a.pool {
            NetworkPool::Postgres(pool) => {
                sqlx::query("UPDATE upstream_slot_leases SET expires_at = 0 WHERE owner = $1")
                    .bind(&owners[0])
                    .execute(pool)
                    .await
                    .unwrap();
            }
            NetworkPool::Mysql(pool) => {
                sqlx::query("UPDATE upstream_slot_leases SET expires_at = 0 WHERE owner = ?")
                    .bind(&owners[0])
                    .execute(pool)
                    .await
                    .unwrap();
            }
        }
        assert!(!b.renew_upstream_slot(&owners[0], 30_000).await.unwrap());
        let replacement = format!("{uid}-replacement");
        assert!(
            b.claim_upstream_slot(upstream, &replacement, 4, 30_000)
                .await
                .unwrap()
        );
        a.release_upstream_slot(&owners[0]).await.unwrap();
        a.prune_upstream_slots().await.unwrap();
        assert!(
            !a.claim_upstream_slot(upstream, &uid, 4, 30_000)
                .await
                .unwrap()
        );
        for owner in owners.iter().skip(1).chain(std::iter::once(&replacement)) {
            b.release_upstream_slot(owner).await.unwrap();
        }
        match &a.pool {
            NetworkPool::Postgres(pool) => {
                sqlx::query("DELETE FROM upstreams WHERE id = $1")
                    .bind(upstream)
                    .execute(pool)
                    .await
                    .unwrap();
            }
            NetworkPool::Mysql(pool) => {
                sqlx::query("DELETE FROM upstreams WHERE id = ?")
                    .bind(upstream)
                    .execute(pool)
                    .await
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_POSTGRES_URL for a disposable database"]
    async fn postgres_migrations_and_pools() {
        check_migrations_and_pools("FASTLLM_TEST_POSTGRES_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_MYSQL_URL for a disposable database"]
    async fn mysql_migrations_and_pools() {
        check_migrations_and_pools("FASTLLM_TEST_MYSQL_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_POSTGRES_URL for a disposable database"]
    async fn postgres_upstream_leases() {
        check_upstream_leases("FASTLLM_TEST_POSTGRES_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_MYSQL_URL for a disposable database"]
    async fn mysql_upstream_leases() {
        check_upstream_leases("FASTLLM_TEST_MYSQL_URL").await;
    }

    #[test]
    fn strict_tls_checks_hostnames_for_both_drivers() {
        let pg = NetworkOptions::runtime(
            "postgres://localhost/db?sslmode=disable",
            DatabaseTls::VerifyIdentity,
        )
        .unwrap();
        let mysql = NetworkOptions::runtime(
            "mysql://localhost/db?ssl-mode=disabled",
            DatabaseTls::VerifyIdentity,
        )
        .unwrap();
        assert!(
            matches!(pg, NetworkOptions::Postgres(opts) if matches!(opts.get_ssl_mode(), PgSslMode::VerifyFull))
        );
        assert!(
            matches!(mysql, NetworkOptions::Mysql(opts) if matches!(opts.get_ssl_mode(), MySqlSslMode::VerifyIdentity))
        );
    }

    #[tokio::test]
    async fn network_pool_rejects_a_zero_limit_before_connecting() {
        let result = NetworkStore::open_with_limit("postgres://unused", 0).await;
        assert!(matches!(result, Err(StoreError::Invalid(message)) if message.contains("max > 0")));
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database and a PgBouncer transaction pool"]
    async fn postgres_reuses_prepared_queries_across_pgbouncer_backends() {
        let direct = std::env::var("FASTLLM_TEST_PGBOUNCER_MIGRATION_URL").unwrap();
        let proxy = std::env::var("FASTLLM_TEST_PGBOUNCER_URL").unwrap();
        let mut inspect = direct
            .parse::<PgConnectOptions>()
            .unwrap()
            .connect()
            .await
            .unwrap();
        let has_schema = "SELECT to_regclass('runtime_versions') IS NOT NULL";
        let before: bool = sqlx::query_scalar(has_schema)
            .fetch_one(&mut inspect)
            .await
            .unwrap();
        let app = NetworkStore::open_with_limit(&proxy, 1).await.unwrap();
        let after: bool = sqlx::query_scalar(has_schema)
            .fetch_one(&mut inspect)
            .await
            .unwrap();
        assert_eq!(
            before, after,
            "opening the runtime pool must not run migrations"
        );
        drop(inspect);
        NetworkStore::migrate(&direct).await.unwrap();
        let blocker = NetworkStore::open_with_limit(&proxy, 2).await.unwrap();
        let (NetworkPool::Postgres(client), NetworkPool::Postgres(other)) =
            (&app.pool, &blocker.pool)
        else {
            panic!("expected PostgreSQL pools");
        };
        let backend_pid = "SELECT pg_backend_pid()";
        let prepared = "SELECT $1::bigint + 1";
        let revision = app.runtime_versions(true).await.unwrap();
        let first: i32 = sqlx::query_scalar(backend_pid)
            .fetch_one(client)
            .await
            .unwrap();
        let value: i64 = sqlx::query_scalar(prepared)
            .bind(40_i64)
            .fetch_one(client)
            .await
            .unwrap();
        assert_eq!(value, 41);

        // Retain the first backend so the application connection must use
        // another one. Both server connections may already be warm.
        let mut occupied = other.begin().await.unwrap();
        let held: i32 = sqlx::query_scalar(backend_pid)
            .fetch_one(&mut *occupied)
            .await
            .unwrap();
        if held != first {
            let mut first_backend = other.begin().await.unwrap();
            let retained: i32 = sqlx::query_scalar(backend_pid)
                .fetch_one(&mut *first_backend)
                .await
                .unwrap();
            assert_eq!(retained, first);
            occupied.rollback().await.unwrap();
            occupied = first_backend;
        }
        let second: i32 = sqlx::query_scalar(backend_pid)
            .fetch_one(client)
            .await
            .unwrap();
        assert_ne!(second, first);
        let value: i64 = sqlx::query_scalar(prepared)
            .bind(41_i64)
            .fetch_one(client)
            .await
            .unwrap();
        assert_eq!(value, 42);
        assert_eq!(app.runtime_versions(true).await.unwrap(), revision);
        occupied.rollback().await.unwrap();
    }
}
