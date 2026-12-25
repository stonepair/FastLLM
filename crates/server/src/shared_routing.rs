//! Cross-replica routing observations and renewable concurrency slots.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use fastllm_core::affinity::{ACTIVE, Binding, SessionKey, TTL};
use fastllm_core::health::{HealthView, Penalty, Standing};
use fastllm_protocol::relay::Protocol;
use redis::Script;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::redis_state::RedisState;
use crate::state::Upstream;

const SLOT_TTL: Duration = Duration::from_secs(30);
const SLOT_RENEW: Duration = Duration::from_secs(10);
const MAX_WAITING: u32 = 3;

#[derive(Debug)]
pub(crate) struct SharedRouting {
    redis: RedisState,
    store: fastllm_store::GatewayStore,
    prefix: String,
}

#[derive(Default)]
pub(crate) struct RoutingView {
    pub(crate) binding: Option<Binding>,
    pub(crate) load: HashMap<i64, (u32, usize)>,
    keys: HashMap<i64, (u64, bool)>,
    breakers: HashMap<i64, bool>,
    pub(crate) lacking: HashMap<i64, Vec<(String, u64)>>,
}

impl HealthView for RoutingView {
    fn standing(&self, id: i64) -> Standing {
        match self.keys.get(&id) {
            Some(&(until, _)) if until > 0 => Standing::Cooling(until),
            _ => Standing::Healthy,
        }
    }

    fn tripped(&self, id: i64) -> bool {
        self.breakers.get(&id).copied().unwrap_or(false)
    }

    fn lacks(&self, id: i64, _model: &str) -> bool {
        self.keys.get(&id).is_some_and(|&(_, lacks)| lacks)
    }
}

fn session_id(key: &SessionKey) -> String {
    // Length delimiters distinguish the same strings in different fields.
    let mut hash = Sha256::new();
    hash.update(key.caller.unwrap_or_default().to_be_bytes());
    hash.update((key.model.len() as u64).to_be_bytes());
    hash.update(key.model.as_bytes());
    if let Some(session) = &key.session {
        hash.update([1]);
        hash.update(session.as_bytes());
    }
    hex::encode(hash.finalize())
}

impl SharedRouting {
    pub(crate) fn new(redis: RedisState, store: fastllm_store::GatewayStore) -> Self {
        Self {
            store,
            prefix: redis.key("routing:"),
            redis,
        }
    }

    pub(crate) async fn view(
        &self,
        session: Option<&SessionKey>,
        model: Option<&str>,
        candidates: &[(std::sync::Arc<Upstream>, Protocol)],
    ) -> redis::RedisResult<RoutingView> {
        let script = &*VIEW;
        let mut command = script.prepare_invoke();
        command
            .key(&self.prefix)
            .arg(session.map_or_else(String::new, session_id))
            .arg(TTL.as_millis() as u64)
            .arg(ACTIVE.as_millis() as u64)
            .arg(model.unwrap_or_default());
        for (upstream, _) in candidates {
            command.arg(upstream.id).arg(upstream.key.id);
        }
        type RouteRow = (u64, bool, bool, u32, usize, Vec<(String, u64)>);
        let ((upstream, key), rows): ((Option<i64>, Option<i64>), Vec<RouteRow>) =
            command.invoke_async(&mut self.redis.connection()).await?;
        let mut view = RoutingView {
            binding: upstream
                .zip(key)
                .map(|(upstream, key)| Binding { upstream, key }),
            ..RoutingView::default()
        };
        for ((upstream, _), (cool, lacks, tripped, slots, sessions, missing)) in
            candidates.iter().zip(rows)
        {
            view.keys.insert(upstream.key.id, (cool, lacks));
            view.breakers.insert(upstream.id, tripped);
            view.load.insert(upstream.id, (slots, sessions));
            if !missing.is_empty() {
                view.lacking.insert(upstream.key.id, missing);
            }
        }
        Ok(view)
    }

    pub(crate) async fn bind(
        &self,
        session: &SessionKey,
        upstream: i64,
        key: i64,
    ) -> redis::RedisResult<()> {
        BIND.key(&self.prefix)
            .arg(session_id(session))
            .arg(upstream)
            .arg(key)
            .arg(TTL.as_millis() as u64)
            .arg(ACTIVE.as_millis() as u64)
            .invoke_async(&mut self.redis.connection())
            .await
    }

    pub(crate) async fn due_for_probe(&self, keys: &[i64]) -> redis::RedisResult<Vec<i64>> {
        let script = &*DUE_FOR_PROBE;
        script
            .key(&self.prefix)
            .arg(keys)
            .invoke_async(&mut self.redis.connection())
            .await
    }

    pub(crate) async fn claim(&self, id: i64, force: bool) -> redis::RedisResult<bool> {
        CLAIM
            .key(format!("{}cool:{id}", self.prefix))
            .arg(u8::from(force))
            .invoke_async(&mut self.redis.connection())
            .await
    }

    pub(crate) async fn record(
        &self,
        upstream: i64,
        key: i64,
        model: &str,
        outcome: RoutingOutcome,
    ) -> redis::RedisResult<()> {
        let (kind, wait) = match outcome {
            RoutingOutcome::Success => ("ok", 0),
            RoutingOutcome::Reachable => ("reachable", 0),
            RoutingOutcome::Lacks => ("lacks", 0),
            RoutingOutcome::Failure(Penalty::Transient) => ("transient", 0),
            RoutingOutcome::Failure(Penalty::Until(wait)) => {
                ("fail", wait.as_millis().min(1_800_000) as u64)
            }
            RoutingOutcome::Failure(Penalty::Rejected) => ("fail", 1_800_000),
        };
        RECORD
            .key(format!("{}cool:{key}", self.prefix))
            .key(format!("{}lacks:{key}", self.prefix))
            .key(format!("{}breaker:{upstream}", self.prefix))
            .arg(kind)
            .arg(wait)
            .arg(model)
            .invoke_async(&mut self.redis.connection())
            .await
    }

    pub(crate) async fn acquire(
        &self,
        upstream: i64,
        limit: Option<u32>,
    ) -> anyhow::Result<Option<Slot>> {
        let key = format!("{}slots:{upstream}", self.prefix);
        let owner = uuid::Uuid::now_v7().to_string();
        let durable = if let Some(cap) = limit {
            let started = tokio::time::Instant::now();
            // Install cleanup before the SQL call. A cancelled caller may
            // leave the INSERT running on SQLite's connection worker.
            let mut claim = DurableSlotOwner {
                store: self.store.clone(),
                owner: owner.clone(),
                release: true,
            };
            if !self
                .store
                .claim_upstream_slot(upstream, &owner, cap, SLOT_TTL.as_millis() as u64)
                .await?
            {
                claim.release = false;
                return Ok(None);
            }
            Some(DurableSlot::new(claim, started))
        } else {
            None
        };
        Ok(Some(Slot::Shared(Box::new(RedisSlot::new(
            self.redis.clone(),
            key,
            owner,
            durable,
        )))))
    }

    pub(crate) async fn claim_waiter(
        &self,
        upstream: i64,
        wait: Duration,
    ) -> redis::RedisResult<Option<RedisMember>> {
        let mut member = RedisMember {
            redis: self.redis.clone(),
            key: format!("{}waiting:{upstream}", self.prefix),
            owner: uuid::Uuid::now_v7().to_string(),
            release: true,
        };
        let ttl = wait + Duration::from_secs(5);
        let acquired: bool = CLAIM_WAITER
            .key(&member.key)
            .arg(&member.owner)
            .arg(MAX_WAITING)
            .arg(ttl.as_millis() as u64)
            .invoke_async(&mut self.redis.connection())
            .await?;
        member.release = acquired;
        Ok(acquired.then_some(member))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RoutingOutcome {
    Success,
    Reachable,
    Failure(Penalty),
    Lacks,
}

pub(crate) enum Slot {
    Local { _slot: fastllm_core::health::Slot },
    Shared(Box<RedisSlot>),
}

impl Slot {
    pub(crate) fn lease(&self) -> Option<watch::Receiver<bool>> {
        match self {
            Self::Local { .. } => None,
            Self::Shared(slot) => slot.durable.as_ref().map(|slot| slot.lease.clone()),
        }
    }
}

pub(crate) async fn lost(lease: Option<watch::Receiver<bool>>) {
    if let Some(mut lease) = lease
        && lease.wait_for(|lost| *lost).await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

pub(crate) struct RedisSlot {
    _member: RedisMember,
    task: tokio::task::JoinHandle<()>,
    durable: Option<DurableSlot>,
}

pub(crate) struct RedisMember {
    redis: RedisState,
    key: String,
    owner: String,
    release: bool,
}

struct DurableSlot {
    _claim: DurableSlotOwner,
    lease: watch::Receiver<bool>,
    task: tokio::task::JoinHandle<()>,
}

struct DurableSlotOwner {
    store: fastllm_store::GatewayStore,
    owner: String,
    release: bool,
}

impl DurableSlot {
    fn new(claim: DurableSlotOwner, started: tokio::time::Instant) -> Self {
        let (sender, lease) = watch::channel(false);
        let renew_store = claim.store.clone();
        let renew_owner = claim.owner.clone();
        let task = tokio::spawn(async move {
            let mut timer = tokio::time::interval_at(started + SLOT_RENEW, SLOT_RENEW);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut deadline = started + SLOT_TTL;
            loop {
                timer.tick().await;
                let started = tokio::time::Instant::now();
                let renewed = tokio::time::timeout_at(
                    deadline,
                    renew_store.renew_upstream_slot(&renew_owner, SLOT_TTL.as_millis() as u64),
                )
                .await;
                if !matches!(renewed, Ok(Ok(true))) {
                    tracing::warn!(?renewed, "durable upstream concurrency lease lost");
                    let _ = sender.send(true);
                    return;
                }
                // Bound the local deadline even when SQLite waits to acquire the writer.
                deadline = started + SLOT_TTL;
            }
        });
        Self {
            _claim: claim,
            lease,
            task,
        }
    }
}

impl Drop for DurableSlot {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Drop for DurableSlotOwner {
    fn drop(&mut self) {
        if self.release
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let store = self.store.clone();
            let owner = std::mem::take(&mut self.owner);
            runtime.spawn(async move {
                if let Err(error) = store.release_upstream_slot(&owner).await {
                    tracing::warn!(%error, "releasing durable upstream concurrency slot failed");
                }
            });
        }
    }
}

impl RedisSlot {
    fn new(redis: RedisState, key: String, owner: String, durable: Option<DurableSlot>) -> Self {
        let conn = redis.clone();
        let slot_key = key.clone();
        let slot_owner = owner.clone();
        let task = tokio::spawn(async move {
            let mut timer = tokio::time::interval(SLOT_RENEW);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // This observation orders routes. The durable lease enforces their cap.
            let observe = &*OBSERVE;
            loop {
                timer.tick().await;
                let result: redis::RedisResult<()> = observe
                    .key(&slot_key)
                    .arg(&slot_owner)
                    .arg(SLOT_TTL.as_millis() as u64)
                    .invoke_async(&mut conn.connection())
                    .await;
                if let Err(error) = result {
                    tracing::debug!(%error, "updating upstream load observation failed");
                }
            }
        });
        Self {
            _member: RedisMember {
                redis,
                key,
                owner,
                release: true,
            },
            task,
            durable,
        }
    }
}

impl Drop for RedisSlot {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Drop for RedisMember {
    fn drop(&mut self) {
        if self.release
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let redis = self.redis.clone();
            let key = std::mem::take(&mut self.key);
            let owner = std::mem::take(&mut self.owner);
            runtime.spawn(async move {
                if let Err(error) = redis::cmd("ZREM")
                    .arg(key)
                    .arg(owner)
                    .exec_async(&mut redis.connection())
                    .await
                {
                    tracing::debug!(%error, "releasing Redis upstream membership failed");
                }
            });
        }
    }
}

/// Redis scripts are immutable and cache their SHA1 hash; build each once
/// instead of re-hashing the source on every request.
static VIEW: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            local time = redis.call('TIME')
            local now = time[1] * 1000 + math.floor(time[2] / 1000)
            local p = KEYS[1]
            local session = ARGV[1]
            local bound = {}
            if session ~= '' then
                local key = p .. 'binding:' .. session
                bound = redis.call('HMGET', key, 'upstream', 'key')
                if bound[1] then
                    redis.call('PEXPIRE', key, ARGV[2])
                    local active = p .. 'sessions:' .. bound[1]
                    redis.call('ZADD', active, now, session)
                    redis.call('PEXPIRE', active, ARGV[3])
                end
            end
            local rows = {}
            for i = 5, #ARGV, 2 do
                local upstream, key = ARGV[i], ARGV[i+1]
                local cool = tonumber(redis.call('HGET', p .. 'cool:' .. key, 'until') or 0)
                local breaker = tonumber(redis.call('HGET', p .. 'breaker:' .. upstream, 'until') or 0)
                local slots = p .. 'slots:' .. upstream
                local active = p .. 'sessions:' .. upstream
                local lacks_key = p .. 'lacks:' .. key
                local lacks = tonumber(redis.call('ZSCORE', lacks_key, ARGV[4]) or 0)
                local missing = {}
                if ARGV[4] == '' then
                    missing = redis.call('ZRANGEBYSCORE', lacks_key, '(' .. now, '+inf', 'WITHSCORES')
                end
                rows[#rows+1] = {
                    cool > now and cool or 0, lacks > now and 1 or 0,
                    breaker > now and 1 or 0, redis.call('ZCOUNT', slots, '(' .. now, '+inf'),
                    redis.call('ZCOUNT', active, '(' .. (now - tonumber(ARGV[3])), '+inf'), missing
                }
            end
            return {{bound[1] or false, bound[2] or false}, rows}
        ",
    )
});
static BIND: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            local time = redis.call('TIME')
            local now = time[1] * 1000 + math.floor(time[2] / 1000)
            local p, session = KEYS[1], ARGV[1]
            local binding = p .. 'binding:' .. session
            local old = redis.call('HGET', binding, 'upstream')
            if old and old ~= ARGV[2] then
                redis.call('ZREM', p .. 'sessions:' .. old, session)
            end
            redis.call('HSET', binding, 'upstream', ARGV[2], 'key', ARGV[3])
            redis.call('PEXPIRE', binding, ARGV[4])
            local active = p .. 'sessions:' .. ARGV[2]
            redis.call('ZREMRANGEBYSCORE', active, '-inf', now - tonumber(ARGV[5]))
            redis.call('ZADD', active, now, session)
            redis.call('PEXPIRE', active, ARGV[5])
        ",
    )
});
static DUE_FOR_PROBE: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            local time = redis.call('TIME')
            local now = time[1] * 1000 + math.floor(time[2] / 1000)
            local due = {}
            for _, id in ipairs(ARGV) do
                local until_at = tonumber(redis.call('HGET', KEYS[1] .. 'cool:' .. id, 'until') or 0)
                if until_at > 0 and until_at <= now then due[#due+1] = id end
            end
            return due
        ",
    )
});
static CLAIM: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            if ARGV[1] == '1' then return 1 end
            local time = redis.call('TIME')
            local now = time[1] * 1000 + math.floor(time[2] / 1000)
            local deadline = tonumber(redis.call('HGET', KEYS[1], 'until') or 0)
            if deadline == 0 then return 1 end
            if deadline > now then return 0 end
            redis.call('HSET', KEYS[1], 'until', now + 60000)
            redis.call('PEXPIRE', KEYS[1], 3600000)
            return 1
        ",
    )
});
static RECORD: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            local time = redis.call('TIME')
            local now = time[1] * 1000 + math.floor(time[2] / 1000)
            local kind = ARGV[1]
            if kind == 'lacks' then
                redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', now)
                redis.call('ZADD', KEYS[2], now + 21600000, ARGV[3])
                redis.call('PEXPIRE', KEYS[2], 21600000)
                return
            end
            if kind == 'reachable' then
                redis.call('DEL', KEYS[1])
                return
            end
            if kind == 'ok' then
                redis.call('DEL', KEYS[1])
                redis.call('ZREM', KEYS[2], ARGV[3])
            else
                local wait = tonumber(ARGV[2])
                if kind == 'transient' then
                    local strikes = redis.call('HINCRBY', KEYS[1], 'strikes', 1)
                    wait = math.min(5000 * 2 ^ math.min(strikes - 1, 16), 300000)
                end
                local old = tonumber(redis.call('HGET', KEYS[1], 'until') or 0)
                redis.call('HSET', KEYS[1], 'until', math.max(old, now + wait))
                redis.call('PEXPIRE', KEYS[1], 3600000)
            end
            local values = redis.call('HMGET', KEYS[3], 'start', 'until')
            local start, until_open = tonumber(values[1] or 0), tonumber(values[2] or 0)
            if now - start >= 60000 then
                redis.call('HSET', KEYS[3], 'start', now, 'ok', 0, 'fail', 0)
            end
            if kind == 'ok' then
                redis.call('HINCRBY', KEYS[3], 'ok', 1)
            else
                local fails = redis.call('HINCRBY', KEYS[3], 'fail', 1)
                local total = fails + tonumber(redis.call('HGET', KEYS[3], 'ok') or 0)
                if total >= 5 and fails * 2 > total and until_open <= now then
                    redis.call('HSET', KEYS[3], 'until', now + 30000, 'start', now + 30000, 'ok', 0, 'fail', 0)
                end
            end
            redis.call('PEXPIRE', KEYS[3], 120000)
        ",
    )
});
static CLAIM_WAITER: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            local time = redis.call('TIME')
            local now = time[1] * 1000 + math.floor(time[2] / 1000)
            redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
            if redis.call('ZCARD', KEYS[1]) >= tonumber(ARGV[2]) then return 0 end
            redis.call('ZADD', KEYS[1], now + tonumber(ARGV[3]), ARGV[1])
            redis.call('PEXPIRE', KEYS[1], ARGV[3])
            return 1
        ",
    )
});
static OBSERVE: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
                local time = redis.call('TIME')
                local now = time[1] * 1000 + math.floor(time[2] / 1000)
                redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
                redis.call('ZADD', KEYS[1], now + tonumber(ARGV[2]), ARGV[1])
                redis.call('PEXPIRE', KEYS[1], ARGV[2])
            ",
    )
});

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::config::RedisSettings;

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_REDIS_URL pointing to a standalone Redis"]
    async fn redis_routing_shares_leases_health_and_session_bindings() {
        let settings = RedisSettings {
            url: std::env::var("FASTLLM_TEST_REDIS_URL").unwrap(),
            prefix: format!("fastllm-routing-test-{}", uuid::Uuid::now_v7()),
            ca_cert: std::env::var_os("FASTLLM_TEST_REDIS_CA_CERT").map(Into::into),
        };
        let (master_key, _) = fastllm_store::SecretKey::generate().unwrap();
        let store = fastllm_store::Store::in_memory(master_key).await.unwrap();
        let a = SharedRouting::new(
            RedisState::connect(&settings).await.unwrap(),
            store.clone().into(),
        );
        let b = SharedRouting::new(RedisState::connect(&settings).await.unwrap(), store.into());

        let wait = Duration::from_secs(10);
        let first_waiter = a.claim_waiter(1, wait).await.unwrap().unwrap();
        let second_waiter = b.claim_waiter(1, wait).await.unwrap().unwrap();
        let third_waiter = a.claim_waiter(1, wait).await.unwrap().unwrap();
        assert!(b.claim_waiter(1, wait).await.unwrap().is_none());
        drop(second_waiter);
        let renewed_waiter = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(waiter) = b.claim_waiter(1, wait).await.unwrap() {
                    break waiter;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        drop((first_waiter, third_waiter, renewed_waiter));

        let first = a.acquire(1, Some(1)).await.unwrap().unwrap();
        assert!(b.acquire(1, Some(1)).await.unwrap().is_none());
        let Slot::Shared(ref active) = first else {
            panic!("expected Redis lease")
        };
        let observe = |key: String| {
            let redis = a.redis.clone();
            async move {
                loop {
                    let count: u32 = redis::cmd("ZCARD")
                        .arg(&key)
                        .query_async(&mut redis.connection())
                        .await
                        .unwrap();
                    if count > 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(2), observe(active._member.key.clone()))
            .await
            .unwrap();
        redis::cmd("DEL")
            .arg(&active._member.key)
            .exec_async(&mut a.redis.connection())
            .await
            .unwrap();
        assert!(
            b.acquire(1, Some(1)).await.unwrap().is_none(),
            "a lost Redis key must not open the cap"
        );
        tokio::time::timeout(
            SLOT_RENEW + Duration::from_secs(2),
            observe(active._member.key.clone()),
        )
        .await
        .unwrap();
        assert!(
            !*first.lease().unwrap().borrow(),
            "the SQLite lease stays valid"
        );
        assert!(b.acquire(1, Some(1)).await.unwrap().is_none());
        drop(first);
        let reopened = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(slot) = b.acquire(1, Some(1)).await.unwrap() {
                    break slot;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(a.acquire(1, Some(1)).await.unwrap().is_none());
        drop(reopened);

        let session = SessionKey::of(Some(42), "chat", |_| None, Some("conversation")).unwrap();
        a.bind(&session, 1, 7).await.unwrap();
        let view = b.view(Some(&session), Some("chat"), &[]).await.unwrap();
        assert_eq!(
            view.binding,
            Some(Binding {
                upstream: 1,
                key: 7
            })
        );
        b.bind(&session, 2, 8).await.unwrap();
        assert_eq!(
            a.view(Some(&session), Some("chat"), &[])
                .await
                .unwrap()
                .binding,
            Some(Binding {
                upstream: 2,
                key: 8
            })
        );

        a.record(1, 7, "chat", RoutingOutcome::Failure(Penalty::Rejected))
            .await
            .unwrap();
        assert!(!b.claim(7, false).await.unwrap());
        redis::cmd("HSET")
            .arg(format!("{}cool:7", a.prefix))
            .arg("until")
            .arg(1)
            .exec_async(&mut a.redis.connection())
            .await
            .unwrap();
        assert_eq!(b.due_for_probe(&[7, 8]).await.unwrap(), [7]);
        assert!(b.claim(7, false).await.unwrap());
        assert!(!a.claim(7, false).await.unwrap());
        a.record(1, 7, "chat", RoutingOutcome::Success)
            .await
            .unwrap();
        assert!(b.claim(7, false).await.unwrap());

        let target = Upstream::draft(
            &crate::Settings::from_lookup(|_| None).unwrap(),
            Protocol::OpenAiChat,
            fastllm_providers::Provider::Generic,
            "https://example.com".to_owned(),
            "test-key",
            None,
        )
        .unwrap();
        let candidates = [(std::sync::Arc::new(target), Protocol::OpenAiChat)];
        a.record(0, 0, "missing", RoutingOutcome::Lacks)
            .await
            .unwrap();
        let view = b.view(None, Some("missing"), &candidates).await.unwrap();
        assert!(view.lacks(0, "missing"));
        let diagnostics = b.view(None, None, &candidates).await.unwrap();
        assert_eq!(diagnostics.lacking[&0][0].0, "missing");
        a.record(0, 0, "missing", RoutingOutcome::Success)
            .await
            .unwrap();
        assert!(
            !b.view(None, Some("missing"), &candidates)
                .await
                .unwrap()
                .lacks(0, "missing")
        );
    }
}
