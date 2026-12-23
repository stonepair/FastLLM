//! Client API keys for the relay endpoints.
//!
//! See SQLite migration 0004. An API key is [`PREFIX`] followed by
//! 48 base62 characters. It is looked up by its SHA-256; the secret itself
//! is also kept, sealed under a key derived from the master key, so the
//! console can copy it again (migration 0030). The relay checks API keys
//! against an in-memory snapshot ([`ApiKeys::load_active`]), never
//! against the database per request.

use std::collections::HashMap;

use sqlx::{FromRow, SqlitePool};

use crate::error::StoreError;
use crate::repository::RepositoryPool;
use crate::secret::{SecretHash, generate_with, hint_with};

pub(crate) mod storage;
pub(crate) use storage::load_active_keys;

/// Every API key starts with this, so leaked API keys are easy to recognise
/// (by people and by secret scanners).
pub const PREFIX: &str = "sk-fastllm-";

/// Which upstreams an API key may be routed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiKeyScope {
    /// Only upstreams in these groups (ids, ascending). Empty means none:
    /// an API key whose groups were all deleted can use nothing. API keys that
    /// could use every upstream are gone (migration 0028).
    Groups(Vec<i64>),
}

/// An account or group with API keys, for picking which API keys to see:
/// what the list's filters search rather than load in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyHolder {
    pub id: i64,
    pub name: String,
    /// API keys billed to the account, or bound to the group.
    pub api_keys: i64,
    /// An account's `personal` or `team`; `None` for a group.
    pub kind: Option<String>,
}

/// An API key as listed for administration. Never includes the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyRecord {
    pub id: i64,
    /// Short public id, `key_` and ten hex digits: what the console's
    /// links use. Set by the database on insert; never changes.
    pub sid: String,
    pub name: String,
    /// Last four characters, e.g. `…a1B2`.
    pub hint: String,
    pub enabled: bool,
    /// Unix seconds; `None` never expires.
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub scope: ApiKeyScope,
    /// Who pays for this API key's requests; `None`: not billed.
    pub user_id: Option<i64>,
    /// micro-USD this API key may spend in total; `None`: no cap.
    pub spend_limit: Option<i64>,
    /// micro-USD spent so far (settled; recent requests may be pending).
    pub spent: i64,
    /// Most requests per minute; `None`: no limit.
    pub rpm_limit: Option<u32>,
    /// Most tokens (input plus output) per minute; `None`: no limit.
    pub tpm_limit: Option<u64>,
    /// Period cap: `(day|week|month, micro-USD)`; `None`: none.
    pub period_quota: Option<(fastllm_core::quota::Period, i64)>,
    /// Spent in the period that began at `period_start`.
    pub period_spent: i64,
    pub period_start: i64,
    /// The customer member who created the API key, whose quota it counts
    /// against; `None` for API keys the platform made.
    pub member_id: Option<i64>,
    /// Its secret is kept, so it can be copied again ([`ApiKeys::secret`]);
    /// false for API keys made before migration 0030.
    pub copyable: bool,
    /// The project it belongs to, whose budget it counts against; set when
    /// it is made, never changed.
    pub project_id: Option<i64>,
}

/// A newly created API key: its record and the secret, which is shown once
/// and cannot be recovered afterwards.
#[derive(Clone)]
pub struct CreatedApiKey {
    pub record: ApiKeyRecord,
    pub api_key: String,
}

impl std::fmt::Debug for CreatedApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedApiKey")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

/// An API key the relay may accept, as held in the routing snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveApiKey {
    pub id: i64,
    pub hash: SecretHash,
    /// Unix seconds; `None` never expires.
    pub expires_at: Option<i64>,
    pub scope: ApiKeyScope,
    /// Most requests per minute; `None`: no limit.
    pub rpm_limit: Option<u32>,
    /// Most tokens (input plus output) per minute; `None`: no limit.
    pub tpm_limit: Option<u64>,
    /// The account that owns the API key, with its limits, which bound all
    /// of the account's API keys together. `None` for unowned API keys.
    pub account: Option<AccountLimits>,
    /// The project it belongs to, if any.
    pub project: Option<i64>,
}

/// An account's per-minute limits, as the relay's snapshot holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountLimits {
    pub id: i64,
    pub rpm_limit: Option<u32>,
    pub tpm_limit: Option<u64>,
}

#[derive(FromRow)]
pub(crate) struct ActiveApiKeyRow {
    id: i64,
    token_hash: Vec<u8>,
    expires_at: Option<i64>,
    rpm_limit: Option<i64>,
    tpm_limit: Option<i64>,
    user_id: Option<i64>,
    project_id: Option<i64>,
    user_rpm: Option<i64>,
    user_tpm: Option<i64>,
}

impl ActiveApiKeyRow {
    pub(crate) fn into_active(
        self,
        groups: &HashMap<i64, Vec<i64>>,
    ) -> Result<ActiveApiKey, StoreError> {
        let rpm = |value: Option<i64>| value.map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        let tpm = |value: Option<i64>| value.map(|n| u64::try_from(n).unwrap_or(u64::MAX));
        Ok(ActiveApiKey {
            id: self.id,
            hash: self
                .token_hash
                .try_into()
                .map_err(|_| StoreError::Invalid("API key hash is not 32 bytes".to_owned()))?,
            expires_at: self.expires_at,
            scope: scope_of(groups, self.id),
            rpm_limit: rpm(self.rpm_limit),
            tpm_limit: tpm(self.tpm_limit),
            account: self.user_id.map(|id| AccountLimits {
                id,
                rpm_limit: rpm(self.user_rpm),
                tpm_limit: tpm(self.user_tpm),
            }),
            project: self.project_id,
        })
    }
}

/// API key storage, on the [`Store`](crate::Store) database.
#[derive(Debug, Clone)]
pub struct ApiKeys {
    pool: RepositoryPool,
    /// Seals and opens stored secrets.
    secrets: crate::crypto::SecretKey,
}

/// What an API key's stored secret is sealed under, derived from the master
/// key. Still "api-token-secrets", the name from before API tokens were
/// called API keys: a new purpose would leave stored secrets unreadable.
pub(crate) const SECRET_PURPOSE: &[u8] = b"api-token-secrets";

/// Refuses an API key without a group.
fn check_scope(scope: &ApiKeyScope) -> Result<(), StoreError> {
    match scope {
        ApiKeyScope::Groups(g) if g.is_empty() => Err(StoreError::Invalid(
            "an API key must be limited to at least one group".into(),
        )),
        ApiKeyScope::Groups(_) => Ok(()),
    }
}

impl ApiKeys {
    pub(crate) fn new(pool: RepositoryPool, master: &crate::crypto::SecretKey) -> Self {
        Self {
            pool,
            secrets: master.derived(SECRET_PURPOSE),
        }
    }

    /// For tests: an API key that reaches every upstream existing now, through
    /// a group (named after the API key) holding all of them, billed to a
    /// postpaid account named after the group. Every model those upstreams
    /// serve that has no price yet is priced at zero, so requests are
    /// billed (as all are) without the test setting prices; except models
    /// named `unpriced…` and those with an installed catalog price, for tests of
    /// pricing itself. API keys must be limited
    /// to groups and billed, and most tests only need one that works.
    ///
    /// # Errors
    /// See [`create_scoped`](Self::create_scoped).
    #[doc(hidden)]
    pub async fn create_for_test(
        &self,
        name: &str,
        expires_at: Option<i64>,
    ) -> Result<CreatedApiKey, StoreError> {
        let pool = self.sqlite_fixture_pool()?;
        let groups = crate::Groups::new(pool.clone(), crate::RoutingGroups::new(self.pool.clone()));
        let group = format!("all-{name}").replace(' ', "-");
        let account = self
            .account_for_test(&format!("acct-{group}").chars().take(64).collect::<String>())
            .await?;
        let gid = groups.create(&group, None).await?;
        let upstreams: Vec<i64> = sqlx::query_scalar("SELECT id FROM upstreams")
            .fetch_all(pool)
            .await?;
        for ch in upstreams {
            groups
                .add_upstream(
                    &crate::GroupRef::Id(gid),
                    &crate::UpstreamRef::Id(ch),
                    crate::DEFAULT_PLACE,
                )
                .await?;
        }
        sqlx::query("INSERT OR IGNORE INTO account_groups (account_id, group_id) VALUES (?, ?)")
            .bind(account)
            .bind(gid)
            .execute(pool)
            .await?;
        let (_, catalog) = crate::Pricing::new(self.pool.clone()).catalog().await?;
        let catalog: std::collections::HashSet<_> = catalog
            .into_iter()
            .flatten()
            .map(|entry| entry.price.model)
            .collect();
        let models: Vec<String> = sqlx::query_scalar("SELECT DISTINCT model FROM upstream_models")
            .fetch_all(pool)
            .await?;
        for m in models
            .into_iter()
            .filter(|m| !m.starts_with("unpriced") && !catalog.contains(m))
        {
            sqlx::query("INSERT OR IGNORE INTO model_prices (model) VALUES (?)")
                .bind(m)
                .execute(pool)
                .await?;
        }
        self.create_scoped(name, expires_at, &ApiKeyScope::Groups(vec![gid]), account)
            .await
    }

    /// For tests: replaces API key `id`'s secret with `secret`, so a
    /// test can send a fixed string.
    ///
    /// # Errors
    /// Fails on a database error.
    #[doc(hidden)]
    pub async fn set_secret_for_test(&self, id: i64, secret: &str) -> Result<(), StoreError> {
        let pool = self.sqlite_fixture_pool()?;
        sqlx::query("UPDATE api_keys SET token_hash = ?, hint = ?, secret = NULL WHERE id = ?")
            .bind(crate::secret::hash(secret).as_slice())
            .bind(hint(secret))
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// For tests: an API key bound to `groups`, billed to a postpaid
    /// account named `account` that may use them, with `models` priced at
    /// zero: for tests that place upstreams in groups of their own, or add
    /// them after the API key.
    ///
    /// # Errors
    /// See [`create_scoped`](Self::create_scoped).
    #[doc(hidden)]
    pub async fn create_in_groups_for_test(
        &self,
        name: &str,
        account: &str,
        groups: &[i64],
        models: &[&str],
    ) -> Result<CreatedApiKey, StoreError> {
        let pool = self.sqlite_fixture_pool()?;
        let account = self.account_for_test(account).await?;
        for g in groups {
            sqlx::query(
                "INSERT OR IGNORE INTO account_groups (account_id, group_id) VALUES (?, ?)",
            )
            .bind(account)
            .bind(g)
            .execute(pool)
            .await?;
        }
        for m in models {
            sqlx::query("INSERT OR IGNORE INTO model_prices (model) VALUES (?)")
                .bind(m)
                .execute(pool)
                .await?;
        }
        self.create_scoped(name, None, &ApiKeyScope::Groups(groups.to_vec()), account)
            .await
    }

    /// For tests: a postpaid account named `name` (made if missing), to
    /// bill API keys to.
    ///
    /// # Errors
    /// Fails on a database error.
    #[doc(hidden)]
    pub async fn account_for_test(&self, name: &str) -> Result<i64, StoreError> {
        let pool = self.sqlite_fixture_pool()?;
        sqlx::query(
            "INSERT INTO users (name, billing) VALUES (?, 'postpaid') ON CONFLICT (name) DO NOTHING",
        )
        .bind(name)
        .execute(pool)
        .await?;
        Ok(sqlx::query_scalar("SELECT id FROM users WHERE name = ?")
            .bind(name)
            .fetch_one(pool)
            .await?)
    }

    fn sqlite_fixture_pool(&self) -> Result<&SqlitePool, StoreError> {
        match &self.pool {
            RepositoryPool::Sqlite(pool, _) => Ok(pool),
            _ => Err(StoreError::Invalid(
                "API key fixture helpers require SQLite".into(),
            )),
        }
    }
}

/// A fresh API key: [`PREFIX`] and [`RANDOM_LEN`](crate::secret::RANDOM_LEN) uniform base62 characters.
fn generate() -> Result<String, StoreError> {
    generate_with(PREFIX)
}

fn hint(api_key: &str) -> String {
    hint_with(PREFIX, api_key)
}

/// API key scopes are represented by their bound groups.
fn scope_of(groups: &HashMap<i64, Vec<i64>>, id: i64) -> ApiKeyScope {
    ApiKeyScope::Groups(groups.get(&id).cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::secret::hash;
    use crate::{SecretKey, Store};

    async fn api_keys() -> ApiKeys {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
            .api_keys()
    }

    #[test]
    fn generated_api_keys_have_the_expected_shape() {
        let a = generate().unwrap();
        let b = generate().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), PREFIX.len() + crate::secret::RANDOM_LEN);
        assert!(a.starts_with(PREFIX));
        assert!(a[PREFIX.len()..].bytes().all(|c| c.is_ascii_alphanumeric()));
    }

    #[tokio::test]
    async fn create_list_and_secret_shown_once() {
        let t = api_keys().await;
        let created = t.create_for_test("  ci  ", None).await.unwrap();
        assert!(created.api_key.starts_with(PREFIX));
        assert_eq!(created.record.name, "ci");
        assert!(created.record.enabled);
        let random = &created.api_key[PREFIX.len()..];
        assert_eq!(
            created.record.hint,
            format!("{PREFIX}{}...{}", &random[..3], &random[random.len() - 4..])
        );
        assert!(!format!("{created:?}").contains(&created.api_key));

        let listed = t.list().await.unwrap();
        assert_eq!(listed, vec![created.record.clone()]);
        // The secret is not in the database, only its digest.
        let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM api_keys")
            .fetch_one(t.sqlite_fixture_pool().unwrap())
            .await
            .unwrap();
        assert_eq!(stored, hash(&created.api_key));
    }

    #[tokio::test]
    async fn active_api_keys_exclude_disabled_and_expired() {
        let t = api_keys().await;
        let live = t.create_for_test("live", None).await.unwrap();
        let off = t.create_for_test("off", None).await.unwrap();
        let soon = t.create_for_test("soon", Some(i64::MAX / 2)).await.unwrap();
        t.set_enabled(off.record.id, false).await.unwrap();
        sqlx::query("UPDATE api_keys SET expires_at = unixepoch() - 1 WHERE id = ?")
            .bind(soon.record.id)
            .execute(t.sqlite_fixture_pool().unwrap())
            .await
            .unwrap();
        let active = t.load_active().await.unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, live.record.id);
        assert_eq!(active[0].hash, hash(&live.api_key));
    }

    #[tokio::test]
    async fn validation_and_missing_api_keys() {
        let t = api_keys().await;
        assert!(matches!(
            t.create_for_test(" ", None).await,
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            t.create_for_test(&"x".repeat(101), None).await,
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            t.create_for_test("past", Some(1)).await,
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(t.delete(42).await, Err(StoreError::NotFound(_))));
        assert!(matches!(
            t.set_enabled(42, true).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn every_api_key_needs_a_group() {
        let t = api_keys().await;
        let acct = t.account_for_test("acme").await.unwrap();
        assert!(matches!(
            t.create_scoped("x", None, &ApiKeyScope::Groups(vec![]), acct)
                .await,
            Err(StoreError::Invalid(_))
        ));
        let id = t.create_for_test("x", None).await.unwrap().record.id;
        // The database refuses the old every-upstream scope outright.
        assert!(
            sqlx::query("UPDATE api_keys SET scope = 'all' WHERE id = ?")
                .bind(id)
                .execute(t.sqlite_fixture_pool().unwrap())
                .await
                .is_err()
        );
    }

    /// Runs the migrations before `version`, lets `seed` write rows as an
    /// older build would, then runs the rest.
    async fn migrate_around(version: i64, seed: &'static str) -> SqlitePool {
        migrate_between(version, i64::MAX, seed).await
    }

    /// As [`migrate_around`], running the later migrations only up to
    /// (not including) `until`: to see one migration's effect before a
    /// later one changes the rows again.
    async fn migrate_between(version: i64, until: i64, seed: &'static str) -> SqlitePool {
        use std::str::FromStr;
        let opts = sqlx::sqlite::SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        let mut before = crate::migrations::MigrationSet::Sqlite.migrator().unwrap();
        let later: Vec<_> = before
            .migrations
            .iter()
            .filter(|m| m.version >= version && m.version < until)
            .cloned()
            .collect();
        before.migrations = before
            .migrations
            .iter()
            .filter(|m| m.version < version)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        before.run(&pool).await.unwrap();
        sqlx::raw_sql(seed).execute(&pool).await.unwrap();
        let mut rest = crate::migrations::MigrationSet::Sqlite.migrator().unwrap();
        rest.migrations = later.into();
        rest.set_ignore_missing(true).run(&pool).await.unwrap();
        pool
    }

    /// Applies migration 0039 (short ids) alone, for tests that stop
    /// before later migrations but read with today's code.
    async fn with_short_ids(pool: &SqlitePool) {
        let mut m = crate::migrations::MigrationSet::Sqlite.migrator().unwrap();
        m.migrations = m
            .migrations
            .iter()
            .filter(|m| m.version == 39)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        m.set_ignore_missing(true).run(pool).await.unwrap();
        // Today's code also reads the project column of 0047.
        sqlx::query("ALTER TABLE api_keys ADD COLUMN project_id INTEGER")
            .execute(pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn migration_0014_disables_all_channel_api_keys_and_says_so() {
        let pool = migrate_around(
            14,
            "INSERT INTO api_keys (name, token_hash, hint, scope) VALUES
                ('old', randomblob(32), 'h', 'all'),
                ('scoped', randomblob(32), 'h', 'groups');",
        )
        .await;
        let audited: Vec<(String, String)> =
            sqlx::query_as("SELECT action, client FROM audit_log WHERE client = 'migration 0014'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            audited,
            [("api_key.disable".into(), "migration 0014".into())]
        );
    }

    #[tokio::test]
    async fn migration_0028_gives_every_all_channel_api_key_groups() {
        // Two groups; account 2 may use group 2 only, account 3 none.
        let pool = migrate_between(
            28,
            31,
            "INSERT INTO channel_groups (id, uid, name) VALUES
                (1, '00000000-0000-0000-0000-000000000001', 'vip'),
                (2, '00000000-0000-0000-0000-000000000002', 'internal');
             INSERT INTO users (id, name, platform) VALUES (2, 'alice', 0), (3, 'acme', 0);
             INSERT INTO account_groups (account_id, group_id) VALUES (2, 2);
             INSERT INTO api_keys (id, name, token_hash, hint, scope, enabled, user_id) VALUES
                (10, 'platform', randomblob(32), 'h', 'all', 1, NULL),
                (11, 'alice', randomblob(32), 'h', 'all', 1, 2),
                (12, 'acme', randomblob(32), 'h', 'all', 1, 3),
                (13, 'scoped', randomblob(32), 'h', 'groups', 1, 2);
             INSERT INTO api_key_groups (api_key_id, group_id) VALUES (13, 2);",
        )
        .await;
        // Read with today's code, which needs the short ids of 0039; not
        // all of 0031 to 0038, as 0031 drops unbilled keys.
        with_short_ids(&pool).await;
        let t = ApiKeys::new(
            RepositoryPool::Sqlite(pool.clone(), Default::default()),
            &crate::SecretKey::generate().unwrap().0,
        );
        let mut rows = t.list().await.unwrap();
        rows.sort_by_key(|r| r.id);
        let got: Vec<(String, bool, ApiKeyScope)> = rows
            .into_iter()
            .map(|r| (r.name, r.enabled, r.scope))
            .collect();
        assert_eq!(
            got,
            [
                ("platform".into(), true, ApiKeyScope::Groups(vec![1, 2])),
                ("alice".into(), true, ApiKeyScope::Groups(vec![2])),
                ("acme".into(), false, ApiKeyScope::Groups(vec![])),
                ("scoped".into(), true, ApiKeyScope::Groups(vec![2])),
            ]
        );
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM api_keys WHERE scope = 'all'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
        let audited: i64 =
            sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE client = 'migration 0028'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(audited, 3);
        assert!(
            sqlx::query("INSERT INTO api_keys (name, token_hash, hint, scope) VALUES ('x', randomblob(32), 'h', 'all')")
                .execute(&pool)
                .await
                .is_err(),
            "the old scope can no longer be written"
        );
    }

    #[tokio::test]
    async fn migration_0029_rewrites_old_hints() {
        let pool = migrate_between(
            29,
            31,
            "INSERT INTO api_keys (name, token_hash, hint, scope) VALUES
                ('old', randomblob(32), 'sk-fastllm-…a1B2', 'groups'),
                ('bare', randomblob(32), 'fake778a', 'groups'),
                ('new', randomblob(32), 'sk-fastllm-cEK...xAAA', 'groups');",
        )
        .await;
        let hints: Vec<String> = sqlx::query_scalar("SELECT hint FROM api_keys ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            hints,
            [
                "sk-fastllm-...a1B2",
                "sk-fastllm-...778a",
                "sk-fastllm-cEK...xAAA"
            ]
        );
    }

    #[tokio::test]
    async fn migration_0038_doubles_weights_so_the_default_reads_standard() {
        let pool = migrate_around(
            38,
            "INSERT INTO channels (id, uid, name, protocol, base_url) VALUES
                (1, '00000000-0000-7000-8000-000000000001', 'a', 'openai_chat', 'https://a'),
                (2, '00000000-0000-7000-8000-000000000002', 'b', 'openai_chat', 'https://b');
             INSERT INTO channel_groups (id, uid, name) VALUES (1, '00000000-0000-7000-8000-0000000000aa', 'g');
             INSERT INTO channel_group_members (group_id, channel_id, priority, weight)
                VALUES (1, 1, 0, 1), (1, 2, 0, 3);
             INSERT INTO group_model_order (group_id, model, channel_id, priority, weight)
                VALUES (1, 'm', 1, 0, 0);",
        )
        .await;
        let w: Vec<i64> =
            sqlx::query_scalar("SELECT weight FROM group_members ORDER BY upstream_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(w, [2, 6], "ratios within a level stay");
        let standby: i64 = sqlx::query_scalar("SELECT weight FROM group_model_order")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(standby, 0);
    }

    #[tokio::test]
    async fn migration_0036_removes_accounts_nobody_signs_in_to() {
        // Left behind by deleted admins: `old` unused, `paid` with money
        // in it, `keyed` with an API key; `acme` has its owner.
        let pool = migrate_around(
            36,
            "INSERT INTO identities (id, username, password_hash) VALUES (1, 'carol', 'x');
             INSERT INTO users (id, name, balance) VALUES
                (5, 'old', 0), (6, 'paid', 100), (7, 'keyed', 0), (8, 'acme', 0);
             INSERT INTO members (identity_id, account_id, role) VALUES (1, 8, 'owner');
             INSERT INTO api_keys (id, name, token_hash, hint, scope, user_id) VALUES
                (10, 'k', randomblob(32), 'h', 'groups', 7);",
        )
        .await;
        let left: Vec<String> =
            sqlx::query_scalar("SELECT name FROM users WHERE platform = 0 ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(left, ["paid", "keyed", "acme"]);
    }

    #[tokio::test]
    async fn migration_0042_drops_request_logs_billed_to_no_one() {
        // Billed (7), unbilled client, unbilled test, a probe, and a
        // request refused for its credentials; each in hourly_usage too.
        let pool = migrate_around(
            42,
            "INSERT INTO users (id, name) VALUES (7, 'alice');
             INSERT INTO request_logs
                (id, created_at, model, protocol, status, outcome, stream, duration_ms,
                 user_id, cost, origin) VALUES
                (1, 3600000, 'm', 'openai_chat', 200, 'complete', 0, 1, 7, 5, 'client'),
                (2, 3600000, 'm', 'openai_chat', 200, 'complete', 0, 1, NULL, NULL, 'client'),
                (3, 3600000, 'm', 'openai_chat', 200, 'complete', 0, 1, NULL, NULL, 'test'),
                (4, 3600000, 'm', 'openai_chat', 403, 'complete', 0, 1, NULL, NULL, 'probe'),
                (5, 3600000, '', 'openai_chat', 401, 'gateway_error', 0, 1, NULL, NULL, 'client');
             INSERT INTO hourly_usage (hour, model, user_id, requests, cost) VALUES
                (3600, 'm', 7, 1, 5), (3600, 'm', 0, 3, 0), (3600, '', 0, 1, 0);",
        )
        .await;
        let kept: Vec<i64> = sqlx::query_scalar("SELECT id FROM request_logs ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            kept,
            [1, 4, 5],
            "the billed one, the probe, the refused one"
        );
        let hours: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT model, user_id, requests, failed FROM hourly_usage ORDER BY model, user_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            hours,
            [
                (String::new(), 0, 1, 1),
                ("m".into(), 0, 1, 1),
                ("m".into(), 7, 1, 0)
            ],
            "account 0 summed again from what is kept"
        );
    }

    #[tokio::test]
    async fn migration_0031_gives_admins_accounts_and_drops_unbilled_api_keys() {
        // Admin `ops` (platform member), customer `alice` and a customer
        // account already named `ops`.
        // Up to 0036, which removes accounts nobody signs in to, like
        // the customer `ops` here.
        let pool = migrate_between(
            31,
            36,
            "INSERT INTO identities (id, username, password_hash) VALUES
                (1, 'ops', 'x'), (2, 'alice', 'x');
             INSERT INTO users (id, name) VALUES (5, 'ops'), (6, 'alice');
             INSERT INTO members (identity_id, account_id, role) VALUES
                (1, (SELECT id FROM users WHERE platform = 1), 'owner'),
                (2, 6, 'owner');
             INSERT INTO api_keys (id, name, token_hash, hint, scope, user_id) VALUES
                (10, 'none', randomblob(32), 'h', 'groups', NULL),
                (11, 'platform', randomblob(32), 'h', 'groups',
                     (SELECT id FROM users WHERE platform = 1)),
                (12, 'alice', randomblob(32), 'h', 'groups', 6);",
        )
        .await;
        let accounts: Vec<(String, Option<i64>, String)> = sqlx::query_as(
            "SELECT name, admin_id, billing FROM users WHERE platform = 0 ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            accounts,
            [
                ("ops".into(), None, "prepaid".into()),
                ("alice".into(), None, "prepaid".into()),
                ("admin-ops".into(), Some(1), "postpaid".into()),
            ]
        );
        let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM api_keys ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, [12]);
        assert!(
            sqlx::query("INSERT INTO api_keys (name, token_hash, hint, scope) VALUES ('x', randomblob(32), 'h', 'groups')")
                .execute(&pool)
                .await
                .is_err(),
            "an API key without an account can no longer be written"
        );
    }

    #[tokio::test]
    async fn a_regenerated_api_key_keeps_its_settings_and_drops_its_old_secret() {
        let t = api_keys().await;
        let old = t.create_for_test("ci", None).await.unwrap();
        let id = old.record.id;
        let new = t.regenerate(id).await.unwrap();
        assert_ne!(new.api_key, old.api_key);
        assert_eq!(new.record.name, "ci");
        assert_eq!(new.record.scope, old.record.scope);
        assert_eq!(
            t.secret(id).await.unwrap().as_deref(),
            Some(new.api_key.as_str())
        );
        let active = t.load_active().await.unwrap();
        assert!(active.iter().any(|a| a.hash == hash(&new.api_key)));
        assert!(!active.iter().any(|a| a.hash == hash(&old.api_key)));
        assert!(matches!(
            t.regenerate(999).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn usage_only_moves_forward() {
        let t = api_keys().await;
        let a = t.create_for_test("a", None).await.unwrap().record.id;
        t.record_usage(&[(a, 200)]).await.unwrap();
        t.record_usage(&[(a, 100)]).await.unwrap();
        assert_eq!(t.list().await.unwrap()[0].last_used_at, Some(200));
        for at in [259, 100, 260, 250, 319] {
            t.record_shared_usage(a, at).await.unwrap();
        }
        assert_eq!(t.list().await.unwrap()[0].last_used_at, Some(260));
        t.delete(a).await.unwrap();
        // Usage for a deleted API key is ignored.
        t.record_usage(&[(a, 300)]).await.unwrap();
        assert!(t.list().await.unwrap().is_empty());
    }
}
