//! Per-key health: which upstream keys to skip after failures.
//!
//! State lives outside the routing snapshot, keyed by the key's database
//! id, so a reload (SIGHUP or an admin change) does not forget that a key
//! is failing. Each key has one atomic word, its cooldown deadline, read on
//! every request without a lock.
//!
//! - A key in cooldown is skipped, as long as some other key is usable.
//! - When the cooldown ends, exactly one request may try the key (a
//!   probe). Success clears it; failure doubles the cooldown, up to a cap.
//! - When every candidate is cooling down, the one that recovers first is
//!   tried anyway: a short blip must not become a total outage
//!   (litellm special-cases a deployment that is alone in its group for
//!   the same reason).
//!
//! Separately, keys of one upstream do not always serve the same models:
//! one may lack a model the others have (an older account tier, a model
//! not yet enabled on it). That is tracked per (key, model), so the key
//! keeps serving its other models: see [`Health::lacks`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// First cooldown after a transient failure (5xx, 429 without a hint,
/// connect error).
const BASE: Duration = Duration::from_secs(5);
/// Longest cooldown for transient failures.
const MAX: Duration = Duration::from_secs(5 * 60);
/// Cooldown for a key the upstream rejected (401, 402, 403). Long, since
/// it will not fix itself, but not permanent: an operator may top up the
/// account, and a probe then brings the key back without a restart.
const REJECTED: Duration = Duration::from_secs(30 * 60);
/// How long a key is assumed to lack a model after the upstream said so.
/// Long enough not to retry it on every request; short enough that a
/// model enabled on the account later is picked up without a restart. A
/// success, or a check that finds the model, clears it sooner.
const LACKS_FOR: Duration = Duration::from_secs(6 * 3600);
/// How long a probe holds its slot. A probe that never reports back (its
/// request was dropped) frees the key for another probe after this.
const PROBE_LEASE: Duration = Duration::from_secs(60);

/// Why a key is being cooled down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Penalty {
    /// Overloaded, rate-limited without a hint, or unreachable: back off
    /// exponentially.
    Transient,
    /// The upstream said when to come back (`Retry-After`, rate-limit
    /// reset headers).
    Until(Duration),
    /// The credential was refused: out of credit, revoked, wrong.
    Rejected,
}

#[derive(Debug, Default)]
struct KeyState {
    /// Unix milliseconds until which the key is skipped; 0 when healthy.
    cool_until: AtomicU64,
    /// Consecutive transient failures, for the exponential backoff.
    strikes: AtomicU32,
}

/// Health of every key, by key id, and requests in flight per upstream,
/// by upstream id.
#[derive(Debug, Default)]
pub struct Health {
    keys: RwLock<HashMap<i64, Arc<KeyState>>>,
    upstreams: RwLock<HashMap<i64, Arc<UpstreamState>>>,
    /// (key id, client model name) -> Unix milliseconds until which the
    /// key is assumed not to serve that model. Usually empty, so checked
    /// with one read of `has_lacks` on the hot path.
    lacks: RwLock<HashMap<(i64, Box<str>), u64>>,
    has_lacks: std::sync::atomic::AtomicBool,
}

/// Failure-rate breaker window and thresholds (litellm's defaults): a
/// upstream trips when, within one window, at least `BREAKER_MIN` requests
/// finished and more than half failed.
const BREAKER_WINDOW: Duration = Duration::from_secs(60);
const BREAKER_MIN: u32 = 5;
/// How long a tripped upstream is passed over before it gets traffic again.
const BREAKER_OPEN: Duration = Duration::from_secs(30);

/// Per-upstream outcome counts for the current window, and when the
/// breaker reopens. All atomic: updated on every request without a lock.
#[derive(Debug, Default)]
struct UpstreamState {
    in_flight: AtomicU32,
    /// Unix milliseconds the current window started.
    window_start: AtomicU64,
    ok: AtomicU32,
    failed: AtomicU32,
    /// Unix milliseconds until which the upstream is passed over.
    open_until: AtomicU64,
}

/// A held concurrency slot on an upstream; released on drop, so a request
/// that panics or whose client disconnects still gives it back.
#[derive(Debug)]
pub struct Slot(Arc<UpstreamState>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A key's standing, as seen when choosing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Healthy,
    /// Cooling down until this Unix millisecond.
    Cooling(u64),
}

/// Health observations needed to order a request's routing candidates.
pub trait HealthView {
    fn standing(&self, id: i64) -> Standing;
    fn tripped(&self, id: i64) -> bool;
    fn lacks(&self, id: i64, model: &str) -> bool;
}

impl HealthView for Health {
    fn standing(&self, id: i64) -> Standing {
        self.standing(id)
    }

    fn tripped(&self, id: i64) -> bool {
        self.tripped(id)
    }

    fn lacks(&self, id: i64, model: &str) -> bool {
        self.lacks(id, model)
    }
}

impl Health {
    fn state(&self, id: i64) -> Arc<KeyState> {
        if let Some(s) = self.read().get(&id) {
            return s.clone();
        }
        self.write().entry(id).or_default().clone()
    }

    #[must_use]
    pub fn standing(&self, id: i64) -> Standing {
        let Some(s) = self.read().get(&id).cloned() else {
            return Standing::Healthy;
        };
        let until = s.cool_until.load(Ordering::Acquire);
        if until > now_ms() {
            Standing::Cooling(until)
        } else {
            Standing::Healthy
        }
    }

    /// Claims the key for a request. A healthy key is always granted. A
    /// key whose cooldown has just ended is granted to one caller only, as
    /// a probe; others see it as still cooling for [`PROBE_LEASE`].
    /// `force` grants a cooling key anyway (the last resort when all are
    /// cooling).
    pub fn claim(&self, id: i64, force: bool) -> bool {
        let Some(s) = self.read().get(&id).cloned() else {
            return true;
        };
        let now = now_ms();
        let until = s.cool_until.load(Ordering::Acquire);
        if until == 0 || force {
            return true;
        }
        if until > now {
            return false;
        }
        // Cooldown over: let exactly one caller through, and hold the key
        // for the others while it finds out.
        s.cool_until
            .compare_exchange(
                until,
                now + ms(PROBE_LEASE),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// The key worked: clear its cooldown and strikes.
    pub fn success(&self, id: i64) {
        if let Some(s) = self.read().get(&id) {
            if s.cool_until.swap(0, Ordering::AcqRel) != 0 {
                tracing::info!(key = id, "upstream key recovered");
            }
            s.strikes.store(0, Ordering::Release);
        }
    }

    /// The key failed: cool it down. Returns how long.
    pub fn failure(&self, id: i64, penalty: Penalty) -> Duration {
        let s = self.state(id);
        let wait = match penalty {
            Penalty::Until(d) => d.min(REJECTED),
            Penalty::Rejected => REJECTED,
            Penalty::Transient => {
                let strikes = s.strikes.fetch_add(1, Ordering::AcqRel);
                BASE.saturating_mul(1u32 << strikes.min(16)).min(MAX)
            }
        };
        let until = now_ms() + ms(wait);
        // Never shorten a cooldown another request already set longer.
        s.cool_until.fetch_max(until, Ordering::AcqRel);
        wait
    }

    fn upstream(&self, id: i64) -> Arc<UpstreamState> {
        let found = self
            .upstreams
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned();
        found.unwrap_or_else(|| {
            self.upstreams
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(id)
                .or_default()
                .clone()
        })
    }

    /// Takes a concurrency slot on upstream `id`, if fewer than `limit`
    /// are taken. No limit always succeeds.
    #[must_use]
    pub fn acquire(&self, id: i64, limit: Option<u32>) -> Option<Slot> {
        let ch = self.upstream(id);
        let limit = limit.unwrap_or(u32::MAX);
        ch.in_flight
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < limit).then_some(n + 1)
            })
            .ok()
            .map(|_| Slot(ch))
    }

    /// Requests in flight on upstream `id`.
    #[must_use]
    pub fn in_flight(&self, id: i64) -> u32 {
        self.upstreams
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .map_or(0, |c| c.in_flight.load(Ordering::Acquire))
    }

    /// Whether upstream `id`'s breaker is open (it is failing too often).
    #[must_use]
    pub fn tripped(&self, id: i64) -> bool {
        let found = self
            .upstreams
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned();
        found.is_some_and(|c| c.open_until.load(Ordering::Acquire) > now_ms())
    }

    /// Records one finished request on upstream `id`; trips its breaker
    /// when the window crosses the thresholds. Returns true when this call
    /// tripped it.
    pub fn record(&self, id: i64, ok: bool) -> bool {
        let ch = self.upstream(id);
        let now = now_ms();
        let start = ch.window_start.load(Ordering::Acquire);
        if now.saturating_sub(start) >= ms(BREAKER_WINDOW)
            && ch
                .window_start
                .compare_exchange(start, now, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            // New window. Racing updates may land in either window; the
            // breaker is a heuristic, so that is fine.
            ch.ok.store(0, Ordering::Release);
            ch.failed.store(0, Ordering::Release);
        }
        if ok {
            ch.ok.fetch_add(1, Ordering::AcqRel);
            return false;
        }
        let failed = ch.failed.fetch_add(1, Ordering::AcqRel) + 1;
        let total = failed + ch.ok.load(Ordering::Acquire);
        if total >= BREAKER_MIN
            && failed * 2 > total
            && ch.open_until.load(Ordering::Acquire) <= now
        {
            ch.open_until
                .store(now + ms(BREAKER_OPEN), Ordering::Release);
            // Start counting afresh once it closes.
            ch.ok.store(0, Ordering::Release);
            ch.failed.store(0, Ordering::Release);
            ch.window_start
                .store(now + ms(BREAKER_OPEN), Ordering::Release);
            return true;
        }
        false
    }

    /// Whether key `id` is known not to serve `model` (the name clients
    /// use; on one upstream it maps to one upstream name).
    #[must_use]
    pub fn lacks(&self, id: i64, model: &str) -> bool {
        if !self.has_lacks.load(Ordering::Acquire) {
            return false;
        }
        self.lacks_read()
            .get(&(id, model.into()))
            .is_some_and(|until| *until > now_ms())
    }

    /// The upstream said key `id` does not serve `model`. The key keeps
    /// serving everything else.
    pub fn lacks_model(&self, id: i64, model: &str) {
        let until = now_ms() + ms(LACKS_FOR);
        let mut w = self.lacks_write();
        let fresh = w.insert((id, model.into()), until).is_none();
        self.has_lacks.store(true, Ordering::Release);
        if fresh {
            tracing::info!(
                key = id,
                model,
                "upstream key does not serve this model; trying other upstreams first for it"
            );
        }
    }

    /// Key `id` served `model`: forget that it lacked it.
    pub fn serves_model(&self, id: i64, model: &str) {
        if !self.has_lacks.load(Ordering::Acquire) {
            return;
        }
        let mut w = self.lacks_write();
        w.remove(&(id, model.into()));
        self.has_lacks.store(!w.is_empty(), Ordering::Release);
    }

    /// Models key `id` is currently known to lack, with when each entry
    /// expires (Unix milliseconds), sorted by model.
    #[must_use]
    pub fn lacked_models(&self, id: i64) -> Vec<(String, u64)> {
        if !self.has_lacks.load(Ordering::Acquire) {
            return Vec::new();
        }
        let now = now_ms();
        let mut out: Vec<(String, u64)> = self
            .lacks_read()
            .iter()
            .filter(|((key, _), until)| *key == id && **until > now)
            .map(|((_, m), until)| (m.to_string(), *until))
            .collect();
        out.sort();
        out
    }

    /// Keys whose cooldown has ended and that no request has tried since:
    /// the ones a background probe should check.
    #[must_use]
    pub fn due_for_probe(&self) -> Vec<i64> {
        let now = now_ms();
        self.read()
            .iter()
            .filter(|(_, s)| {
                let until = s.cool_until.load(Ordering::Acquire);
                until != 0 && until <= now
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// Ends every cooldown, keeping the keys due for a probe.
    pub fn expire_all(&self) {
        let past = now_ms().saturating_sub(1);
        for s in self.read().values() {
            if s.cool_until.load(Ordering::Acquire) != 0 {
                s.cool_until.store(past, Ordering::Release);
            }
        }
    }

    /// Forgets keys that no longer exist, after a reload. In-flight
    /// counters are kept: requests that started before the reload still
    /// hold their slots.
    pub fn retain(&self, live: &std::collections::HashSet<i64>) {
        self.write().retain(|id, _| live.contains(id));
        let now = now_ms();
        let mut w = self.lacks_write();
        w.retain(|(id, _), until| live.contains(id) && *until > now);
        self.has_lacks.store(!w.is_empty(), Ordering::Release);
    }

    fn lacks_read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<(i64, Box<str>), u64>> {
        self.lacks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lacks_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<(i64, Box<str>), u64>> {
        self.lacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<i64, Arc<KeyState>>> {
        self.keys
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<i64, Arc<KeyState>>> {
        self.keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cool_for(h: &Health, id: i64) -> u64 {
        match h.standing(id) {
            Standing::Cooling(until) => until.saturating_sub(now_ms()),
            Standing::Healthy => 0,
        }
    }

    #[test]
    fn unknown_keys_are_healthy() {
        let h = Health::default();
        assert_eq!(h.standing(1), Standing::Healthy);
        assert!(h.claim(1, false));
    }

    #[test]
    fn transient_failures_back_off_exponentially_up_to_a_cap() {
        let h = Health::default();
        assert_eq!(h.failure(1, Penalty::Transient), BASE);
        assert_eq!(h.failure(1, Penalty::Transient), BASE * 2);
        assert_eq!(h.failure(1, Penalty::Transient), BASE * 4);
        for _ in 0..20 {
            h.failure(1, Penalty::Transient);
        }
        assert_eq!(h.failure(1, Penalty::Transient), MAX);
        assert!(!h.claim(1, false));
        assert!(h.claim(1, true), "forced as a last resort");
        h.success(1);
        assert_eq!(h.standing(1), Standing::Healthy);
        assert_eq!(h.failure(1, Penalty::Transient), BASE, "strikes reset");
    }

    #[test]
    fn hints_and_rejections() {
        let h = Health::default();
        assert_eq!(
            h.failure(1, Penalty::Until(Duration::from_secs(7))),
            Duration::from_secs(7)
        );
        assert!(cool_for(&h, 1) > 6_000);
        assert_eq!(h.failure(2, Penalty::Rejected), REJECTED);
        // A shorter penalty does not cut a longer cooldown short.
        h.failure(2, Penalty::Until(Duration::from_secs(1)));
        assert!(cool_for(&h, 2) > 60_000);
    }

    #[test]
    fn one_probe_after_cooldown() {
        let h = Health::default();
        h.failure(1, Penalty::Transient);
        // Pretend the cooldown just ended.
        h.state(1).cool_until.store(now_ms() - 1, Ordering::Release);
        assert!(h.claim(1, false), "first caller probes");
        assert!(!h.claim(1, false), "others wait for the probe");
        h.success(1);
        assert!(h.claim(1, false));
        assert!(h.claim(1, false));
    }

    #[test]
    fn concurrency_slots() {
        let h = Health::default();
        let a = h.acquire(1, Some(2)).unwrap();
        let b = h.acquire(1, Some(2)).unwrap();
        assert!(h.acquire(1, Some(2)).is_none(), "full");
        assert!(h.acquire(2, Some(2)).is_some(), "per upstream");
        drop(a);
        let c = h.acquire(1, Some(2)).unwrap();
        drop((b, c));
        let unlimited: Vec<_> = (0..100).map(|_| h.acquire(3, None).unwrap()).collect();
        assert_eq!(unlimited.len(), 100);
    }

    #[test]
    fn breaker_trips_on_a_high_failure_rate_with_enough_traffic() {
        let h = Health::default();
        // Four failures: not enough traffic yet.
        for _ in 0..4 {
            assert!(!h.record(1, false));
        }
        assert!(!h.tripped(1));
        assert!(h.record(1, false), "fifth failure trips it");
        assert!(h.tripped(1));
        assert!(!h.tripped(2), "per upstream");

        // Mostly successes: never trips.
        for _ in 0..10 {
            h.record(3, true);
        }
        for _ in 0..9 {
            assert!(!h.record(3, false), "9 of 19 is under half");
        }
        assert!(!h.tripped(3));
    }

    #[test]
    fn only_expired_cooldowns_are_due_for_probe() {
        let h = Health::default();
        h.failure(1, Penalty::Transient);
        h.failure(2, Penalty::Transient);
        h.success(3);
        h.state(1).cool_until.store(now_ms() - 1, Ordering::Release);
        assert_eq!(h.due_for_probe(), [1]);
        assert!(h.claim(1, false), "the probe takes the slot");
        assert!(h.due_for_probe().is_empty(), "held while probing");
    }

    #[test]
    fn a_missing_model_is_per_key_and_per_model() {
        let h = Health::default();
        assert!(!h.lacks(1, "m"));
        h.lacks_model(1, "m");
        assert!(h.lacks(1, "m"));
        assert!(!h.lacks(1, "other"), "the key's other models are fine");
        assert!(!h.lacks(2, "m"), "other keys are fine");
        assert_eq!(h.standing(1), Standing::Healthy, "the key does not cool");
        assert_eq!(h.lacked_models(1).len(), 1);
        h.serves_model(1, "m");
        assert!(!h.lacks(1, "m"));
        assert!(h.lacked_models(1).is_empty());
    }

    #[test]
    fn retain_drops_deleted_keys() {
        let h = Health::default();
        h.failure(1, Penalty::Transient);
        h.failure(2, Penalty::Transient);
        h.retain(&[2].into_iter().collect());
        assert_eq!(h.standing(1), Standing::Healthy);
        assert!(matches!(h.standing(2), Standing::Cooling(_)));
    }
}
