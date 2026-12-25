//! Storage backends.
//!
//! The gateway's SQLite database is opened by [`Store`]
//! (`db.rs`), which also hands out the store for each table: accounts and
//! prices ([`Billing`]), members, API keys, request logs and so on. Errors
//! are [`StoreError`] (`error.rs`).
//!
//! Upstream credentials are encrypted at rest with a master key supplied
//! by the operator. The relay serves from a snapshot loaded by
//! [`Store::load`].
//! [`NetworkStore`] provides native PostgreSQL and MySQL migrations and
//! the operations already available on those backends.

mod access_tokens;
mod api_keys;
mod audit;
mod billing;
mod crypto;
mod db;
mod error;
mod gateway;
mod groups;
mod invites;
mod members;
mod migrations;
mod network;
mod orgs;
mod pool;
mod projects;
mod query;
mod refresh;
mod repository;
mod request_logs;
mod runtime;
mod secret;
mod settings;
mod snapshot;
mod subscriptions;
mod suppliers;
mod sync_feed;
mod sync_keys;
mod tags;
mod upstreams;

pub use access_tokens::{
    AccessTokenRecord, AccessTokens, CreatedAccessToken, PAT_PREFIX, is_access_token,
};
pub use api_keys::{
    AccountLimits, ActiveApiKey, ApiKeyHolder, ApiKeyRecord, ApiKeyScope, ApiKeys, CreatedApiKey,
    PREFIX as API_KEY_PREFIX,
};
pub use audit::{
    Actor, AuditActor, AuditEntry, AuditGroup, AuditLog, AuditQuery, AuditRecord, FieldChange,
    Source, diff,
};
pub use billing::{
    AccountKind, AccountState, AccountUpdate, Accounts, ApiKeyState, BalanceEntry, Billing,
    BillingMode, BillingSnapshot, Extras, IssuedRedeemCode, MICRO_USD, MemberState, Period, Price,
    PriceTier, Pricing, Quota, RedeemCode, RelayBilling, Role, ServiceTier, ServiceTierPrice,
    Settlement, UserRecord,
};
pub use billing::{CatalogState, CatalogVersion, OfficialCatalogState};
pub use billing::{
    CheckoutChannel, PaymentOrder, PaymentProvider, PaymentSelection, PaymentState, PaymentUpdate,
    RefundState, TopUpPackage, TopUpPackageInput, WalletRefund, valid_payment_amount,
};
pub use billing::{
    PaymentAlertCounts, PaymentCashRow, PaymentCashTotal, PaymentOpsFilter, PaymentOpsOrder,
};
pub use billing::{SubscriptionInvoice, SubscriptionUpdate, UsagePass, WalletSubscription};
pub use crypto::{CryptoError, SecretKey};
pub use db::Store;
pub use error::StoreError;
pub use fastllm_core::tags::{Tag, Totals};
pub use gateway::GatewayStore;
pub use groups::{
    Assignment as GroupAssignment, ClaudeApproval, DEFAULT_PLACE, GroupInUse, GroupRecord,
    GroupRef, Groups, Member as GroupMember, ModelOrder, OrgAssignment as GroupOrgAssignment,
    Place, RoutingGroups, Visibility as GroupVisibility,
};
pub use invites::{CreatedInvite, InviteRecord, Invites, NewInvite};
pub use members::{
    Identities, IdentityRecord, MemberRecord, MemberRole, Members, Memberships, NewOwner,
    suggest_code, suggest_password,
};
pub use network::{DEFAULT_NETWORK_POOL_LIMIT, DatabaseTls, NetworkStore};
pub use orgs::{OrgAdminRecord, OrgRecord, Orgs};
pub use pool::{
    DATABASE_ACQUIRE_BUCKETS, DatabaseAcquireStats, DatabasePoolConfig, DatabasePoolStats,
};
pub use projects::{ModelLimit, ProjectLimits, ProjectRecord, ProjectUpdate, Projects};
pub use refresh::{
    Device, LoginRecord, RefreshTokens, Rotation, identity_subject, subject_identity,
};
pub use request_logs::{
    ApiKeyUsage, ClaimedLogEvent, ClickHouseLogs, DailyUsage, FailedLogEvent, GroupUsage, Latency,
    LogAccount, LogDeliveryBatch, LogDeliveryObservation, LogDestination, LogEventVersion,
    LogFacet, LogOutboxCapacity, LogOutboxStatus, LogQuery, LogRetry, ModelUsage, Origin, Outcome,
    RequestLogDeliveryWorker, RequestLogHistoryCopy, RequestLogOutbox, RequestLogRecord,
    RequestLogs, SpendBy, SpendRow, SpendScope, UpstreamModelUsage, UpstreamUsage,
    UpstreamUsageReport, UsageBucket, UsageReport, UsageSubject, UsageWindow,
};
pub use secret::{SecretHash, hash as hash_api_key};
pub use settings::{Scope as SettingsScope, SettingChange, SettingsStore};
pub use snapshot::{AuthSnapshot, RoutingSnapshot};
pub use snapshot::{
    AuthSnapshot as NetworkAuthSnapshot, RoutingSnapshot as NetworkRoutingSnapshot,
};
pub use subscriptions::{
    SUBSCRIPTION_INTERVALS, SubscriptionPage, SubscriptionRecord, Subscriptions,
};
pub use suppliers::{Imported, SHARED_SETTINGS, SupplierRecord, SupplierUpdate, Suppliers};
pub use sync_feed::{FeedBrowse, FeedGroup, FeedPage, SyncFeed, TOMBSTONE_DAYS};
pub use sync_keys::{
    CreatedSyncKey, SYNC_PREFIX, SyncKeyRecord, SyncKeyUpdate, SyncKeys, is_sync_key,
};
pub use tags::{Tagged, Tags};
pub use upstreams::{KeyRecord, ModelRoute, NewUpstream, UpstreamRecord, UpstreamRef, Upstreams};
