//! Session affinity: requests of one conversation go to the upstream and
//! key that served it before, so the upstream's prompt cache (which is per
//! key) keeps hitting, and a new conversation is scheduled afresh.
//!
//! - **Which conversation.** Only an id the client names: a session header
//!   (`session_id`, `x-session-id`, Codex's `session-id`), Anthropic's
//!   `metadata.user_id` (Claude Code's session), or OpenAI's
//!   `prompt_cache_key` (Codex's conversation). Without one, the API key
//!   is the session, as litellm's key affinity does: one caller keeps one
//!   upstream. Messages are never hashed to guess one (sub2api does; it can
//!   merge two users' conversations, and the hash changes every turn).
//! - **Scope.** Bound per caller (token) and model, so two callers reusing
//!   one session id cannot steer each other, and a session switching
//!   models is scheduled for each.
//! - **When it is used.** The bound key goes first while it is healthy:
//!   not cooling, its upstream not tripped, and still allowed to the
//!   caller. Otherwise the request is scheduled as usual, and whichever
//!   key answers it becomes the session's (new-api's "prefer" mode).
//! - **Busy.** A bound upstream at its concurrency limit is waited for,
//!   briefly (sub2api's sticky wait), rather than left: moving costs the
//!   cached prefix. The server's retry loop does the waiting.
//! - **Lifetime.** A binding expires after an hour without use (all three
//!   reference gateways use one hour), and each use renews it.
//!
//! - **Session limit.** An upstream may cap how many sessions it serves at
//!   once (`settings.max_sessions`, sub2api's `max_sessions`). A session
//!   counts while it was used within [`ACTIVE`] (sub2api's idle timeout).
//!   A full upstream takes no new sessions, so they go to others, but keeps
//!   serving the ones it has: stickiness never breaks because of the cap.
//!
//! The store is behind [`Affinities`] so a shared one (Redis) can serve
//! several gateways; in memory is the default.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a binding lives without use.
pub const TTL: Duration = Duration::from_secs(60 * 60);
/// A session counts toward its upstream's `max_sessions` while it was used
/// this recently. sub2api's default idle timeout.
pub const ACTIVE: Duration = Duration::from_secs(5 * 60);
/// Most bindings kept in memory; the least recently used go first. new-api
/// keeps 100 000.
const MAX_ENTRIES: usize = 100_000;

/// Headers clients send their conversation id in, checked in order.
/// litellm reads the same: `x-<vendor>-session-id`, and Codex's unprefixed
/// `session-id` / `session_id`.
const SESSION_HEADERS: [&str; 4] = [
    "x-session-id",
    "session-id",
    "session_id",
    "x-claude-code-session-id",
];

/// What a binding is keyed by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionKey {
    /// The caller: its API key's id. `None` binds by session id alone.
    pub caller: Option<i64>,
    pub model: String,
    /// The client's session id, or `None` when the caller is the session.
    pub session: Option<String>,
}

impl SessionKey {
    /// The session of a request: the client's id from a header (`header`
    /// looks one up by lower-case name) or the body (`body_session`), else
    /// the caller. `None` when there is neither a session id nor a token to
    /// bind by.
    #[must_use]
    pub fn of<'h>(
        caller: Option<i64>,
        model: &str,
        header: impl Fn(&str) -> Option<&'h str>,
        body_session: Option<&str>,
    ) -> Option<Self> {
        let header = SESSION_HEADERS
            .iter()
            .filter_map(|h| header(h))
            .map(str::trim)
            .find(|v| !v.is_empty());
        let session = header.or(body_session).map(|s| {
            // Long ids are kept as given up to a bound; memory per binding
            // stays small however large a client makes them.
            s.chars().take(256).collect::<String>()
        });
        if caller.is_none() && session.is_none() {
            return None;
        }
        Some(Self {
            caller,
            model: model.to_owned(),
            session,
        })
    }
}

/// Where a session was last served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub upstream: i64,
    pub key: i64,
}

/// Where bindings are kept.
pub trait Affinities: Send + Sync + std::fmt::Debug {
    /// The session's binding, renewing it, if it has not expired.
    fn get(&self, key: &SessionKey) -> Option<Binding>;
    /// Binds (or rebinds) the session.
    fn set(&self, key: SessionKey, binding: Binding);
    /// Forgets bindings to keys not in `live` (deleted keys or upstreams).
    fn retain_keys(&self, live: &std::collections::HashSet<i64>);
    /// Sessions bound to `upstream` and used within [`ACTIVE`].
    fn active_sessions(&self, upstream: i64) -> usize;
}

struct Entry {
    binding: Binding,
    used: Instant,
}

/// Bindings in this process.
pub struct InMemory {
    ttl: Duration,
    active: Duration,
    max: usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    entries: HashMap<SessionKey, Entry>,
    /// Upstream -> sessions bound to it, with their last use. Mirrors
    /// `entries`, so counting an upstream's sessions needs no scan of all.
    by_upstream: HashMap<i64, HashMap<SessionKey, Instant>>,
}

impl State {
    fn unlink(&mut self, key: &SessionKey, upstream: i64) {
        if let Some(m) = self.by_upstream.get_mut(&upstream) {
            m.remove(key);
            if m.is_empty() {
                self.by_upstream.remove(&upstream);
            }
        }
    }

    fn remove(&mut self, key: &SessionKey) {
        if let Some(e) = self.entries.remove(key) {
            self.unlink(key, e.binding.upstream);
        }
    }
}

impl std::fmt::Debug for InMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemory")
            .field("bindings", &self.lock().entries.len())
            .finish_non_exhaustive()
    }
}

impl Default for InMemory {
    fn default() -> Self {
        Self::new(TTL, ACTIVE, MAX_ENTRIES)
    }
}

impl InMemory {
    #[must_use]
    pub fn new(ttl: Duration, active: Duration, max: usize) -> Self {
        Self {
            ttl,
            active,
            max: max.max(1),
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Affinities for InMemory {
    fn get(&self, key: &SessionKey) -> Option<Binding> {
        let mut s = self.lock();
        let e = s.entries.get_mut(key)?;
        if e.used.elapsed() >= self.ttl {
            s.remove(key);
            return None;
        }
        e.used = Instant::now();
        let b = e.binding;
        s.by_upstream
            .entry(b.upstream)
            .or_default()
            .insert(key.clone(), Instant::now());
        Some(b)
    }

    fn set(&self, key: SessionKey, binding: Binding) {
        let mut s = self.lock();
        if s.entries.len() >= self.max && !s.entries.contains_key(&key) {
            // Full: drop the expired, then the least recently used. A scan,
            // but only when full, and bounded by `max`.
            let ttl = self.ttl;
            let expired: Vec<SessionKey> = s
                .entries
                .iter()
                .filter(|(_, e)| e.used.elapsed() >= ttl)
                .map(|(k, _)| k.clone())
                .collect();
            for k in &expired {
                s.remove(k);
            }
            if s.entries.len() >= self.max
                && let Some(oldest) = s
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.used)
                    .map(|(k, _)| k.clone())
            {
                s.remove(&oldest);
            }
        }
        if let Some(old) = s.entries.get(&key).map(|e| e.binding.upstream)
            && old != binding.upstream
        {
            s.unlink(&key, old);
        }
        let now = Instant::now();
        s.by_upstream
            .entry(binding.upstream)
            .or_default()
            .insert(key.clone(), now);
        s.entries.insert(key, Entry { binding, used: now });
    }

    fn retain_keys(&self, live: &std::collections::HashSet<i64>) {
        let mut s = self.lock();
        let gone: Vec<SessionKey> = s
            .entries
            .iter()
            .filter(|(_, e)| !live.contains(&e.binding.key))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &gone {
            s.remove(k);
        }
    }

    fn active_sessions(&self, upstream: i64) -> usize {
        let mut s = self.lock();
        let Some(m) = s.by_upstream.get_mut(&upstream) else {
            return 0;
        };
        // Prune as we count: idle sessions leave the per-upstream set (their
        // binding stays, and rejoins it on next use).
        let active = self.active;
        m.retain(|_, used| used.elapsed() < active);
        let n = m.len();
        if n == 0 {
            s.by_upstream.remove(&upstream);
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(session: &str) -> SessionKey {
        SessionKey {
            caller: Some(1),
            model: "m".into(),
            session: Some(session.into()),
        }
    }

    #[test]
    fn sessions_come_from_headers_then_body_then_caller() {
        fn get<'a>(h: &'a HashMap<&'static str, &'static str>) -> impl Fn(&str) -> Option<&'a str> {
            |name| h.get(name).copied()
        }
        let mut h: HashMap<&'static str, &'static str> = HashMap::new();
        assert_eq!(SessionKey::of(None, "m", get(&h), None), None);
        assert_eq!(
            SessionKey::of(Some(7), "m", get(&h), None).unwrap().session,
            None,
            "the token is the session"
        );
        assert_eq!(
            SessionKey::of(Some(7), "m", get(&h), Some("body"))
                .unwrap()
                .session
                .as_deref(),
            Some("body")
        );
        h.insert("session-id", "codex-thread");
        assert_eq!(
            SessionKey::of(Some(7), "m", get(&h), Some("body"))
                .unwrap()
                .session
                .as_deref(),
            Some("codex-thread")
        );
        // Without a caller, the session id alone.
        assert!(SessionKey::of(None, "m", get(&h), None).is_some());
    }

    #[test]
    fn bindings_expire_and_are_renewed_by_use() {
        // Generous margins: a loaded machine can oversleep by tens of ms.
        let a = InMemory::new(Duration::from_millis(500), ACTIVE, 10);
        let b = Binding {
            upstream: 1,
            key: 2,
        };
        a.set(key("s"), b);
        assert_eq!(a.get(&key("s")), Some(b));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(a.get(&key("s")), Some(b), "renewed");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            a.get(&key("s")),
            Some(b),
            "600 ms since set, but within 500 ms of last use"
        );
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(a.get(&key("s")), None);
    }

    #[test]
    fn full_store_drops_least_recently_used() {
        let a = InMemory::new(TTL, ACTIVE, 2);
        let b = Binding {
            upstream: 1,
            key: 1,
        };
        a.set(key("old"), b);
        std::thread::sleep(Duration::from_millis(2));
        a.set(key("new"), b);
        a.get(&key("old"));
        a.set(key("newest"), b);
        assert!(a.get(&key("old")).is_some(), "recently used: kept");
        assert!(a.get(&key("new")).is_none(), "least recently used: dropped");
        assert!(a.get(&key("newest")).is_some());
    }

    #[test]
    fn active_sessions_are_counted_per_upstream() {
        let a = InMemory::new(TTL, Duration::from_millis(300), 100);
        let on = |upstream| Binding {
            upstream,
            key: upstream,
        };
        a.set(key("x"), on(1));
        a.set(key("y"), on(1));
        a.set(key("z"), on(2));
        assert_eq!((a.active_sessions(1), a.active_sessions(2)), (2, 1));
        // Rebinding moves the session.
        a.set(key("y"), on(2));
        assert_eq!((a.active_sessions(1), a.active_sessions(2)), (1, 2));
        // Idle sessions stop counting but keep their binding, and count
        // again once used.
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(a.active_sessions(1), 0);
        assert_eq!(a.get(&key("x")), Some(on(1)));
        assert_eq!(a.active_sessions(1), 1);
        a.retain_keys(&[2].into());
        assert_eq!(a.active_sessions(1), 0);
    }

    #[test]
    fn deleted_keys_are_forgotten() {
        let a = InMemory::default();
        a.set(
            key("x"),
            Binding {
                upstream: 1,
                key: 1,
            },
        );
        a.set(
            key("y"),
            Binding {
                upstream: 2,
                key: 3,
            },
        );
        a.retain_keys(&[3].into());
        assert_eq!(a.get(&key("x")), None);
        assert!(a.get(&key("y")).is_some());
    }
}
