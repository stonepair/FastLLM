//! The balance ledger: whether a caller may spend, what a request costs,
//! and accumulating charges until they are settled to storage.
//!
//! Everything here reads an in-memory snapshot ([`BillingSnapshot`]) and
//! never storage: a request is checked with a few hash lookups and
//! charged by adding to a counter. [`Ledger::settle`] writes the counters
//! out in one batch.
//!
//! The balance seen by the check is the snapshot's minus everything
//! charged since it was loaded, so a user who runs out is refused within
//! one request, not at the next reload. In-flight requests also hold a
//! reservation (see [`crate::reservation`]) that counts against it.
//!
//! Charges move through two counters: `pending` (not yet written) and
//! `settled` (written, but the snapshot predates them). Settling writes
//! `pending` and moves it to `settled`; it does not reload the snapshot,
//! so its cost does not grow with the number of users and API keys. A
//! reload reads fresh balances, which include everything settled, and
//! clears `settled` in the same step. Settle and reload are serialized so
//! no charge is ever counted twice or missed.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

use arc_swap::ArcSwap;
use fastllm_protocol::relay::{PaidTools, ServiceTier, SpeedTier, Usage};

use chrono::{DateTime, FixedOffset, Utc};

use crate::clock::unix_secs;
use crate::pricing::{Billed, Price, prices_tier};
use crate::quota::{Exceeded, Period, Quota};
use crate::reservation::{InMemory, Payer, Reservation, ReservationLimits, Reservations};

/// How an account pays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BillingMode {
    /// Refused once the balance is spent.
    #[default]
    Prepaid,
    /// The balance is never checked; only quotas bound spending.
    Postpaid,
}

impl BillingMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepaid => "prepaid",
            Self::Postpaid => "postpaid",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "prepaid" => Some(Self::Prepaid),
            "postpaid" => Some(Self::Postpaid),
            _ => None,
        }
    }
}

/// An account as billing sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountState {
    pub enabled: bool,
    pub org: Option<i64>,
    pub billing: BillingMode,
    /// micro-USD; only checked for prepaid accounts.
    pub balance: i64,
    pub quota: Quota,
}

/// A customer member as billing sees them: their quota bounds what the
/// API keys they created spend together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberState {
    /// A disabled member's API keys are refused.
    pub enabled: bool,
    pub quota: Quota,
}

/// An API key as billing sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyState {
    /// The account that pays.
    pub account: i64,
    /// The member who created it, whose quota it counts against; `None`
    /// for API keys the platform made.
    pub member: Option<i64>,
    pub quota: Quota,
    /// The project it belongs to, if any.
    pub project: Option<i64>,
}

/// A project's API keys share a project budget in addition to their
/// account limits. The account pays for the requests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectState {
    /// A disabled project's API keys are refused.
    pub enabled: bool,
    pub quota: Quota,
    /// The team accounts it is given to: an API key of another account
    /// (its team taken off the project since) is refused.
    pub accounts: Vec<i64>,
}

/// What a request's billing needs from storage, loaded into memory and
/// refreshed on reload.
#[derive(Debug, Clone, Default)]
pub struct BillingSnapshot {
    pub prices: HashMap<String, Price>,
    pub catalog_prices: HashMap<String, Price>,
    pub catalog_cny_quotes: HashMap<String, crate::catalog::CnyQuote>,
    pub catalog_release_dates: HashMap<String, String>,
    /// The account in a shared admission snapshot has an active usage pass.
    pub uses_timed_credit: bool,
    /// Pending account charges that draw on the funding available to this request.
    pub account_funding_held: Option<i64>,
    /// Account id -> state.
    pub accounts: HashMap<i64, AccountState>,
    /// Member id -> state, for customer members.
    pub members: HashMap<i64, MemberState>,
    /// API key id -> state, for billed API keys.
    pub api_keys: HashMap<i64, ApiKeyState>,
    /// Project id -> state.
    pub projects: HashMap<i64, ProjectState>,
    /// Group id -> price ratio in parts per million.
    pub group_ratios: HashMap<i64, i64>,
    /// (account, group) -> the ratio the group charges that account,
    /// in place of its own.
    pub account_group_ratios: HashMap<(i64, i64), i64>,
}

/// The price and ratios captured when a request is admitted.
#[derive(Debug)]
pub struct RequestPricing {
    snapshot: std::sync::Arc<BillingSnapshot>,
    price: Option<Price>,
    cny: Option<(Price, std::num::NonZeroU32, String)>,
}

impl RequestPricing {
    /// Original amount in micro-CNY and the exchange rate and date pinned at admission.
    #[must_use]
    pub fn cny_charge(
        &self,
        account: i64,
        groups: &[i64],
        usage: &Usage,
        billed: Billed,
    ) -> Option<(i64, u32, &str)> {
        let (price, fx, date) = self.cny.as_ref()?;
        let amount = crate::pricing::cost_with_fx(
            price,
            usage,
            billed,
            settle_ratio(&self.snapshot, account, groups),
            std::num::NonZeroU32::new(1_000_000),
        )?;
        Some((amount, fx.get(), date))
    }

    #[must_use]
    pub fn settle(
        &self,
        account: i64,
        groups: &[i64],
        usage: &Usage,
        requested: SpeedTier,
        upstream_ratio_ppm: i64,
    ) -> Option<(i64, Billed, i64)> {
        let ratio = settle_ratio(&self.snapshot, account, groups);
        let (price, fx) = self.cny.as_ref().map_or_else(
            || (self.price.as_ref(), None),
            |(price, fx, _)| (Some(price), Some(*fx)),
        );
        response_cost(price?, usage, requested, ratio, upstream_ratio_ppm, fx)
    }
}

impl BillingSnapshot {
    /// The ratio `group` charges `account`: the account's own when set,
    /// else the group's. `None` for an unknown group.
    #[must_use]
    pub fn ratio(&self, account: i64, group: i64) -> Option<i64> {
        self.account_group_ratios
            .get(&(account, group))
            .or_else(|| self.group_ratios.get(&group))
            .copied()
    }
}

/// Charges to write in one settlement: micro-USD per account, member and
/// API key, and when the batch was charged (for the period counts).
#[derive(Debug, Clone)]
pub struct Settlement {
    /// Names the batch. A batch whose write failed is retried unchanged
    /// under the same id, so a store that records applied ids can skip
    /// one that did land (the commit went through but its answer was
    /// lost) instead of charging it twice.
    pub id: String,
    pub by_account: HashMap<i64, i64>,
    pub by_member: HashMap<i64, i64>,
    pub by_api_key: HashMap<i64, i64>,
    pub by_project: HashMap<i64, i64>,
    /// Unix seconds the charges landed in the batch; all of them are
    /// counted in the period containing it.
    pub at: i64,
    /// The time zone that period is cut in: the platform's when the
    /// batch was written.
    pub tz: FixedOffset,
}

/// Where the ledger loads its snapshot from and settles charges to.
pub trait BillingStore: Send + Sync {
    type Error;

    /// Everything a request's billing needs.
    fn snapshot(&self) -> impl Future<Output = Result<BillingSnapshot, Self::Error>> + Send;

    /// Applies accumulated charges in one transaction, to balances,
    /// totals and period counts. On error, nothing is applied. A batch
    /// whose id was applied before is skipped and reported as applied.
    fn settle(&self, batch: &Settlement) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Which level of quota refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Account,
    /// The member who created the API key.
    Member,
    /// The project the API key belongs to.
    Project,
    ApiKey,
}

/// Why a request may not be billed to its caller.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The API key is billed to no account the ledger knows.
    #[error("this API key is not billed to any account")]
    NoAccount,
    #[error("this account is disabled")]
    UserDisabled,
    #[error("the member who owns this API key is disabled")]
    MemberDisabled,
    /// The API key's project is disabled, gone, or no longer given to
    /// its account's team.
    #[error("this API key's project is disabled or no longer open to its team")]
    ProjectClosed,
    #[error("insufficient balance")]
    NoBalance,
    #[error("insufficient timed API credit; lower the request limit or wait for pending requests")]
    TimedCredit,
    /// A total or period quota is spent; says which level and when it
    /// frees up.
    #[error("{}", quota_message(*.0, *.1))]
    Quota(Level, Exceeded),
    #[error("no price is set for model `{0}`; ask the administrator to add one")]
    NoPrice(String),
    #[error(
        "model `{0}` has no price for the `{1}` service tier; ask the administrator to add one"
    )]
    NoTierPrice(String, &'static str),
    #[error("model `{0}` has no price for web search; ask the administrator to add one")]
    NoSearchPrice(String),
    #[error("the `{0}` tool is billed by the upstream but not priced by this gateway")]
    UnpricedTool(&'static str),
    #[error(
        "insufficient balance for this request on top of the requests already in flight; \
         retry when they finish, or lower max_tokens"
    )]
    InFlight,
}

fn quota_message(level: Level, which: Exceeded) -> String {
    let who = match level {
        Level::Account => "this account",
        Level::Member => "the member who owns this API key",
        Level::Project => "this API key's project",
        Level::ApiKey => "this API key",
    };
    match which {
        Exceeded::Total => format!("{who} has reached its spending limit"),
        Exceeded::Period(p, ends) => {
            let what = match p {
                Period::Day => "daily",
                Period::Week => "weekly",
                Period::Month => "monthly",
            };
            let when = chrono::DateTime::from_timestamp(ends, 0).map_or_else(String::new, |d| {
                format!("; it resets at {}", d.to_rfc3339())
            });
            format!("{who} has used up its {what} quota{when}")
        }
    }
}

/// Billing state shared by every request.
pub struct Ledger<S> {
    snapshot: ArcSwap<BillingSnapshot>,
    counters: Mutex<Counters>,
    /// Held across a settlement's write or a reload's read, so the two
    /// never interleave.
    sync: tokio::sync::Mutex<()>,
    /// Distinguishes this process's batch ids from other runs'.
    run: String,
    store: S,
    /// Costs reserved by requests in flight.
    reservations: std::sync::Arc<dyn Reservations>,
    /// The platform settings billing follows, swapped whole when they
    /// change (see [`Ledger::configure`]).
    config: ArcSwap<Config>,
}

/// What the platform decides about billing.
#[derive(Debug, Clone, Copy)]
struct Config {
    /// `None`: requests are not reserved (only a positive balance is
    /// checked, so concurrent requests may overdraw).
    limits: Option<ReservationLimits>,
    /// Time zone of quota periods.
    tz: FixedOffset,
    /// Enables the installed official catalog.
    catalog_enabled: bool,
}

impl<S> std::fmt::Debug for Ledger<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ledger")
            .field("limits", &self.config.load().limits)
            .finish_non_exhaustive()
    }
}

/// What a billed request asks for, as far as the check goes.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub model: &'a str,
    pub speed_tier: SpeedTier,
    pub tools: PaidTools,
    /// Request body size, for the input estimate.
    pub body_bytes: usize,
    /// The request's output cap, if it sets one.
    pub max_output: Option<u64>,
    /// The groups the request is billed under: the API key's groups that
    /// contain an upstream the request may be served by. The reservation
    /// uses the highest ratio among them, since any of them may end up
    /// serving it. Empty (base price) only for a request with no API key,
    /// such as an admin's upstream test.
    pub groups: &'a [i64],
}

/// The groups a request served by an upstream in `groups` is billed
/// under, for an API key bound to `api_key_groups` (`None`: every upstream, no
/// groups). Both lists ascending.
///
/// The price ratio follows the API key, not the upstream: an upstream may be
/// in a free internal group and a dearer customer group at once, and each
/// API key pays its own group's price. Only the API key's groups that hold
/// the upstream count; routing never sends a group-scoped API key to a
/// upstream outside them.
#[must_use]
pub fn billing_groups(api_key_groups: Option<&[i64]>, groups: &[i64]) -> Vec<i64> {
    match api_key_groups {
        None => Vec::new(),
        Some(t) => t
            .iter()
            .copied()
            .filter(|g| groups.binary_search(g).is_ok())
            .collect(),
    }
}

/// The lowest ratio among `groups` for `account`; 1x when none.
fn settle_ratio(snap: &BillingSnapshot, account: i64, groups: &[i64]) -> i64 {
    groups
        .iter()
        .filter_map(|&g| snap.ratio(account, g))
        .min()
        .unwrap_or(1_000_000)
}

fn cny_price(
    snapshot: &BillingSnapshot,
    model: &str,
    at: DateTime<Utc>,
) -> Option<(Price, std::num::NonZeroU32, String)> {
    let quote = snapshot.catalog_cny_quotes.get(model)?;
    let fx = std::num::NonZeroU32::new(quote.cny_per_usd_micros)?;
    Some((
        quote.rates.effective_at(at).into_owned(),
        fx,
        quote.rate_date.clone(),
    ))
}

fn response_cost(
    price: &Price,
    usage: &Usage,
    requested: SpeedTier,
    ratio: i64,
    upstream_ratio_ppm: i64,
    fx: Option<std::num::NonZeroU32>,
) -> Option<(i64, Billed, i64)> {
    let mut billed = Billed::resolve(requested, usage.speed_tier);
    if !prices_tier(price, billed) {
        let dearest = price
            .service_tiers
            .iter()
            .map(|s| s.tier)
            .max()
            .map_or(ServiceTier::Standard, |t| t.max(ServiceTier::Standard));
        tracing::warn!(
            model = %price.model,
            served = billed.as_str(),
            billed = dearest.as_str(),
            "upstream served a tier with no price; billed at the dearest priced tier"
        );
        billed = Billed::Tier(dearest);
    }
    Some((
        crate::pricing::cost_with_fx(price, usage, billed, ratio, fx)?,
        billed,
        crate::pricing::cost_with_fx(price, usage, billed, upstream_ratio_ppm, fx)?,
    ))
}

/// Account, member, API key and project id -> micro-USD.
#[derive(Debug, Default, Clone)]
struct Amounts {
    by_user: HashMap<i64, i64>,
    by_member: HashMap<i64, i64>,
    by_api_key: HashMap<i64, i64>,
    by_project: HashMap<i64, i64>,
    /// When the earliest of these was charged (Unix seconds); 0 if none.
    since: i64,
}

impl Amounts {
    fn user(&self, id: i64) -> i64 {
        self.by_user.get(&id).copied().unwrap_or(0)
    }

    fn member(&self, id: i64) -> i64 {
        self.by_member.get(&id).copied().unwrap_or(0)
    }

    fn api_key(&self, id: i64) -> i64 {
        self.by_api_key.get(&id).copied().unwrap_or(0)
    }

    fn project(&self, id: i64) -> i64 {
        self.by_project.get(&id).copied().unwrap_or(0)
    }

    fn is_empty(&self) -> bool {
        self.by_user.is_empty()
            && self.by_member.is_empty()
            && self.by_api_key.is_empty()
            && self.by_project.is_empty()
    }

    fn maps(&mut self) -> [&mut HashMap<i64, i64>; 4] {
        [
            &mut self.by_user,
            &mut self.by_member,
            &mut self.by_api_key,
            &mut self.by_project,
        ]
    }

    fn add(&mut self, other: &Self) {
        if self.since == 0 || (other.since != 0 && other.since < self.since) {
            self.since = other.since;
        }
        let theirs = [
            &other.by_user,
            &other.by_member,
            &other.by_api_key,
            &other.by_project,
        ];
        for (mine, theirs) in self.maps().into_iter().zip(theirs) {
            for (k, v) in theirs {
                *mine.entry(*k).or_default() += v;
            }
        }
    }

    /// Removes `other`, dropping entries that reach zero.
    fn subtract(&mut self, other: &Self) {
        let theirs = [
            &other.by_user,
            &other.by_member,
            &other.by_api_key,
            &other.by_project,
        ];
        for (mine, theirs) in self.maps().into_iter().zip(theirs) {
            for (k, v) in theirs {
                if let Some(x) = mine.get_mut(k) {
                    *x -= v;
                    if *x == 0 {
                        mine.remove(k);
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct Counters {
    /// Charged, not yet written.
    pending: Amounts,
    /// Written since the snapshot was loaded.
    settled: Amounts,
    /// A batch whose write failed, with its id: part of `pending`, and
    /// retried as it was before anything charged since.
    unconfirmed: Option<(String, Amounts)>,
    /// Batches named so far, for the next id.
    batches: u64,
}

impl Counters {
    /// Everything charged that the snapshot does not include.
    fn user(&self, id: i64) -> i64 {
        self.pending.user(id) + self.settled.user(id)
    }

    fn member(&self, id: i64) -> i64 {
        self.pending.member(id) + self.settled.member(id)
    }

    fn api_key(&self, id: i64) -> i64 {
        self.pending.api_key(id) + self.settled.api_key(id)
    }

    fn project(&self, id: i64) -> i64 {
        self.pending.project(id) + self.settled.project(id)
    }
}

impl<S: BillingStore> Ledger<S> {
    /// A ledger reserving with `limits` in memory, or not reserving at all
    /// with `None`.
    #[must_use]
    pub fn new(store: S, limits: Option<ReservationLimits>) -> Self {
        Self {
            snapshot: ArcSwap::from_pointee(BillingSnapshot::default()),
            counters: Mutex::new(Counters::default()),
            sync: tokio::sync::Mutex::new(()),
            run: run_id(),
            store,
            reservations: std::sync::Arc::new(InMemory::default()),
            config: ArcSwap::from_pointee(Config {
                limits,
                tz: utc(),
                catalog_enabled: false,
            }),
        }
    }

    /// Applies the platform's billing settings: reservation limits, the
    /// time zone of quota periods, and whether unpriced models are billed
    /// at the installed catalog. Takes effect
    /// for the next request.
    pub fn configure(&self, s: &crate::settings::PlatformSettings) {
        self.config.store(std::sync::Arc::new(Config {
            limits: s.reservation,
            tz: s.time_zone,
            catalog_enabled: s.builtin_prices,
        }));
    }

    /// Prices models the administrator has not with the installed catalog.
    #[must_use]
    pub fn with_builtin_prices(self, on: bool) -> Self {
        let mut c = **self.config.load();
        c.catalog_enabled = on;
        self.config.store(std::sync::Arc::new(c));
        self
    }

    /// The price of `model`: the administrator's, else the catalog's.
    fn price_of<'a>(&self, snap: &'a BillingSnapshot, model: &str) -> Option<&'a Price> {
        Self::price_at(snap, model, self.catalog_enabled())
    }

    fn price_at<'a>(
        snap: &'a BillingSnapshot,
        model: &str,
        catalog_enabled: bool,
    ) -> Option<&'a Price> {
        snap.prices.get(model).or_else(|| {
            if !catalog_enabled {
                return None;
            }
            snap.catalog_prices.get(model)
        })
    }

    #[must_use]
    pub fn model_release_date(&self, model: &str) -> Option<String> {
        crate::catalog::release_date_of(&self.snapshot.load().catalog_release_dates, model)
            .map(str::to_owned)
    }

    #[must_use]
    pub fn catalog_enabled(&self) -> bool {
        self.config.load().catalog_enabled
    }

    #[must_use]
    pub fn request_pricing(&self, model: &str) -> RequestPricing {
        self.snapshot_pricing(
            self.snapshot.load_full(),
            model,
            self.catalog_enabled(),
            Utc::now(),
        )
    }

    #[must_use]
    pub fn snapshot_pricing(
        &self,
        snapshot: std::sync::Arc<BillingSnapshot>,
        model: &str,
        catalog_enabled: bool,
        admitted_at: DateTime<Utc>,
    ) -> RequestPricing {
        let price = Self::price_at(&snapshot, model, catalog_enabled)
            .map(|price| price.effective_at(admitted_at).into_owned());
        let cny = if catalog_enabled && !snapshot.prices.contains_key(model) {
            cny_price(&snapshot, model, admitted_at)
        } else {
            None
        };
        RequestPricing {
            snapshot,
            price,
            cny,
        }
    }

    /// Quota periods follow `tz` (UTC by default).
    #[must_use]
    pub fn with_time_zone(self, tz: FixedOffset) -> Self {
        let mut c = **self.config.load();
        c.tz = tz;
        self.config.store(std::sync::Arc::new(c));
        self
    }

    /// The time zone of quota periods.
    #[must_use]
    pub fn time_zone(&self) -> FixedOffset {
        self.config.load().tz
    }

    /// Reloads users, prices and ratios from the database. The fresh
    /// balances include every settled charge, so `settled` is cleared in
    /// the same step; pending charges are kept (they are not written yet).
    ///
    /// # Errors
    /// Fails when the store does; then nothing changes.
    pub async fn reload(&self) -> Result<(), S::Error> {
        let _serial = self.sync.lock().await;
        let snap = self.store.snapshot().await?;
        let mut c = self.lock();
        self.snapshot.store(std::sync::Arc::new(snap));
        c.settled = Amounts::default();
        Ok(())
    }

    /// The ratio a request billed to `account` under `groups` (see
    /// [`billing_groups`]) settles at: the lowest of those groups' ratios
    /// for the account, 1x when none. Parts per million.
    #[must_use]
    pub fn ratio(&self, account: i64, groups: &[i64]) -> i64 {
        settle_ratio(&self.snapshot.load(), account, groups)
    }

    /// `model`'s price as billing reads it: the stored one, else the
    /// installed official catalog when enabled.
    #[must_use]
    pub fn model_price(&self, model: &str) -> Option<Price> {
        let snap = self.snapshot.load();
        self.price_of(&snap, model)
            .map(|price| price.effective_at(Utc::now()).into_owned())
    }

    /// The configured display rates and whether their amounts are denominated in CNY.
    #[must_use]
    pub fn display_model_price(&self, model: &str) -> Option<(Price, bool)> {
        let snapshot = self.snapshot.load();
        let enabled = self.catalog_enabled();
        if enabled
            && !snapshot.prices.contains_key(model)
            && let Some(quote) = snapshot.catalog_cny_quotes.get(model)
        {
            return Some((quote.rates.clone(), true));
        }
        Self::price_at(&snapshot, model, enabled)
            .cloned()
            .map(|price| (price, false))
    }

    /// Who pays for requests made with `api_key`, if anyone: API keys without
    /// an owner are not billed.
    #[must_use]
    pub fn payer(&self, api_key: Option<i64>) -> Option<Payer> {
        let api_key = api_key?;
        let snap = self.snapshot.load();
        snap.api_keys.get(&api_key).map(|t| Payer {
            user: t.account,
            org: snap.accounts.get(&t.account).and_then(|a| a.org),
            member: t.member,
            api_key: Some(api_key),
            project: t.project,
        })
    }

    /// Checks that `payer` may spend on what `ask` asks for, before the
    /// request is sent, and reserves its largest possible cost (see
    /// [`crate::reservation`]). The reservation is held until the returned
    /// handle is dropped, which the request does once it is charged.
    ///
    /// The tier is the one the request asks for; one left to the upstream
    /// is checked at standard (see [`Ledger::price`] for an upstream that
    /// then picks an unpriced one). Hosted tools that cost more than their
    /// API keys are checked too: web search needs the model's search price,
    /// and tools the gateway does not price at all are refused, so a
    /// billed request never runs up upstream fees it does not charge for.
    ///
    /// # Errors
    /// The reason the request may not be billed.
    pub fn check(&self, payer: Payer, ask: Ask<'_>) -> Result<Option<Reservation>, Refusal> {
        self.admit(payer, ask).map(|(_, hold)| hold)
    }

    /// Admits a local request and pins its pricing even when no hold is needed.
    ///
    /// # Errors
    /// The reason the request may not be billed.
    pub fn admit(
        &self,
        payer: Payer,
        ask: Ask<'_>,
    ) -> Result<(RequestPricing, Option<Reservation>), Refusal> {
        // The snapshot and pending charges must be read under the same lock.
        let counters = self.lock();
        let pricing = self.request_pricing(ask.model);
        let estimate =
            self.estimate_reservation(&pricing.snapshot, pricing.price.as_ref(), payer, ask)?;
        let (funding, budgets) = self.available(&pricing.snapshot, payer, Some(&counters))?;
        let available = budgets.into_iter().chain([funding]).flatten().min();
        let Some(amount) = estimate else {
            return Ok((pricing, None));
        };
        // A postpaid account with no quota has no bound: nothing to
        // reserve against.
        let Some(available) = available else {
            return Ok((pricing, None));
        };
        let Some(id) = self.reservations.reserve(payer.user, amount, available) else {
            return Err(Refusal::InFlight);
        };
        Ok((
            pricing,
            Some(Reservation::new(
                self.reservations.clone(),
                payer,
                id,
                amount,
            )),
        ))
    }

    /// Checks an authoritative snapshot and its shared reservations in the
    /// same transaction. Limits and holds are ordered by account, member,
    /// project, and API key.
    ///
    /// # Errors
    /// The reason the request may not be billed.
    pub fn check_shared(
        &self,
        snapshot: &BillingSnapshot,
        payer: Payer,
        ask: Ask<'_>,
        held: [(i64, bool); 4],
    ) -> Result<Option<i64>, Refusal> {
        self.check_shared_with_catalog(
            snapshot,
            payer,
            ask,
            held,
            self.catalog_enabled(),
            Utc::now(),
        )
    }

    /// Like `check_shared`, using the catalog setting captured for settlement.
    ///
    /// # Errors
    /// The reason the request may not be billed.
    pub fn check_shared_with_catalog(
        &self,
        snapshot: &BillingSnapshot,
        payer: Payer,
        ask: Ask<'_>,
        held: [(i64, bool); 4],
        catalog_enabled: bool,
        admitted_at: DateTime<Utc>,
    ) -> Result<Option<i64>, Refusal> {
        let price = Self::price_at(snapshot, ask.model, catalog_enabled)
            .map(|price| price.effective_at(admitted_at));
        let estimate = self.estimate_reservation(snapshot, price.as_deref(), payer, ask)?;
        let (funding, budgets) = self.available(snapshot, payer, None)?;
        let Some(amount) = estimate else {
            return Ok(None);
        };
        let (held_amount, occupied) = held[0];
        let funding_held = snapshot.account_funding_held.unwrap_or(held_amount);
        let funding_blocked =
            occupied && funding.is_some_and(|left| left.saturating_sub(funding_held) < amount);
        if funding_blocked
            || budgets
                .into_iter()
                .zip(held)
                .any(|(left, (reserved, occupied))| {
                    occupied && left.is_some_and(|left| left.saturating_sub(reserved) < amount)
                })
        {
            return Err(Refusal::InFlight);
        }
        Ok((snapshot.uses_timed_credit
            || funding.is_some()
            || budgets.into_iter().any(|left| left.is_some()))
        .then_some(amount))
    }

    fn estimate_reservation(
        &self,
        snap: &BillingSnapshot,
        price: Option<&Price>,
        payer: Payer,
        ask: Ask<'_>,
    ) -> Result<Option<i64>, Refusal> {
        let model = ask.model;
        let Some(price) = price else {
            return Err(Refusal::NoPrice(model.to_owned()));
        };
        let billed = Billed::resolve(ask.speed_tier, SpeedTier::default());
        if !prices_tier(price, billed) {
            return Err(Refusal::NoTierPrice(model.to_owned(), billed.as_str()));
        }
        if let Some(tool) = ask.tools.unpriced {
            return Err(Refusal::UnpricedTool(tool));
        }
        if ask.tools.web_search && price.web_search.is_none() {
            return Err(Refusal::NoSearchPrice(model.to_owned()));
        }
        let ratio = ask
            .groups
            .iter()
            .filter_map(|&g| snap.ratio(payer.user, g))
            .max()
            .unwrap_or(1_000_000);
        let limits = self
            .config
            .load()
            .limits
            .or_else(|| snap.uses_timed_credit.then(ReservationLimits::default));
        Ok(limits.as_ref().and_then(|l| {
            crate::reservation::estimate(
                price,
                billed,
                ratio,
                l,
                ask.body_bytes,
                ask.max_output,
                ask.tools.web_search,
            )
        }))
    }

    fn available(
        &self,
        snap: &BillingSnapshot,
        payer: Payer,
        c: Option<&Counters>,
    ) -> Result<(Option<i64>, [Option<i64>; 4]), Refusal> {
        let now = unix_secs();
        let Some(account) = snap.accounts.get(&payer.user) else {
            return Err(Refusal::UserDisabled);
        };
        if !account.enabled {
            return Err(Refusal::UserDisabled);
        }
        let charged = c.map_or(0, |c| c.user(payer.user));
        // What the account may still spend: its balance when prepaid,
        // then its own quotas, then its member's and the
        // API key's. The tightest bounds the reservation; any spent one
        // refuses outright.
        let balance = match account.billing {
            BillingMode::Prepaid => {
                let left = account.balance.saturating_sub(charged);
                if left <= 0 {
                    return Err(Refusal::NoBalance);
                }
                Some(left)
            }
            BillingMode::Postpaid => None,
        };
        let mut available = [None::<i64>; 4];
        let mut bound =
            |quota: &Quota, extra: i64, level: Level, index: usize| -> Result<(), Refusal> {
                if let Some((left, which)) = quota.left(extra, now, self.time_zone()) {
                    if left <= 0 {
                        return Err(Refusal::Quota(level, which));
                    }
                    available[index] = Some(available[index].map_or(left, |a| a.min(left)));
                }
                Ok(())
            };
        bound(&account.quota, charged, Level::Account, 0)?;
        if let Some(id) = payer.member {
            // A member deleted since the snapshot has no quota of their
            // own; the account's still applies.
            if let Some(m) = snap.members.get(&id) {
                if !m.enabled {
                    return Err(Refusal::MemberDisabled);
                }
                bound(&m.quota, c.map_or(0, |c| c.member(id)), Level::Member, 1)?;
            }
        }
        if let Some(id) = payer.project {
            // A project deleted, disabled, or no longer given to the
            // account's team refuses its API keys outright.
            let Some(p) = snap
                .projects
                .get(&id)
                .filter(|p| p.enabled && p.accounts.contains(&payer.user))
            else {
                return Err(Refusal::ProjectClosed);
            };
            bound(&p.quota, c.map_or(0, |c| c.project(id)), Level::Project, 2)?;
        }
        if let Some((id, api_key)) = payer
            .api_key
            .and_then(|id| snap.api_keys.get(&id).map(|t| (id, t)))
        {
            bound(
                &api_key.quota,
                c.map_or(0, |c| c.api_key(id)),
                Level::ApiKey,
                3,
            )?;
        }
        Ok((balance, available))
    }

    /// The cost of `usage` for `model` billed to `account` under `groups`
    /// (see [`billing_groups`]), using the lowest of those groups' price
    /// ratios for the account (1x when none): an API key in several groups that all hold the
    /// serving upstream pays the cheapest of them. Returns the cost and
    /// the tier billed. `None` when the model has no price (it was checked
    /// before sending, so only a price deleted mid-request gets here).
    ///
    /// The tier was checked before sending too, except when the upstream
    /// picked one the client did not ask for (`auto`, or no tier). With no
    /// price for it, the request is billed at the dearest tier the model
    /// has prices for, so it is never billed below what the upstream may
    /// charge.
    #[must_use]
    pub fn price(
        &self,
        model: &str,
        account: i64,
        groups: &[i64],
        usage: &Usage,
        requested: SpeedTier,
    ) -> Option<(i64, Billed)> {
        let (charge, billed, _) =
            self.price_with_upstream_cost(model, account, groups, usage, requested, 0)?;
        Some((charge, billed))
    }

    /// Returns the customer charge, billed tier and estimated upstream cost
    /// calculated using the same model price and usage.
    #[must_use]
    pub fn price_with_upstream_cost(
        &self,
        model: &str,
        account: i64,
        groups: &[i64],
        usage: &Usage,
        requested: SpeedTier,
        upstream_ratio_ppm: i64,
    ) -> Option<(i64, Billed, i64)> {
        let snap = self.snapshot.load();
        self.price_with_snapshot(
            (&snap, model),
            account,
            groups,
            usage,
            requested,
            upstream_ratio_ppm,
        )
    }

    /// Prices a response using the snapshot captured during shared admission.
    #[must_use]
    pub fn price_with_snapshot(
        &self,
        (snapshot, model): (&BillingSnapshot, &str),
        account: i64,
        groups: &[i64],
        usage: &Usage,
        requested: SpeedTier,
        upstream_ratio_ppm: i64,
    ) -> Option<(i64, Billed, i64)> {
        let at = Utc::now();
        let price = self.price_of(snapshot, model)?.effective_at(at);
        let ratio = settle_ratio(snapshot, account, groups);
        let cny = if self.catalog_enabled() && !snapshot.prices.contains_key(model) {
            cny_price(snapshot, model, at)
        } else {
            None
        };
        let (price, fx) = cny
            .as_ref()
            .map_or((price.as_ref(), None), |(price, fx, _)| (price, Some(*fx)));
        response_cost(price, usage, requested, ratio, upstream_ratio_ppm, fx)
    }

    /// Adds `amount` to what `payer` owes, and releases the request's
    /// reservation in the same step, so the check never sees the cost
    /// twice (reserved and charged) or not at all.
    pub fn charge(&self, payer: Payer, amount: i64, reservation: Option<Reservation>) {
        let mut c = self.lock();
        if amount > 0 {
            if c.pending.since == 0 {
                c.pending.since = unix_secs();
            }
            *c.pending.by_user.entry(payer.user).or_default() += amount;
            if let Some(m) = payer.member {
                *c.pending.by_member.entry(m).or_default() += amount;
            }
            if let Some(k) = payer.api_key {
                *c.pending.by_api_key.entry(k).or_default() += amount;
            }
            if let Some(p) = payer.project {
                *c.pending.by_project.entry(p).or_default() += amount;
            }
        }
        drop(reservation);
        drop(c);
    }

    /// Writes pending charges to the database. Charges made while the
    /// write runs stay pending for the next settlement. Costs one write per
    /// user and API key charged, whatever the number of users overall: the
    /// snapshot is not reloaded.
    ///
    /// A batch whose write fails is kept, and the next settlement sends it
    /// again unchanged, under the same id, before any later charges: if
    /// the failed write had in fact landed, the store recognises the id
    /// and the charges are not applied twice.
    ///
    /// # Errors
    /// Fails when the store does; the charges stay pending for next time.
    pub async fn settle(&self) -> Result<(), S::Error> {
        let _serial = self.sync.lock().await;
        let unconfirmed = self.lock().unconfirmed.clone();
        if let Some((id, batch)) = unconfirmed {
            self.write(id, batch).await?;
        }
        // Copy, not take: until the write succeeds the amounts must keep
        // counting against balances.
        let batch = self.lock().pending.clone();
        if batch.is_empty() {
            return Ok(());
        }
        let id = {
            let mut c = self.lock();
            c.batches += 1;
            format!("{}-{}", self.run, c.batches)
        };
        self.write(id, batch).await
    }

    /// Writes one batch; on failure keeps it, with its id, for a retry.
    async fn write(&self, id: String, batch: Amounts) -> Result<(), S::Error> {
        let written = self
            .store
            .settle(&Settlement {
                id: id.clone(),
                by_account: batch.by_user.clone(),
                by_member: batch.by_member.clone(),
                by_api_key: batch.by_api_key.clone(),
                by_project: batch.by_project.clone(),
                at: if batch.since == 0 {
                    unix_secs()
                } else {
                    batch.since
                },
                tz: self.time_zone(),
            })
            .await;
        let mut c = self.lock();
        if let Err(e) = written {
            c.unconfirmed = Some((id, batch));
            return Err(e);
        }
        c.unconfirmed = None;
        c.pending.subtract(&batch);
        if c.pending.is_empty() {
            c.pending.since = 0;
        }
        c.settled.add(&batch);
        Ok(())
    }

    /// What an account has spent and may spend, for the console: the
    /// snapshot plus everything charged since it was loaded.
    #[must_use]
    pub fn account_spent(&self, account: i64) -> i64 {
        self.lock().user(account)
    }

    /// What a project's API keys have spent that is not written yet, for
    /// the console, which reads the rest from the database.
    #[must_use]
    pub fn project_unsettled(&self, project: i64) -> i64 {
        self.lock().pending.project(project)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Counters> {
        self.counters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
/// An id for this ledger's run: the start time and process id, so batch
/// ids from a restarted gateway never repeat an earlier run's.
fn run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:x}-{:x}", std::process::id())
}

/// UTC as a fixed offset.
#[must_use]
pub fn utc() -> FixedOffset {
    #[allow(clippy::unwrap_used)] // Zero is always a valid offset.
    FixedOffset::east_opt(0).unwrap()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use crate::pricing::{Extras, Price, PriceTier, ServiceTierPrice};

    use super::*;

    #[test]
    fn billing_groups_follow_the_api_key() {
        // An upstream in groups 1 (free) and 2 (dear).
        let upstream = [1, 2];
        assert!(
            billing_groups(None, &upstream).is_empty(),
            "all-upstream API key: base price"
        );
        assert_eq!(billing_groups(Some(&[1]), &upstream), [1]);
        assert_eq!(billing_groups(Some(&[2, 3]), &upstream), [2]);
        assert_eq!(billing_groups(Some(&[1, 2]), &upstream), [1, 2]);
        assert!(billing_groups(Some(&[3]), &upstream).is_empty());
    }

    #[tokio::test]
    async fn cny_charge_uses_the_exchange_rate_pinned_at_admission() {
        let (ledger, payer, store) = ledger_with(100_000_000).await;
        let ledger = ledger.with_builtin_prices(true);
        store.with(|snapshot| {
            snapshot.prices.remove("m");
            let mut native = price();
            native.input = 7_000_000;
            let mut usd = price();
            usd.input = 1_000_000;
            snapshot.catalog_prices.insert("m".into(), usd);
            snapshot.catalog_cny_quotes.insert(
                "m".into(),
                crate::catalog::CnyQuote {
                    cny_per_usd_micros: 7_000_000,
                    rate_date: "2026-12-23".into(),
                    rate_source: "https://example.com/fx".into(),
                    price_source: "https://example.com/rates".into(),
                    rates: native,
                },
            );
        });
        ledger.reload().await.unwrap();
        let before = ledger.request_pricing("m");
        store.with(|s| {
            s.catalog_cny_quotes
                .get_mut("m")
                .unwrap()
                .cny_per_usd_micros = 8_000_000
        });
        ledger.reload().await.unwrap();
        let after = ledger.request_pricing("m");
        let usage = Usage {
            input: 1_000_000,
            ..Usage::default()
        };
        let settle = |pricing: &RequestPricing| {
            pricing
                .settle(payer.user, &[], &usage, SpeedTier::default(), 1_000_000)
                .unwrap()
        };
        let (charged, tier, _) = settle(&before);
        assert_eq!(charged, 1_000_000);
        assert_eq!(
            before.cny_charge(payer.user, &[], &usage, tier),
            Some((7_000_000, 7_000_000, "2026-12-23"))
        );
        assert_eq!(settle(&after).0, 875_000);
    }

    #[tokio::test]
    async fn a_request_keeps_the_rate_selected_at_admission() {
        let (ledger, payer, store) = ledger_with(100_000_000).await;
        let mut scheduled = price();
        scheduled.off_peak = Some(Box::new(crate::pricing::OffPeakPrice {
            input: 1_500_000,
            output: 7_500_000,
            cache_read: 150_000,
            peak_hours: [[9, 12], [14, 18]],
            holidays: vec![],
        }));
        store.with(|snapshot| {
            snapshot.prices.remove("m");
            snapshot.catalog_prices = HashMap::from([("m".into(), scheduled)]);
        });
        ledger.reload().await.unwrap();
        let snapshot = ledger.snapshot.load_full();
        let utc = |s| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        let peak = utc("2026-12-21T03:59:59Z");
        let off_peak = utc("2026-12-21T04:00:00Z");
        let ask = Ask {
            model: "m",
            speed_tier: SpeedTier::default(),
            tools: Default::default(),
            body_bytes: 100,
            max_output: Some(100),
            groups: &[],
        };
        let held = [(0, false); 4];
        let hold = |at| {
            ledger
                .check_shared_with_catalog(&snapshot, payer, ask, held, true, at)
                .unwrap()
                .unwrap()
        };
        assert!(hold(off_peak) < hold(peak));
        let quote = |at| ledger.snapshot_pricing(snapshot.clone(), "m", true, at);
        let before = quote(peak);
        let after = quote(off_peak);
        let usage = Usage {
            input: 1_000_000,
            cache_read: 1_000_000,
            output: 1_000_000,
            ..Usage::default()
        };
        let settle = |price: &RequestPricing| {
            price
                .settle(payer.user, &[], &usage, SpeedTier::default(), 1_000_000)
                .unwrap()
                .0
        };
        assert_eq!(settle(&before), 18_300_000);
        assert_eq!(settle(&after), 9_150_000);
    }

    /// Storage in memory: balances, API keys and prices, settled like the
    /// database does, and a switch to make settling fail.
    #[derive(Debug, Default)]
    struct Mem {
        state: Mutex<BillingSnapshot>,
        broken: std::sync::atomic::AtomicBool,
        /// Apply the next write, then report it failed (its answer lost).
        lose_answer: std::sync::atomic::AtomicBool,
        applied: Mutex<std::collections::HashSet<String>>,
    }

    impl Mem {
        fn with<T>(&self, f: impl FnOnce(&mut BillingSnapshot) -> T) -> T {
            f(&mut self.state.lock().unwrap())
        }

        fn balance(&self, user: i64) -> i64 {
            self.with(|s| s.accounts[&user].balance)
        }

        fn set_price(&self, p: Price) {
            self.with(|s| s.prices.insert(p.model.clone(), p));
        }

        fn set_api_key_limit(&self, api_key: i64, limit: Option<i64>) {
            self.with(|s| s.api_keys.get_mut(&api_key).unwrap().quota.total = limit);
        }

        fn break_settling(&self) {
            self.broken
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    impl BillingStore for Arc<Mem> {
        type Error = &'static str;

        async fn snapshot(&self) -> Result<BillingSnapshot, Self::Error> {
            Ok(self.with(|s| s.clone()))
        }

        async fn settle(&self, batch: &Settlement) -> Result<(), Self::Error> {
            if self.broken.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("broken");
            }
            if !self.applied.lock().unwrap().insert(batch.id.clone()) {
                return Ok(());
            }
            let tz = FixedOffset::east_opt(0).unwrap();
            let add = |q: &mut Quota, amount: i64| {
                q.spent += amount;
                (q.period_spent, q.period_start) = crate::quota::add_to_period(
                    q.period.map(|(p, _)| p),
                    q.period_spent,
                    q.period_start,
                    amount,
                    batch.at,
                    tz,
                );
            };
            self.with(|s| {
                for (id, amount) in &batch.by_account {
                    if let Some(a) = s.accounts.get_mut(id) {
                        a.balance -= amount;
                        add(&mut a.quota, *amount);
                    }
                }
                for (id, amount) in &batch.by_member {
                    if let Some(m) = s.members.get_mut(id) {
                        add(&mut m.quota, *amount);
                    }
                }
                for (id, amount) in &batch.by_api_key {
                    if let Some(t) = s.api_keys.get_mut(id) {
                        add(&mut t.quota, *amount);
                    }
                }
                for (id, amount) in &batch.by_project {
                    if let Some(p) = s.projects.get_mut(id) {
                        add(&mut p.quota, *amount);
                    }
                }
            });
            if self
                .lose_answer
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                return Err("answer lost");
            }
            Ok(())
        }
    }

    fn tier(above_tokens: i64, input: i64, output: i64, cache_read: Option<i64>) -> PriceTier {
        PriceTier {
            above_tokens,
            input,
            output,
            cache_read,
            cache_write: None,
            cache_write_long: None,
            extras: Extras::default(),
        }
    }

    fn price() -> Price {
        Price {
            model: "m".into(),
            input: 3_000_000,   // $3 / M
            output: 15_000_000, // $15 / M
            cache_read: Some(300_000),
            cache_write: None,
            cache_write_long: None,
            per_request: 0,
            tiers: Vec::new(),
            service_tiers: Vec::new(),
            fast_ratio: None,
            extras: Extras::default(),
            web_search: None,
            web_search_per_request: false,
            off_peak: None,
        }
    }

    /// GPT-5.4 as imported from litellm: priority and flex with their own
    /// prices and long-context tiers.
    fn gpt_54() -> Price {
        let std_long = tier(272_000, 5_000_000, 22_500_000, Some(500_000));
        let prio_long = tier(272_000, 5_000_000, 30_000_000, Some(500_000));
        Price {
            model: "gpt-5.4".into(),
            input: 2_500_000,
            output: 15_000_000,
            cache_read: Some(250_000),
            cache_write: None,
            cache_write_long: None,
            per_request: 0,
            tiers: vec![std_long.clone()],
            service_tiers: vec![
                ServiceTierPrice {
                    tier: ServiceTier::Flex,
                    input: 1_250_000,
                    output: 7_500_000,
                    cache_read: Some(130_000),
                    cache_write: None,
                    cache_write_long: None,
                    extras: Extras::default(),
                    tiers: vec![tier(272_000, 2_500_000, 11_250_000, Some(250_000))],
                },
                ServiceTierPrice {
                    tier: ServiceTier::Priority,
                    input: 5_000_000,
                    output: 30_000_000,
                    cache_read: Some(500_000),
                    cache_write: None,
                    cache_write_long: None,
                    extras: Extras::default(),
                    tiers: vec![prio_long],
                },
            ],
            fast_ratio: None,
            extras: Extras::default(),
            web_search: None,
            web_search_per_request: false,
            off_peak: None,
        }
    }

    fn tier_of(t: ServiceTier) -> SpeedTier {
        SpeedTier {
            service_tier: Some(t),
            fast: None,
        }
    }

    async fn ledger_with(balance: i64) -> (Ledger<Arc<Mem>>, Payer, Arc<Mem>) {
        let mem = Arc::new(Mem::default());
        let (user, api_key) = (1, 10);
        mem.with(|s| {
            s.accounts.insert(
                user,
                AccountState {
                    enabled: true,
                    balance,
                    ..AccountState::default()
                },
            );
            s.api_keys.insert(
                api_key,
                ApiKeyState {
                    account: user,
                    member: None,
                    project: None,
                    quota: Quota {
                        total: Some(balance),
                        ..Quota::default()
                    },
                },
            );
        });
        mem.set_price(price());
        let l = Ledger::new(mem.clone(), Some(ReservationLimits::default()));
        l.reload().await.unwrap();
        let payer = Payer {
            user,
            org: None,
            member: None,
            api_key: Some(api_key),
            project: None,
        };
        (l, payer, mem)
    }

    /// `check` with no body, output cap or groups, without the handle.
    fn chk(
        l: &Ledger<Arc<Mem>>,
        p: Payer,
        model: &str,
        speed_tier: SpeedTier,
        tools: PaidTools,
    ) -> Result<(), Refusal> {
        l.check(
            p,
            Ask {
                model,
                speed_tier,
                tools,
                body_bytes: 0,
                max_output: Some(1),
                groups: &[],
            },
        )
        .map(|_| ())
    }

    fn ask(model: &str, body_bytes: usize, max_output: u64) -> Ask<'_> {
        Ask {
            model,
            speed_tier: SpeedTier::default(),
            tools: PaidTools::default(),
            body_bytes,
            max_output: Some(max_output),
            groups: &[],
        }
    }

    #[tokio::test]
    async fn postpaid_accounts_ignore_the_balance_and_stop_at_their_quota() {
        let (l, p, mem) = ledger_with(0).await;
        mem.with(|s| {
            let a = s.accounts.get_mut(&p.user).unwrap();
            a.billing = BillingMode::Postpaid;
            a.quota.period = Some((Period::Month, 3_000_000));
            s.api_keys.get_mut(&p.api_key.unwrap()).unwrap().quota = Quota::default();
        });
        l.reload().await.unwrap();
        // No balance, but postpaid: admitted.
        assert_eq!(
            chk(&l, p, "m", SpeedTier::default(), PaidTools::default()),
            Ok(())
        );
        // Spend the month's quota.
        l.charge(p, 3_000_000, None);
        assert!(matches!(
            chk(&l, p, "m", SpeedTier::default(), PaidTools::default()),
            Err(Refusal::Quota(
                Level::Account,
                Exceeded::Period(Period::Month, _)
            ))
        ));
        // Settled, the period count carries the spend.
        l.settle().await.unwrap();
        l.reload().await.unwrap();
        mem.with(|s| assert_eq!(s.accounts[&p.user].quota.period_spent, 3_000_000));
        assert!(chk(&l, p, "m", SpeedTier::default(), PaidTools::default()).is_err());
    }

    #[tokio::test]
    async fn an_api_key_period_quota_refuses_with_the_api_key_named() {
        let (l, p, mem) = ledger_with(100_000_000).await;
        mem.with(|s| {
            s.api_keys.get_mut(&p.api_key.unwrap()).unwrap().quota = Quota {
                period: Some((Period::Day, 1_000)),
                ..Quota::default()
            };
        });
        l.reload().await.unwrap();
        l.charge(p, 1_000, None);
        let err = chk(&l, p, "m", SpeedTier::default(), PaidTools::default()).unwrap_err();
        assert!(matches!(
            err,
            Refusal::Quota(Level::ApiKey, Exceeded::Period(Period::Day, _))
        ));
        let msg = err.to_string();
        assert!(
            msg.starts_with("this API key has used up its daily quota; it resets at"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn a_members_quota_covers_all_their_api_keys() {
        let (l, p, mem) = ledger_with(100_000_000).await;
        let (member, other_api_key) = (7, 11);
        mem.with(|s| {
            s.members.insert(
                member,
                MemberState {
                    enabled: true,
                    quota: Quota {
                        period: Some((Period::Week, 2_000)),
                        ..Quota::default()
                    },
                },
            );
            s.api_keys.get_mut(&p.api_key.unwrap()).unwrap().member = Some(member);
            s.api_keys.insert(
                other_api_key,
                ApiKeyState {
                    account: p.user,
                    member: Some(member),
                    quota: Quota::default(),
                    project: None,
                },
            );
        });
        l.reload().await.unwrap();
        let first = l.payer(p.api_key).unwrap();
        let second = l.payer(Some(other_api_key)).unwrap();
        assert_eq!(first.member, Some(member));
        l.charge(first, 1_000, None);
        l.charge(second, 1_000, None);
        // Each API key spent half; together they spent the member's week.
        let err = chk(&l, first, "m", SpeedTier::default(), PaidTools::default()).unwrap_err();
        assert!(matches!(
            err,
            Refusal::Quota(Level::Member, Exceeded::Period(Period::Week, _))
        ));
        assert!(
            err.to_string()
                .starts_with("the member who owns this API key has used up its weekly quota"),
            "{err}"
        );
        // Settled, the member's count carries both.
        l.settle().await.unwrap();
        mem.with(|s| assert_eq!(s.members[&member].quota.period_spent, 2_000));

        // A disabled member's API keys are refused.
        mem.with(|s| {
            let m = s.members.get_mut(&member).unwrap();
            m.enabled = false;
            m.quota = Quota::default();
        });
        l.reload().await.unwrap();
        assert_eq!(
            chk(&l, second, "m", SpeedTier::default(), PaidTools::default()),
            Err(Refusal::MemberDisabled)
        );
    }

    #[tokio::test]
    async fn a_projects_budget_covers_its_api_keys_and_its_teams() {
        let (l, p, mem) = ledger_with(100_000_000).await;
        let (project, other_api_key) = (9, 12);
        mem.with(|s| {
            s.projects.insert(
                project,
                ProjectState {
                    enabled: true,
                    quota: Quota {
                        total: Some(2_000),
                        ..Quota::default()
                    },
                    accounts: vec![p.user],
                },
            );
            s.api_keys.get_mut(&p.api_key.unwrap()).unwrap().project = Some(project);
            s.api_keys.insert(
                other_api_key,
                ApiKeyState {
                    account: p.user,
                    member: None,
                    quota: Quota::default(),
                    project: Some(project),
                },
            );
        });
        l.reload().await.unwrap();
        let first = l.payer(p.api_key).unwrap();
        let second = l.payer(Some(other_api_key)).unwrap();
        assert_eq!(first.project, Some(project));
        l.charge(first, 1_000, None);
        l.charge(second, 1_000, None);
        // Each API key spent half; together they spent the project's budget.
        let err = chk(&l, first, "m", SpeedTier::default(), PaidTools::default()).unwrap_err();
        assert_eq!(err, Refusal::Quota(Level::Project, Exceeded::Total));
        assert_eq!(
            err.to_string(),
            "this API key's project has reached its spending limit"
        );
        l.settle().await.unwrap();
        mem.with(|s| assert_eq!(s.projects[&project].quota.spent, 2_000));

        // A project taken from the account's team, or disabled, refuses.
        mem.with(|s| {
            let pr = s.projects.get_mut(&project).unwrap();
            pr.quota = Quota::default();
            pr.accounts.clear();
        });
        l.reload().await.unwrap();
        assert_eq!(
            chk(&l, second, "m", SpeedTier::default(), PaidTools::default()),
            Err(Refusal::ProjectClosed)
        );
        mem.with(|s| {
            let pr = s.projects.get_mut(&project).unwrap();
            pr.accounts.push(p.user);
            pr.enabled = false;
        });
        l.reload().await.unwrap();
        assert_eq!(
            chk(&l, second, "m", SpeedTier::default(), PaidTools::default()),
            Err(Refusal::ProjectClosed)
        );
    }

    #[tokio::test]
    async fn a_last_periods_spend_does_not_count() {
        let (l, p, mem) = ledger_with(100_000_000).await;
        mem.with(|s| {
            s.accounts.get_mut(&p.user).unwrap().quota = Quota {
                period: Some((Period::Day, 1_000)),
                // Spent in full, but on a day long gone.
                period_spent: 1_000,
                period_start: 86_400,
                ..Quota::default()
            };
        });
        l.reload().await.unwrap();
        assert_eq!(
            chk(&l, p, "m", SpeedTier::default(), PaidTools::default()),
            Ok(())
        );
    }

    #[tokio::test]
    async fn concurrent_requests_cannot_overdraw() {
        // $1. `m` outputs at $15/M: 20k output tokens reserve $0.30.
        let (l, p, _store) = ledger_with(1_000_000).await;
        let a = l.check(p, ask("m", 0, 20_000)).unwrap().unwrap();
        let b = l.check(p, ask("m", 0, 20_000)).unwrap().unwrap();
        let c = l.check(p, ask("m", 0, 20_000)).unwrap().unwrap();
        // $0.90 reserved; a fourth $0.30 does not fit.
        assert_eq!(
            l.check(p, ask("m", 0, 20_000)).unwrap_err(),
            Refusal::InFlight
        );
        // A charge releases its reservation in the same step: a used
        // only $0.01, so $0.39 is free again.
        l.charge(p, 10_000, Some(a));
        assert!(l.check(p, ask("m", 0, 20_000)).unwrap().is_some());
        drop((b, c));
    }

    #[tokio::test]
    async fn a_lone_request_is_admitted_whatever_its_estimate() {
        // $0.01 left, a request that could cost $1.92 (128k output).
        let (l, p, _store) = ledger_with(10_000).await;
        let big = l.check(p, ask("m", 0, 1_000_000)).unwrap().unwrap();
        assert_eq!(l.check(p, ask("m", 0, 1)).unwrap_err(), Refusal::InFlight);
        // Abandoned (client gone): dropping the handle releases it.
        drop(big);
        assert!(l.check(p, ask("m", 0, 1)).unwrap().is_some());
    }

    #[tokio::test]
    async fn api_key_limits_cap_reservations() {
        let (l, p, store) = ledger_with(100 * 1_000_000).await;
        // A $0.50 spending limit on a $100 balance.
        store.set_api_key_limit(p.api_key.unwrap(), Some(500_000));
        l.reload().await.unwrap();
        let _a = l.check(p, ask("m", 0, 20_000)).unwrap().unwrap();
        // $0.30 + $0.30 > $0.50 through this API key.
        assert_eq!(
            l.check(p, ask("m", 0, 20_000)).unwrap_err(),
            Refusal::InFlight
        );
    }

    #[tokio::test]
    async fn reservations_can_be_turned_off() {
        let (_, p, store) = ledger_with(10_000).await;
        let l = Ledger::new(store, None);
        l.reload().await.unwrap();
        // No handle, and nothing limits concurrency but a positive balance.
        assert!(l.check(p, ask("m", 0, 1_000_000)).unwrap().is_none());
        assert!(l.check(p, ask("m", 0, 1_000_000)).unwrap().is_none());
    }

    /// What the check believes the user has left.
    fn left(l: &Ledger<Arc<Mem>>, p: Payer) -> i64 {
        let c = l.lock();
        l.snapshot.load().accounts[&p.user].balance - c.user(p.user)
    }

    #[tokio::test]
    async fn settle_and_reload_never_count_a_charge_twice_or_lose_one() {
        let (l, p, store) = ledger_with(100).await;
        l.charge(p, 30, None);
        assert_eq!(left(&l, p), 70, "pending counts at once");

        l.settle().await.unwrap();
        assert_eq!(
            left(&l, p),
            70,
            "settled without a reload: still counted once"
        );
        assert_eq!(store.balance(p.user), 70);

        l.charge(p, 20, None);
        assert_eq!(left(&l, p), 50);
        l.reload().await.unwrap();
        assert_eq!(left(&l, p), 50, "reload drops settled, keeps pending");

        l.settle().await.unwrap();
        l.reload().await.unwrap();
        assert_eq!(left(&l, p), 50);
        assert_eq!(store.balance(p.user), 50);
        assert!(l.lock().pending.is_empty() && l.lock().settled.is_empty());
    }

    #[tokio::test]
    async fn a_write_that_landed_but_reported_failure_is_not_charged_twice() {
        let (l, p, store) = ledger_with(100).await;
        l.charge(p, 30, None);
        store
            .lose_answer
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(l.settle().await.is_err());
        assert_eq!(store.balance(p.user), 70, "the write landed");
        assert_eq!(left(&l, p), 70, "and still counts once in memory");

        // Charged meanwhile: settled in a batch of its own after the
        // unconfirmed one is resent.
        l.charge(p, 5, None);
        l.settle().await.unwrap();
        assert_eq!(store.balance(p.user), 65, "30 once, then 5");
        l.reload().await.unwrap();
        assert_eq!(left(&l, p), 65);
        assert!(l.lock().pending.is_empty() && l.lock().unconfirmed.is_none());
    }

    #[tokio::test]
    async fn a_failed_settlement_keeps_the_charges() {
        let (l, p, store) = ledger_with(100).await;
        l.charge(p, 40, None);
        // Make the write fail.
        store.break_settling();
        assert!(l.settle().await.is_err());
        assert_eq!(l.lock().pending.user(p.user), 40, "kept for the next try");
        assert!(l.lock().settled.is_empty());
    }

    #[tokio::test]
    async fn api_key_limits_count_settled_charges() {
        let (l, p, _store) = ledger_with(100).await;
        l.charge(p, 100, None);
        l.settle().await.unwrap();
        assert_eq!(
            chk(&l, p, "m", SpeedTier::default(), PaidTools::default()),
            Err(Refusal::NoBalance),
            "settled, not reloaded"
        );
    }

    #[tokio::test]
    async fn unpriced_tiers_are_refused_or_billed_dear() {
        let (l, p, store) = ledger_with(100 * 1_000_000).await;
        let ok = SpeedTier::default();
        assert_eq!(chk(&l, p, "m", ok, PaidTools::default()), Ok(()));
        // `m` has standard prices only.
        assert_eq!(
            chk(
                &l,
                p,
                "m",
                tier_of(ServiceTier::Priority),
                PaidTools::default()
            ),
            Err(Refusal::NoTierPrice("m".into(), "priority"))
        );
        let fast = SpeedTier {
            service_tier: None,
            fast: Some(true),
        };
        assert_eq!(
            chk(&l, p, "m", fast, PaidTools::default()),
            Err(Refusal::NoTierPrice("m".into(), "fast"))
        );

        store.set_price(gpt_54());
        l.reload().await.unwrap();
        assert_eq!(
            chk(
                &l,
                p,
                "gpt-5.4",
                tier_of(ServiceTier::Priority),
                PaidTools::default()
            ),
            Ok(())
        );
        let u = Usage {
            input: 1000,
            ..Usage::default()
        };
        assert_eq!(
            l.price("gpt-5.4", p.user, &[], &u, tier_of(ServiceTier::Priority)),
            Some((5_000, Billed::Tier(ServiceTier::Priority)))
        );
        // `auto`, and the upstream picked a tier the model has no price
        // for: billed at the dearest priced tier, not at standard.
        let ultra = Usage {
            speed_tier: tier_of(ServiceTier::Ultrafast),
            ..u
        };
        assert_eq!(
            l.price("gpt-5.4", p.user, &[], &ultra, ok),
            Some((5_000, Billed::Tier(ServiceTier::Priority)))
        );
    }

    #[tokio::test]
    async fn paid_tools_need_a_price() {
        let (l, p, store) = ledger_with(100 * 1_000_000).await;
        let ok = SpeedTier::default();
        let search = PaidTools {
            web_search: true,
            unpriced: None,
        };
        assert_eq!(
            chk(&l, p, "m", ok, search),
            Err(Refusal::NoSearchPrice("m".into()))
        );
        assert_eq!(
            chk(
                &l,
                p,
                "m",
                ok,
                PaidTools {
                    web_search: false,
                    unpriced: Some("code_interpreter"),
                }
            ),
            Err(Refusal::UnpricedTool("code_interpreter"))
        );
        store.set_price(Price {
            web_search: Some(10_000),
            ..price()
        });
        l.reload().await.unwrap();
        assert_eq!(chk(&l, p, "m", ok, search), Ok(()));
    }
}
