//! Scheduling: which upstream a request tries first, and what to do after
//! each attempt.
//!
//! - [`Candidates`] holds the upstreams serving one model in priority
//!   levels and orders them for a request: level by level, each by load,
//!   then by a weighted pick. The server builds one per (protocol, model)
//!   and group set from its routing snapshot. An upstream's priority and
//!   weight are its [`Place`] in the groups the caller may use, not a
//!   property of the upstream.
//! - [`Plan`] turns the ordered upstreams into the attempts to make, one
//!   per upstream (an upstream is one upstream credential): healthy upstreams
//!   first, then tripped ones, then cooling ones, with a session's bound
//!   upstream moved to the front while it is healthy.
//!   [`fallback_order`] says which other protocols a request may be
//!   converted to, and in what order.
//! - [`of_status`] and [`of_failure`] decide, from one attempt's result,
//!   whether to answer or try elsewhere, and whether the key should cool
//!   down ([`Penalty`]).
//!
//! Policy:
//!
//! | Outcome | Retry | Key |
//! |---|---|---|
//! | connect error, time-to-first-byte timeout | yes | cool down |
//! | 408, 425, 500, 502, 503, 504, 529 | yes | cool down |
//! | 429 | yes | cool down for `Retry-After` when given |
//! | out of credit (429 `insufficient_quota`, 400 "credit balance") | yes, on another key | rejected: long cooldown |
//! | 401, 402, 403 | yes, on another key | rejected: long cooldown |
//! | other 4xx (bad request, not found, too large, ...) | no | unchanged |
//! | a response the client started reading | never | |
//!
//! A bad request is answered once rather than replayed against every
//! upstream: it would fail the same way everywhere (respan-gateway does
//! retry 400 and 413, which is the behaviour avoided here).
//!
//! One 4xx is different: "this model does not exist" (or "you have no
//! access to it"). Keys of one upstream do not always serve the same
//! models, so that answer is about the key, not the request:
//! [`lacks_model`] recognises it, the request moves on to another key,
//! and the key is passed over for that model only
//! ([`Health::lacks`](crate::health::Health::lacks)).

use std::sync::Arc;
use std::time::Duration;

use fastllm_protocol::relay::Protocol;

use crate::affinity::Binding;
use crate::health::{Health, HealthView, Penalty, Standing};

/// What scheduling needs to know about an upstream.
pub trait Schedulable {
    /// Identity: health and session bindings are kept under it.
    fn id(&self) -> i64;
    /// Sorts a level, so the weighted pick is reproducible.
    fn name(&self) -> &str;
    /// The id of the upstream's key: cooldowns, the models it
    /// lacks and session bindings are kept under it, so a replaced key
    /// starts afresh.
    fn key_id(&self) -> i64;
}

/// Where an upstream sits in failover, within a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// Higher is tried first; equal priorities form one level.
    pub priority: i64,
    /// Share of a level's traffic while its upstreams are equally loaded;
    /// 0 (standby) takes none while another upstream of the level can serve.
    pub weight: u32,
}

impl Place {
    /// Of `places`, the one tried earliest: the highest priority, and of
    /// those the largest weight. An upstream a caller reaches through
    /// several groups takes its best place among them.
    #[must_use]
    pub fn best(places: impl IntoIterator<Item = Self>) -> Option<Self> {
        places.into_iter().max_by_key(|p| (p.priority, p.weight))
    }
}

/// How busy an upstream is, for ordering a level: requests in flight per
/// thousand of its concurrency limit, and whether it can take a new
/// session. Ordered so the most available comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Load {
    /// At its session limit: takes no new sessions, so it goes after every
    /// upstream that does (it still serves the sessions bound to it).
    pub sessions_full: bool,
    /// In flight per mille of `max_concurrency`; 0 without a limit.
    pub per_mille: u32,
}

impl Load {
    /// No load at all.
    pub const IDLE: Self = Self {
        sessions_full: false,
        per_mille: 0,
    };

    /// The load of an upstream with `in_flight` requests out of
    /// `max_concurrency` (none: no limit, counts as idle) and `full` when
    /// at its session limit.
    #[must_use]
    pub fn of(in_flight: u32, max_concurrency: Option<u32>, sessions_full: bool) -> Self {
        let per_mille = max_concurrency.map_or(0, |limit| {
            let n = u64::from(in_flight) * 1000 / u64::from(limit.max(1));
            u32::try_from(n).unwrap_or(u32::MAX)
        });
        Self {
            sessions_full,
            per_mille,
        }
    }
}

/// Upstreams serving one model, every priority level, highest first. The
/// first level is chosen among by load and weight; later levels are
/// failover targets.
#[derive(Debug)]
pub struct Candidates<C> {
    /// Levels, highest priority first; each sorted by name.
    levels: Vec<Level<C>>,
}

#[derive(Debug)]
struct Level<C> {
    upstreams: Vec<Arc<C>>,
    /// Cumulative weights, for weighted choice.
    cumulative: Vec<u64>,
    /// Which upstreams have weight 0 (standby): tried only after every
    /// weighted upstream of the level, whatever their load.
    standby: Vec<bool>,
}

impl<C: Schedulable> Level<C> {
    fn new(mut chs: Vec<(Arc<C>, Place)>) -> Self {
        // Stable order, so the weighted choice is reproducible.
        chs.sort_by(|a, b| a.0.name().cmp(b.0.name()));
        let mut acc = 0u64;
        let cumulative = chs
            .iter()
            .map(|(_, p)| {
                acc += u64::from(p.weight);
                acc
            })
            .collect();
        Self {
            standby: chs.iter().map(|(_, p)| p.weight == 0).collect(),
            upstreams: chs.into_iter().map(|(c, _)| c).collect(),
            cumulative,
        }
    }

    /// Index of the upstream `roll` lands on, by weight.
    fn pick(&self, roll: u64) -> usize {
        let total = self.cumulative.last().copied().unwrap_or(0);
        if total == 0 {
            // All weights zero: plain round-robin.
            return (roll % self.upstreams.len() as u64) as usize;
        }
        let r = roll % total;
        self.cumulative
            .partition_point(|&c| c <= r)
            .min(self.upstreams.len() - 1)
    }
}

impl<C: Schedulable> Candidates<C> {
    /// Groups `chs`, each at its place, into priority levels.
    #[must_use]
    pub fn new(mut chs: Vec<(Arc<C>, Place)>) -> Self {
        chs.sort_by_key(|(_, p)| std::cmp::Reverse(p.priority));
        let mut levels = Vec::new();
        let mut start = 0;
        while start < chs.len() {
            let p = chs[start].1.priority;
            let end = chs[start..]
                .iter()
                .position(|(_, x)| x.priority != p)
                .map_or(chs.len(), |n| start + n);
            levels.push(Level::new(chs[start..end].to_vec()));
            start = end;
        }
        Self { levels }
    }

    /// The first level's upstreams that take traffic, each with its weight:
    /// where requests go while they can serve. Standby ones are left out
    /// unless the level has nothing else.
    #[must_use]
    pub fn first_level(&self) -> Vec<(&Arc<C>, u32)> {
        let Some(level) = self.levels.first() else {
            return Vec::new();
        };
        let weights = level.cumulative.iter().scan(0u64, |prev, &c| {
            let w = c - *prev;
            *prev = c;
            Some(u32::try_from(w).unwrap_or(u32::MAX))
        });
        let all: Vec<(&Arc<C>, u32)> = level.upstreams.iter().zip(weights).collect();
        let weighted: Vec<(&Arc<C>, u32)> = all.iter().copied().filter(|(_, w)| *w > 0).collect();
        if weighted.is_empty() { all } else { weighted }
    }

    /// Every upstream in failover order: level by level, each by load.
    ///
    /// Within a level, upstreams are ordered by load (requests in flight over
    /// their concurrency limit; an upstream without a limit counts as idle),
    /// least loaded first, then by the weighted pick among upstreams of
    /// equal load. So weights split traffic while upstreams are equally
    /// busy, and an upstream that fills up stops getting new work before it
    /// refuses it. sub2api orders the same way: priority, then load rate,
    /// then a tiebreak. `roll` varies the weighted pick between requests.
    pub fn in_order<'a>(
        &'a self,
        roll: u64,
        load: &'a dyn Fn(&C) -> Load,
    ) -> impl Iterator<Item = &'a Arc<C>> {
        self.levels.iter().flat_map(move |t| {
            let first = t.pick(roll);
            let n = t.upstreams.len();
            // Standby upstreams (weight 0) after every weighted one, so
            // they take traffic only when the others are unavailable;
            // then by load; rotation from the weighted pick breaks ties.
            // A level of standby upstreams alone shares among them.
            let mut order: Vec<(bool, Load, usize, &Arc<C>)> = (0..n)
                .map(|i| {
                    let at = (first + i) % n;
                    let ch = &t.upstreams[at];
                    (t.standby[at], load(ch), i, ch)
                })
                .collect();
            order.sort_by_key(|(s, l, i, _)| (*s, *l, *i));
            order.into_iter().map(|(_, _, _, c)| c)
        })
    }
}

/// One upstream try: an upstream and the protocol to speak to it.
#[derive(Debug)]
pub struct Attempt<C> {
    pub upstream: Arc<C>,
    pub wire: Protocol,
}

impl<C> Clone for Attempt<C> {
    fn clone(&self) -> Self {
        Self {
            upstream: self.upstream.clone(),
            wire: self.wire,
        }
    }
}

impl<C: Schedulable> Attempt<C> {
    /// The id of the key this attempt uses: its upstream's.
    #[must_use]
    pub fn key_id(&self) -> i64 {
        self.upstream.key_id()
    }
}

/// Every attempt for one request, in the order to try them.
///
/// Healthy upstreams go first, in failover order; then upstreams whose
/// failure-rate breaker is open; then cooling ones, soonest to recover
/// first. If nothing at all is healthy, the plan still holds the cooling
/// ones: trying the one closest to recovery beats failing outright.
#[derive(Debug)]
pub struct Plan<C> {
    attempts: Vec<Attempt<C>>,
    /// The first attempt is the session's bound upstream.
    sticky: bool,
}

impl<C: Schedulable> Plan<C> {
    /// The plan for `targets`: upstreams in failover order, each with the
    /// protocol to speak to it.
    #[must_use]
    pub fn new(targets: Vec<(Arc<C>, Protocol)>, health: &Health) -> Self {
        Self::for_model(targets, health, None)
    }

    /// Like [`new`](Self::new), for requests of `model` (the client's
    /// name): upstreams whose key is known to lack it go after every other,
    /// so they are tried only when nothing else is left (the upstream may
    /// have enabled it since).
    #[must_use]
    pub fn for_model(
        targets: Vec<(Arc<C>, Protocol)>,
        health: &impl HealthView,
        model: Option<&str>,
    ) -> Self {
        let mut lacking = Vec::new();
        let mut healthy = Vec::new();
        let mut cooling: Vec<(u64, Attempt<C>)> = Vec::new();
        // Upstreams whose failure-rate breaker is open go after every other
        // healthy one but before cooling ones: never dropped, so the only
        // upstream serving a model still gets tried.
        let mut tripped = Vec::new();
        for (upstream, wire) in targets {
            let is_tripped = health.tripped(upstream.id());
            let a = Attempt { upstream, wire };
            if model.is_some_and(|m| health.lacks(a.key_id(), m)) {
                lacking.push(a);
                continue;
            }
            match health.standing(a.key_id()) {
                Standing::Healthy if is_tripped => tripped.push(a),
                Standing::Healthy => healthy.push(a),
                Standing::Cooling(until) => cooling.push((until, a)),
            }
        }
        cooling.sort_by_key(|(until, _)| *until);
        healthy.extend(tripped);
        healthy.extend(cooling.into_iter().map(|(_, a)| a));
        healthy.extend(lacking);
        Self {
            attempts: healthy,
            sticky: false,
        }
    }

    /// Moves the session's bound upstream to the front, if the plan has it
    /// with the same key and it is healthy: not cooling, not tripped.
    /// Otherwise the plan is left as scheduled, and the session rebinds to
    /// whatever answers.
    pub fn stick(&mut self, bound: Binding, health: &impl HealthView) {
        let Some(i) = self
            .attempts
            .iter()
            .position(|a| a.upstream.id() == bound.upstream && a.key_id() == bound.key)
        else {
            return;
        };
        let a = &self.attempts[i];
        if health.tripped(a.upstream.id()) || health.standing(a.key_id()) != Standing::Healthy {
            return;
        }
        let a = self.attempts.remove(i);
        self.attempts.insert(0, a);
        self.sticky = true;
    }

    /// Limits the plan to its first matching attempt, without failover.
    pub fn select_one(&mut self, matches: impl Fn(&Attempt<C>) -> bool) {
        let selected = self.attempts.iter().position(matches);
        self.sticky = self.sticky && selected == Some(0);
        self.attempts = selected
            .map(|i| self.attempts[i].clone())
            .into_iter()
            .collect();
    }

    /// Whether the first attempt is the session's bound upstream.
    #[must_use]
    pub fn sticky(&self) -> bool {
        self.sticky
    }

    /// The attempts, in order.
    #[must_use]
    pub fn attempts(&self) -> &[Attempt<C>] {
        &self.attempts
    }
}

impl<C> IntoIterator for Plan<C> {
    type Item = Attempt<C>;
    type IntoIter = std::vec::IntoIter<Attempt<C>>;

    fn into_iter(self) -> Self::IntoIter {
        self.attempts.into_iter()
    }
}

/// Upstream protocols a client protocol may be converted to, most faithful
/// first. Only pairs with an implemented converter are listed.
#[must_use]
pub fn fallback_order(client: Protocol) -> &'static [Protocol] {
    match client {
        Protocol::OpenAiChat => &[
            Protocol::OpenAiResponses,
            Protocol::Anthropic,
            Protocol::Gemini,
        ],
        Protocol::OpenAiResponses => &[Protocol::OpenAiChat, Protocol::Anthropic, Protocol::Gemini],
        Protocol::Anthropic => &[
            Protocol::OpenAiResponses,
            Protocol::OpenAiChat,
            Protocol::Gemini,
        ],
        Protocol::Gemini => &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::Anthropic,
        ],
        Protocol::OpenAiEmbeddings | Protocol::Rerank => &[],
    }
}

/// How to treat one attempt's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// Try another key or upstream instead of answering with this.
    pub retry: bool,
    /// Cool the key down, and how.
    pub penalty: Option<Penalty>,
}

pub const ANSWER: Verdict = Verdict {
    retry: false,
    penalty: None,
};

/// For a response with `status`; `header` looks a response header up by
/// lower-case name.
#[must_use]
pub fn of_status<'h>(status: u16, header: impl Fn(&str) -> Option<&'h str>) -> Verdict {
    match status {
        200..=399 => ANSWER,
        401..=403 => Verdict {
            retry: true,
            penalty: Some(Penalty::Rejected),
        },
        429 => Verdict {
            retry: true,
            penalty: Some(retry_after(&header).map_or(Penalty::Transient, Penalty::Until)),
        },
        // 529 is Anthropic's "overloaded".
        408 | 425 | 500 | 502..=504 | 529 => Verdict {
            retry: true,
            penalty: Some(retry_after(&header).map_or(Penalty::Transient, Penalty::Until)),
        },
        _ => ANSWER,
    }
}

/// Whether an error answer (status and the start of its body) says the
/// key cannot use the requested model: it does not exist for this
/// account, or the account has no access to it. OpenAI answers 404
/// `model_not_found`; Anthropic 404 `not_found_error` naming the model;
/// Gemini 404 `NOT_FOUND` "models/x is not found"; compatible APIs
/// usually 400 or 404 with "model" and "not found" / "does not exist" /
/// "not supported" / "no access" in the message.
///
/// A bare 404 without "model" in it ("Not Found") is a wrong base URL
/// rather than a missing model, and does not count.
///
/// Only consulted for 400, 403 and 404: other statuses keep their meaning
/// in [`of_status`]. A 403 that names a model is about the model, not the
/// whole key, so the key is not cooled down for it.
/// What an error response's body says about the key, beyond its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodySays {
    /// Nothing more than the status does.
    Nothing,
    /// The key does not serve the requested model (see [`lacks_model`]).
    LacksModel,
    /// The key's account is out of credit or over its plan's quota. It
    /// will not recover by waiting a few seconds, unlike a rate limit, so
    /// it cools down like a refused credential ([`Penalty::Rejected`]):
    /// an operator tops it up, and a probe brings it back.
    OutOfCredit,
}

/// Reads what an error body says about the key, for the statuses where
/// the body matters: "no such model" (400, 403, 404), and "out of credit"
/// sent as a rate limit or a bad request (429, 400, 403). OpenAI answers
/// an exhausted account with 429 `insufficient_quota`; Anthropic with 400
/// "credit balance is too low"; others with 402, already a refusal.
#[must_use]
pub fn body_says(status: u16, body: &str) -> BodySays {
    if matches!(status, 400 | 403 | 429) && out_of_credit(body) {
        return BodySays::OutOfCredit;
    }
    if lacks_model(status, body) {
        return BodySays::LacksModel;
    }
    BodySays::Nothing
}

fn out_of_credit(body: &str) -> bool {
    let b = body.to_ascii_lowercase();
    [
        "insufficient_quota",
        "exceeded your current quota",
        "credit balance",
        "insufficient balance",
        "insufficient_balance",
        "billing_hard_limit",
        "payment required",
        "账户余额不足",
        "余额不足",
    ]
    .iter()
    .any(|p| b.contains(p))
}

/// The verdict for a response whose body said `says`: an out-of-credit
/// answer is retried on another key and cools this one down for long,
/// whatever its status.
#[must_use]
pub fn with_body(verdict: Verdict, says: BodySays) -> Verdict {
    match says {
        BodySays::OutOfCredit => Verdict {
            retry: true,
            penalty: Some(Penalty::Rejected),
        },
        BodySays::Nothing | BodySays::LacksModel => verdict,
    }
}

#[must_use]
pub fn lacks_model(status: u16, body: &str) -> bool {
    if !matches!(status, 400 | 403 | 404) {
        return false;
    }
    let b = body.to_ascii_lowercase();
    if b.contains("model_not_found") || b.contains("model not found") {
        return true;
    }
    let names_model = b.contains("model");
    let missing = [
        "not found",
        "does not exist",
        "not exist",
        "not supported",
        "unsupported",
        "no access",
        "not have access",
        "not available",
        "invalid model",
        "unknown model",
        "not allowed",
        "not permitted",
    ]
    .iter()
    .any(|p| b.contains(p));
    // The gateway only calls fixed endpoint paths, so a 404 that names
    // the model is about the model (Anthropic: `not_found_error`,
    // "model: x").
    names_model && (missing || status == 404)
}

/// For a transport failure before any response. `retryable` when nothing
/// reached the upstream (no connection, or no response headers in time),
/// so trying elsewhere is safe.
#[must_use]
pub fn of_failure(retryable: bool) -> Verdict {
    if retryable {
        Verdict {
            retry: true,
            penalty: Some(Penalty::Transient),
        }
    } else {
        ANSWER
    }
}

/// The upstream's hint for when to try again: `Retry-After` in seconds or
/// as an HTTP date, else OpenAI's `x-ratelimit-reset-requests` and
/// Anthropic's `anthropic-ratelimit-requests-reset`. Capped at one hour
/// so a bogus header cannot park a key for days.
#[must_use]
pub fn retry_after<'h>(header: &impl Fn(&str) -> Option<&'h str>) -> Option<Duration> {
    const CAP: Duration = Duration::from_secs(3600);
    let get = |n: &str| header(n).map(str::trim);
    let d = get("retry-after-ms")
        .and_then(|v| v.parse::<f64>().ok())
        .map(|ms| Duration::from_secs_f64(ms.max(0.0) / 1000.0))
        .or_else(|| get("retry-after").and_then(parse_retry_after))
        .or_else(|| get("x-ratelimit-reset-requests").and_then(parse_openai_reset))
        .or_else(|| get("anthropic-ratelimit-requests-reset").and_then(parse_http_or_rfc3339))?;
    Some(d.min(CAP))
}

/// `Retry-After`: delay seconds, or an HTTP date.
fn parse_retry_after(v: &str) -> Option<Duration> {
    if let Ok(secs) = v.parse::<f64>() {
        return (secs >= 0.0).then(|| Duration::from_secs_f64(secs));
    }
    parse_http_or_rfc3339(v)
}

/// OpenAI's reset durations: `1s`, `6m0s`, `20ms`, `1h2m3.5s`.
fn parse_openai_reset(v: &str) -> Option<Duration> {
    let mut total = 0f64;
    let mut num = String::new();
    let mut chars = v.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        let scale = match c {
            'h' => 3600.0,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                0.001
            }
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
        total += n * scale;
        any = true;
    }
    (any && num.is_empty()).then(|| Duration::from_secs_f64(total))
}

/// An absolute time, as an HTTP date or RFC 3339, turned into a delay.
fn parse_http_or_rfc3339(v: &str) -> Option<Duration> {
    let at = httpdate_or_rfc3339(v)?;
    Some(
        at.duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    )
}

fn httpdate_or_rfc3339(v: &str) -> Option<std::time::SystemTime> {
    use chrono::{DateTime, Utc};
    DateTime::parse_from_rfc2822(v)
        .or_else(|_| DateTime::parse_from_rfc3339(v))
        .ok()
        .map(|d| std::time::SystemTime::from(d.with_timezone(&Utc)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Debug)]
    struct Ch {
        id: i64,
        name: &'static str,
        key: i64,
    }

    impl Ch {
        fn new(id: i64, name: &'static str, key: i64) -> Self {
            Self { id, name, key }
        }
    }

    impl Schedulable for Ch {
        fn id(&self) -> i64 {
            self.id
        }
        fn name(&self) -> &str {
            self.name
        }
        fn key_id(&self) -> i64 {
            self.key
        }
    }

    /// One plan target per `(upstream id, key id)`.
    fn targets(chs: &[(i64, i64)]) -> Vec<(Arc<Ch>, Protocol)> {
        chs.iter()
            .map(|&(id, key)| (Arc::new(Ch::new(id, "c", key)), Protocol::OpenAiChat))
            .collect()
    }

    fn cands(chs: &[(&'static str, i64, u32)]) -> Candidates<Ch> {
        Candidates::new(
            chs.iter()
                .zip(0..)
                .map(|(&(name, priority, weight), i)| {
                    (Arc::new(Ch::new(i, name, i)), Place { priority, weight })
                })
                .collect(),
        )
    }

    fn key_ids(plan: Plan<Ch>) -> Vec<i64> {
        plan.into_iter().map(|a| a.key_id()).collect()
    }

    #[test]
    fn a_upstream_in_several_groups_takes_its_best_place() {
        let at = |priority, weight| Place { priority, weight };
        assert_eq!(Place::best([at(1, 5), at(9, 1), at(9, 3)]), Some(at(9, 3)));
        assert_eq!(Place::best([]), None);
    }

    #[test]
    fn plan_puts_cooling_upstreams_last_soonest_first() {
        let health = Health::default();
        health.failure(1, Penalty::Rejected);
        health.failure(2, Penalty::Transient);
        let plan = Plan::new(targets(&[(1, 1), (2, 2), (3, 3)]), &health);
        // Healthy upstream 3 first; then 2 (5 s left) before 1 (30 min).
        assert_eq!(key_ids(plan), [3, 2, 1]);
    }

    #[test]
    fn a_plan_tries_each_upstream_once_in_the_given_order() {
        let health = Health::default();
        let plan = Plan::new(targets(&[(1, 10), (2, 20), (3, 30)]), &health);
        assert_eq!(key_ids(plan), [10, 20, 30]);
    }

    #[test]
    fn a_tripped_upstream_goes_after_healthy_ones_before_cooling_keys() {
        let health = Health::default();
        let a = Arc::new(Ch::new(1, "a", 10));
        let b = Arc::new(Ch::new(2, "b", 20));
        let c = Arc::new(Ch::new(3, "c", 30));
        for _ in 0..6 {
            health.record(1, false);
        }
        health.failure(20, Penalty::Transient);
        let plan = Plan::new(
            vec![
                (a, Protocol::OpenAiChat),
                (b, Protocol::OpenAiChat),
                (c, Protocol::OpenAiChat),
            ],
            &health,
        );
        assert_eq!(key_ids(plan), [30, 10, 20]);
    }

    #[test]
    fn a_healthy_bound_key_goes_first() {
        let health = Health::default();
        let a = Arc::new(Ch::new(1, "a", 10));
        let b = Arc::new(Ch::new(2, "b", 20));
        let targets = || {
            vec![
                (a.clone(), Protocol::OpenAiChat),
                (b.clone(), Protocol::OpenAiChat),
            ]
        };
        let bound = Binding {
            upstream: 2,
            key: 20,
        };
        let mut plan = Plan::new(targets(), &health);
        plan.stick(bound, &health);
        assert!(plan.sticky());
        assert_eq!(plan.attempts()[0].key_id(), 20);
        // Not while it cools: the plan stays as scheduled.
        health.failure(20, Penalty::Transient);
        let mut plan = Plan::new(targets(), &health);
        plan.stick(bound, &health);
        assert!(!plan.sticky());
        assert_ne!(plan.attempts()[0].key_id(), 20);
        // A binding the plan does not have is ignored.
        let mut plan = Plan::new(targets(), &health);
        plan.stick(
            Binding {
                upstream: 9,
                key: 99,
            },
            &health,
        );
        assert!(!plan.sticky());
    }

    #[test]
    fn conversions_never_include_the_client_protocol() {
        for p in Protocol::ALL {
            let order = fallback_order(p);
            assert_eq!(order.len(), if p.is_non_conversation() { 0 } else { 3 });
            assert!(!order.contains(&p));
        }
    }

    fn order(c: &Candidates<Ch>, roll: u64, load: &dyn Fn(&Ch) -> Load) -> Vec<&'static str> {
        c.in_order(roll, load).map(|c| c.name).collect()
    }

    fn firsts(c: &Candidates<Ch>, n: u64) -> HashMap<&'static str, usize> {
        let mut out = HashMap::new();
        for roll in 0..n {
            *out.entry(order(c, roll, &|_| Load::IDLE)[0]).or_default() += 1;
        }
        out
    }

    #[test]
    fn failover_order_walks_levels_after_the_weighted_pick() {
        let c = cands(&[("a", 5, 1), ("b", 5, 1), ("low", 1, 1)]);
        for roll in 0..4 {
            let o = order(&c, roll, &|_| Load::IDLE);
            assert_eq!(o.len(), 3);
            assert_eq!(o[2], "low", "lower level only after the first");
            assert_ne!(o[0], o[1]);
        }
    }

    #[test]
    fn weights_split_traffic() {
        let p = firsts(&cands(&[("a", 0, 3), ("b", 0, 1)]), 400);
        assert_eq!((p["a"], p["b"]), (300, 100));
    }

    #[test]
    fn standby_upstreams_go_after_the_weighted_ones_of_their_level() {
        let c = cands(&[("main", 5, 2), ("standby", 5, 0), ("low", 1, 2)]);
        // Even busier than standby, the weighted upstream goes first; the
        // standby one before the next level.
        let load = |ch: &Ch| Load::of(u32::from(ch.name == "main") * 3, Some(4), false);
        for roll in 0..8 {
            assert_eq!(
                order(&c, roll, &load),
                ["main", "standby", "low"],
                "roll {roll}"
            );
        }
    }

    #[test]
    fn the_first_level_lists_who_takes_traffic_with_their_weights() {
        let names = |c: &Candidates<Ch>| -> Vec<(&str, u32)> {
            c.first_level().iter().map(|(u, w)| (u.name, *w)).collect()
        };
        let c = cands(&[
            ("main", 5, 4),
            ("light", 5, 1),
            ("standby", 5, 0),
            ("low", 1, 2),
        ]);
        assert_eq!(
            names(&c),
            [("light", 1), ("main", 4)],
            "by name; standby left out"
        );
        // A level of standby upstreams alone is still where traffic goes.
        let c = cands(&[("a", 5, 0), ("b", 5, 0)]);
        assert_eq!(names(&c), [("a", 0), ("b", 0)]);
        assert!(cands(&[]).first_level().is_empty());
    }

    #[test]
    fn zero_weights_fall_back_to_round_robin() {
        let p = firsts(&cands(&[("a", 0, 0), ("b", 0, 0)]), 10);
        assert_eq!((p["a"], p["b"]), (5, 5));
    }

    #[test]
    fn the_least_loaded_upstream_of_a_level_goes_first() {
        let c = cands(&[("a", 5, 3), ("b", 5, 1), ("low", 1, 1)]);
        // `a` has 3x the weight, but is half full: `b` goes first every
        // time, and the lower level still comes last.
        let load = |ch: &Ch| Load::of(u32::from(ch.name == "a") * 2, Some(4), false);
        for roll in 0..8 {
            assert_eq!(order(&c, roll, &load), ["b", "a", "low"], "roll {roll}");
        }
        // An upstream at its session limit goes after one that is busier
        // but can take sessions.
        let load = |ch: &Ch| Load {
            sessions_full: ch.name == "b",
            per_mille: if ch.name == "a" { 900 } else { 0 },
        };
        assert_eq!(order(&c, 0, &load), ["a", "b", "low"]);
    }

    #[test]
    fn load_is_per_mille_of_the_limit() {
        assert_eq!(Load::of(3, Some(4), false).per_mille, 750);
        assert_eq!(Load::of(9, None, false), Load::IDLE, "no limit: idle");
        assert!(Load::of(0, None, true) > Load::of(100, Some(1), false));
    }

    fn h<'a>(pairs: &'a [(&'static str, &'a str)]) -> impl Fn(&str) -> Option<&'a str> {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
    }

    fn v(code: u16) -> Verdict {
        of_status(code, |_| None)
    }

    #[test]
    fn missing_models_are_recognised_by_vendor() {
        let yes = [
            (
                404,
                r#"{"error":{"message":"The model `gpt-5` does not exist or you do not have access to it.","type":"invalid_request_error","code":"model_not_found"}}"#,
            ),
            (
                404,
                r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-opus-9"}}"#,
            ),
            (
                404,
                r#"{"error":{"code":404,"message":"models/gemini-9 is not found for API version v1beta","status":"NOT_FOUND"}}"#,
            ),
            (400, r#"{"error":{"message":"Model Not Exist"}}"#),
            (
                403,
                r#"{"error":{"message":"You do not have access to model qwen-max"}}"#,
            ),
            (400, "unsupported model: foo"),
        ];
        for (status, body) in yes {
            assert!(lacks_model(status, body), "{status} {body}");
        }
        let no = [
            (
                400,
                r#"{"error":{"message":"max_tokens must be positive"}}"#,
            ),
            (404, "Not Found"),
            (401, r#"{"error":{"code":"model_not_found"}}"#),
            (500, "model not found"),
            (403, r#"{"error":{"message":"Your account is suspended"}}"#),
        ];
        for (status, body) in no {
            assert!(!lacks_model(status, body), "{status} {body}");
        }
    }

    #[test]
    fn upstreams_lacking_the_model_go_last() {
        let health = Health::default();
        health.lacks_model(1, "m");
        health.failure(2, Penalty::Transient);
        let chs = [(1, 1), (2, 2), (3, 3)];
        let plan = Plan::for_model(targets(&chs), &health, Some("m"));
        assert_eq!(key_ids(plan), [3, 2, 1], "after cooling ones too");
        // Other models are not affected.
        let plan = Plan::for_model(targets(&chs), &health, Some("x"));
        assert_eq!(key_ids(plan)[2], 2);
    }

    #[test]
    fn status_policy() {
        assert_eq!(v(200), ANSWER);
        for code in [400, 404, 413, 422] {
            assert_eq!(v(code), ANSWER, "{code} is the request's fault");
        }
        for code in [401, 402, 403] {
            assert_eq!(v(code).penalty, Some(Penalty::Rejected), "{code}");
            assert!(v(code).retry);
        }
        for code in [408, 425, 500, 502, 503, 504, 529] {
            assert_eq!(v(code).penalty, Some(Penalty::Transient), "{code}");
            assert!(v(code).retry);
        }
        assert_eq!(v(501), ANSWER, "not implemented will not change");
    }

    #[test]
    fn rate_limits_honour_hints() {
        let r = of_status(429, h(&[("retry-after", "7")]));
        assert_eq!(r.penalty, Some(Penalty::Until(Duration::from_secs(7))));
        let r = of_status(429, |_| None);
        assert_eq!(r.penalty, Some(Penalty::Transient));
    }

    #[test]
    fn out_of_credit_is_a_refusal_not_a_rate_limit() {
        let openai = r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota"}}"#;
        let anthropic = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low"}}"#;
        assert_eq!(body_says(429, openai), BodySays::OutOfCredit);
        assert_eq!(body_says(400, anthropic), BodySays::OutOfCredit);
        assert_eq!(
            body_says(429, r#"{"error":"rate limited"}"#),
            BodySays::Nothing
        );
        assert_eq!(
            body_says(404, r#"{"error":"model gpt-x does not exist"}"#),
            BodySays::LacksModel
        );
        // A plain 429 backs off briefly; out of credit cools down for long.
        let v = of_status(429, |_| None);
        assert_eq!(v.penalty, Some(Penalty::Transient));
        let v = with_body(v, body_says(429, openai));
        assert_eq!((v.retry, v.penalty), (true, Some(Penalty::Rejected)));
        // A 400 is normally answered as is; out of credit tries another key.
        let v = with_body(of_status(400, |_| None), body_says(400, anthropic));
        assert_eq!((v.retry, v.penalty), (true, Some(Penalty::Rejected)));
    }

    #[test]
    fn transport_policy() {
        assert!(of_failure(true).retry);
        assert_eq!(of_failure(true).penalty, Some(Penalty::Transient));
        assert_eq!(of_failure(false), ANSWER);
    }

    #[test]
    fn retry_after_forms() {
        let d = |pairs: &[(&'static str, &str)]| retry_after(&h(pairs));
        assert_eq!(d(&[("retry-after", "3")]), Some(Duration::from_secs(3)));
        assert_eq!(
            d(&[("retry-after", "1.5")]),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            d(&[("retry-after-ms", "250")]),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            d(&[("retry-after", "99999")]),
            Some(Duration::from_secs(3600)),
            "capped"
        );
        assert_eq!(d(&[("retry-after", "-1")]), None);
        assert_eq!(d(&[("retry-after", "soon")]), None);
        assert_eq!(
            d(&[("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT")]),
            Some(Duration::ZERO),
            "a date in the past means now"
        );
        let future = (chrono::Utc::now() + chrono::Duration::seconds(30)).to_rfc2822();
        let got = d(&[("retry-after", &future)]).unwrap();
        assert!(
            got > Duration::from_secs(25) && got <= Duration::from_secs(30),
            "{got:?}"
        );
        assert_eq!(
            d(&[("x-ratelimit-reset-requests", "1m30s")]),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            d(&[("x-ratelimit-reset-requests", "20ms")]),
            Some(Duration::from_millis(20))
        );
        assert_eq!(d(&[("x-ratelimit-reset-requests", "1x")]), None);
        let at = (chrono::Utc::now() + chrono::Duration::seconds(10)).to_rfc3339();
        assert!(d(&[("anthropic-ratelimit-requests-reset", &at)]).is_some());
        assert_eq!(d(&[]), None);
    }
}
