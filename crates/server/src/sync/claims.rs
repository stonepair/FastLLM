//! One active run per subscription, shared across replicas with Redis.

use std::collections::HashSet;
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use redis::Script;

use crate::redis_state::RedisState;

const LEASE: Duration = Duration::from_secs(45);
const RENEW_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) struct Claims {
    redis: Option<RedisState>,
    busy: Mutex<HashSet<i64>>,
    namespace: &'static str,
}

impl Claims {
    pub(crate) fn new(redis: Option<RedisState>) -> Self {
        Self::for_namespace(redis, "subscription")
    }

    pub(crate) fn for_namespace(redis: Option<RedisState>, namespace: &'static str) -> Self {
        Self {
            redis,
            busy: Mutex::default(),
            namespace,
        }
    }

    pub(crate) async fn run<T>(
        &self,
        id: i64,
        work: impl Future<Output = T>,
    ) -> anyhow::Result<Option<T>> {
        let Some(redis) = &self.redis else {
            if !self.lock().insert(id) {
                return Ok(None);
            }
            let _guard = LocalClaim { claims: self, id };
            return Ok(Some(work.await));
        };

        let key = redis.key(format_args!("{}:{id}", self.namespace));
        let mut claim = RedisClaim {
            redis: redis.clone(),
            id,
            key,
            owner: uuid::Uuid::now_v7().to_string(),
            release_on_drop: true,
        };
        let acquired: Option<String> = redis::cmd("SET")
            .arg((&claim.key, &claim.owner, "NX", "EX", LEASE.as_secs()))
            .query_async(&mut redis.connection())
            .await?;
        if acquired.is_none() {
            claim.release_on_drop = false;
            return Ok(None);
        }

        let mut timer =
            tokio::time::interval_at(tokio::time::Instant::now() + RENEW_EVERY, RENEW_EVERY);
        let mut work = std::pin::pin!(work);
        let script = &*RENEW;
        let result = loop {
            tokio::select! {
                biased;
                _ = timer.tick() => {
                    let renewed: bool = script.key(&claim.key).arg(&claim.owner).arg(LEASE.as_secs())
                        .invoke_async(&mut redis.connection()).await?;
                    anyhow::ensure!(renewed, "subscription {id} lost its Redis lease");
                }
                result = &mut work => break result,
            }
        };

        claim.release().await;
        claim.release_on_drop = false;
        Ok(Some(result))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<i64>> {
        self.busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

static RENEW: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            if redis.call('GET', KEYS[1]) == ARGV[1] then
                return redis.call('EXPIRE', KEYS[1], ARGV[2])
            end
            return 0
        ",
    )
});
static RELEASE_OWNER: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            if redis.call('GET', KEYS[1]) == ARGV[1] then
                return redis.call('DEL', KEYS[1])
            end
            return 0
        ",
    )
});

struct RedisClaim {
    redis: RedisState,
    id: i64,
    key: String,
    owner: String,
    release_on_drop: bool,
}

impl RedisClaim {
    async fn release(&self) {
        Self::release_owner(&self.redis, self.id, &self.key, &self.owner).await;
    }

    async fn release_owner(redis: &RedisState, id: i64, key: &str, owner: &str) {
        let script = &*RELEASE_OWNER;
        let released: redis::RedisResult<bool> = script
            .key(key)
            .arg(owner)
            .invoke_async(&mut redis.connection())
            .await;
        if let Err(error) = released {
            tracing::warn!(%error, subscription = id, "releasing Redis subscription lease failed");
        }
    }
}

impl Drop for RedisClaim {
    fn drop(&mut self) {
        // A cancelled or timed-out SET may already have acquired the key.
        // The owner check also protects a lease acquired after ours expired.
        if self.release_on_drop
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let redis = self.redis.clone();
            let id = self.id;
            let key = std::mem::take(&mut self.key);
            let owner = std::mem::take(&mut self.owner);
            runtime.spawn(async move { Self::release_owner(&redis, id, &key, &owner).await });
        }
    }
}

struct LocalClaim<'a> {
    claims: &'a Claims,
    id: i64,
}

impl Drop for LocalClaim<'_> {
    fn drop(&mut self) {
        self.claims.lock().remove(&self.id);
    }
}
