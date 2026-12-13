//! Per-minute rate limits: requests (`rpm_limit`) and tokens
//! (`tpm_limit`), for API keys and for the accounts that own them.
//!
//! An account's limits bound all of its API keys together, so a caller
//! cannot get around them by making more API keys (sub2api keys its limits
//! by user for the same reason).
//!
//! Windows are calendar minutes, kept in memory: simple, and at worst
//! twice the limit gets through across a minute boundary. A restart
//! resets them; several gateways each count on their own.
//!
//! How a request is counted, learned from LiteLLM, new-api and sub2api:
//!
//! - **Requests** count on arrival, whatever happens to the request
//!   afterwards: a failing client still sends load.
//! - **Tokens** are only known once the request ends, so on arrival the
//!   request reserves an estimate (see [`Estimate`]) and at the end the
//!   reservation is replaced with what was used ([`Admission::settle`]).
//!   Without the reservation, requests in flight are invisible, and a
//!   burst of concurrent ones all pass a limit they exceed together
//!   (LiteLLM counted after the fact until v1.82 and moved to
//!   reservations for this). A request that ends without an answer gives
//!   its reservation back.
//! - Every level is checked and counted in one step: a request refused by
//!   its account's limit counts against neither the account nor the
//!   API key.
//! - A minute with no tokens counted admits one request whatever its
//!   estimate, so a request asking for more than the whole limit is not
//!   locked out for good.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What a limit applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    ApiKey(i64),
    Account(i64),
    /// All of a project's API keys together.
    Project(i64),
    /// One model across a project's API keys: `(project, model)`, the
    /// model interned per reload.
    ProjectModel(i64, u32),
}

/// One level's limits; `None` means no limit of that kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    pub rpm: Option<u32>,
    pub tpm: Option<u64>,
}

impl Limits {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rpm.is_none() && self.tpm.is_none()
    }
}

/// Bytes per estimated input token: the rule of thumb the usage and
/// billing estimates use too (LiteLLM uses 4 characters).
const BYTES_PER_TOKEN: u64 = 4;
/// Output reserved for a request without `max_tokens`, before the cap
/// below.
const DEFAULT_OUTPUT: u64 = 1024;
/// Input estimates are capped at this, as the billing reservation's are.
const MAX_INPUT: u64 = 200_000;

/// The tokens a request is expected to use, reserved on arrival.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    /// Request body size.
    pub body_bytes: usize,
    /// The request's `max_tokens` (or the protocol's equivalent).
    pub max_output: Option<u64>,
}

impl Estimate {
    /// Tokens to reserve when the smallest token limit in play is
    /// `smallest_tpm`. Without `max_tokens` the output is a guess, kept to
    /// a quarter of that limit, so one request without it cannot take a
    /// small limit's whole minute (as in LiteLLM).
    #[must_use]
    pub fn tokens(&self, smallest_tpm: u64) -> u64 {
        let input = (self.body_bytes as u64)
            .div_ceil(BYTES_PER_TOKEN)
            .min(MAX_INPUT);
        let output = self
            .max_output
            .unwrap_or_else(|| DEFAULT_OUTPUT.min(smallest_tpm / 4));
        input.saturating_add(output).max(1)
    }
}

/// Why a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "{} per minute limit of this {} reached; retry in {retry_after} seconds",
    if *.tokens { "token" } else { "request" },
    match .scope {
        Scope::ApiKey(_) => "API key",
        Scope::Account(_) => "account",
        Scope::Project(_) => "API key's project",
        Scope::ProjectModel(..) => "model in this API key's project",
    },
)]
pub struct Refused {
    /// The level whose limit was reached.
    pub scope: Scope,
    /// The token limit, not the request one.
    pub tokens: bool,
    /// Seconds until the minute ends.
    pub retry_after: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Window {
    minute: i64,
    requests: u32,
    tokens: u64,
}

impl Window {
    /// This scope's window at `minute`, starting a fresh one if the last
    /// was earlier.
    fn at(&mut self, minute: i64) -> &mut Self {
        if self.minute != minute {
            *self = Self {
                minute,
                ..Self::default()
            };
        }
        self
    }
}

/// The windows of every limited scope.
#[derive(Debug, Default)]
pub struct Limiter {
    windows: Mutex<HashMap<Scope, Window>>,
}

impl Limiter {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Scope, Window>> {
        self.windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admits a request bound by `levels` at `now` (Unix seconds), or says
    /// which limit refuses it. Admitting counts the request and reserves
    /// its estimated tokens at every level with a token limit.
    ///
    /// # Errors
    /// The first level, in order, whose limit the request would exceed;
    /// nothing is counted then.
    pub fn admit(
        self: &Arc<Self>,
        levels: &[(Scope, Limits)],
        estimate: Estimate,
        now: i64,
    ) -> Result<Admission, Refused> {
        let minute = now.div_euclid(60);
        let retry_after = u64::try_from(60 - now.rem_euclid(60)).unwrap_or(60);
        let smallest_tpm = levels.iter().filter_map(|(_, l)| l.tpm).min();
        let reserved = smallest_tpm.map_or(0, |t| estimate.tokens(t));
        let mut map = self.lock();
        for &(scope, limits) in levels {
            let w = map.entry(scope).or_default().at(minute);
            if limits.rpm.is_some_and(|l| w.requests >= l) {
                return Err(Refused {
                    scope,
                    tokens: false,
                    retry_after,
                });
            }
            if let Some(l) = limits.tpm
                && w.tokens > 0
                && w.tokens.saturating_add(reserved) > l
            {
                return Err(Refused {
                    scope,
                    tokens: true,
                    retry_after,
                });
            }
        }
        let mut held = Vec::with_capacity(levels.len());
        for &(scope, limits) in levels {
            let w = map.entry(scope).or_default().at(minute);
            w.requests = w.requests.saturating_add(1);
            if limits.tpm.is_some() {
                w.tokens = w.tokens.saturating_add(reserved);
                held.push(scope);
            }
        }
        Ok(Admission {
            limiter: self.clone(),
            minute,
            reserved,
            held,
        })
    }

    /// Requests and tokens counted for `scope` in the minute of `now`.
    #[must_use]
    pub fn current(&self, scope: Scope, now: i64) -> (u32, u64) {
        let minute = now.div_euclid(60);
        self.lock()
            .get(&scope)
            .filter(|w| w.minute == minute)
            .map_or((0, 0), |w| (w.requests, w.tokens))
    }

    /// Replaces `reserved` with `used` at `scopes`, if their window is
    /// still the one reserved in. A later window never saw the
    /// reservation, and the minute it was made in is over: either way the
    /// count for that minute stands (as LiteLLM does).
    fn adjust(&self, scopes: &[Scope], minute: i64, reserved: u64, used: u64) {
        let mut map = self.lock();
        for scope in scopes {
            if let Some(w) = map.get_mut(scope).filter(|w| w.minute == minute) {
                w.tokens = w.tokens.saturating_sub(reserved).saturating_add(used);
            }
        }
    }
}

/// An admitted request's token reservation. Settle it with the tokens the
/// request used; dropping it unsettled (the request got no answer) gives
/// the reservation back. The request itself stays counted either way.
#[derive(Debug)]
pub struct Admission {
    limiter: Arc<Limiter>,
    minute: i64,
    reserved: u64,
    /// Scopes holding the reservation: those with a token limit.
    held: Vec<Scope>,
}

impl Admission {
    /// Counts `used` tokens in place of the reservation.
    pub fn settle(mut self, used: u64) {
        let held = std::mem::take(&mut self.held);
        self.limiter.adjust(&held, self.minute, self.reserved, used);
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if !self.held.is_empty() {
            self.limiter
                .adjust(&self.held, self.minute, self.reserved, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const API_KEY: Scope = Scope::ApiKey(1);
    const ACCOUNT: Scope = Scope::Account(7);

    fn rpm(n: u32) -> Limits {
        Limits {
            rpm: Some(n),
            tpm: None,
        }
    }

    fn tpm(n: u64) -> Limits {
        Limits {
            rpm: None,
            tpm: Some(n),
        }
    }

    /// A request estimated at exactly `tokens`: one output token, the rest
    /// input.
    fn est(tokens: u64) -> Estimate {
        Estimate {
            body_bytes: usize::try_from((tokens - 1) * 4).unwrap(),
            max_output: Some(1),
        }
    }

    #[test]
    fn requests_reset_each_minute_and_count_per_scope() {
        let l = Arc::new(Limiter::default());
        let e = est(10);
        assert!(l.admit(&[(API_KEY, rpm(2))], e, 60).is_ok());
        assert!(l.admit(&[(API_KEY, rpm(2))], e, 61).is_ok());
        let r = l.admit(&[(API_KEY, rpm(2))], e, 119).unwrap_err();
        assert_eq!((r.scope, r.tokens, r.retry_after), (API_KEY, false, 1));
        assert!(l.admit(&[(Scope::ApiKey(2), rpm(2))], e, 119).is_ok());
        assert!(l.admit(&[(API_KEY, rpm(2))], e, 120).is_ok(), "next minute");
    }

    #[test]
    fn requests_stay_counted_when_the_reservation_is_given_back() {
        let l = Arc::new(Limiter::default());
        drop(l.admit(&[(API_KEY, rpm(1))], est(10), 60).unwrap());
        assert!(l.admit(&[(API_KEY, rpm(1))], est(10), 61).is_err());
    }

    #[test]
    fn concurrent_requests_are_bounded_by_their_reservations() {
        let l = Arc::new(Limiter::default());
        let held: Vec<_> = (0..3)
            .map(|_| l.admit(&[(API_KEY, tpm(100))], est(30), 60).unwrap())
            .collect();
        assert_eq!(l.current(API_KEY, 60), (3, 90));
        let r = l.admit(&[(API_KEY, tpm(100))], est(30), 60).unwrap_err();
        assert!(r.tokens);
        drop(held);
        assert_eq!(l.current(API_KEY, 60).1, 0, "unanswered: given back");
    }

    #[test]
    fn settling_replaces_the_estimate_with_the_tokens_used() {
        let l = Arc::new(Limiter::default());
        l.admit(&[(API_KEY, tpm(100))], est(30), 60)
            .unwrap()
            .settle(5);
        assert_eq!(l.current(API_KEY, 61).1, 5);
        l.admit(&[(API_KEY, tpm(100))], est(30), 61)
            .unwrap()
            .settle(500);
        assert_eq!(
            l.current(API_KEY, 62).1,
            505,
            "more than reserved counts too"
        );
        assert!(l.admit(&[(API_KEY, tpm(100))], est(1), 62).is_err());
    }

    #[test]
    fn settling_after_the_minute_leaves_the_new_minute_alone() {
        let l = Arc::new(Limiter::default());
        let a = l.admit(&[(API_KEY, tpm(100))], est(30), 59).unwrap();
        let _b = l.admit(&[(API_KEY, tpm(100))], est(10), 60).unwrap();
        a.settle(90);
        assert_eq!(l.current(API_KEY, 60).1, 10);
    }

    #[test]
    fn an_empty_minute_admits_one_request_larger_than_the_limit() {
        let l = Arc::new(Limiter::default());
        let a = l.admit(&[(API_KEY, tpm(100))], est(500), 60).unwrap();
        assert!(l.admit(&[(API_KEY, tpm(100))], est(1), 60).is_err());
        a.settle(400);
        assert!(l.admit(&[(API_KEY, tpm(100))], est(1), 120).is_ok());
    }

    #[test]
    fn every_level_must_admit_and_a_refusal_counts_nowhere() {
        let l = Arc::new(Limiter::default());
        let levels = [(API_KEY, rpm(10)), (ACCOUNT, rpm(1))];
        assert!(l.admit(&levels, est(10), 60).is_ok());
        let r = l.admit(&levels, est(10), 60).unwrap_err();
        assert_eq!(r.scope, ACCOUNT);
        assert_eq!(l.current(API_KEY, 60).0, 1, "refused: API key not counted");
        // Another API key of the same account shares the account's limit.
        let other = [(Scope::ApiKey(2), rpm(10)), (ACCOUNT, rpm(1))];
        assert_eq!(l.admit(&other, est(10), 60).unwrap_err().scope, ACCOUNT);
    }

    #[test]
    fn output_without_max_tokens_is_a_share_of_the_smallest_limit() {
        let no_max = Estimate {
            body_bytes: 400,
            max_output: None,
        };
        assert_eq!(no_max.tokens(1_000_000), 100 + 1024);
        assert_eq!(no_max.tokens(400), 100 + 100);
        let with_max = Estimate {
            max_output: Some(5000),
            ..no_max
        };
        assert_eq!(with_max.tokens(400), 5100);
    }
}
