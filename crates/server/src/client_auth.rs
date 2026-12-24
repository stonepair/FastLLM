//! Client authentication for the relay endpoints.
//!
//! Clients send an API key (`sk-fastllm-...`, created with
//! `fastllm api-key create` or the admin API) wherever their SDK puts a key.
//! API keys are checked against an in-memory snapshot keyed by the API key's
//! SHA-256. The snapshot is rebuilt on local admin changes, on `SIGHUP`,
//! and at startup. With Redis enabled, replicas also refresh it when a
//! database revision changes: changes made through the admin API are pushed
//! to the other replicas over Redis Pub/Sub, and each replica checks the
//! revision at most once per second before authenticating as a fallback.
//!
//! An API key is the only credential: every API key is billed to an
//! account, so every request is. There are no fixed keys from the
//! environment and no open mode; with no API key, every request is
//! refused.
//!
//! Keys in the query string (`?key=`) are not accepted: URLs end up in
//! access logs and browser history.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use axum::http::HeaderMap;
use fastllm_core::clock::unix_secs;
use fastllm_core::limits::{Estimate, Limits, Scope};
use fastllm_protocol::relay::Protocol;
use fastllm_store::{ApiKeyScope, ApiKeys, AuthSnapshot, SecretHash, StoreError, hash_api_key};

use crate::error::RelayError;
use crate::rate_limit::{Admission, RateLimiter};
use crate::redis_state::RedisState;
use crate::state::Access;

/// Longest credential we hash. Real API keys are 59 bytes; anything much
/// longer is junk and is refused without hashing it.
const MAX_TOKEN_LEN: usize = 256;

/// Who a request was authenticated as: an API key, by id, the upstreams
/// it may use, and the models its project allows (`None`: any).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Caller {
    pub(crate) api_key: i64,
    pub(crate) access: Access,
    pub(crate) models: Option<Arc<[String]>>,
}

impl Caller {
    /// The API key the caller used.
    pub(crate) fn api_key_id(&self) -> i64 {
        self.api_key
    }

    /// The upstreams this caller may be routed to.
    pub(crate) fn access(&self) -> &Access {
        &self.access
    }

    /// Whether the caller's project lets it ask for `model`.
    pub(crate) fn may_use(&self, model: &str) -> bool {
        self.models
            .as_ref()
            .is_none_or(|m| m.iter().any(|x| x == model))
    }
}

#[derive(Debug, Clone)]
struct Entry {
    id: i64,
    expires_at: Option<i64>,
    access: Access,
    models: Option<Arc<[String]>>,
}

/// A project's per-model limits, by model, for the requests of its API
/// keys: the scope each model counts in and its limits.
type ModelLevels = HashMap<String, (Scope, Limits)>;

/// What a project's API keys share: its own limits, the models it allows
/// (`None`: any) and its per-model limits.
type ProjectRules = (Limits, Option<Arc<[String]>>, Arc<ModelLevels>);

/// An API key's per-minute limits and its account's, in checking order.
type Levels = Box<[(Scope, Limits)]>;

#[derive(Debug, Default)]
struct Snapshot {
    by_hash: HashMap<SecretHash, Entry>,
    by_id: HashMap<i64, SecretHash>,
    /// API key id -> limits, for API keys with any limit of their own or
    /// through their account or project.
    limits: HashMap<i64, Levels>,
    /// API key id -> its project's per-model limits, for API keys in a
    /// project that has any.
    model_limits: HashMap<i64, Arc<ModelLevels>>,
}

/// API key snapshot and last-use bookkeeping.
#[derive(Debug)]
pub(crate) struct ClientAuth {
    api_keys: ArcSwap<Snapshot>,
    reload_lock: tokio::sync::Mutex<()>,
    store: ApiKeys,
    /// API key id -> last time it was seen (Unix seconds), not yet written.
    last_used: Mutex<HashMap<i64, i64>>,
    shared_usage: Option<SharedKeyUsage>,
    /// Per-minute request and token counts of API keys and accounts.
    limiter: RateLimiter,
}

/// Recent key use is metadata. A bounded queue keeps database latency off
/// authentication; each key's shared write still uses the store's time guard.
#[derive(Debug)]
struct SharedKeyUsage {
    due: Mutex<HashMap<i64, (i64, Instant)>>,
    pending: tokio::sync::mpsc::Sender<(i64, i64)>,
}

impl SharedKeyUsage {
    fn new(store: ApiKeys) -> Self {
        let (pending, mut queue) = tokio::sync::mpsc::channel(128);
        tokio::spawn(async move {
            while let Some((id, at)) = queue.recv().await {
                if let Err(error) = store.record_shared_usage(id, at).await {
                    tracing::warn!(%error, api_key_id = id, "recording API key usage failed");
                }
            }
        });
        Self {
            due: Mutex::default(),
            pending,
        }
    }

    fn touch(&self, id: i64, at: i64) {
        // Collisions only cause an extra guarded write and keep the cache bounded.
        let bucket = id.rem_euclid(4096);
        let now = Instant::now();
        let mut due = self
            .due
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if due
            .get(&bucket)
            .is_some_and(|&(key, next)| key == id && next > now)
        {
            return;
        }
        let delay = if self.pending.try_send((id, at)).is_ok() {
            60
        } else {
            1
        };
        due.insert(bucket, (id, now + Duration::from_secs(delay)));
    }
}

impl ClientAuth {
    pub(crate) fn new(store: ApiKeys, redis: Option<RedisState>) -> Self {
        let shared_usage = redis.as_ref().map(|_| SharedKeyUsage::new(store.clone()));
        Self {
            api_keys: ArcSwap::from_pointee(Snapshot::default()),
            reload_lock: tokio::sync::Mutex::new(()),
            store,
            last_used: Mutex::new(HashMap::new()),
            shared_usage,
            limiter: RateLimiter::new(redis),
        }
    }

    /// Publishes one database snapshot of keys and project limits, and returns its platform settings.
    ///
    /// # Errors
    /// Leaves the current snapshot in place when loading fails.
    pub(crate) async fn reload(
        &self,
        load: impl Future<Output = Result<AuthSnapshot, StoreError>> + Send,
    ) -> Result<(usize, fastllm_core::settings::Values), StoreError> {
        // Poll the database load under the lock so an older snapshot cannot overwrite a newer one.
        let _reload = self.reload_lock.lock().await;
        let AuthSnapshot {
            api_keys: active,
            projects: limits,
            platform,
        } = load.await?;
        // Each project's limits and models, shared by its API keys.
        let mut projects: HashMap<i64, ProjectRules> = HashMap::new();
        for p in limits {
            let models: ModelLevels = p
                .model_limits
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    (
                        l.model.clone(),
                        (
                            Scope::ProjectModel(p.id, u32::try_from(i).unwrap_or(u32::MAX)),
                            Limits {
                                rpm: l.rpm_limit,
                                tpm: l.tpm_limit,
                            },
                        ),
                    )
                })
                .collect();
            projects.insert(
                p.id,
                (
                    Limits {
                        rpm: p.rpm_limit,
                        tpm: p.tpm_limit,
                    },
                    (!p.models.is_empty()).then(|| p.models.into()),
                    Arc::new(models),
                ),
            );
        }
        let mut model_limits = HashMap::new();
        let n = active.len();
        if n == 0 {
            tracing::warn!(
                "no enabled API keys: every relay request is refused until one is created \
                 or enabled"
            );
        }
        // API keys sharing a group set share one `Arc`, so the per-scope
        // routing view cache keys on few distinct values.
        let mut interned: HashMap<Vec<i64>, Arc<[i64]>> = HashMap::new();
        let mut limits = HashMap::new();
        let mut by_id = HashMap::with_capacity(n);
        let by_hash = active
            .into_iter()
            .map(|t| {
                let levels: Levels = [(
                    Scope::ApiKey(t.id),
                    Limits {
                        rpm: t.rpm_limit,
                        tpm: t.tpm_limit,
                    },
                )]
                .into_iter()
                .chain(t.account.map(|a| {
                    (
                        Scope::Account(a.id),
                        Limits {
                            rpm: a.rpm_limit,
                            tpm: a.tpm_limit,
                        },
                    )
                }))
                .chain(
                    t.project
                        .and_then(|p| projects.get(&p).map(|(l, ..)| (Scope::Project(p), *l))),
                )
                .filter(|(_, l)| !l.is_empty())
                .collect();
                let project = t.project.and_then(|p| projects.get(&p));
                if let Some((_, _, m)) = project.filter(|(_, _, m)| !m.is_empty()) {
                    model_limits.insert(t.id, m.clone());
                }
                // An API key whose project is gone from the snapshot may
                // use nothing until billing refuses it anyway.
                let models = match (t.project, project) {
                    (None, _) => None,
                    (Some(_), Some((_, m, _))) => m.clone(),
                    (Some(_), None) => Some(Arc::from(Vec::<String>::new())),
                };
                if !levels.is_empty() {
                    limits.insert(t.id, levels);
                }
                let access = match t.scope {
                    ApiKeyScope::Groups(g) => Access::Groups(
                        interned
                            .entry(g.clone())
                            .or_insert_with(|| g.into())
                            .clone(),
                    ),
                };
                by_id.insert(t.id, t.hash);
                (
                    t.hash,
                    Entry {
                        id: t.id,
                        expires_at: t.expires_at,
                        access,
                        models,
                    },
                )
            })
            .collect();
        self.api_keys.store(Arc::new(Snapshot {
            by_hash,
            by_id,
            limits,
            model_limits,
        }));
        Ok((n, platform))
    }

    /// Number of API keys currently accepted.
    pub(crate) fn api_key_count(&self) -> usize {
        self.api_keys.load().by_hash.len()
    }

    /// Resolves an active key for an admin preview without reading its secret
    /// or recording relay usage.
    pub(crate) fn active_caller_by_id(&self, id: i64) -> Option<Caller> {
        let now = unix_secs();
        let snapshot = self.api_keys.load();
        let entry = snapshot.by_hash.get(snapshot.by_id.get(&id)?)?;
        if entry.expires_at.is_some_and(|end| end <= now) {
            return None;
        }
        Some(Caller {
            api_key: id,
            access: entry.access.clone(),
            models: entry.models.clone(),
        })
    }

    /// Checks the credential each SDK sends for `protocol`.
    pub(crate) fn authenticate(
        &self,
        protocol: Protocol,
        headers: &HeaderMap,
    ) -> Result<Caller, RelayError> {
        let presented = presented_key(protocol, headers).ok_or(RelayError::Unauthorized)?;
        if presented.len() > MAX_TOKEN_LEN {
            return Err(RelayError::Unauthorized);
        }
        let now = unix_secs();
        // Hash lookup: the map compares digests, never the secret itself,
        // so lookup time reveals nothing about how much of an API key matched.
        if let Some(t) = self.api_keys.load().by_hash.get(&hash_api_key(presented)) {
            // The snapshot outlives the moment it was taken; expiry is
            // checked per request.
            if t.expires_at.is_some_and(|e| e <= now) {
                return Err(RelayError::Unauthorized);
            }
            if let Some(usage) = &self.shared_usage {
                usage.touch(t.id, now);
            } else {
                self.lock_used().insert(t.id, now);
            }
            return Ok(Caller {
                api_key: t.id,
                access: t.access.clone(),
                models: t.models.clone(),
            });
        }
        Err(RelayError::Unauthorized)
    }

    /// Admits a request from `caller` under its API key's and account's
    /// per-minute limits (see [`fastllm_core::limits`]). `None` when
    /// nothing limits the caller. Limits come from the latest snapshot,
    /// so a changed limit applies to the next request.
    ///
    /// # Errors
    /// [`RelayError::RateLimited`] when a limit is reached.
    pub(crate) async fn admit(
        &self,
        caller: &Caller,
        model: &str,
        estimate: Estimate,
    ) -> Result<Option<Admission>, RelayError> {
        let snap = self.api_keys.load();
        // The project's limit on this model, after the API key's others.
        let per_model = snap
            .model_limits
            .get(&caller.api_key)
            .and_then(|m| m.get(model))
            .copied();
        let levels: std::borrow::Cow<'_, [(Scope, Limits)]> =
            match (snap.limits.get(&caller.api_key), per_model) {
                (None, None) => return Ok(None),
                (Some(l), None) => std::borrow::Cow::Borrowed(&l[..]),
                (l, Some(m)) => std::borrow::Cow::Owned(
                    l.map(|l| l.to_vec())
                        .unwrap_or_default()
                        .into_iter()
                        .chain(std::iter::once(m))
                        .collect(),
                ),
            };
        self.limiter.admit(&levels, model, estimate).await.map(Some)
    }

    /// Requests and tokens counted for `scope` this minute.
    pub(crate) async fn current(&self, scopes: &[Scope]) -> redis::RedisResult<Vec<(u32, u64)>> {
        self.limiter.current(scopes).await
    }

    /// Writes buffered last-use times to the store. Run periodically.
    ///
    /// # Errors
    /// On failure the times are put back and retried on the next flush.
    pub(crate) async fn flush_usage(&self) -> Result<usize, StoreError> {
        let pending: Vec<(i64, i64)> = std::mem::take(&mut *self.lock_used()).into_iter().collect();
        if let Err(e) = self.store.record_usage(&pending).await {
            let mut map = self.lock_used();
            for (id, at) in pending {
                let slot = map.entry(id).or_insert(at);
                *slot = (*slot).max(at);
            }
            return Err(e);
        }
        Ok(pending.len())
    }

    fn lock_used(&self) -> std::sync::MutexGuard<'_, HashMap<i64, i64>> {
        self.last_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The key from wherever `protocol`'s SDK sends it: `x-api-key` for
/// Anthropic, `x-goog-api-key` for Gemini, and `Authorization: Bearer` for
/// every protocol (OpenAI SDKs, and clients configured generically).
fn presented_key(protocol: Protocol, headers: &HeaderMap) -> Option<&str> {
    let header = |n: &str| headers.get(n).and_then(|v| v.to_str().ok());
    match protocol {
        Protocol::Anthropic => header("x-api-key"),
        Protocol::Gemini => header("x-goog-api-key"),
        Protocol::OpenAiChat
        | Protocol::OpenAiResponses
        | Protocol::OpenAiEmbeddings
        | Protocol::Rerank => None,
    }
    .or_else(|| header("authorization").and_then(|v| v.strip_prefix("Bearer ")))
    .map(str::trim)
    .filter(|k| !k.is_empty())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use axum::http::HeaderValue;
    use fastllm_store::{SecretKey, Store};

    use super::*;

    async fn auth() -> (ClientAuth, ApiKeys, Store) {
        let db = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let store = db.api_keys();
        (ClientAuth::new(store.clone(), None), store, db)
    }

    fn bearer(api_key: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {api_key}")).unwrap(),
        );
        h
    }

    #[tokio::test]
    async fn without_api_keys_everything_is_refused() {
        let (a, store, db) = auth().await;
        a.reload(db.auth_snapshot()).await.unwrap();
        assert!(
            a.authenticate(Protocol::OpenAiChat, &HeaderMap::new())
                .is_err()
        );
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer("anything"))
                .is_err()
        );
        store.create_for_test("t", None).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        assert!(
            a.authenticate(Protocol::OpenAiChat, &HeaderMap::new())
                .is_err()
        );
    }

    #[tokio::test]
    async fn only_api_keys_are_credentials() {
        let (a, store, db) = auth().await;
        let t = store.create_for_test("t", None).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        assert!(matches!(
            a.authenticate(Protocol::OpenAiChat, &bearer(&t.api_key)),
            Ok(Caller { api_key, access: Access::Groups(_), models: None }) if api_key == t.record.id
        ));
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer("nope"))
                .is_err()
        );
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer(&"x".repeat(1000)))
                .is_err()
        );
    }

    #[tokio::test]
    async fn revocation_applies_on_reload() {
        let (a, store, db) = auth().await;
        let keep = store.create_for_test("keep", None).await.unwrap();
        let t = store.create_for_test("t", None).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        store.set_enabled(t.record.id, false).await.unwrap();
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer(&t.api_key))
                .is_ok()
        );
        a.reload(db.auth_snapshot()).await.unwrap();
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer(&t.api_key))
                .is_err()
        );
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer(&keep.api_key))
                .is_ok()
        );
    }

    #[tokio::test]
    async fn losing_the_last_api_key_locks_out_instead_of_opening() {
        let (a, store, db) = auth().await;
        let t = store.create_for_test("only", None).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        store.set_enabled(t.record.id, false).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        assert_eq!(a.api_key_count(), 0);
        assert!(
            a.authenticate(Protocol::OpenAiChat, &HeaderMap::new())
                .is_err()
        );
        assert!(
            a.authenticate(Protocol::OpenAiChat, &bearer(&t.api_key))
                .is_err()
        );
        store.delete(t.record.id).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        assert!(
            a.authenticate(Protocol::OpenAiChat, &HeaderMap::new())
                .is_err()
        );
    }

    #[tokio::test]
    async fn per_protocol_headers() {
        let (a, store, db) = auth().await;
        let t = store.create_for_test("t", None).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-api-key", HeaderValue::from_str(&t.api_key).unwrap());
        assert!(a.authenticate(Protocol::Anthropic, &h).is_ok());
        // x-api-key is Anthropic's header, not OpenAI's.
        assert!(a.authenticate(Protocol::OpenAiChat, &h).is_err());
        let mut h = HeaderMap::new();
        h.insert("x-goog-api-key", HeaderValue::from_str(&t.api_key).unwrap());
        assert!(a.authenticate(Protocol::Gemini, &h).is_ok());
    }

    #[test]
    fn shared_key_usage_coalesces_and_skips_when_the_queue_is_full() {
        let (pending, mut queued) = tokio::sync::mpsc::channel(1);
        let usage = SharedKeyUsage {
            due: Mutex::default(),
            pending,
        };
        usage.touch(1, 100);
        usage.touch(2, 100);
        assert_eq!(queued.try_recv().unwrap(), (1, 100));
        usage.touch(1, 101);
        assert!(queued.try_recv().is_err());
        usage.due.lock().unwrap().clear();
        usage.touch(2, 102);
        assert_eq!(queued.try_recv().unwrap(), (2, 102));
    }

    #[tokio::test]
    async fn usage_is_buffered_then_flushed() {
        let (a, store, db) = auth().await;
        let t = store.create_for_test("t", None).await.unwrap();
        a.reload(db.auth_snapshot()).await.unwrap();
        a.authenticate(Protocol::OpenAiChat, &bearer(&t.api_key))
            .unwrap();
        a.authenticate(Protocol::OpenAiChat, &bearer(&t.api_key))
            .unwrap();
        assert_eq!(store.list().await.unwrap()[0].last_used_at, None);
        assert_eq!(a.flush_usage().await.unwrap(), 1);
        assert!(store.list().await.unwrap()[0].last_used_at.is_some());
        assert_eq!(a.flush_usage().await.unwrap(), 0);
    }
}
