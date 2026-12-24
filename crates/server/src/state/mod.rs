//! Shared application state: the routing snapshot and client auth
//! (see [`crate::client_auth`]).
//!
//! Upstreams come from the database. [`AppState::reload`] builds a complete
//! [`Routes`] snapshot from the store and swaps it in atomically.

mod upstream;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use axum::http::HeaderMap;
use fastllm_core::settings::PlatformSettings;
use fastllm_protocol::relay::Protocol;
use fastllm_store::{GatewayStore, RefreshTokens, Upstreams};

use crate::admin::LoginLimiter;
use crate::admin::session::AccessTokens;
use crate::client_auth::{Caller, ClientAuth};
use crate::config::Settings;
use crate::error::RelayError;
use crate::log_writer::{RequestLogWriter, WriterTask};
use crate::shared_routing::{RoutingOutcome, RoutingView, SharedRouting, Slot};
use fastllm_core::health::{Health, HealthView};
use fastllm_core::schedule::{Load, Place};

pub(crate) use self::upstream::{
    Access, Attempt, HealthSummary, Plan, Routes, Upstream, UpstreamRuntime, api_key_groups,
    plan_billing_groups,
};

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How long a replica trusts its last check of the shared database's
/// authentication version before checking again. Remote changes normally
/// arrive sooner through Redis Pub/Sub (see [`AppState::watch_routes`]);
/// this bounds the fallback delay when a notification is lost.
const AUTH_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Outcome of the last shared authentication version check.
#[derive(Debug, Clone, Copy)]
struct AuthCheck {
    /// When the check finished; `None` before the first one.
    at: Option<Instant>,
    /// Whether that check succeeded. A failed check is remembered for the
    /// interval too, so a database outage costs one attempt per replica per
    /// second rather than one per request.
    ok: bool,
}

/// The platform settings stored in `store`, defaults for the rest.
async fn load_platform(store: &GatewayStore) -> Result<PlatformSettings> {
    let v = store
        .settings()
        .values(fastllm_store::SettingsScope::Platform)
        .await
        .context("loading platform settings")?;
    Ok(PlatformSettings::from_values(&v))
}

/// Everything a request handler needs, shared behind an `Arc`.
#[derive(Debug)]
pub struct AppState {
    routes: ArcSwap<Routes>,
    draining: AtomicBool,
    runtime_reload: tokio::sync::Mutex<()>,
    /// Last shared authentication check and its outcome.
    auth_check: std::sync::Mutex<AuthCheck>,
    /// Serializes shared authentication checks within this process.
    auth_check_gate: tokio::sync::Mutex<()>,
    route_watcher: std::sync::Once,
    auth_version: AtomicI64,
    subscription_routes_version: AtomicI64,
    store: GatewayStore,
    independent_logs: Option<fastllm_store::LogDestination>,
    log_outbox_sample: std::sync::Mutex<(Option<fastllm_store::LogOutboxStatus>, bool)>,
    settings: Settings,
    /// The platform settings (`fastllm_core::settings`), from the
    /// database; swapped whole when they change.
    platform: ArcSwap<PlatformSettings>,
    pub(crate) client_auth: ClientAuth,
    next_pick: AtomicUsize,
    /// Signs and checks admin UI access tokens.
    pub(crate) access_tokens: AccessTokens,
    /// Admin UI refresh tokens, in the database.
    pub(crate) refresh_tokens: RefreshTokens,
    pub(crate) login_limiter: LoginLimiter,
    pub(crate) subscription_claims: crate::sync::claims::Claims,
    maintenance_claims: crate::sync::claims::Claims,
    redis: Option<crate::redis_state::RedisState>,
    oauth_tokens: Option<crate::relay::oauth_cache::SharedOAuthTokens>,
    /// Upstream key cooldowns. Outside `routes`, so reloads keep them.
    pub(crate) health: Health,
    shared_routing: Option<SharedRouting>,
    /// Billing snapshot and pending charges.
    pub(crate) ledger: crate::billing::Ledger,
    /// Serializes catalog activation with local admission. A failed reload
    /// leaves the flag set so the next admission must refresh before pricing.
    pub(crate) catalog_refresh_pending: tokio::sync::RwLock<bool>,
    pub(crate) shared_settler: Option<crate::billing::SharedSettler>,
    /// Which upstream and key each session was last served by.
    affinity: Box<dyn fastllm_core::affinity::Affinities>,
    /// Request log writer; `None` until [`AppState::start_request_log`].
    request_log: std::sync::Mutex<Option<RequestLogWriter>>,
    request_log_task: std::sync::Mutex<Option<WriterTask>>,
    /// Prometheus metrics (see [`crate::metrics`]).
    pub(crate) metrics: Arc<crate::metrics::Metrics>,
}

impl AppState {
    /// Marks this replica unavailable to readiness probes while it is draining.
    pub fn begin_shutdown(&self) {
        self.draining.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Relaxed)
    }

    pub(crate) async fn check_readiness(&self) -> Result<()> {
        let database = async {
            self.store.runtime_versions(self.redis.is_some()).await?;
            Ok::<(), anyhow::Error>(())
        };
        let redis = async {
            if let Some(redis) = &self.redis {
                redis::cmd("PING")
                    .exec_async(&mut redis.connection())
                    .await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        tokio::try_join!(database, redis)?;
        Ok(())
    }

    /// Builds the state and loads the first routing snapshot.
    ///
    /// # Errors
    /// Fails when upstreams cannot be loaded (e.g. a wrong master key) or a
    /// upstream's HTTP client cannot be built.
    pub async fn new(store: impl Into<GatewayStore>, settings: Settings) -> Result<Self> {
        Box::pin(Self::new_with_log_store(store, settings, None)).await
    }

    /// Builds the gateway with its persisted request log destination.
    ///
    /// # Errors
    /// Fails if the configured destination or the gateway's initial state is invalid.
    pub async fn new_with_log_store(
        store: impl Into<GatewayStore>,
        settings: Settings,
        independent_logs: Option<fastllm_store::RequestLogs>,
    ) -> Result<Self> {
        Box::pin(Self::new_with_log_destination(
            store,
            settings,
            independent_logs.map(fastllm_store::LogDestination::Sql),
        ))
        .await
    }

    /// Builds the gateway with its persisted operational log destination.
    ///
    /// # Errors
    /// Fails if the configured destination or initial gateway state is invalid.
    pub async fn new_with_log_destination(
        store: impl Into<GatewayStore>,
        settings: Settings,
        independent_logs: Option<fastllm_store::LogDestination>,
    ) -> Result<Self> {
        let store = store.into();
        Box::pin(fastllm_store::LogDestination::check(
            &store.request_logs(),
            independent_logs.as_ref(),
        ))
        .await?;
        let redis = match &settings.redis {
            Some(config) => Some(crate::redis_state::RedisState::connect(config).await?),
            None => None,
        };
        // Read the revisions before loading so a concurrent commit can
        // only trigger a redundant refresh, never hide a change.
        let (auth_version, subscription_routes_version) =
            store.runtime_versions(redis.is_some()).await?;
        let routes = Routes::from_snapshot(store.routing_snapshot().await?, &settings)?;
        let client_auth = ClientAuth::new(store.api_keys(), redis.clone());
        let (_, platform) = client_auth
            .reload(store.auth_snapshot())
            .await
            .context("loading authentication")?;
        let platform = PlatformSettings::from_values(&platform);
        if let Some(fastllm_store::LogDestination::ClickHouse(logs)) = &independent_logs {
            logs.sync_retention(platform.log_retention_days).await?;
        }
        let refresh_tokens = store.refresh_tokens();
        let ledger = crate::billing::Ledger::new(store.relay_billing(), None);
        let shared_settler = if independent_logs.is_some() {
            Some(crate::billing::SharedSettler::new(
                store.relay_billing().with_log_outbox(),
            ))
        } else {
            let durable = redis.is_some()
                || settings.stripe.is_some()
                || settings.epay.is_some()
                || store.accounts().has_usage_passes().await?;
            durable.then(|| crate::billing::SharedSettler::new(store.relay_billing()))
        };
        ledger.configure(&platform);
        ledger.reload().await.context("loading billing")?;
        let access_tokens = AccessTokens::new(&store.derive_key(AccessTokens::KEY_PURPOSE))
            .context("loading the access token key")?;
        let oauth_tokens = redis.clone().map(|redis| {
            crate::relay::oauth_cache::SharedOAuthTokens::new(
                redis,
                store.derive_secret(b"redis-oauth-tokens-v1"),
            )
        });
        Ok(Self {
            routes: ArcSwap::from_pointee(routes),
            draining: AtomicBool::new(false),
            runtime_reload: tokio::sync::Mutex::new(()),
            auth_check: std::sync::Mutex::new(AuthCheck {
                at: Some(Instant::now()),
                ok: true,
            }),
            auth_check_gate: tokio::sync::Mutex::new(()),
            catalog_refresh_pending: tokio::sync::RwLock::new(false),
            route_watcher: std::sync::Once::new(),
            auth_version: AtomicI64::new(auth_version),
            subscription_routes_version: AtomicI64::new(subscription_routes_version),
            client_auth,
            store: store.clone(),
            independent_logs,
            log_outbox_sample: std::sync::Mutex::default(),
            settings,
            platform: ArcSwap::from_pointee(platform),
            next_pick: AtomicUsize::new(0),
            access_tokens,
            refresh_tokens,
            login_limiter: LoginLimiter::new(redis.clone()),
            subscription_claims: crate::sync::claims::Claims::new(redis.clone()),
            shared_routing: redis.clone().map(|redis| SharedRouting::new(redis, store)),
            maintenance_claims: crate::sync::claims::Claims::for_namespace(
                redis.clone(),
                "maintenance",
            ),
            redis,
            oauth_tokens,
            health: Health::default(),
            ledger,
            shared_settler,
            affinity: Box::new(fastllm_core::affinity::InMemory::default()),
            request_log: std::sync::Mutex::new(None),
            request_log_task: std::sync::Mutex::new(None),
            metrics: Arc::new(crate::metrics::Metrics::new()),
        })
    }

    /// Reloads upstreams from the database and swaps the routing snapshot.
    /// In-flight requests keep the snapshot they started with. Returns the
    /// number of upstreams now serving.
    ///
    /// # Errors
    /// Leaves the current snapshot in place when loading fails.
    pub async fn reload(&self) -> Result<usize> {
        let reload = self.runtime_reload.lock().await;
        let (auth, routes) = self.store.runtime_versions(self.redis.is_some()).await?;
        let count = self.reload_snapshot().await?;
        self.auth_version.store(auth, Ordering::Release);
        self.subscription_routes_version
            .store(routes, Ordering::Release);
        drop(reload);
        self.mark_auth_checked();
        self.notify_shared_change().await;
        Ok(count)
    }

    async fn reload_snapshot(&self) -> Result<usize> {
        // Both callers hold runtime_reload, so publication follows load order.
        let routes = Routes::from_snapshot(self.store.routing_snapshot().await?, &self.settings)?;
        let (_, platform) = self
            .client_auth
            .reload(self.store.auth_snapshot())
            .await
            .context("loading authentication")?;
        self.apply_platform(PlatformSettings::from_values(&platform));
        self.ledger.reload().await.context("loading billing")?;
        let n = routes.upstreams;
        let keys = routes.key_ids();
        self.health.retain(&keys);
        self.affinity.retain_keys(&keys);
        self.routes.store(Arc::new(routes));
        Ok(n)
    }

    pub(crate) async fn refresh_subscription_routes(&self) -> Result<()> {
        let before = self.subscription_routes_version.load(Ordering::Acquire);
        self.refresh_runtime(false).await?;
        if self.subscription_routes_version.load(Ordering::Acquire) != before {
            self.notify_shared_change().await;
        }
        Ok(())
    }

    pub(crate) fn watch_routes(self: &Arc<Self>) {
        let (Some(redis), Ok(runtime)) = (&self.redis, tokio::runtime::Handle::try_current())
        else {
            return;
        };
        self.route_watcher.call_once(|| {
            let (changes, mut received) = tokio::sync::watch::channel(());
            let redis = redis.clone();
            runtime.spawn(async move { redis.watch_routes(changes).await });
            let weak = Arc::downgrade(self);
            runtime.spawn(async move {
                let mut poll = tokio::time::interval(Duration::from_secs(5));
                poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = poll.tick() => {}
                        Ok(()) = received.changed() => {}
                    }
                    let Some(state) = weak.upgrade() else { break };
                    if let Err(error) = state.refresh_auth_now().await {
                        tracing::warn!(%error, "refreshing shared configuration failed");
                    }
                }
            });
        });
    }

    pub(crate) fn oauth_tokens(&self) -> Option<&crate::relay::oauth_cache::SharedOAuthTokens> {
        self.oauth_tokens.as_ref()
    }

    pub(crate) async fn refresh_shared_config(&self) -> Result<()> {
        if self.redis.is_some() {
            self.refresh_auth_now().await?;
        }
        Ok(())
    }

    /// Records that this replica's authentication snapshot was just
    /// verified against the shared database.
    fn mark_auth_checked(&self) {
        *lock(&self.auth_check) = AuthCheck {
            at: Some(Instant::now()),
            ok: true,
        };
    }

    /// The result of a shared authentication check younger than
    /// [`AUTH_CHECK_INTERVAL`], if there is one: `Ok(())` when it succeeded,
    /// an error when it failed.
    fn recent_auth_check(&self) -> Option<Result<()>> {
        let check = *lock(&self.auth_check);
        let at = check.at?;
        if at.elapsed() >= AUTH_CHECK_INTERVAL {
            return None;
        }
        Some(if check.ok {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "the shared authentication snapshot could not be refreshed from the database"
            ))
        })
    }

    /// Checks the shared database's authentication version now and reloads
    /// the snapshots when it changed. Holding the gate serializes this
    /// replica's checks, so a burst of requests makes one database query.
    async fn refresh_auth_now(&self) -> Result<()> {
        let _gate = self.auth_check_gate.lock().await;
        self.refresh_runtime(true).await?;
        self.mark_auth_checked();
        Ok(())
    }

    /// Refreshes authentication when this replica has not verified it
    /// against the shared database within [`AUTH_CHECK_INTERVAL`].
    ///
    /// With Redis enabled, relay requests call this before authenticating
    /// instead of querying the database on every request. Remote changes
    /// are pushed sooner through Redis Pub/Sub and the route watcher; this
    /// is the fallback when a notification is lost.
    ///
    /// # Errors
    /// Fails when the check failed, leaving the previous snapshot in place.
    pub(crate) async fn refresh_auth_if_stale(&self) -> Result<()> {
        if self.settings.redis.is_none() {
            return Ok(());
        }
        if let Some(result) = self.recent_auth_check() {
            return result;
        }
        let _gate = self.auth_check_gate.lock().await;
        if let Some(result) = self.recent_auth_check() {
            return result;
        }
        match self.refresh_runtime(true).await {
            Ok(()) => {
                self.mark_auth_checked();
                Ok(())
            }
            Err(error) => {
                *lock(&self.auth_check) = AuthCheck {
                    at: Some(Instant::now()),
                    ok: false,
                };
                Err(error)
            }
        }
    }

    /// Tells other replicas to refresh shared runtime configuration
    /// (routes, authentication or billing) from the database.
    async fn notify_shared_change(&self) {
        if let Some(redis) = &self.redis {
            redis.notify_shared_change().await;
        }
    }

    async fn refresh_runtime(&self, with_auth: bool) -> Result<()> {
        let current = |(auth, routes)| {
            routes == self.subscription_routes_version.load(Ordering::Acquire)
                && (!with_auth || auth == self.auth_version.load(Ordering::Acquire))
        };
        if current(
            self.store
                .runtime_versions(self.settings.redis.is_some())
                .await?,
        ) {
            return Ok(());
        }
        let _reload = self.runtime_reload.lock().await;
        let versions @ (auth, routes) = self
            .store
            .runtime_versions(self.settings.redis.is_some())
            .await?;
        if current(versions) {
            return Ok(());
        }
        if routes != self.subscription_routes_version.load(Ordering::Acquire) {
            self.reload_snapshot().await?;
            self.auth_version.store(auth, Ordering::Release);
            self.subscription_routes_version
                .store(routes, Ordering::Release);
        } else {
            let (_, platform) = self.client_auth.reload(self.store.auth_snapshot()).await?;
            self.apply_platform(PlatformSettings::from_values(&platform));
            self.ledger.reload().await?;
            self.auth_version.store(auth, Ordering::Release);
        }
        Ok(())
    }

    /// Writes buffered API key last-use times to the database. Run
    /// periodically; returns how many API keys were updated.
    ///
    /// # Errors
    /// Fails on a database error; the times are retried on the next call.
    pub async fn flush_api_key_usage(&self) -> Result<usize> {
        Ok(self.client_auth.flush_usage().await?)
    }

    /// Tests every upstream key whose cooldown has ended but that no
    /// request has tried since, with a real request for one of its
    /// upstream's models (see [`crate::relay::model_test`]), logged as a
    /// probe. A key that answers is healthy again; one that still fails
    /// cools down for longer. Run periodically: without it, a key rejected
    /// for lack of credit stays out after the account is topped up until
    /// live traffic happens to try it. Returns how many keys were probed.
    pub async fn probe_cooled_keys(&self) -> usize {
        let routes = self.routes.load();
        let due = if let Some(shared) = &self.shared_routing {
            let keys: Vec<_> = routes.all.iter().map(|ch| ch.key.id).collect();
            match shared.due_for_probe(&keys).await {
                Ok(due) => due,
                Err(error) => {
                    tracing::warn!(%error, "reading due upstream probes failed");
                    return 0;
                }
            }
        } else {
            self.health.due_for_probe()
        };
        if due.is_empty() {
            return 0;
        }
        let mut probed = 0;
        for upstream in routes.upstreams_with_keys(&due) {
            let key = upstream.key.id;
            // A model the key is not known to lack, so the probe asks
            // about the key rather than one model it cannot use.
            let Some(model) = upstream
                .models
                .iter()
                .find(|m| !upstream.delisted.contains(*m) && !self.health.lacks(key, m))
                .or_else(|| upstream.models.first())
                .cloned()
            else {
                continue;
            };
            if !self.claim_upstream_key(key, false).await.unwrap_or(false) {
                continue;
            }
            probed += 1;
            let name = upstream.name.clone();
            let t = crate::relay::model_test::run(
                self,
                upstream,
                &model,
                false,
                fastllm_store::Origin::Probe,
                // Nobody asked for it: the one request not billed.
                None,
            )
            .await;
            if !t.ok {
                tracing::debug!(upstream = %name, key, model, error = t.error.as_deref(), "probe failed; key still cooling");
            }
        }
        probed
    }

    /// The upstream `rec` as the relay would send to it: the routing
    /// table's own when it is serving (sharing its connections and
    /// tokens), else one built for the occasion.
    ///
    /// # Errors
    /// Fails when the upstream has no key, or a key or proxy that cannot
    /// be used.
    pub(crate) fn sendable(&self, rec: fastllm_store::UpstreamRecord) -> Result<Arc<Upstream>> {
        let id = rec.id;
        let key = rec.key.as_ref().map(|k| k.id);
        let routes = self.routes.load();
        if let Some(ch) = routes
            .all
            .iter()
            .find(|c| c.id == id && Some(c.key.id) == key)
        {
            return Ok(ch.clone());
        }
        Upstream::standalone(rec, &self.settings)?
            .map(Arc::new)
            .context("the upstream has no usable key")
    }

    /// Builds a test target without adding a channel to the routing table.
    pub(crate) fn draft_upstream(
        &self,
        protocol: fastllm_protocol::relay::Protocol,
        provider: fastllm_providers::Provider,
        base_url: String,
        key: &str,
        proxy: Option<&str>,
    ) -> Result<Arc<Upstream>> {
        Upstream::draft(&self.settings, protocol, provider, base_url, key, proxy).map(Arc::new)
    }

    /// Starts writing a database row per relay request, in the
    /// background. Without it requests are only logged as tracing lines.
    /// Call once, inside the Tokio runtime.
    pub fn start_request_log(&self) {
        let mut writer = lock(&self.request_log);
        if writer.is_some() {
            return;
        }
        if self.independent_logs.is_none() && self.uses_shared_billing() {
            *writer = Some(RequestLogWriter::durable(self.store.request_logs()));
            return;
        }
        let source = self.store.request_logs();
        let (w, task) = match &self.independent_logs {
            Some(target) => RequestLogWriter::spawn_independent(source, target.clone()),
            None => RequestLogWriter::spawn(source),
        };
        *writer = Some(w);
        *lock(&self.request_log_task) = Some(task);
    }

    /// Stops accepting request log rows and waits until every queued row
    /// is written. Call during graceful shutdown, after the server stops.
    pub async fn flush_request_log(&self) {
        let dropped = lock(&self.request_log).take().map(|w| w.dropped());
        let task = lock(&self.request_log_task).take();
        if let Some(task) = task {
            task.finish().await;
        }
        if let Some(n @ 1..) = dropped {
            tracing::warn!(dropped = n, "request log rows were dropped while running");
        }
    }

    /// Runs due group subscriptions sequentially and returns how many ran.
    pub async fn run_due_subscriptions(&self) -> usize {
        crate::sync::follow::run_due(self).await
    }

    /// Checks pending payment orders with their provider to recover missed callbacks.
    ///
    /// # Errors
    /// Fails if due orders cannot be loaded from the business database.
    pub async fn reconcile_payment_orders(&self) -> Result<()> {
        crate::payments::reconcile_pending(self).await
    }

    /// Runs scheduled cleanup at most once an hour across shared replicas.
    /// The in-progress claim expires so another replica can retry after a crash.
    ///
    /// # Errors
    /// Fails when acquiring the claim or cleaning up shared state fails.
    pub async fn run_maintenance(&self) -> Result<()> {
        if self.uses_shared_billing() {
            let recovered = self.relay_billing().recover_request_holds().await?;
            if recovered > 0 {
                tracing::warn!(
                    recovered,
                    "recorded interrupted upstream requests for reconciliation"
                );
            }
        }
        if let Some(redis) = &self.redis {
            Box::pin(self.maintenance_claims.run(1, async {
                let key = redis.key("maintenance:last-prune");
                let done: bool = redis::cmd("EXISTS")
                    .arg(&key)
                    .query_async(&mut redis.connection())
                    .await?;
                if !done {
                    self.prune_maintenance().await?;
                    redis::cmd("SET")
                        .arg((&key, "1", "EX", 3600))
                        .exec_async(&mut redis.connection())
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            }))
            .await?
            .transpose()?;
        } else {
            self.prune_maintenance().await?;
        }
        Ok(())
    }

    /// Whether maintenance is coordinated across replicas.
    #[must_use]
    pub fn has_shared_runtime(&self) -> bool {
        self.redis.is_some()
    }

    async fn prune_maintenance(&self) -> Result<()> {
        let logs = self.request_logs();
        if let Err(error) =
            Box::pin(logs.prepare_active_log_segments(fastllm_core::clock::unix_millis())).await
        {
            tracing::warn!(%error, "preparing weekly request log tables failed");
        }
        self.relay_billing().prune_settlements().await?;
        if self.uses_shared_billing() {
            self.relay_billing().prune_idempotency().await?;
            self.store.accounts().prune_usage_pass_holds().await?;
            self.store.prune_upstream_slots().await?;
        }
        let logins = self.prune_logins().await?;
        let logs = self.prune_old_request_logs().await?;
        if logins + logs > 0 {
            tracing::info!(logins, logs, "pruned expired records");
        }
        Ok(())
    }

    /// Deletes old request logs and audit entries using the current policy,
    /// read in the same write transaction as each batch.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune_old_request_logs(&self) -> Result<u64> {
        let mut logs = 0;
        loop {
            let (requests, audit) = self.store.prune_retained_logs(10_000).await?;
            logs += requests;
            if requests < 10_000 && audit < 10_000 {
                break;
            }
            tokio::task::yield_now().await;
        }
        let settings = self
            .store
            .settings()
            .values(fastllm_store::SettingsScope::Platform)
            .await?;
        let days = PlatformSettings::from_values(&settings).log_retention_days;
        let now = fastllm_core::clock::unix_millis();
        if days > 0 {
            self.prune_log_approvals(now - i64::from(days) * 86_400_000)
                .await?;
        }
        if let Some(target) = &self.independent_logs {
            logs += Box::pin(target.retain(days, now)).await?;
        }
        let request_logs = self.request_logs();
        let weeks = Box::pin(request_logs.drop_retired_segments()).await?;
        if weeks > 0 {
            tracing::info!(weeks, "dropped expired request log tables");
        }
        self.store.sync_feed().prune().await?;
        Ok(logs)
    }

    /// Deletes request logs older than `days`, in batches. Returns how
    /// many rows went.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune_request_logs(&self, days: u32) -> Result<u64> {
        let cutoff = fastllm_core::clock::unix_millis() - i64::from(days) * 86_400_000;
        self.prune_log_approvals(cutoff).await?;
        let logs = self.request_logs();
        if matches!(logs, fastllm_store::LogDestination::ClickHouse(_)) {
            return Ok(logs.prune(cutoff, 10_000).await?);
        }
        let mut total = 0;
        loop {
            let n = logs.prune(cutoff, 10_000).await?;
            total += n;
            if n < 10_000 {
                return Ok(total);
            }
            // Let requests in between large deletes.
            tokio::task::yield_now().await;
        }
    }

    async fn prune_log_approvals(&self, cutoff: i64) -> Result<()> {
        let logs = self.store.request_logs();
        while logs.prune_approval_summaries(cutoff, 10_000).await? == 10_000 {
            tokio::task::yield_now().await;
        }
        Ok(())
    }

    pub(crate) fn request_log_writer(&self) -> Option<RequestLogWriter> {
        lock(&self.request_log).clone()
    }

    pub(crate) fn audit_log(&self) -> fastllm_store::AuditLog {
        self.store.audit_log()
    }

    pub(crate) fn request_logs(&self) -> fastllm_store::LogDestination {
        self.independent_logs
            .clone()
            .unwrap_or_else(|| fastllm_store::LogDestination::Sql(self.store.request_logs()))
    }

    pub(crate) fn spend_logs(&self) -> fastllm_store::RequestLogs {
        self.store.request_logs()
    }

    pub(crate) async fn group_log_usage(
        &self,
        since: i64,
    ) -> Result<Vec<fastllm_store::GroupUsage>, fastllm_store::StoreError> {
        if let Some(logs) = &self.independent_logs {
            let memberships = self
                .groups()
                .memberships()
                .await?
                .into_iter()
                .map(|(upstream, groups)| {
                    (upstream, groups.into_iter().map(|(id, _)| id).collect())
                })
                .collect();
            Box::pin(logs.usage_by_current_groups(since, memberships)).await
        } else {
            self.store.request_logs().usage_by_group(since).await
        }
    }

    /// Ends every key cooldown now. For tests, which cannot wait minutes.
    #[doc(hidden)]
    pub fn expire_cooldowns_for_test(&self) {
        self.health.expire_all();
    }

    /// Makes an API key billed to `account`, limited to `groups`, with a
    /// spend cap, as the CLI's local `api-key create --user` does: the
    /// admin API makes API keys for the caller's own account only. Returns
    /// its id and secret. For tests.
    ///
    /// # Errors
    /// Fails on invalid input or a database error.
    #[doc(hidden)]
    pub async fn api_key_for_test(
        &self,
        name: &str,
        account: i64,
        groups: &[i64],
        spend_limit: Option<i64>,
    ) -> Result<(i64, String)> {
        let keys = self.store.api_keys();
        let made = keys
            .create_scoped(
                name,
                None,
                &fastllm_store::ApiKeyScope::Groups(groups.to_vec()),
                account,
            )
            .await?;
        if spend_limit.is_some() {
            keys.set_scope_and_owner(made.record.id, None, Some((account, spend_limit)))
                .await?;
        }
        self.reload_api_keys().await?;
        Ok((made.record.id, made.api_key))
    }

    /// Reloads only the API key snapshot (and the billing state that
    /// depends on API key ownership), after an API key changed.
    pub(crate) async fn reload_api_keys(&self) -> Result<usize> {
        self.ledger.reload().await?;
        let n = self.client_auth.reload(self.store.auth_snapshot()).await?.0;
        self.notify_shared_change().await;
        Ok(n)
    }

    pub(crate) async fn reserve_billing(
        &self,
        payer: crate::billing::Payer,
        ask: crate::billing::Ask<'_>,
    ) -> Result<
        (
            Arc<fastllm_core::ledger::RequestPricing>,
            Option<crate::billing::Reservation>,
        ),
        RelayError,
    > {
        use crate::billing::{Reservation, SharedReservation};
        if let Some(settler) = &self.shared_settler {
            let hold = SharedReservation::admit(settler, &self.ledger, payer, ask).await?;
            return Ok((
                hold.pricing.clone(),
                Some(Reservation::Shared(Box::new(hold))),
            ));
        }
        let _catalog = self.ready_local_catalog().await?;
        self.ledger
            .admit(payer, ask)
            .map(|(pricing, hold)| (Arc::new(pricing), hold.map(Reservation::Local)))
            .map_err(RelayError::PaymentRequired)
    }

    pub(crate) async fn ready_local_catalog(
        &self,
    ) -> Result<tokio::sync::RwLockReadGuard<'_, bool>, RelayError> {
        let current = self.catalog_refresh_pending.read().await;
        if !*current {
            return Ok(current);
        }
        drop(current);
        let mut pending = self.catalog_refresh_pending.write().await;
        if *pending {
            self.reload_billing().await.map_err(RelayError::internal)?;
            *pending = false;
        }
        Ok(tokio::sync::RwLockWriteGuard::downgrade(pending))
    }

    pub(crate) fn uses_shared_billing(&self) -> bool {
        self.shared_settler.is_some()
    }

    /// Writes charges accumulated since the last call to users' balances.
    /// Run periodically and at shutdown.
    ///
    /// # Errors
    /// Fails on a database error; the charges are retried next time.
    pub async fn settle_billing(&self) -> Result<()> {
        Ok(self.ledger.settle().await?)
    }

    pub(crate) fn relay_billing(&self) -> fastllm_store::RelayBilling {
        let billing = self.store.relay_billing();
        if self.independent_logs.is_some() {
            billing.with_log_outbox()
        } else {
            billing
        }
    }

    pub(crate) fn stripe(&self) -> Option<&crate::payments::Stripe> {
        self.settings.stripe.as_ref()
    }

    pub(crate) fn epay(&self) -> Option<&crate::payments::Epay> {
        self.settings.epay.as_ref()
    }

    pub(crate) fn accounts(&self) -> fastllm_store::Accounts {
        self.store.accounts()
    }

    /// Time zone of quota periods.
    pub(crate) fn time_zone(&self) -> chrono::FixedOffset {
        self.platform.load().time_zone
    }

    /// Re-reads the platform settings from the database and applies them:
    /// billing (time zone, built-in prices, reservation) at once,
    /// retention at the next pruning. After a change in the console, or
    /// on SIGHUP after `fastllm settings`.
    ///
    /// # Errors
    /// Leaves the current settings in place when the read fails.
    pub(crate) async fn reload_platform(&self) -> Result<()> {
        let _reload = self.runtime_reload.lock().await;
        let p = load_platform(&self.store).await?;
        self.apply_platform(p);
        drop(_reload);
        self.notify_shared_change().await;
        Ok(())
    }

    fn apply_platform(&self, settings: PlatformSettings) {
        self.ledger.configure(&settings);
        self.platform.store(Arc::new(settings));
    }

    /// Reloads users, prices and group ratios after an admin change.
    pub(crate) async fn reload_billing(&self) -> Result<()> {
        self.ledger.reload().await?;
        self.notify_shared_change().await;
        Ok(())
    }

    /// Installs the official price catalog if the database has no active revision.
    ///
    /// # Errors
    /// Fails if the official publication cannot be loaded or stored.
    pub async fn initialize_price_catalog(&self) -> Result<()> {
        crate::admin::price_catalog::initialize(self).await
    }

    /// Synchronizes the official price publication when due and returns the delay until the next check.
    ///
    /// # Errors
    /// Fails if the official publication cannot be fetched, validated or stored.
    pub async fn sync_price_catalog(&self) -> Result<Duration> {
        crate::admin::price_catalog::sync(self).await
    }

    pub(crate) fn model_release_date(&self, model: &str) -> Option<String> {
        self.ledger.model_release_date(model)
    }

    /// Upstream group storage.
    pub(crate) fn groups(&self) -> fastllm_store::RoutingGroups {
        self.store.routing_groups()
    }

    /// Console members.
    pub(crate) fn members(&self) -> fastllm_store::Members {
        self.store.members()
    }

    /// Invitations to join team accounts.
    pub(crate) fn invites(&self) -> fastllm_store::Invites {
        self.store.invites()
    }

    /// Organizations, above team accounts.
    pub(crate) fn orgs(&self) -> fastllm_store::Orgs {
        self.store.orgs()
    }

    /// Projects, in organizations.
    pub(crate) fn projects(&self) -> fastllm_store::Projects {
        self.store.projects()
    }

    /// Tags on accounts.
    pub(crate) fn tags(&self) -> fastllm_store::Tags {
        self.store.tags()
    }

    /// Members' personal access tokens.
    pub(crate) fn store_access_tokens(&self) -> fastllm_store::AccessTokens {
        self.store.access_tokens()
    }

    /// API key storage.
    pub(crate) fn api_keys(&self) -> fastllm_store::ApiKeys {
        self.store.api_keys()
    }

    /// Number of API keys currently accepted.
    pub fn api_key_count(&self) -> usize {
        self.client_auth.api_key_count()
    }

    /// Deletes admin logins that can no longer be used. Run periodically;
    /// returns how many were removed.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune_logins(&self) -> Result<u64> {
        Ok(self.refresh_tokens.prune().await?)
    }

    /// Upstream configuration and credentials.
    pub(crate) fn upstreams(&self) -> Upstreams {
        self.store.upstreams()
    }

    /// The database used by gateway handlers.
    pub(crate) fn store(&self) -> &GatewayStore {
        &self.store
    }

    /// What the relay knows about upstream `id` right now: whether it is in
    /// the routing snapshot, requests in flight, active sessions, and
    /// whether its failure breaker is open.
    pub(crate) fn upstream_runtime(
        &self,
        id: i64,
        shared: Option<&RoutingView>,
    ) -> UpstreamRuntime {
        let load = shared.and_then(|view| view.load.get(&id).copied());
        UpstreamRuntime {
            serving: self.routes.load().all.iter().any(|c| c.id == id),
            in_flight: load.map_or_else(|| self.health.in_flight(id), |load| load.0),
            sessions: load.map_or_else(|| self.affinity.active_sessions(id), |load| load.1),
            tripped: self.health_view(shared).tripped(id),
        }
    }

    /// Unix milliseconds until which key `id` is skipped, if cooling down.
    pub(crate) fn key_cooling_until(&self, id: i64, shared: Option<&RoutingView>) -> Option<u64> {
        match self.health_view(shared).standing(id) {
            fastllm_core::health::Standing::Cooling(until) => Some(until),
            fastllm_core::health::Standing::Healthy => None,
        }
    }

    /// Models (client names) key `id` is known not to serve, with when
    /// each entry expires (Unix milliseconds).
    pub(crate) fn key_lacked_models(
        &self,
        id: i64,
        shared: Option<&RoutingView>,
    ) -> Vec<(String, u64)> {
        if let Some(shared) = shared {
            return shared.lacking.get(&id).cloned().unwrap_or_default();
        }
        self.health.lacked_models(id)
    }

    fn health_view<'a>(&'a self, shared: Option<&'a RoutingView>) -> &'a dyn HealthView {
        match shared {
            Some(shared) => shared,
            None => &self.health,
        }
    }

    pub(crate) async fn shared_routing_view(&self) -> Option<RoutingView> {
        let shared = self.shared_routing.as_ref()?;
        let candidates: Vec<_> = self
            .routes
            .load()
            .all
            .iter()
            .map(|ch| (ch.clone(), ch.protocol))
            .collect();
        match shared.view(None, None, &candidates).await {
            Ok(view) => Some(view),
            Err(error) => {
                tracing::warn!(%error, "reading shared upstream diagnostics failed");
                None
            }
        }
    }

    /// An HTTP client for one-off admin requests to an upstream (key
    /// checks, model listings), with the gateway's connect timeout and the
    /// upstream's proxy.
    ///
    /// # Errors
    /// Fails on an invalid proxy URL.
    pub(crate) fn admin_client(&self, proxy: Option<&str>) -> Result<reqwest::Client> {
        let mut b = reqwest::Client::builder().connect_timeout(self.settings.connect_timeout);
        if let Some(p) = proxy {
            b = b.proxy(reqwest::Proxy::all(p).context("invalid proxy")?);
        }
        b.build().context("building HTTP client")
    }

    /// Number of upstreams currently serving.
    pub fn upstream_count(&self) -> usize {
        self.routes.load().upstreams
    }

    /// Stops the access tokens of logins just ended in the database, so
    /// this process refuses them without asking it.
    pub(crate) fn end_logins(&self, families: &[String]) {
        for f in families {
            self.access_tokens.revoke(f);
        }
    }

    pub(crate) fn max_body_bytes(&self) -> usize {
        self.settings.max_body_bytes
    }

    /// Upstream serving `model` for a client speaking `protocol`, and the
    /// protocol that upstream speaks.
    ///
    /// An upstream of the same protocol is preferred (byte-for-byte relay).
    /// Otherwise an upstream of another protocol for which a converter exists
    /// is chosen, most faithful conversion first; upstreams that disallow
    /// conversion are not considered.
    pub(crate) async fn route(
        &self,
        protocol: Protocol,
        model: &str,
        access: &Access,
        session: Option<&fastllm_core::affinity::SessionKey>,
        web_search: bool,
    ) -> Result<Plan, RelayError> {
        // Gemini paths carry the `models/` prefix only in some SDKs.
        let model = model.strip_prefix("models/").unwrap_or(model);
        let routes = self.routes.load();
        let view = routes.view(access);
        let roll = self.next_pick.fetch_add(1, Ordering::Relaxed) as u64;
        let load = |ch: &Upstream| self.load(ch);
        let native_routes = |targets: Vec<(std::sync::Arc<Upstream>, Protocol)>| {
            targets
                .into_iter()
                .filter_map(|(ch, wire)| {
                    let wire = if web_search
                        && protocol == Protocol::Anthropic
                        && ch.moonshot_search(model)
                    {
                        Protocol::OpenAiResponses
                    } else {
                        ch.wire_for(protocol, wire)
                    };
                    if web_search
                        && ch
                            .official_conversation()
                            .is_some_and(|site| wire != protocol || !site.supports_web_search(wire))
                    {
                        return None;
                    }
                    Some((ch, wire))
                })
                .collect::<Vec<_>>()
        };
        let targets = view.targets(protocol, model, roll, &load);
        let had_candidates = !targets.is_empty();
        let targets = native_routes(targets);
        if had_candidates && targets.is_empty() {
            return Err(RelayError::BadRequest(
                "web search is not available on the selected upstream protocol; use Responses or a compatible Messages channel".into(),
            ));
        }
        if targets.is_empty() {
            // Every upstream the caller could use for it has seen its
            // upstream stop listing the model: say so, rather than that
            // the model does not exist.
            if !routes
                .delisted
                .view(access)
                .targets(protocol, model, roll, &load)
                .is_empty()
            {
                return Err(RelayError::ModelDelisted(model.to_owned()));
            }
            // A model the caller may not use is reported exactly like one
            // that does not exist, so a scoped API key cannot probe for
            // others.
            return Err(RelayError::ModelNotFound(model.to_owned()));
        }
        if let Some(shared) = &self.shared_routing {
            let snapshot = shared
                .view(session, Some(model), &targets)
                .await
                .map_err(RelayError::internal)?;
            let targets = native_routes(view.targets(protocol, model, roll, &|ch| {
                let (slots, sessions) = snapshot.load.get(&ch.id).copied().unwrap_or_default();
                Load::of(
                    slots,
                    ch.max_concurrency,
                    ch.max_sessions.is_some_and(|max| sessions >= max),
                )
            }));
            let mut plan = Plan::for_model(targets, &snapshot, Some(model));
            if let Some(bound) = snapshot.binding {
                plan.stick(bound, &snapshot);
            }
            return Ok(plan);
        }
        let mut plan = Plan::for_model(targets, &self.health, Some(model));
        if let Some(bound) = session.and_then(|k| self.affinity.get(k)) {
            plan.stick(bound, &self.health);
        }
        Ok(plan)
    }

    /// How busy `ch` is: requests in flight over its concurrency limit,
    /// and whether it is at its session limit.
    fn load(&self, ch: &Upstream) -> Load {
        let sessions_full = ch
            .max_sessions
            .is_some_and(|max| self.affinity.active_sessions(ch.id) >= max);
        Load::of(
            self.health.in_flight(ch.id),
            ch.max_concurrency,
            sessions_full,
        )
    }

    /// Records that `key` on `upstream` served `session`.
    pub(crate) async fn bind(
        &self,
        session: fastllm_core::affinity::SessionKey,
        upstream: i64,
        key: i64,
    ) {
        if let Some(shared) = &self.shared_routing {
            if let Err(error) = shared.bind(&session, upstream, key).await {
                tracing::warn!(%error, "writing shared session binding failed");
            }
        } else {
            self.affinity
                .set(session, fastllm_core::affinity::Binding { upstream, key });
        }
    }

    pub(crate) async fn acquire_upstream(
        &self,
        id: i64,
        limit: Option<u32>,
    ) -> Result<Option<Slot>, RelayError> {
        match &self.shared_routing {
            Some(shared) => shared
                .acquire(id, limit)
                .await
                .map_err(RelayError::internal),
            None => Ok(self
                .health
                .acquire(id, limit)
                .map(|slot| Slot::Local { _slot: slot })),
        }
    }

    pub(crate) fn shared_routing(&self) -> Option<&SharedRouting> {
        self.shared_routing.as_ref()
    }

    pub(crate) async fn claim_upstream_key(
        &self,
        id: i64,
        force: bool,
    ) -> Result<bool, RelayError> {
        match &self.shared_routing {
            Some(shared) => shared.claim(id, force).await.map_err(RelayError::internal),
            None => Ok(self.health.claim(id, force)),
        }
    }

    pub(crate) async fn record_upstream(
        &self,
        attempt: &Attempt,
        model: &str,
        outcome: RoutingOutcome,
    ) {
        let key = attempt.key_id();
        let upstream = attempt.upstream.id;
        // Keep the local observations for the existing metrics and diagnostics.
        match outcome {
            RoutingOutcome::Success => {
                self.health.success(key);
                self.health.serves_model(key, model);
                self.health.record(upstream, true);
            }
            RoutingOutcome::Reachable => self.health.success(key),
            RoutingOutcome::Failure(penalty) => {
                self.health.failure(key, penalty);
                if self.health.record(upstream, false) {
                    tracing::warn!(upstream = %attempt.upstream.name, "upstream failure breaker opened");
                }
            }
            RoutingOutcome::Lacks => self.health.lacks_model(key, model),
        }
        if let Some(shared) = &self.shared_routing
            && let Err(error) = shared.record(upstream, key, model, outcome).await
        {
            tracing::warn!(%error, "writing shared upstream health failed");
        }
    }

    /// Models the caller can use, sorted, within its routing and project scope.
    pub(crate) fn models(&self, protocol: Protocol, caller: &Caller) -> Vec<String> {
        let mut models = self.routes.load().view(caller.access()).models(protocol);
        models.retain(|model| caller.may_use(model));
        models
    }

    pub(crate) fn api_key_models_by_protocol(
        &self,
        id: i64,
    ) -> Option<std::collections::BTreeMap<&'static str, Vec<String>>> {
        let caller = self.client_auth.active_caller_by_id(id)?;
        let routes = self.routes.load();
        let view = routes.view(caller.access());
        Some(
            Protocol::ALL
                .into_iter()
                .filter(|protocol| !protocol.is_non_conversation())
                .map(|protocol| {
                    let mut models = view.models(protocol);
                    models.retain(|model| caller.may_use(model));
                    (protocol.as_str(), models)
                })
                .filter(|(_, models)| !models.is_empty())
                .collect(),
        )
    }

    /// Whether the group has an upstream that actually speaks Messages.
    pub(crate) fn group_has_claude(&self, group: i64) -> bool {
        use fastllm_core::routing::Routable;
        let access = Access::Groups(Arc::from([group]));
        self.routes.load().all.iter().any(|upstream| {
            (!upstream.protocol.is_non_conversation() && upstream.provider.speaks_all_protocols()
                || upstream.wire_for(Protocol::Anthropic, upstream.protocol) == Protocol::Anthropic)
                && upstream.models.iter().any(|model| {
                    !upstream.delisted.contains(model) && access.allows(&upstream.places(model))
                })
        })
    }

    pub(crate) fn group_classifier_protocol(
        &self,
        group: i64,
        id: i64,
        model: &str,
    ) -> Option<Protocol> {
        use fastllm_core::routing::Routable;
        let access = Access::Groups(Arc::from([group]));
        self.routes
            .load()
            .all
            .iter()
            .find(|upstream| {
                upstream.id == id
                    && !upstream.protocol.is_non_conversation()
                    && upstream.models.iter().any(|m| m == model)
                    && !upstream.delisted.contains(model)
                    && access.allows(&upstream.places(model))
            })
            .map(|upstream| upstream.protocol)
    }

    /// Models an API key limited to group `id` can ask for, in any
    /// protocol, each once: the newest releases first (as the installed
    /// catalog dates them), then the undated ones by name.
    pub(crate) fn group_models(&self, id: i64) -> Vec<String> {
        let access = Access::Groups(std::sync::Arc::from([id]));
        let view = self.routes.load().view(&access);
        let mut all: Vec<String> = Protocol::ALL.iter().flat_map(|p| view.models(*p)).collect();
        all.sort();
        all.dedup();
        let date = |m: &str| self.model_release_date(m);
        all.sort_by(|a, b| date(b).cmp(&date(a)).then_with(|| a.cmp(b)));
        all
    }

    /// What an API key bound to `groups` and billed to `account` pays, by
    /// model: the ratio of the upstreams its requests go to first, and the
    /// token prices after it. Read from the routing table and billing as
    /// they are now, so it is what the relay charges. Models by newest
    /// release, then name.
    pub(crate) fn model_prices(
        &self,
        account: i64,
        groups: &[i64],
    ) -> Vec<crate::admin::PortalModelPrice> {
        let mut groups = groups.to_vec();
        groups.sort_unstable();
        groups.dedup();
        let access = Access::Groups(std::sync::Arc::from(groups.as_slice()));
        let routes = self.routes.load();
        // Every upstream the API key reaches for each model, at its best
        // place among the API key's groups.
        let mut by_model: std::collections::BTreeMap<String, Vec<(Arc<Upstream>, Place)>> =
            std::collections::BTreeMap::new();
        for up in &routes.all {
            for m in up.models.iter().filter(|m| !up.delisted.contains(*m)) {
                if let Some(place) =
                    access.place(&fastllm_core::routing::Routable::places(&**up, m))
                {
                    by_model
                        .entry(m.clone())
                        .or_default()
                        .push((up.clone(), place));
                }
            }
        }
        let ledger = &self.ledger;
        let mut out: Vec<crate::admin::PortalModelPrice> = by_model
            .into_iter()
            .map(|(model, ups)| {
                let candidates = fastllm_core::schedule::Candidates::new(ups);
                let ratios: Vec<i64> = candidates
                    .first_level()
                    .iter()
                    .map(|(u, _)| {
                        ledger.ratio(
                            account,
                            &fastllm_core::ledger::billing_groups(Some(&groups), u.groups()),
                        )
                    })
                    .collect();
                let price = ledger.display_model_price(&model);
                let scaled = |micro: i64, r: i64| {
                    i64::try_from(i128::from(micro) * i128::from(r) / 1_000_000).unwrap_or(i64::MAX)
                };
                let (lo, hi) = (
                    ratios.iter().copied().min().unwrap_or(1_000_000),
                    ratios.iter().copied().max().unwrap_or(1_000_000),
                );
                crate::admin::PortalModelPrice {
                    ratio: lo,
                    ratio_max: hi,
                    currency: price.as_ref().is_some_and(|(_, cny)| *cny).then_some("CNY"),
                    input: price.as_ref().map(|(p, _)| scaled(p.input, lo)),
                    output: price.as_ref().map(|(p, _)| scaled(p.output, lo)),
                    model,
                }
            })
            .collect();
        let date = |m: &str| self.model_release_date(m);
        out.sort_by(|a, b| {
            date(&b.model)
                .cmp(&date(&a.model))
                .then_with(|| a.model.cmp(&b.model))
        });
        out
    }

    /// Whether anyone may sign up for a personal account.
    /// The routing table's health right now, from memory: upstreams
    /// serving, those whose breaker has them passed over, and their keys
    /// cooling down. Cheap enough to poll.
    pub(crate) async fn health_summary(&self) -> HealthSummary {
        let shared = self.shared_routing_view().await;
        let health = self.health_view(shared.as_ref());
        let routes = self.routes.load();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let mut h = HealthSummary {
            serving: routes.upstreams,
            configured: routes.configured,
            ..HealthSummary::default()
        };
        for ch in &routes.all {
            if health.tripped(ch.id) {
                h.tripped += 1;
            }
            if matches!(health.standing(ch.key.id),
                fastllm_core::health::Standing::Cooling(until) if until > now)
            {
                h.cooling += 1;
            }
        }
        h
    }

    /// The Prometheus text exposition: counters and histograms, plus
    /// gauges read from routing and health now.
    pub(crate) async fn render_metrics(&self) -> String {
        let shared = self.shared_routing_view().await;
        let health = self.health_view(shared.as_ref());
        let mut g = crate::metrics::Gauges::default();
        g.database_pool(self.store.pool_stats());
        if self.independent_logs.is_some() {
            let sample = lock(&self.log_outbox_sample);
            g.log_outbox(sample.0.as_ref(), sample.1);
        }
        let routes = self.routes.load();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        g.set(
            "fastllm_upstreams",
            "Enabled upstreams with a usable key.",
            &[],
            routes.upstreams as f64,
        );
        for ch in &routes.all {
            let name: &str = &ch.name;
            let cooling = matches!(health.standing(ch.key.id),
                fastllm_core::health::Standing::Cooling(until) if until > now);
            g.set(
                "fastllm_upstream_cooling",
                "1 while the upstream's key cools down after a failure.",
                &[("upstream", name)],
                f64::from(u8::from(cooling)),
            );
            g.set(
                "fastllm_upstream_in_flight",
                "Requests each upstream is serving now.",
                &[("upstream", name)],
                f64::from(
                    shared
                        .as_ref()
                        .and_then(|view| view.load.get(&ch.id))
                        .map_or_else(|| self.health.in_flight(ch.id), |load| load.0),
                ),
            );
            g.set(
                "fastllm_upstream_tripped",
                "1 while an upstream's failure breaker has it passed over.",
                &[("upstream", name)],
                if health.tripped(ch.id) { 1.0 } else { 0.0 },
            );
        }
        self.metrics.render(&g.finish())
    }

    /// Samples the shared business outbox independently of scrape and delivery traffic.
    pub async fn sample_request_log_outbox(&self) {
        if self.independent_logs.is_none() {
            return;
        }
        let outbox = self.store.request_logs().outbox();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(2), Box::pin(outbox.status()))
                .await;
        let mut sample = lock(&self.log_outbox_sample);
        match result {
            Ok(Ok(status)) => {
                *sample = (Some(status), true);
            }
            Ok(Err(error)) => {
                sample.1 = false;
                tracing::debug!(%error, "sampling request log outbox failed");
            }
            Err(_) => {
                sample.1 = false;
                tracing::debug!("sampling request log outbox timed out");
            }
        }
    }

    /// Records a delivery step from this gateway's supervised worker.
    pub fn record_request_log_delivery(&self, observation: fastllm_store::LogDeliveryObservation) {
        self.metrics.log_delivery(observation);
    }

    /// Records a source database failure from this gateway's supervised worker.
    pub fn record_request_log_delivery_source_error(&self) {
        self.metrics.log_delivery_source_error();
    }

    /// The token scrapers present for `/metrics`, if one is set.
    pub(crate) fn metrics_token(&self) -> Option<&str> {
        self.settings.metrics_token.as_deref()
    }

    /// Whether unpriced models use the official catalog.
    pub(crate) fn builtin_prices(&self) -> bool {
        self.platform.load().builtin_prices
    }

    /// Days of request logs kept; 0 keeps them forever.
    pub(crate) fn log_retention_days(&self) -> u32 {
        self.platform.load().log_retention_days
    }

    /// Days of audit entries kept; 0 keeps them forever.
    pub(crate) fn audit_retention_days(&self) -> u32 {
        self.platform.load().audit_retention_days
    }

    pub(crate) fn signup_open(&self) -> bool {
        self.platform.load().signup
    }

    /// Whether customers may make team accounts themselves: only with
    /// signing up open and the platform allowing it. Teams are otherwise
    /// the platform's to make.
    pub(crate) fn customers_create_teams(&self) -> bool {
        let p = self.platform.load();
        p.signup && p.customers_create_teams
    }

    /// Checks the client's credential, taken from wherever each SDK
    /// sends it.
    pub(crate) async fn authenticate(
        &self,
        protocol: Protocol,
        headers: &HeaderMap,
    ) -> Result<Caller, RelayError> {
        self.refresh_auth_if_stale()
            .await
            .map_err(RelayError::internal)?;
        self.client_auth.authenticate(protocol, headers)
    }

    /// Admits a request under its caller's per-minute limits.
    pub(crate) async fn admit(
        &self,
        caller: &Caller,
        model: &str,
        estimate: fastllm_core::limits::Estimate,
    ) -> Result<Option<crate::rate_limit::Admission>, RelayError> {
        self.client_auth.admit(caller, model, estimate).await
    }

    /// Requests and tokens counted for `scope` this minute.
    pub(crate) async fn rate_now(
        &self,
        scopes: &[fastllm_core::limits::Scope],
    ) -> redis::RedisResult<Vec<(u32, u64)>> {
        self.client_auth.current(scopes).await
    }
}
