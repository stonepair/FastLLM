//! Shared runtime state, enabled explicitly at startup.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use futures::StreamExt;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{ConnectionAddr, IntoConnectionInfo, TlsCertificates};

use crate::config::RedisSettings;

#[derive(Clone)]
pub(crate) struct RedisState {
    client: Arc<redis::Client>,
    connection: ConnectionManager,
    prefix: Arc<str>,
}

impl std::fmt::Debug for RedisState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisState")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl RedisState {
    pub(crate) async fn connect(settings: &RedisSettings) -> anyhow::Result<Self> {
        let info = settings
            .url
            .as_str()
            .into_connection_info()
            .map_err(|_| anyhow::anyhow!("invalid FASTLLM_REDIS_URL"))?;
        let client = if let Some(path) = &settings.ca_cert {
            anyhow::ensure!(
                matches!(
                    info.addr(),
                    ConnectionAddr::TcpTls {
                        insecure: false,
                        ..
                    }
                ),
                "FASTLLM_REDIS_CA_CERT requires a rediss:// URL with certificate verification"
            );
            let pem = tokio::fs::read(path)
                .await
                .with_context(|| format!("reading Redis CA bundle {}", path.display()))?;
            redis::Client::build_with_tls(
                info,
                TlsCertificates {
                    client_tls: None,
                    root_cert: Some(pem),
                },
            )
            .context("configuring Redis CA bundle")?
        } else {
            redis::Client::open(info).context("configuring Redis connection")?
        };
        let timeout = Duration::from_secs(2);
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(timeout))
            .set_response_timeout(Some(timeout))
            .set_number_of_retries(1)
            .set_max_delay(Duration::from_millis(250));
        let mut connection =
            tokio::time::timeout(timeout, client.get_connection_manager_with_config(config))
                .await
                .context("connecting to Redis timed out")?
                .context("connecting to Redis")?;
        redis::cmd("PING")
            .exec_async(&mut connection)
            .await
            .context("pinging Redis")?;
        Ok(Self {
            client: Arc::new(client),
            connection,
            prefix: Arc::from(settings.prefix.as_str()),
        })
    }

    pub(crate) fn connection(&self) -> ConnectionManager {
        self.connection.clone()
    }

    pub(crate) fn key(&self, suffix: impl std::fmt::Display) -> String {
        format!("{}:v1:{suffix}", self.prefix)
    }

    /// Tells the other replicas that shared runtime configuration (routes,
    /// authentication, prices or platform settings) changed, so they refresh
    /// it before their next request. The channel keeps its original name so
    /// replicas of different versions keep hearing each other during a
    /// rolling upgrade.
    pub(crate) async fn notify_shared_change(&self) {
        let publish = async {
            redis::cmd("PUBLISH")
                .arg(self.key("routes:changed"))
                .arg(1)
                .exec_async(&mut self.connection())
                .await
        };
        if !matches!(
            tokio::time::timeout(Duration::from_millis(100), publish).await,
            Ok(Ok(()))
        ) {
            tracing::debug!(
                "shared change notification unavailable; replicas will poll the database"
            );
        }
    }

    pub(crate) async fn watch_routes(&self, changes: tokio::sync::watch::Sender<()>) {
        tokio::select! {
            () = changes.closed() => {}
            () = async {
                let channel = self.key("routes:changed");
                loop {
                    let connect = async {
                        let mut sub = self.client.get_async_pubsub().await?;
                        sub.subscribe(&channel).await?;
                        Ok::<_, redis::RedisError>(sub)
                    };
                    if let Ok(Ok(mut sub)) = tokio::time::timeout(Duration::from_secs(2), connect).await {
                        // Changes during a disconnect are discoverable in the database.
                        changes.send_replace(());
                        let mut messages = sub.on_message();
                        while messages.next().await.is_some() {
                            changes.send_replace(());
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::admin::{AdminError, LoginLimiter};
    use crate::error::RelayError;
    use crate::rate_limit::RateLimiter;
    use crate::sync::claims::Claims;
    use fastllm_core::limits::{Estimate, Limits, Scope};

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
    async fn redis_runtime_state_is_shared() {
        let settings = RedisSettings {
            url: std::env::var("FASTLLM_TEST_REDIS_URL").unwrap(),
            prefix: format!("fastllm-test-{}", uuid::Uuid::now_v7()),
            ca_cert: std::env::var_os("FASTLLM_TEST_REDIS_CA_CERT").map(Into::into),
        };
        let a = RedisState::connect(&settings).await.unwrap();
        let b = RedisState::connect(&settings).await.unwrap();

        let login_a = LoginLimiter::new(Some(a.clone()));
        let login_b = LoginLimiter::new(Some(b.clone()));
        for _ in 0..LoginLimiter::FAILURES_PER_NAME {
            login_a.failed("Alice").await.unwrap();
        }
        assert!(matches!(
            login_b.check_name(" ALICE ").await,
            Err(AdminError::RateLimited(_))
        ));
        login_b.check_name("Bob").await.unwrap();
        for _ in 0..LoginLimiter::PER_IP {
            login_a.attempt(Some("192.0.2.1")).await.unwrap();
        }
        assert!(matches!(
            login_b.attempt(Some("192.0.2.1")).await,
            Err(AdminError::RateLimited(_))
        ));

        // Avoid entering the next calendar minute during the assertions.
        let (seconds, _): (u64, u64) = redis::cmd("TIME")
            .query_async(&mut a.connection())
            .await
            .unwrap();
        if seconds % 60 > 56 {
            tokio::time::sleep(Duration::from_secs(60 - seconds % 60)).await;
        }
        let rate_a = RateLimiter::new(Some(a.clone()));
        let rate_b = RateLimiter::new(Some(b.clone()));
        let account = Scope::Account(1);
        let key_a = Scope::ApiKey(1);
        let key_b = Scope::ApiKey(2);
        let key_limits = Limits {
            rpm: Some(10),
            tpm: None,
        };
        let account_limits = Limits {
            rpm: None,
            tpm: Some(10),
        };
        let estimate = Estimate {
            body_bytes: 0,
            max_output: Some(10),
        };
        let request = rate_a
            .admit(
                &[(key_a, key_limits), (account, account_limits)],
                "m",
                estimate,
            )
            .await
            .unwrap();
        let refused = rate_b
            .admit(
                &[(key_b, key_limits), (account, account_limits)],
                "m",
                estimate,
            )
            .await;
        assert!(
            matches!(refused, Err(RelayError::RateLimited(r)) if r.scope == account && r.tokens)
        );
        assert_eq!(
            rate_b.current(&[key_a, key_b, account]).await.unwrap(),
            vec![(1, 0), (0, 0), (1, 10)]
        );
        let minute = (seconds + 3) / 60;
        let expiry: u64 = redis::cmd("PEXPIRETIME")
            .arg(a.key(format_args!("rate:{minute}")))
            .query_async(&mut a.connection())
            .await
            .unwrap();
        assert_eq!(expiry, (minute + 1) * 60_000);
        request.settle(3).unwrap().await.unwrap();
        assert_eq!(rate_b.current(&[account]).await.unwrap(), [(1, 3)]);
        let short = Estimate {
            max_output: Some(7),
            ..estimate
        };
        let request = rate_b
            .admit(&[(account, account_limits)], "m", short)
            .await
            .unwrap();
        drop(request);
        tokio::time::timeout(Duration::from_secs(2), async {
            while rate_a.current(&[account]).await.unwrap() != [(2, 3)] {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let model = Limits {
            rpm: Some(1),
            tpm: None,
        };
        let _ = rate_a
            .admit(&[(Scope::ProjectModel(3, 0), model)], "m", estimate)
            .await
            .unwrap();
        assert!(matches!(
            rate_b
                .admit(&[(Scope::ProjectModel(3, 1), model)], "m", estimate)
                .await,
            Err(RelayError::RateLimited(_))
        ));
        assert!(
            rate_b
                .admit(&[(Scope::ProjectModel(3, 0), model)], "other", estimate)
                .await
                .is_ok()
        );

        let claims_a = Claims::new(Some(a));
        let claims_b = Claims::new(Some(b));
        let result = claims_a
            .run(9, async {
                assert_eq!(claims_b.run(9, async { 2 }).await.unwrap(), None);
                assert_eq!(claims_b.run(10, async { 3 }).await.unwrap(), Some(3));
                1
            })
            .await
            .unwrap();
        assert_eq!(result, Some(1));
        assert_eq!(claims_b.run(9, async { 4 }).await.unwrap(), Some(4));

        let (started, acquired) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            claims_a
                .run(9, async {
                    started.send(()).unwrap();
                    std::future::pending::<()>().await;
                })
                .await
        });
        acquired.await.unwrap();
        assert_eq!(claims_b.run(9, async { 5 }).await.unwrap(), None);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if claims_b.run(9, async {}).await.unwrap().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
