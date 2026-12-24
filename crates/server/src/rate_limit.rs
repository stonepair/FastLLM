//! Request rate limits with in-memory and Redis implementations.

use std::sync::{Arc, LazyLock};

use fastllm_core::{
    clock::unix_secs,
    limits::{self, Estimate, Limiter, Limits, Refused, Scope},
};

use redis::Script;

use crate::{error::RelayError, redis_state::RedisState};

#[derive(Debug)]
pub(crate) enum RateLimiter {
    Memory(Arc<Limiter>),
    Redis(RedisState),
}

impl RateLimiter {
    pub(crate) fn new(redis: Option<RedisState>) -> Self {
        match redis {
            Some(redis) => Self::Redis(redis),
            None => Self::Memory(Arc::default()),
        }
    }

    pub(crate) async fn admit(
        &self,
        levels: &[(Scope, Limits)],
        model: &str,
        estimate: Estimate,
    ) -> Result<Admission, RelayError> {
        let redis = match self {
            Self::Redis(redis) => redis,
            Self::Memory(memory) => {
                return memory
                    .admit(levels, estimate, unix_secs())
                    .map(Admission::Memory)
                    .map_err(RelayError::RateLimited);
            }
        };
        // Counts are bounded within Lua's exact integer range. Larger limits
        // are effectively unlimited for traffic that can fit in one minute.
        let safe = (1u64 << 53) - 1;
        let reserved = levels
            .iter()
            .filter_map(|(_, l)| l.tpm)
            .min()
            .map_or(0, |tpm| estimate.tokens(tpm).min(safe));
        let script = &*ADMIT_SCRIPT;
        let mut command = script.prepare_invoke();
        command.key(redis.key("rate")).arg(reserved).arg(safe);
        let mut held = Vec::new();
        for &(scope, limit) in levels {
            let field = field(scope, model);
            command
                .arg(&field)
                .arg(limit.rpm.map_or(-1, i64::from))
                .arg(limit.tpm.map_or(-1, |tpm| tpm.min(safe) as i64));
            if limit.tpm.is_some() {
                held.push(field);
            }
        }
        let (minute, refused, tokens, retry_after): (u64, usize, bool, u64) = command
            .invoke_async(&mut redis.connection())
            .await
            .map_err(RelayError::internal)?;
        if refused > 0 {
            let scope = levels[refused - 1].0;
            return Err(RelayError::RateLimited(Refused {
                scope,
                tokens,
                retry_after,
            }));
        }
        Ok(Admission::Redis(RedisAdmission {
            redis: redis.clone(),
            minute,
            reserved,
            held,
        }))
    }

    pub(crate) async fn current(&self, scopes: &[Scope]) -> redis::RedisResult<Vec<(u32, u64)>> {
        let redis = match self {
            Self::Redis(redis) => redis,
            Self::Memory(memory) => {
                let now = unix_secs();
                return Ok(scopes
                    .iter()
                    .map(|&scope| memory.current(scope, now))
                    .collect());
            }
        };
        if scopes.is_empty() {
            return Ok(Vec::new());
        }
        let mut command = CURRENT.prepare_invoke();
        command.key(redis.key("rate"));
        for &scope in scopes {
            command.arg(field(scope, ""));
        }
        command.invoke_async(&mut redis.connection()).await
    }
}

fn field(scope: Scope, model: &str) -> String {
    match scope {
        Scope::ApiKey(id) => format!("key:{id}"),
        Scope::Account(id) => format!("account:{id}"),
        Scope::Project(id) => format!("project:{id}"),
        Scope::ProjectModel(id, _) => format!("model:{id}:{model}"),
    }
}

// Do the checks before any increments. A first request may exceed a TPM
// limit on its own, matching the in-memory limiter.
const ADMIT: &str = r"
    local now = tonumber(redis.call('TIME')[1])
    local minute = math.floor(now / 60)
    local retry = 60 - now % 60
    local key = KEYS[1] .. ':' .. minute
    local reserved = tonumber(ARGV[1])
    local max = tonumber(ARGV[2])
    for i = 3, #ARGV, 3 do
        local field = ARGV[i]
        local rpm = tonumber(ARGV[i + 1])
        local tpm = tonumber(ARGV[i + 2])
        local requests = tonumber(redis.call('HGET', key, field .. ':r') or 0)
        local tokens = tonumber(redis.call('HGET', key, field .. ':t') or 0)
        local index = (i - 3) / 3 + 1
        if rpm >= 0 and requests >= rpm then
            return {minute, index, 0, retry}
        end
        if tpm >= 0 and tokens > 0 and reserved > tpm - tokens then
            return {minute, index, 1, retry}
        end
    end
    for i = 3, #ARGV, 3 do
        local field = ARGV[i]
        redis.call('HINCRBY', key, field .. ':r', 1)
        if tonumber(ARGV[i + 2]) >= 0 then
            local tokens = tonumber(redis.call('HGET', key, field .. ':t') or 0)
            local next = tokens + math.min(reserved, max - tokens)
            redis.call('HSET', key, field .. ':t', string.format('%.0f', next))
        end
    end
    redis.call('EXPIREAT', key, (minute + 1) * 60)
    return {minute, 0, 0, 0}
";

/// Scripts are immutable and cache their SHA1; creating them once avoids
/// re-hashing the source on every request.
static ADMIT_SCRIPT: LazyLock<Script> = LazyLock::new(|| Script::new(ADMIT));

static CURRENT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
        local minute = math.floor(tonumber(redis.call('TIME')[1]) / 60)
        local key = KEYS[1] .. ':' .. minute
        local result = {}
        for i, field in ipairs(ARGV) do
            local values = redis.call('HMGET', key, field .. ':r', field .. ':t')
            result[i] = {values[1] or '0', values[2] or '0'}
        end
        return result
    ",
    )
});

#[derive(Debug)]
pub(crate) enum Admission {
    Memory(limits::Admission),
    Redis(RedisAdmission),
}

impl Admission {
    pub(crate) fn needs_async_settlement(&self) -> bool {
        matches!(self, Self::Redis(admission) if !admission.held.is_empty())
    }

    pub(crate) fn settle(self, used: u64) -> Option<tokio::task::JoinHandle<()>> {
        match self {
            Self::Memory(admission) => {
                admission.settle(used);
                None
            }
            Self::Redis(mut admission) => admission.adjust(used),
        }
    }
}

#[derive(Debug)]
pub(crate) struct RedisAdmission {
    redis: RedisState,
    minute: u64,
    reserved: u64,
    held: Vec<String>,
}

impl RedisAdmission {
    fn adjust(&mut self, used: u64) -> Option<tokio::task::JoinHandle<()>> {
        let fields = std::mem::take(&mut self.held);
        if fields.is_empty() {
            return None;
        }
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let redis = self.redis.clone();
        let minute = self.minute;
        let reserved = self.reserved;
        // Streaming completion and cancellation both run through synchronous
        // callbacks. The short-lived window also clears reservations after a crash.
        Some(runtime.spawn(async move {
            let safe = (1u64 << 53) - 1;
            let key = redis.key(format_args!("rate:{minute}"));
            let result: redis::RedisResult<i32> = ADJUST
                .key(key)
                .arg(minute)
                .arg(reserved)
                .arg(used.min(safe))
                .arg(safe)
                .arg(fields)
                .invoke_async(&mut redis.connection())
                .await;
            if let Err(error) = result {
                tracing::warn!(%error, "adjusting Redis token usage failed");
            }
        }))
    }
}

static ADJUST: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
        local now = tonumber(redis.call('TIME')[1])
        if math.floor(now / 60) ~= tonumber(ARGV[1]) then return 0 end
        local reserved = tonumber(ARGV[2])
        local used = tonumber(ARGV[3])
        local max = tonumber(ARGV[4])
        for i = 5, #ARGV do
            local field = ARGV[i] .. ':t'
            local tokens = tonumber(redis.call('HGET', KEYS[1], field) or 0)
            if tokens > 0 then
                local remaining = math.max(0, tokens - reserved)
                local next = remaining + math.min(used, max - remaining)
                redis.call('HSET', KEYS[1], field, string.format('%.0f', next))
            end
        end
        return 1
    ",
    )
});

impl Drop for RedisAdmission {
    fn drop(&mut self) {
        // Dropping the handle detaches the task when there is no client
        // left to wait for the reservation to be returned.
        drop(self.adjust(0));
    }
}
