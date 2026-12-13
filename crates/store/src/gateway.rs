//! Database dispatch for the gateway and its background workers.

use crate::{
    AccessTokens, Accounts, ApiKeys, AuditLog, AuthSnapshot, DatabasePoolStats, Imported, Invites,
    Members, Memberships, NetworkStore, NewUpstream, Orgs, Pricing, Projects, RefreshTokens,
    RelayBilling, RequestLogs, RoutingGroups, RoutingSnapshot, SecretKey, SettingsStore, Store,
    StoreError, SubscriptionPage, SubscriptionRecord, Subscriptions, Suppliers, SyncFeed, SyncKeys,
    Tags, Upstreams,
};

/// A gateway's database and credential encryption key.
#[derive(Debug, Clone)]
pub enum GatewayStore {
    Sqlite(Store),
    Network(NetworkStore, SecretKey),
}

impl From<Store> for GatewayStore {
    fn from(store: Store) -> Self {
        Self::Sqlite(store)
    }
}

macro_rules! repositories {
    ($( $method:ident : $type:ty; )*) => {
        $(
            #[doc = concat!("Returns the database repository for ", stringify!($method), ".")]
            #[must_use]
            pub fn $method(&self) -> $type {
                match self {
                    Self::Sqlite(store) => store.$method(),
                    Self::Network(store, _) => store.$method(),
                }
            }
        )*
    };
}

macro_rules! operations {
    ($( $(#[$doc:meta])* $method:ident($($arg:ident : $type:ty),*) -> $result:ty; )*) => {
        $(
            $(#[$doc])*
            ///
            /// # Errors
            /// Returns a storage error if the operation fails.
            pub async fn $method(&self, $($arg: $type),*) -> Result<$result, StoreError> {
                match self {
                    Self::Sqlite(store) => store.$method($($arg),*).await,
                    Self::Network(store, _) => store.$method($($arg),*).await,
                }
            }
        )*
    };
}

impl GatewayStore {
    repositories! {
        accounts: Accounts;
        access_tokens: AccessTokens;
        audit_log: AuditLog;
        invites: Invites;
        members: Members;
        memberships: Memberships;
        orgs: Orgs;
        pricing: Pricing;
        projects: Projects;
        refresh_tokens: RefreshTokens;
        relay_billing: RelayBilling;
        request_logs: RequestLogs;
        routing_groups: RoutingGroups;
        settings: SettingsStore;
        subscriptions: Subscriptions;
        sync_feed: SyncFeed;
        sync_keys: SyncKeys;
        tags: Tags;
    }

    /// API keys encrypted with the gateway's master key.
    #[must_use]
    pub fn api_keys(&self) -> ApiKeys {
        match self {
            Self::Sqlite(store) => store.api_keys(),
            Self::Network(store, key) => store.api_keys(key),
        }
    }

    /// Supplier credentials encrypted with the gateway's master key.
    #[must_use]
    pub fn suppliers(&self) -> Suppliers {
        match self {
            Self::Sqlite(store) => store.suppliers(),
            Self::Network(store, key) => store.suppliers(key),
        }
    }

    /// Upstream configuration and credentials.
    #[must_use]
    pub fn upstreams(&self) -> Upstreams {
        match self {
            Self::Sqlite(store) => store.upstreams(),
            Self::Network(store, key) => store.upstreams(key),
        }
    }

    operations! {
        /// Loads the authentication snapshot.
        auth_snapshot() -> AuthSnapshot;
        /// Reads revision numbers used to invalidate local configuration.
        runtime_versions(all_routes: bool) -> (i64, i64);
        /// Deletes a batch of expired request and audit records.
        prune_retained_logs(batch: u32) -> (u64, u64);
        /// Claims a concurrency slot for an upstream attempt.
        /// The lease duration must be positive and fit in a signed 64-bit millisecond count.
        claim_upstream_slot(upstream_id: i64, owner: &str, limit: u32, ttl_ms: u64) -> bool;
        /// Renews an active upstream slot.
        /// The lease duration must be positive and fit in a signed 64-bit millisecond count.
        renew_upstream_slot(owner: &str, ttl_ms: u64) -> bool;
        /// Releases the slot held by an upstream attempt.
        release_upstream_slot(owner: &str) -> ();
        /// Deletes expired upstream slots.
        prune_upstream_slots() -> ();
    }

    /// Loads the routing snapshot and decrypts upstream credentials.
    ///
    /// # Errors
    /// Fails if storage cannot be read or a credential cannot be decrypted.
    pub async fn routing_snapshot(&self) -> Result<RoutingSnapshot, StoreError> {
        match self {
            Self::Sqlite(store) => store.routing_snapshot().await,
            Self::Network(store, key) => store.routing_snapshot(key).await,
        }
    }

    /// Imports a supplier upstream with the gateway's master key.
    ///
    /// # Errors
    /// Fails for invalid input or if the import cannot be committed.
    pub async fn import_upstream(
        &self,
        supplier: i64,
        supplier_name: &str,
        uid: &str,
        upstream: &NewUpstream,
    ) -> Result<Imported, StoreError> {
        match self {
            Self::Sqlite(store) => {
                store
                    .import_upstream(supplier, supplier_name, uid, upstream)
                    .await
            }
            Self::Network(store, key) => {
                store
                    .import_upstream(supplier, supplier_name, uid, upstream, key)
                    .await
            }
        }
    }

    /// Applies a subscription page and advances its cursor.
    ///
    /// # Errors
    /// Fails if the page cannot be written.
    pub async fn apply_subscription_page(
        &self,
        subscription: &SubscriptionRecord,
        next: i64,
        upstreams: &[(String, NewUpstream)],
        removed: &[String],
    ) -> Result<Option<SubscriptionPage>, StoreError> {
        match self {
            Self::Sqlite(store) => {
                store
                    .apply_subscription_page(subscription, next, upstreams, removed)
                    .await
            }
            Self::Network(store, key) => {
                store
                    .apply_subscription_page(subscription, next, upstreams, removed, key)
                    .await
            }
        }
    }

    fn master_key(&self) -> &SecretKey {
        match self {
            Self::Sqlite(store) => &store.key,
            Self::Network(_, key) => key,
        }
    }

    /// Derives a key for a specific gateway subsystem.
    #[must_use]
    pub fn derive_key(&self, purpose: &[u8]) -> [u8; 32] {
        self.master_key().derive(purpose)
    }

    /// Derives an independent encryption key for shared runtime state.
    #[must_use]
    pub fn derive_secret(&self, purpose: &[u8]) -> SecretKey {
        self.master_key().derived(purpose)
    }

    /// Current database connection counts and pool statistics.
    #[must_use]
    pub fn pool_stats(&self) -> DatabasePoolStats {
        match self {
            Self::Sqlite(store) => store.pool_stats(),
            Self::Network(store, _) => store.pool_stats(),
        }
    }

    /// Closes the pool after borrowed connections are returned.
    pub async fn close(&self) {
        match self {
            Self::Sqlite(store) => store.close().await,
            Self::Network(store, _) => store.close().await,
        }
    }
}
