//! Server settings, read from the environment: what the process needs
//! before it opens the database, and what belongs to the deployment.
//!
//! Everything else is configured in the database and changed in the
//! console or with `fastllm settings` (signup, built-in prices, log and
//! audit retention, the time zone of quota periods, billing reservation),
//! or with the other `fastllm` commands (upstreams, API keys, accounts).
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `FASTLLM_LISTEN` | `0.0.0.0:8080` | Socket address to listen on |
//! | `FASTLLM_DATA_DIR` | `data` | Directory for the database and its key file |
//! | `FASTLLM_DATABASE` | `$FASTLLM_DATA_DIR/fastllm.db` | SQLite database file; overrides the directory |
//! | `FASTLLM_SECRET_KEY` | `<database>.key` | Base64 32-byte key encrypting upstream credentials; without it the key is read from, or on first run created in, a file next to the database |
//! | `FASTLLM_REDIS_URL` | — | Optional standalone Redis URL for shared runtime state |
//! | `FASTLLM_REDIS_PREFIX` | `fastllm` | Redis namespace, common to replicas of one deployment |
//! | `FASTLLM_REDIS_CA_CERT` | — | PEM CA bundle for a Redis server using private TLS certificates |
//! | `FASTLLM_STRIPE_SECRET_KEY` | — | Stripe Checkout API key |
//! | `FASTLLM_STRIPE_WEBHOOK_SECRET` | — | Stripe webhook signing secret |
//! | `FASTLLM_STRIPE_RETURN_URL` | — | Portal URL Stripe returns the customer to |
//! | `FASTLLM_STRIPE_REFUNDS_ENABLED` | false | Allow platform owners to refund Stripe wallet top-ups |
//! | `FASTLLM_EPAY_GATEWAY_URL` | — | Classic Epay gateway base URL |
//! | `FASTLLM_EPAY_MERCHANT_ID` | — | Epay merchant ID |
//! | `FASTLLM_EPAY_MERCHANT_KEY` | — | Epay signing key |
//! | `FASTLLM_EPAY_NOTIFY_URL` | — | Public Epay notification endpoint |
//! | `FASTLLM_EPAY_RETURN_URL` | — | Portal URL Epay returns the customer to |
//! | `FASTLLM_EPAY_REFUND_PROTOCOL` | — | Epay full refunds via `classic` or `jianpay` |
//! | `FASTLLM_METRICS_TOKEN` | — | Bearer token for `GET /metrics`. Without it, only loopback clients may scrape |
//! | `FASTLLM_MAX_BODY_BYTES` | 33554432 | Maximum request body size |
//! | `FASTLLM_CONNECT_TIMEOUT_SECS` | 10 | Upstream TCP + TLS connect timeout |
//! | `FASTLLM_FIRST_BYTE_TIMEOUT_SECS` | 120 | Maximum wait for an upstream's response headers; past it the request fails over |
//! | `FASTLLM_READ_TIMEOUT_SECS` | 300 | Maximum silence from the upstream |
//! | `FASTLLM_SHUTDOWN_DEREGISTER_SECS` | 0 | Time between failing readiness and closing the listener on shutdown |

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};

/// Server settings.
#[derive(Debug, Clone)]
pub struct Settings {
    pub listen: String,
    pub database: PathBuf,
    pub database_pool: fastllm_store::DatabasePoolConfig,
    pub database_shutdown_timeout: Duration,
    pub shutdown_deregister_delay: Duration,
    pub(crate) redis: Option<RedisSettings>,
    pub(crate) stripe: Option<crate::payments::Stripe>,
    pub(crate) epay: Option<crate::payments::Epay>,
    /// Bearer token Prometheus presents for `/metrics`
    /// (`FASTLLM_METRICS_TOKEN`).
    pub metrics_token: Option<String>,
    pub max_body_bytes: usize,
    pub connect_timeout: Duration,
    /// Longest wait from sending a request to receiving the upstream's
    /// response headers. Exceeding it counts as a failure that may be
    /// retried elsewhere. Generous by default: reasoning models can think
    /// for a long time before their first byte.
    pub first_byte_timeout: Duration,
    /// Maximum gap between two reads from the upstream. Bounds both the
    /// time to first byte and idle time inside a stream; long generations
    /// that keep sending data are never cut off.
    pub read_timeout: Duration,
}

#[derive(Clone)]
pub(crate) struct RedisSettings {
    pub(crate) url: String,
    pub(crate) prefix: String,
    pub(crate) ca_cert: Option<PathBuf>,
}

impl std::fmt::Debug for RedisSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisSettings")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

/// The database path when `FASTLLM_DATABASE` is unset: `fastllm.db` in
/// `data_dir` (`FASTLLM_DATA_DIR`), or in `data` under the working
/// directory. Its key file sits next to it.
#[must_use]
pub fn default_database(data_dir: Option<&str>) -> PathBuf {
    let dir = data_dir
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or("data");
    PathBuf::from(dir).join("fastllm.db")
}

impl Settings {
    /// Reads settings from `FASTLLM_*` environment variables.
    ///
    /// # Errors
    /// Fails when a numeric variable does not parse, or a removed one is set.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Reads settings through `get`, so tests need not touch the process
    /// environment.
    ///
    /// # Errors
    /// Fails when a numeric value does not parse, or a removed variable is set.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let num = |key: &str, default: u64| -> Result<u64> {
            get(key).map_or(Ok(default), |v| {
                v.trim()
                    .parse()
                    .with_context(|| format!("{key} must be a number, got `{v}`"))
            })
        };
        // Removed: every request is billed to an API key's account, and
        // these served requests billed to no one. Refused rather than
        // ignored, so a deployment relying on them does not silently lock
        // its clients out.
        for removed in ["FASTLLM_API_KEYS", "FASTLLM_ALLOW_OPEN_RELAY"] {
            if get(removed).is_some() {
                anyhow::bail!(
                    "{removed} is no longer supported: every request is billed to an account. \
                     Unset it and create API keys with `fastllm api-key create <name> --group <group>`"
                );
            }
        }
        let seconds_or_disabled = |key, default| {
            num(key, default).map(|seconds| (seconds != 0).then(|| Duration::from_secs(seconds)))
        };
        let acquire_timeout = num("FASTLLM_DB_ACQUIRE_TIMEOUT_MS", 5_000)?;
        anyhow::ensure!(
            acquire_timeout > 0,
            "FASTLLM_DB_ACQUIRE_TIMEOUT_MS must be positive"
        );
        let shutdown_timeout = num("FASTLLM_DB_SHUTDOWN_TIMEOUT_SECS", 30)?;
        anyhow::ensure!(
            shutdown_timeout > 0,
            "FASTLLM_DB_SHUTDOWN_TIMEOUT_SECS must be positive"
        );
        Ok(Self {
            listen: get("FASTLLM_LISTEN").unwrap_or_else(|| "0.0.0.0:8080".to_owned()),
            database: get("FASTLLM_DATABASE").map_or_else(
                || default_database(get("FASTLLM_DATA_DIR").as_deref()),
                PathBuf::from,
            ),
            database_pool: fastllm_store::DatabasePoolConfig {
                acquire_timeout: Duration::from_millis(acquire_timeout),
                acquire_slow_threshold: Duration::from_millis(num(
                    "FASTLLM_DB_ACQUIRE_SLOW_MS",
                    2_000,
                )?),
                idle_timeout: seconds_or_disabled("FASTLLM_DB_IDLE_TIMEOUT_SECS", 600)?,
                max_lifetime: seconds_or_disabled("FASTLLM_DB_MAX_LIFETIME_SECS", 1800)?,
                revision_query_timeout: {
                    let ms = num("FASTLLM_DB_REVISION_QUERY_TIMEOUT_MS", 0)?;
                    (ms != 0).then(|| Duration::from_millis(ms))
                },
                ..fastllm_store::DatabasePoolConfig::sqlite()
            },
            database_shutdown_timeout: Duration::from_secs(shutdown_timeout),
            shutdown_deregister_delay: Duration::from_secs(num(
                "FASTLLM_SHUTDOWN_DEREGISTER_SECS",
                0,
            )?),
            redis: get("FASTLLM_REDIS_URL")
                .filter(|url| !url.trim().is_empty())
                .map(|url| RedisSettings {
                    url: url.trim().to_owned(),
                    prefix: get("FASTLLM_REDIS_PREFIX")
                        .map(|prefix| prefix.trim().to_owned())
                        .filter(|prefix| !prefix.is_empty())
                        .unwrap_or_else(|| "fastllm".to_owned()),
                    ca_cert: get("FASTLLM_REDIS_CA_CERT")
                        .map(|path| path.trim().to_owned())
                        .filter(|path| !path.is_empty())
                        .map(PathBuf::from),
                }),
            stripe: crate::payments::Stripe::from_lookup(&get)?,
            epay: crate::payments::Epay::from_lookup(&get)?,
            metrics_token: get("FASTLLM_METRICS_TOKEN")
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty()),
            max_body_bytes: usize::try_from(num("FASTLLM_MAX_BODY_BYTES", 32 * 1024 * 1024)?)
                .unwrap_or(usize::MAX),
            connect_timeout: Duration::from_secs(num("FASTLLM_CONNECT_TIMEOUT_SECS", 10)?),
            first_byte_timeout: Duration::from_secs(num("FASTLLM_FIRST_BYTE_TIMEOUT_SECS", 120)?),
            read_timeout: Duration::from_secs(num("FASTLLM_READ_TIMEOUT_SECS", 300)?),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::HashMap;

    use super::*;

    fn with(vars: &[(&str, &str)]) -> Result<Settings> {
        let m: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Settings::from_lookup(|k| m.get(k).cloned())
    }

    #[test]
    fn database_pool_time_budgets_are_configurable() {
        let settings = with(&[
            ("FASTLLM_DB_ACQUIRE_TIMEOUT_MS", "250"),
            ("FASTLLM_DB_IDLE_TIMEOUT_SECS", "0"),
            ("FASTLLM_DB_REVISION_QUERY_TIMEOUT_MS", "100"),
            ("FASTLLM_DB_SHUTDOWN_TIMEOUT_SECS", "12"),
        ])
        .unwrap();
        assert_eq!(settings.database_pool.max_connections, 1);
        assert_eq!(
            settings.database_pool.acquire_timeout,
            Duration::from_millis(250)
        );
        assert_eq!(settings.database_pool.idle_timeout, None);
        assert_eq!(
            settings.database_pool.revision_query_timeout,
            Some(Duration::from_millis(100))
        );
        assert_eq!(settings.database_shutdown_timeout, Duration::from_secs(12));
        assert!(with(&[("FASTLLM_DB_ACQUIRE_TIMEOUT_MS", "0")]).is_err());
    }

    #[test]
    fn the_database_lives_in_the_data_dir() {
        assert_eq!(
            with(&[]).unwrap().database,
            PathBuf::from("data/fastllm.db")
        );
        assert_eq!(
            with(&[("FASTLLM_DATA_DIR", "/var/lib/fastllm")])
                .unwrap()
                .database,
            PathBuf::from("/var/lib/fastllm/fastllm.db")
        );
        assert_eq!(
            with(&[("FASTLLM_DATA_DIR", "/x"), ("FASTLLM_DATABASE", "y.db")])
                .unwrap()
                .database,
            PathBuf::from("y.db"),
            "an explicit file wins"
        );
    }

    #[test]
    fn defaults() {
        let s = with(&[]).unwrap();
        assert_eq!(s.listen, "0.0.0.0:8080");
        assert_eq!(s.read_timeout, Duration::from_secs(300));
    }

    #[test]
    fn parses_numbers() {
        let s = with(&[("FASTLLM_READ_TIMEOUT_SECS", "60")]).unwrap();
        assert_eq!(s.read_timeout, Duration::from_secs(60));
        assert!(with(&[("FASTLLM_MAX_BODY_BYTES", "lots")]).is_err());
    }

    #[test]
    fn redis_is_optional_and_credentials_are_redacted() {
        assert!(
            with(&[("FASTLLM_REDIS_PREFIX", "other")])
                .unwrap()
                .redis
                .is_none()
        );
        assert!(with(&[("FASTLLM_REDIS_URL", " ")]).unwrap().redis.is_none());
        let url = "rediss://gateway:test-password@localhost:6379/2";
        let settings = with(&[("FASTLLM_REDIS_URL", url), ("FASTLLM_REDIS_PREFIX", " ")]).unwrap();
        let redis = settings.redis.as_ref().unwrap();
        assert_eq!(redis.url, url);
        assert_eq!(redis.prefix, "fastllm");
        assert!(!format!("{settings:?}").contains("test-password"));
        let settings = with(&[
            ("FASTLLM_REDIS_URL", url),
            ("FASTLLM_REDIS_PREFIX", " other "),
            ("FASTLLM_REDIS_CA_CERT", " /etc/redis/ca.pem "),
        ])
        .unwrap();
        let redis = settings.redis.unwrap();
        assert_eq!(redis.prefix, "other");
        assert_eq!(redis.ca_cert, Some(PathBuf::from("/etc/redis/ca.pem")));
    }

    #[test]
    fn removed_unbilled_credentials_are_refused() {
        for k in ["FASTLLM_API_KEYS", "FASTLLM_ALLOW_OPEN_RELAY"] {
            let e = with(&[(k, "1")]).unwrap_err().to_string();
            assert!(e.contains(k) && e.contains("no longer supported"), "{e}");
        }
    }
}
