//! The database handle: opens SQLite, runs migrations, and hands out the
//! per-table stores ([`Store::billing`], [`Store::members`], ...)
//! that share its connection pool.

use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};

use crate::crypto::SecretKey;
use crate::error::StoreError;
use crate::pool::PoolMonitor;
use crate::{DatabasePoolConfig, DatabasePoolStats};

/// The SQLite database: upstreams are stored on it directly, every other
/// table through the store its accessors return.
#[derive(Debug, Clone)]
pub struct Store {
    pub(crate) pool: SqlitePool,
    pub(crate) key: SecretKey,
    pub(crate) monitor: Arc<PoolMonitor>,
    pub(crate) revision_query_timeout: Option<std::time::Duration>,
}

impl Store {
    /// Opens (creating if needed) the database at `path` and applies
    /// pending migrations.
    ///
    /// # Errors
    /// Fails when the file cannot be opened or a migration fails.
    pub async fn open(path: &Path, key: SecretKey) -> Result<Self, StoreError> {
        Self::open_with_pool_config(path, key, DatabasePoolConfig::sqlite()).await
    }

    /// Opens SQLite with explicit connection acquisition and lifecycle settings.
    ///
    /// # Errors
    /// Fails on invalid pool settings, opening the file or applying migrations.
    pub async fn open_with_pool_config(
        path: &Path,
        key: SecretKey,
        config: DatabasePoolConfig,
    ) -> Result<Self, StoreError> {
        if config.max_connections != 1 {
            return Err(StoreError::Invalid(
                "SQLite requires exactly one connection per process".into(),
            ));
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            // WAL lets the admin API write while snapshots are being read.
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5));
        Self::connect(
            options,
            key,
            config.options()?,
            config.revision_query_timeout,
        )
        .await
    }

    /// In-memory database, for tests.
    ///
    /// # Errors
    /// Fails when a migration fails.
    pub async fn in_memory(key: SecretKey) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
        // The memory database belongs to one connection. Keep it alive and
        // avoid cancellation during a checkout ping dropping the only copy.
        let config = DatabasePoolConfig::sqlite()
            .options()?
            .idle_timeout(None)
            .max_lifetime(None)
            .test_before_acquire(false);
        Self::connect(options, key, config, None).await
    }

    async fn connect(
        options: SqliteConnectOptions,
        key: SecretKey,
        config: sqlx::sqlite::SqlitePoolOptions,
        revision_query_timeout: Option<std::time::Duration>,
    ) -> Result<Self, StoreError> {
        let pool = config.connect_with(options).await?;
        crate::migrations::MigrationSet::Sqlite
            .migrator()?
            .run(&pool)
            .await?;
        {
            let mut connection = pool.acquire().await?;
            sqlx::query("BEGIN IMMEDIATE")
                .execute(&mut *connection)
                .await?;
            if let Err(error) =
                crate::migrations::upgrade_sqlite_log_segments(&mut connection).await
            {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                return Err(error);
            }
            sqlx::query("COMMIT").execute(&mut *connection).await?;
        }
        let store = Self {
            pool,
            key,
            monitor: Arc::default(),
            revision_query_timeout,
        };
        // Needs the master key, so it cannot be a SQL migration. It
        // records each upstream it makes in the audit log.
        store.split_upstreams().await?;
        store.refresh_hints().await?;
        Ok(store)
    }

    /// Returns current pool occupancy and measured acquisition times.
    #[must_use]
    pub fn pool_stats(&self) -> DatabasePoolStats {
        self.monitor.snapshot("sqlite", &self.pool)
    }

    /// Closes the pool and waits for borrowed connections to return.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// A key for `purpose` derived from the master key (see
    /// [`SecretKey::derive`]), so other subsystems get stable secrets that
    /// survive restarts without the operator configuring each one.
    #[must_use]
    pub fn derive_key(&self, purpose: &[u8]) -> [u8; 32] {
        self.key.derive(purpose)
    }

    /// An independent encryption key for purpose-scoped shared state.
    #[must_use]
    pub fn derive_secret(&self, purpose: &[u8]) -> SecretKey {
        self.key.derived(purpose)
    }

    /// Users, balances and prices, in the same database.
    #[must_use]
    pub fn billing(&self) -> crate::Billing {
        crate::Billing::new(self.pool.clone(), self.monitor.clone(), self.accounts())
    }

    /// Audit log of administrative actions, in the same database.
    #[must_use]
    pub fn audit_log(&self) -> crate::AuditLog {
        crate::AuditLog::new(self.repository_pool())
    }

    /// Request logs, in the same database.
    #[must_use]
    pub fn request_logs(&self) -> crate::RequestLogs {
        crate::RequestLogs::new(self.repository_pool())
    }

    /// Console members (people who sign in), in the same database.
    #[must_use]
    pub fn members(&self) -> crate::Members {
        crate::Members::new(self.identities(), self.memberships())
    }

    /// Billing account records and balances.
    #[must_use]
    pub fn accounts(&self) -> crate::Accounts {
        crate::Accounts::new(self.repository_pool())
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

    /// Projects, in organizations, in the same database.
    #[must_use]
    pub fn projects(&self) -> crate::Projects {
        crate::Projects::new(self.repository_pool())
    }

    /// Organizations, above team accounts, in the same database.
    #[must_use]
    pub fn orgs(&self) -> crate::Orgs {
        crate::Orgs::new(self.repository_pool())
    }

    /// Invitations to join team accounts, in the same database.
    #[must_use]
    pub fn invites(&self) -> crate::Invites {
        crate::Invites::new(self.repository_pool())
    }

    pub(crate) fn repository_pool(&self) -> crate::repository::RepositoryPool {
        crate::repository::RepositoryPool::Sqlite(self.pool.clone(), self.monitor.clone())
    }

    /// Members' personal access tokens, in the same database.
    #[must_use]
    pub fn access_tokens(&self) -> crate::AccessTokens {
        crate::AccessTokens::new(self.repository_pool())
    }

    /// Distribution keys: what other sites read upstreams with.
    #[must_use]
    pub fn sync_keys(&self) -> crate::SyncKeys {
        crate::SyncKeys::new(self.repository_pool())
    }

    /// Tags on accounts, in the same database.
    #[must_use]
    pub fn tags(&self) -> crate::Tags {
        crate::Tags::new(self.repository_pool())
    }

    /// Upstream groups, in the same database.
    #[must_use]
    pub fn groups(&self) -> crate::Groups {
        crate::Groups::new(self.pool.clone(), self.routing_groups())
    }

    /// Relay routing groups.
    #[must_use]
    pub fn routing_groups(&self) -> crate::RoutingGroups {
        crate::RoutingGroups::new(self.repository_pool())
    }

    /// Client API keys for the relay endpoints, in the same database.
    #[must_use]
    pub fn api_keys(&self) -> crate::ApiKeys {
        crate::ApiKeys::new(self.repository_pool(), &self.key)
    }

    /// For tests: the sealed bytes stored for API key `id`'s secret.
    #[doc(hidden)]
    pub async fn raw_api_key_secret_for_test(&self, id: i64) -> Vec<u8> {
        sqlx::query_scalar::<_, Option<Vec<u8>>>("SELECT secret FROM api_keys WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// For tests: drops API key `id`'s stored secret, as API keys made
    /// before migration 0030 have none.
    #[doc(hidden)]
    pub async fn forget_api_key_secret_for_test(&self, id: i64) {
        let _ = sqlx::query("UPDATE api_keys SET secret = NULL WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await;
    }

    /// Platform, account and personal settings, in the same database.
    #[must_use]
    pub fn settings(&self) -> crate::SettingsStore {
        crate::SettingsStore::new(self.pool.clone())
    }

    /// Refresh tokens for admin UI logins, in the same database.
    #[must_use]
    pub fn refresh_tokens(&self) -> crate::RefreshTokens {
        crate::RefreshTokens::new(self.repository_pool())
    }
}
