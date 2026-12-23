//! Reservations for requests in flight, so concurrent requests cannot
//! overdraw a balance between the check and the charge.
//!
//! A billed request reserves its largest possible cost before it is sent
//! (input from the body size, output from its `max_tokens`), and the
//! reservation is released when the request is charged. The check sees
//! `balance - charged - reserved`, so ten parallel requests against $1
//! are admitted only while their reservations fit in $1.
//!
//! As in sub2api (`billing_inflight_reservation.go`), a user with nothing
//! in flight is always admitted when the balance is positive, whatever the
//! estimate: one request at a time keeps the earlier behavior, and a large
//! `max_tokens` alone does not lock out a user with a small balance.
//!
//! The store is behind [`Reservations`] so a shared one (Redis) can replace
//! the in-memory one when several gateways serve the same users. In
//! memory, a reservation lives exactly as long as its [`Reservation`]
//! handle: dropping it releases it, whichever way the request ends, so no
//! TTL is needed. A shared store adds a TTL for gateways that crash.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use fastllm_protocol::relay::Usage;

use crate::pricing::{Billed, Price, cost};

/// Who pays for a request: the account billed, and the API key it was
/// made with (whose spending limit also caps what it may reserve).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Payer {
    pub user: i64,
    pub org: Option<i64>,
    /// The member who created the API key, if a customer member did.
    pub member: Option<i64>,
    /// `None` for a request made without an API key: an admin testing a
    /// upstream, billed to their own account.
    pub api_key: Option<i64>,
    /// The project the API key belongs to, whose budget it also counts
    /// against.
    pub project: Option<i64>,
}

/// Estimated input tokens per byte of request body: the same rule of
/// thumb as the usage estimate (4 bytes a token), which over-counts JSON
/// syntax, so the estimate errs high.
const BYTES_PER_TOKEN: u64 = 4;

/// How the largest possible cost of a request is estimated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservationLimits {
    /// Output tokens assumed when the request sets no `max_tokens`.
    pub default_max_tokens: u64,
    /// Output tokens are capped at this.
    pub max_output_tokens: u64,
    /// Input tokens (from the body size) are capped at this.
    pub max_input_tokens: u64,
}

impl Default for ReservationLimits {
    /// sub2api's defaults.
    fn default() -> Self {
        Self {
            default_max_tokens: 8192,
            max_output_tokens: 128_000,
            max_input_tokens: 200_000,
        }
    }
}

/// The largest cost a request can run up, in micro-USD: its input and
/// output token estimates at `billed`'s prices, plus one web search when it
/// turns search on. Long-context tiers apply, since the input estimate
/// picks the tier. `None` when the model has no price for `billed`.
#[must_use]
pub fn estimate(
    price: &Price,
    billed: Billed,
    ratio_ppm: i64,
    limits: &ReservationLimits,
    body_bytes: usize,
    max_output: Option<u64>,
    web_search: bool,
) -> Option<i64> {
    let input = (body_bytes as u64)
        .div_ceil(BYTES_PER_TOKEN)
        .min(limits.max_input_tokens);
    let output = max_output
        .unwrap_or(limits.default_max_tokens)
        .min(limits.max_output_tokens);
    let usage = Usage {
        input,
        output,
        web_searches: u64::from(web_search),
        ..Usage::default()
    };
    if price.has_image_rates() {
        // The input/output split is known only after inference. Reserve at
        // the higher rate for each direction, then settle from real usage.
        return [usage.input, 0]
            .into_iter()
            .flat_map(|image_input| {
                [usage.output, 0].map(move |image_output| Usage {
                    image_input,
                    image_output,
                    ..usage
                })
            })
            .filter_map(|usage| cost(price, &usage, billed, ratio_ppm))
            .max();
    }
    cost(price, &usage, billed, ratio_ppm)
}

/// Where reservations are kept.
pub trait Reservations: Send + Sync {
    /// Reserves `amount` for `user` if `available` (balance minus charges)
    /// covers it on top of what is already reserved, or if nothing is.
    /// Returns the reservation's id, or `None` when refused.
    fn reserve(&self, user: i64, amount: i64, available: i64) -> Option<u64>;
    /// Releases a reservation. Releasing twice is harmless.
    fn release(&self, user: i64, id: u64);
    /// micro-USD reserved for `user`.
    fn reserved(&self, user: i64) -> i64;
}

/// Reservations in this process.
#[derive(Debug, Default)]
pub struct InMemory {
    next: AtomicU64,
    /// User -> (reservation id -> amount).
    by_user: Mutex<HashMap<i64, HashMap<u64, i64>>>,
}

impl InMemory {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, HashMap<u64, i64>>> {
        self.by_user
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Reservations for InMemory {
    fn reserve(&self, user: i64, amount: i64, available: i64) -> Option<u64> {
        let mut all = self.lock();
        let mine = all.entry(user).or_default();
        let held: i64 = mine.values().sum();
        if !mine.is_empty() && available.saturating_sub(held) < amount {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        mine.insert(id, amount);
        Some(id)
    }

    fn release(&self, user: i64, id: u64) {
        let mut all = self.lock();
        if let Some(mine) = all.get_mut(&user) {
            mine.remove(&id);
            if mine.is_empty() {
                all.remove(&user);
            }
        }
    }

    fn reserved(&self, user: i64) -> i64 {
        self.lock().get(&user).map_or(0, |m| m.values().sum())
    }
}

/// A request's reservation. Released when dropped, so it is released
/// however the request ends: charged, failed, or abandoned by the client.
pub struct Reservation {
    store: std::sync::Arc<dyn Reservations>,
    user: i64,
    id: u64,
    amount: i64,
}

impl Reservation {
    #[must_use]
    pub fn new(
        store: std::sync::Arc<dyn Reservations>,
        payer: Payer,
        id: u64,
        amount: i64,
    ) -> Self {
        Self {
            store,
            user: payer.user,
            id,
            amount,
        }
    }

    /// micro-USD held.
    #[must_use]
    pub fn amount(&self) -> i64 {
        self.amount
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reservation")
            .field("user", &self.user)
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.store.release(self.user, self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lone_request_is_admitted_then_others_must_fit() {
        let r = InMemory::default();
        // $0.01 available, $5 estimate: admitted, as nothing is in flight.
        let a = r.reserve(1, 5_000_000, 10_000).unwrap();
        assert_eq!(r.reserved(1), 5_000_000);
        // A second one must fit in what is left: nothing.
        assert_eq!(r.reserve(1, 1, 10_000), None);
        // Other users are unaffected.
        assert!(r.reserve(2, 1, 10).is_some());
        r.release(1, a);
        r.release(1, a);
        assert_eq!(r.reserved(1), 0);
        assert!(r.reserve(1, 1, 10_000).is_some());
    }

    #[test]
    fn reservations_fit_within_the_balance() {
        let r = InMemory::default();
        let avail = 1_000_000;
        let ids: Vec<_> = (0..4).map(|_| r.reserve(1, 300_000, avail)).collect();
        // 300k, then 600k, then 900k reserved; the fourth would be 1.2M.
        assert_eq!(ids.iter().filter(|i| i.is_some()).count(), 3);
    }

    #[test]
    fn handles_release_on_drop() {
        let store: std::sync::Arc<dyn Reservations> = std::sync::Arc::new(InMemory::default());
        let p = Payer {
            user: 1,
            org: None,
            member: None,
            api_key: Some(1),
            project: None,
        };
        let id = store.reserve(1, 42, 100).unwrap();
        let h = Reservation::new(store.clone(), p, id, 42);
        assert_eq!((store.reserved(1), h.amount()), (42, 42));
        drop(h);
        assert_eq!(store.reserved(1), 0);
    }

    #[test]
    fn estimates_use_max_tokens_and_caps() {
        let p = Price {
            model: "m".into(),
            input: 2_000_000,
            output: 10_000_000,
            cache_read: None,
            cache_write: None,
            cache_write_long: None,
            per_request: 0,
            tiers: Vec::new(),
            service_tiers: Vec::new(),
            fast_ratio: None,
            extras: crate::pricing::Extras::default(),
            web_search: Some(10_000),
            web_search_per_request: false,
            off_peak: None,
        };
        let std = Billed::Tier(fastllm_protocol::relay::ServiceTier::Standard);
        let l = ReservationLimits::default();
        // 4000 bytes ~ 1000 input API keys ($0.002), 1000 output ($0.01).
        assert_eq!(
            estimate(&p, std, 1_000_000, &l, 4000, Some(1000), false),
            Some(2_000 + 10_000)
        );
        // No max_tokens: 8192 output.
        assert_eq!(
            estimate(&p, std, 1_000_000, &l, 0, None, false),
            Some(81_920)
        );
        // Capped at 128k output, plus one search.
        assert_eq!(
            estimate(&p, std, 1_000_000, &l, 0, Some(10_000_000), true),
            Some(1_280_000 + 10_000)
        );
        let image = Price {
            extras: crate::pricing::Extras {
                input_image: Some(1_000_000),
                output_image: Some(60_000_000),
                ..Default::default()
            },
            ..p
        };
        assert_eq!(
            estimate(&image, std, 1_000_000, &l, 4000, Some(1000), false),
            Some(2_000 + 60_000)
        );
    }
}
