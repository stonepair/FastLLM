//! Short-lived, encrypted Google access tokens shared by gateway replicas.

use std::sync::LazyLock;
use std::time::Duration;

use fastllm_store::SecretKey;
use redis::Script;
use sha2::{Digest, Sha256};

use super::upstream_auth::{REFRESH_MARGIN, TOKEN_TIMEOUT};
use crate::error::UpstreamError;
use crate::redis_state::RedisState;

const LOCK_TTL: Duration = Duration::from_secs(20);

/// Scripts are immutable and cache their SHA1; build them once.
static READ_SCRIPT: LazyLock<Script> = LazyLock::new(|| {
    Script::new("return {redis.call('GET', KEYS[1]), redis.call('PTTL', KEYS[1])}")
});

static FINISH_SCRIPT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
                        if redis.call('GET', KEYS[1]) ~= ARGV[1] then return end
                        if tonumber(ARGV[2]) > 0 then
                            redis.call('SET', KEYS[2], ARGV[3], 'PX', ARGV[2])
                        end
                        redis.call('DEL', KEYS[1])
                        ",
    )
});

#[derive(Debug)]
pub(crate) struct SharedOAuthTokens {
    redis: RedisState,
    master: SecretKey,
}

impl SharedOAuthTokens {
    pub(crate) fn new(redis: RedisState, master: SecretKey) -> Self {
        Self { redis, master }
    }

    pub(super) async fn get(
        &self,
        identity: &str,
        fetch: impl Future<Output = Result<(String, Duration), UpstreamError>>,
    ) -> Result<(String, Duration), UpstreamError> {
        let digest = Sha256::digest(identity.as_bytes());
        let key = self
            .redis
            .key(format_args!("oauth:{}", hex::encode(digest)));
        let cipher = self.master.derived(key.as_bytes());
        let lease = format!("{key}:lease");
        let owner = uuid::Uuid::now_v7().to_string();
        let mut connection = self.redis.connection();
        let deadline = tokio::time::Instant::now() + TOKEN_TIMEOUT + Duration::from_secs(1);
        loop {
            let cached: redis::RedisResult<(Option<Vec<u8>>, i64)> =
                READ_SCRIPT.key(&key).invoke_async(&mut connection).await;
            match cached {
                Ok((Some(token), ttl)) if ttl > 0 => {
                    if let Ok(token) = cipher.open(&token, 0) {
                        return Ok((token, Duration::from_millis(ttl as u64)));
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "could not read shared OAuth token");
                    break;
                }
                _ => {}
            }
            let acquired: redis::RedisResult<Option<String>> = redis::cmd("SET")
                .arg((&lease, &owner, "NX", "PX", LOCK_TTL.as_millis() as u64))
                .query_async(&mut connection)
                .await;
            match acquired {
                Ok(Some(_)) => {
                    // A peer may have published between our read and the claim.
                    let ready: redis::RedisResult<(Option<Vec<u8>>, i64)> =
                        READ_SCRIPT.key(&key).invoke_async(&mut connection).await;
                    let result = if let Ok((Some(token), ttl)) = ready
                        && ttl > 0
                        && let Ok(token) = cipher.open(&token, 0)
                    {
                        Ok((token, Duration::from_millis(ttl as u64)))
                    } else {
                        fetch
                            .await
                            .map(|(token, ttl)| (token, ttl.saturating_sub(REFRESH_MARGIN)))
                    };
                    let stored = result.as_ref().ok().and_then(|(token, ttl)| {
                        let millis = u64::try_from(ttl.as_millis()).ok().filter(|n| *n > 0)?;
                        cipher.seal(token, 0).ok().map(|bytes| (bytes, millis))
                    });
                    let finish = &*FINISH_SCRIPT;
                    let mut invoke = finish.prepare_invoke();
                    invoke.key(&lease).key(&key).arg(&owner);
                    if let Some((bytes, millis)) = stored {
                        invoke.arg(millis).arg(bytes);
                    } else {
                        invoke.arg(0);
                    }
                    if let Err(error) = invoke.invoke_async::<()>(&mut connection).await {
                        tracing::warn!(%error, "could not finish shared OAuth refresh");
                    }
                    return result;
                }
                Err(error) => {
                    tracing::warn!(%error, "could not claim shared OAuth refresh");
                    break;
                }
                Ok(None) if tokio::time::Instant::now() >= deadline => break,
                Ok(None) => tokio::time::sleep(Duration::from_millis(75)).await,
            }
        }
        fetch
            .await
            .map(|(token, ttl)| (token, ttl.saturating_sub(REFRESH_MARGIN)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::config::RedisSettings;

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
    async fn redis_oauth_tokens_are_encrypted_and_share_one_refresh() {
        let settings = RedisSettings {
            url: std::env::var("FASTLLM_TEST_REDIS_URL").unwrap(),
            prefix: format!("fastllm-oauth-test-{}", uuid::Uuid::now_v7()),
            ca_cert: std::env::var_os("FASTLLM_TEST_REDIS_CA_CERT").map(Into::into),
        };
        let master = SecretKey::generate().unwrap().0;
        let a = SharedOAuthTokens::new(
            RedisState::connect(&settings).await.unwrap(),
            master.clone(),
        );
        let b = SharedOAuthTokens::new(RedisState::connect(&settings).await.unwrap(), master);
        let calls = AtomicU32::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(("mock-access-token".to_owned(), Duration::from_secs(3600)))
        };
        let (left, right) =
            tokio::join!(a.get("credential", fetch()), b.get("credential", fetch()));
        assert_eq!(left.unwrap().0, "mock-access-token");
        assert_eq!(right.unwrap().0, "mock-access-token");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let digest = hex::encode(Sha256::digest(b"credential"));
        let ciphertext: Vec<u8> = redis::cmd("GET")
            .arg(a.redis.key(format_args!("oauth:{digest}")))
            .query_async(&mut a.redis.connection())
            .await
            .unwrap();
        assert!(!ciphertext.windows(17).any(|w| w == b"mock-access-token"));
    }
}
