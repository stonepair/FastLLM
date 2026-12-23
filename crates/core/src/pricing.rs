//! Model prices and what a request costs at them.
//!
//! Money is integer micro-USD (1 USD = 1 000 000) and token prices are
//! micro-USD per million tokens, so every sum is exact. Costs are computed
//! in 128 bits and rounded up to the next micro-USD, so no product
//! overflows and no request is free.
//!
//! A [`Price`] is a model's standard prices plus, optionally, long-context
//! tiers ([`PriceTier`]), service tiers ([`ServiceTierPrice`]), Anthropic's
//! fast-mode multiplier, audio and reasoning prices ([`Extras`]) and a web
//! search price. [`cost`] picks the row a request's [`Usage`] bills at and
//! sums it; [`Billed::resolve`] settles which service tier that is.

use fastllm_protocol::relay::{ServiceTier, SpeedTier, Usage};

mod off_peak;
pub use off_peak::OffPeakPrice;

/// One micro-USD per unit: 1 USD is this many.
pub const MICRO_USD: i64 = 1_000_000;

/// Characters per token when the upstream reports no usage: a common rule
/// of thumb for English and code. Estimated rows are marked as such.
const BYTES_PER_TOKEN: u64 = 4;

/// A model's price. Token prices are micro-USD per million tokens.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub model: String,
    pub input: i64,
    pub output: i64,
    /// `None` charges cache reads at the input price.
    pub cache_read: Option<i64>,
    /// `None` charges cache writes at the input price.
    pub cache_write: Option<i64>,
    /// Cache writes with long retention (Anthropic's 1-hour cache, OpenAI's
    /// 12-hour retention). `None` charges them at the cache write price.
    pub cache_write_long: Option<i64>,
    /// Flat micro-USD per request, on top of the token cost.
    pub per_request: i64,
    /// Long-context tiers, by ascending `above_tokens`.
    pub tiers: Vec<PriceTier>,
    /// Prices for the non-standard service tiers the model offers.
    pub service_tiers: Vec<ServiceTierPrice>,
    /// Anthropic fast mode: every price times this, in parts per million.
    /// `None`: fast mode is not priced.
    pub fast_ratio: Option<i64>,
    /// Audio and reasoning prices of the standard row.
    pub extras: Extras,
    /// micro-USD per web search; `None`: web search is not priced, and
    /// requests that turn it on are refused.
    pub web_search: Option<i64>,
    /// Gemini 2.x: one charge per grounded request, however many queries
    /// it ran.
    pub web_search_per_request: bool,
    /// The catalog's alternative rates during DeepSeek's off-peak hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_peak: Option<Box<OffPeakPrice>>,
}

/// Prices some models set apart from text, on every row of token prices.
/// `None`: the row's text price (input, cache read, output).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extras {
    pub input_audio: Option<i64>,
    pub output_audio: Option<i64>,
    pub cache_read_audio: Option<i64>,
    pub reasoning: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_image: Option<i64>,
}

impl Extras {
    pub(crate) fn has_image_rates(self) -> bool {
        self.input_image.is_some() || self.output_image.is_some() || self.cache_read_image.is_some()
    }

    pub(crate) fn values(self) -> impl Iterator<Item = i64> {
        [
            self.input_audio,
            self.output_audio,
            self.cache_read_audio,
            self.reasoning,
            self.input_image,
            self.output_image,
            self.cache_read_image,
        ]
        .into_iter()
        .flatten()
    }
}

/// A model's prices at one non-standard service tier: a full set, like
/// the standard prices, with long-context tiers of its own.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceTierPrice {
    pub tier: ServiceTier,
    pub input: i64,
    pub output: i64,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
    pub cache_write_long: Option<i64>,
    pub extras: Extras,
    pub tiers: Vec<PriceTier>,
}

/// Prices for requests whose input is above `above_tokens`. They replace
/// every token price of the base [`Price`]; missing cache prices fall back
/// within the tier, as in the base price.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceTier {
    pub above_tokens: i64,
    pub input: i64,
    pub output: i64,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
    pub cache_write_long: Option<i64>,
    pub extras: Extras,
}

impl PriceTier {
    fn values(&self) -> impl Iterator<Item = i64> {
        [self.input, self.output]
            .into_iter()
            .chain(self.cache_read)
            .chain(self.cache_write)
            .chain(self.cache_write_long)
            .chain(self.extras.values())
    }
}

/// Why a list of long-context tiers cannot be stored, if it cannot.
fn invalid_tiers(model: &str, tiers: &[PriceTier]) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    for t in tiers {
        if t.above_tokens <= 0 {
            return Some(format!("tier threshold for `{model}` must be positive"));
        }
        if !seen.insert(t.above_tokens) {
            return Some(format!(
                "`{model}` has two tiers above {} tokens",
                t.above_tokens
            ));
        }
    }
    None
}

impl Price {
    pub(crate) fn has_image_rates(&self) -> bool {
        self.extras.has_image_rates()
            || self.tiers.iter().any(|tier| tier.extras.has_image_rates())
            || self.service_tiers.iter().any(|service| {
                service.extras.has_image_rates()
                    || service
                        .tiers
                        .iter()
                        .any(|tier| tier.extras.has_image_rates())
            })
    }

    /// Resolves the token rates once, at the time a request is admitted.
    #[must_use]
    pub fn effective_at(&self, at: chrono::DateTime<chrono::Utc>) -> std::borrow::Cow<'_, Self> {
        let Some(off_peak) = self.off_peak.as_ref().filter(|rates| rates.applies(at)) else {
            return std::borrow::Cow::Borrowed(self);
        };
        let mut effective = self.clone();
        effective.input = off_peak.input;
        effective.output = off_peak.output;
        effective.cache_read = Some(off_peak.cache_read);
        effective.off_peak = None;
        std::borrow::Cow::Owned(effective)
    }

    /// Why this price is not valid, if it is not: a negative price, a
    /// non-positive fast ratio or tier threshold, a duplicate tier, or a
    /// service tier named `standard`.
    #[must_use]
    pub fn invalid(&self) -> Option<String> {
        let model = self.model.trim();
        if model.is_empty() {
            return Some("model name is empty".into());
        }
        let base = [self.input, self.output, self.per_request]
            .into_iter()
            .chain(self.cache_read)
            .chain(self.cache_write)
            .chain(self.cache_write_long)
            .chain(self.extras.values())
            .chain(self.web_search);
        let tiers = self.tiers.iter().flat_map(PriceTier::values);
        let service = self.service_tiers.iter().flat_map(|t| {
            [t.input, t.output]
                .into_iter()
                .chain(t.cache_read)
                .chain(t.cache_write)
                .chain(t.cache_write_long)
                .chain(t.extras.values())
                .chain(t.tiers.iter().flat_map(PriceTier::values))
        });
        if base.chain(tiers).chain(service).any(|v| v < 0) {
            return Some(format!("prices for `{model}` cannot be negative"));
        }
        if self.fast_ratio.is_some_and(|r| r <= 0) {
            return Some(format!("fast ratio for `{model}` must be positive"));
        }
        if self
            .off_peak
            .as_ref()
            .is_some_and(|rates| !rates.valid_for(self))
        {
            return Some(format!("invalid off-peak rates or calendar for `{model}`"));
        }
        let mut seen = std::collections::HashSet::new();
        for t in &self.service_tiers {
            if t.tier == ServiceTier::Standard {
                return Some(format!(
                    "standard prices for `{model}` go in the price itself"
                ));
            }
            if !seen.insert(t.tier) {
                return Some(format!("`{model}` has two {} prices", t.tier.as_str()));
            }
        }
        std::iter::once(&self.tiers)
            .chain(self.service_tiers.iter().map(|t| &t.tiers))
            .find_map(|tiers| invalid_tiers(model, tiers))
    }
}

/// The tier a request is billed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Billed {
    Tier(ServiceTier),
    /// Anthropic fast mode.
    Fast,
}

impl Billed {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tier(t) => t.as_str(),
            Self::Fast => "fast",
        }
    }

    /// The tier to bill: what was asked for, unless the upstream reports
    /// serving it differently. A report of a cheaper tier lowers the bill
    /// (OpenAI answers `priority` with `default` when out of capacity,
    /// Anthropic `fast` with `standard`); a report of a dearer one is
    /// believed only when the request left the choice to the upstream
    /// (`auto`, or no tier at all), so a client is never billed for more
    /// than it asked. sub2api settles the same way.
    #[must_use]
    pub fn resolve(requested: SpeedTier, reported: SpeedTier) -> Self {
        if requested.fast == Some(true) && reported.fast != Some(false) {
            return Self::Fast;
        }
        let tier = match (requested.service_tier, reported.service_tier) {
            (Some(asked), Some(served)) => asked.min(served),
            (Some(asked), None) => asked,
            (None, served) => served.unwrap_or(ServiceTier::Standard),
        };
        Self::Tier(tier)
    }
}

/// Token prices for one request, after picking the service tier and the
/// long-context tier.
struct Rates {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_long: i64,
    input_audio: i64,
    output_audio: i64,
    cache_read_audio: i64,
    reasoning: i64,
    input_image: i64,
    output_image: i64,
    cache_read_image: i64,
}

/// One set of token prices as stored: the standard prices, or one service
/// tier's, or one long-context tier of either.
#[derive(Clone, Copy)]
struct Row {
    input: i64,
    output: i64,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
    cache_write_long: Option<i64>,
    extras: Extras,
}

impl Rates {
    /// The prices of `tier`, then those of its highest long-context tier
    /// the request's input is above. A long-context tier replaces every
    /// token price; a missing price falls back within the same row (cache
    /// read and write to its input, long cache write to its cache write,
    /// audio to the text price, reasoning to output), never to a cheaper
    /// row. `None` when `tier` is not standard and the model has no prices
    /// for it.
    fn of(price: &Price, usage: &Usage, tier: ServiceTier) -> Option<Self> {
        let (base, tiers): (Row, &[PriceTier]) = match tier {
            ServiceTier::Standard => (
                Row {
                    input: price.input,
                    output: price.output,
                    cache_read: price.cache_read,
                    cache_write: price.cache_write,
                    cache_write_long: price.cache_write_long,
                    extras: price.extras,
                },
                &price.tiers,
            ),
            t => {
                let s = price.service_tiers.iter().find(|s| s.tier == t)?;
                (
                    Row {
                        input: s.input,
                        output: s.output,
                        cache_read: s.cache_read,
                        cache_write: s.cache_write,
                        cache_write_long: s.cache_write_long,
                        extras: s.extras,
                    },
                    &s.tiers,
                )
            }
        };
        let input_tokens = i64::try_from(usage.total_input()).unwrap_or(i64::MAX);
        let r = tiers
            .iter()
            .filter(|t| input_tokens > t.above_tokens)
            .max_by_key(|t| t.above_tokens)
            .map_or(base, |t| Row {
                input: t.input,
                output: t.output,
                cache_read: t.cache_read,
                cache_write: t.cache_write,
                cache_write_long: t.cache_write_long,
                extras: t.extras,
            });
        let cache_read = r.cache_read.unwrap_or(r.input);
        let cache_write = r.cache_write.unwrap_or(r.input);
        Some(Self {
            input: r.input,
            output: r.output,
            cache_read,
            cache_write,
            cache_write_long: r.cache_write_long.unwrap_or(cache_write),
            input_audio: r.extras.input_audio.unwrap_or(r.input),
            output_audio: r.extras.output_audio.unwrap_or(r.output),
            cache_read_audio: r.extras.cache_read_audio.unwrap_or(cache_read),
            reasoning: r.extras.reasoning.unwrap_or(r.output),
            input_image: r.extras.input_image.unwrap_or(r.input),
            output_image: r.extras.output_image.unwrap_or(r.output),
            cache_read_image: r.extras.cache_read_image.unwrap_or(cache_read),
        })
    }
}

/// Whether `price` can bill a request at `billed`.
#[must_use]
pub fn prices_tier(price: &Price, billed: Billed) -> bool {
    match billed {
        Billed::Fast => price.fast_ratio.is_some(),
        Billed::Tier(ServiceTier::Standard) => true,
        Billed::Tier(t) => price.service_tiers.iter().any(|s| s.tier == t),
    }
}

/// The micro-USD cost of `usage` at `price` and `billed`, times
/// `ratio_ppm` (parts per million). Rounded up to the next micro-USD so
/// tiny requests are never free, and computed in 128 bits so no product
/// can overflow. `None` when the model has no prices for `billed`.
///
/// Web searches cost `price.web_search` each (once per request for
/// Gemini 2.x); a model without a search price bills none, but such
/// requests are refused before they are sent (the server's ledger checks).
#[must_use]
pub fn cost(price: &Price, usage: &Usage, billed: Billed, ratio_ppm: i64) -> Option<i64> {
    cost_with_fx(price, usage, billed, ratio_ppm, None)
}

pub(crate) fn cost_with_fx(
    price: &Price,
    usage: &Usage,
    billed: Billed,
    ratio_ppm: i64,
    cny_per_usd_micros: Option<std::num::NonZeroU32>,
) -> Option<i64> {
    let ppm = |v: i64| u128::try_from(v).unwrap_or(0);
    let per_m = |tokens: u64, price_per_m: i64| u128::from(tokens) * ppm(price_per_m);
    let (tier, fast_ppm) = match billed {
        Billed::Tier(t) => (t, 1_000_000),
        // Fast mode multiplies the standard prices.
        Billed::Fast => (ServiceTier::Standard, price.fast_ratio?),
    };
    let r = Rates::of(price, usage, tier)?;
    let long = usage.cache_write_long.min(usage.cache_write);
    // Audio is a part of input, cache read and output; the parsers cap it.
    let audio_in = usage.audio_input.min(usage.input);
    let audio_cached = usage.audio_cache_read.min(usage.cache_read);
    let audio_out = usage.audio_output.min(usage.output);
    let image_in = usage.image_input.min(usage.input - audio_in);
    let image_cached = usage.image_cache_read.min(usage.cache_read - audio_cached);
    let image_out = usage.image_output.min(usage.output - audio_out);
    // micro-USD per million tokens, times tokens: divide by 1e6 once.
    let token_cost = per_m(usage.input - audio_in - image_in, r.input)
        + per_m(audio_in, r.input_audio)
        + per_m(image_in, r.input_image)
        + per_m(usage.cache_read - audio_cached - image_cached, r.cache_read)
        + per_m(audio_cached, r.cache_read_audio)
        + per_m(image_cached, r.cache_read_image)
        + per_m(usage.cache_write - long, r.cache_write)
        + per_m(long, r.cache_write_long)
        + per_m(usage.output - audio_out - image_out, r.output)
        + per_m(audio_out, r.output_audio)
        + per_m(image_out, r.output_image)
        + per_m(usage.reasoning, r.reasoning);
    // Fast mode scales the token cost only: the flat per-request price and
    // search fees are not token prices.
    let tokens = (token_cost * ppm(fast_ppm)).div_ceil(1_000_000_000_000);
    let searches = match (price.web_search, usage.web_searches) {
        (Some(_), 0) | (None, _) => 0,
        (Some(each), n) => {
            let n = if price.web_search_per_request { 1 } else { n };
            u128::from(n) * ppm(each)
        }
    };
    if let Some(fx) = cny_per_usd_micros {
        let original = token_cost
            .saturating_mul(ppm(fast_ppm))
            .saturating_add((ppm(price.per_request) + searches).saturating_mul(1_000_000_000_000));
        let Some(scaled) = original.checked_mul(ppm(ratio_ppm)) else {
            return Some(i64::MAX);
        };
        let usd = scaled.div_ceil(1_000_000_000_000 * u128::from(fx.get()));
        return Some(i64::try_from(usd).unwrap_or(i64::MAX));
    }
    let base = tokens + ppm(price.per_request) + searches;
    let scaled = base.saturating_mul(ppm(ratio_ppm)).div_ceil(1_000_000);
    Some(i64::try_from(scaled).unwrap_or(i64::MAX))
}

/// Token counts guessed from body sizes, for responses that reported no
/// usage.
#[must_use]
pub fn estimate(request_bytes: usize, response_bytes: u64) -> Usage {
    Usage {
        input: (request_bytes as u64).div_ceil(BYTES_PER_TOKEN),
        output: response_bytes.div_ceil(BYTES_PER_TOKEN),
        ..Usage::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_bills_image_text_and_cached_image_tokens_in_separate_buckets() {
        let price = Price {
            input: 500_000,
            output: 3_000_000,
            cache_read: Some(50_000),
            extras: Extras {
                input_image: Some(750_000),
                output_image: Some(60_000_000),
                cache_read_image: Some(250_000),
                ..Extras::default()
            },
            ..price()
        };
        let body = br#"{"usageMetadata":{
          "promptTokenCount":200,"cachedContentTokenCount":30,
          "candidatesTokenCount":1140,"thoughtsTokenCount":5,
          "promptTokensDetails":[{"modality":"IMAGE","tokenCount":100}],
          "cacheTokensDetails":[{"modality":"IMAGE","tokenCount":20}],
          "candidatesTokensDetails":[{"modality":"IMAGE","tokenCount":1120}]
        }}"#;
        let usage = fastllm_protocol::relay::response_usage(
            fastllm_protocol::relay::Protocol::Gemini,
            body,
        )
        .unwrap();
        assert_eq!(
            (
                usage.image_input,
                usage.image_cache_read,
                usage.image_output
            ),
            (80, 20, 1120)
        );
        assert_eq!(
            cost(
                &price,
                &usage,
                Billed::Tier(ServiceTier::Standard),
                1_000_000
            ),
            Some(67_386)
        );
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

    /// Gemini 2.5 Pro, from litellm's price file: $1.25 / $10 per M, and
    /// $2.50 / $15 for the whole request above 200k input tokens.
    fn gemini_25_pro() -> Price {
        Price {
            model: "gemini-2.5-pro".into(),
            input: 1_250_000,
            output: 10_000_000,
            cache_read: Some(125_000),
            cache_write: None,
            cache_write_long: None,
            per_request: 0,
            tiers: vec![tier(200_000, 2_500_000, 15_000_000, Some(250_000))],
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

    const STD: Billed = Billed::Tier(ServiceTier::Standard);

    #[test]
    fn long_context_tier_bills_the_whole_request() {
        let p = gemini_25_pro();
        // Exactly at the threshold is still the base tier: 200k x $1.25/M
        // + 1k x $10/M.
        let at = Usage {
            input: 200_000,
            output: 1000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &at, STD, 1_000_000).unwrap(), 250_000 + 10_000);
        // One token above: every token at the higher prices.
        let above = Usage {
            input: 200_001,
            output: 1000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &above, STD, 1_000_000).unwrap(), 500_003 + 15_000);
        // Cached tokens count toward the threshold, and are billed at the
        // tier's cache price: 150k uncached + 100k cached.
        let cached = Usage {
            input: 150_000,
            cache_read: 100_000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &cached, STD, 1_000_000).unwrap(), 375_000 + 25_000);
    }

    #[test]
    fn highest_crossed_tier_wins_and_missing_cache_price_stays_in_tier() {
        let p = Price {
            tiers: vec![
                tier(272_000, 5_000_000, 22_500_000, Some(500_000)),
                tier(128_000, 4_000_000, 20_000_000, None),
            ],
            ..price()
        };
        let mid = Usage {
            input: 100_000,
            cache_read: 100_000,
            ..Usage::default()
        };
        // 128k tier, with no cache price: cache reads fall back to the
        // tier's input price ($4), not the base cache price ($0.30).
        assert_eq!(cost(&p, &mid, STD, 1_000_000).unwrap(), 400_000 + 400_000);
        let high = Usage {
            input: 300_000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &high, STD, 1_000_000).unwrap(), 1_500_000);
    }

    #[test]
    fn service_tiers_have_their_own_prices() {
        let p = gpt_54();
        let u = Usage {
            input: 1_000_000,
            output: 100_000,
            ..Usage::default()
        };
        let at = |t| cost(&p, &u, Billed::Tier(t), 1_000_000);
        // 1M input + 100k output, above 272k: each tier's long-context
        // prices.
        assert_eq!(at(ServiceTier::Standard), Some(5_000_000 + 2_250_000));
        assert_eq!(at(ServiceTier::Flex), Some(2_500_000 + 1_125_000));
        assert_eq!(at(ServiceTier::Priority), Some(5_000_000 + 3_000_000));
        assert_eq!(at(ServiceTier::Ultrafast), None, "not offered");
        let short = Usage {
            input: 1000,
            ..Usage::default()
        };
        assert_eq!(
            cost(&p, &short, Billed::Tier(ServiceTier::Priority), 1_000_000),
            Some(5_000)
        );
    }

    #[test]
    fn fast_mode_multiplies_token_prices() {
        // Claude Opus 5.5 from litellm: fast is 2x.
        let p = Price {
            fast_ratio: Some(2_000_000),
            per_request: 7,
            ..price()
        };
        let u = Usage {
            input: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &u, Billed::Fast, 1_000_000), Some(6_000_007));
        assert_eq!(cost(&price(), &u, Billed::Fast, 1_000_000), None);
    }

    #[test]
    fn billed_tier_never_exceeds_the_request() {
        use ServiceTier::{Flex, Priority, Standard};
        let none = SpeedTier::default();
        let r = Billed::resolve;
        assert_eq!(r(none, none), Billed::Tier(Standard));
        assert_eq!(r(tier_of(Priority), none), Billed::Tier(Priority));
        // Out of priority capacity, OpenAI serves at default.
        assert_eq!(
            r(tier_of(Priority), tier_of(Standard)),
            Billed::Tier(Standard)
        );
        // A dearer report than requested is not believed.
        assert_eq!(r(tier_of(Flex), tier_of(Priority)), Billed::Tier(Flex));
        // `auto` (no tier asked): what the upstream used.
        assert_eq!(r(none, tier_of(Priority)), Billed::Tier(Priority));
        assert_eq!(r(none, tier_of(Flex)), Billed::Tier(Flex));
        let fast = SpeedTier {
            service_tier: None,
            fast: Some(true),
        };
        let standard_speed = SpeedTier {
            service_tier: None,
            fast: Some(false),
        };
        assert_eq!(r(fast, none), Billed::Fast);
        assert_eq!(r(fast, standard_speed), Billed::Tier(Standard));
        // Fast is never billed unless asked for.
        assert_eq!(r(none, fast), Billed::Tier(Standard));
    }

    #[test]
    fn long_cache_writes_use_their_own_price() {
        // Claude Sonnet 4.5: $3.75/M for 5-minute writes, $6/M for 1-hour.
        let p = Price {
            cache_write: Some(3_750_000),
            cache_write_long: Some(6_000_000),
            ..price()
        };
        let u = Usage {
            cache_write: 1_000_000,
            cache_write_long: 400_000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &u, STD, 1_000_000).unwrap(), 2_250_000 + 2_400_000);
        // Without a long price they cost the normal write price.
        let plain = Price {
            cache_write: Some(3_750_000),
            ..price()
        };
        assert_eq!(cost(&plain, &u, STD, 1_000_000).unwrap(), 3_750_000);
        // A bogus split larger than the total is capped.
        let bogus = Usage {
            cache_write: 10,
            cache_write_long: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &bogus, STD, 1_000_000).unwrap(), 60);
    }

    #[test]
    fn cost_per_token_kind() {
        let u = Usage {
            input: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(
            cost(&price(), &u, STD, 1_000_000).unwrap(),
            3_000_000,
            "1M input = $3"
        );
        let u = Usage {
            output: 1000,
            reasoning: 1000,
            ..Usage::default()
        };
        assert_eq!(
            cost(&price(), &u, STD, 1_000_000).unwrap(),
            30_000,
            "reasoning billed as output"
        );
        let u = Usage {
            cache_read: 1_000_000,
            cache_write: 1_000_000,
            ..Usage::default()
        };
        // Cache reads at their own price, writes fall back to input.
        assert_eq!(
            cost(&price(), &u, STD, 1_000_000).unwrap(),
            300_000 + 3_000_000
        );
    }

    #[test]
    fn cost_rounds_up_and_scales() {
        let one = Usage {
            input: 1,
            ..Usage::default()
        };
        assert_eq!(
            cost(&price(), &one, STD, 1_000_000).unwrap(),
            3,
            "1 token at $3/M is 3 micro-USD"
        );
        let cheap = Price {
            input: 100, // $0.0001 / M
            ..price()
        };
        assert_eq!(
            cost(&cheap, &one, STD, 1_000_000).unwrap(),
            1,
            "rounded up: never free"
        );
        let u = Usage {
            input: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(
            cost(&price(), &u, STD, 1_200_000).unwrap(),
            3_600_000,
            "1.2x group"
        );
        assert_eq!(cost(&price(), &u, STD, 0).unwrap(), 0, "a free group");
        let flat = Price {
            per_request: 10_000,
            ..price()
        };
        assert_eq!(
            cost(&flat, &Usage::default(), STD, 1_000_000).unwrap(),
            10_000
        );
        let huge = Usage {
            input: u64::MAX,
            output: u64::MAX,
            ..Usage::default()
        };
        assert_eq!(
            cost(&price(), &huge, STD, 1_000_000).unwrap(),
            i64::MAX,
            "saturates"
        );
    }

    #[test]
    fn audio_reasoning_and_searches_have_their_own_prices() {
        // gpt-4o-audio-preview from litellm: text $2.50/$10, audio $40/$80.
        let p = Price {
            input: 2_500_000,
            output: 10_000_000,
            cache_read: None,
            extras: Extras {
                input_audio: Some(40_000_000),
                output_audio: Some(80_000_000),
                ..Extras::default()
            },
            ..price()
        };
        let u = Usage {
            input: 1_000_000,
            audio_input: 250_000,
            output: 100_000,
            audio_output: 50_000,
            ..Usage::default()
        };
        // 750k text in, 250k audio in, 50k text out, 50k audio out.
        assert_eq!(
            cost(&p, &u, STD, 1_000_000),
            Some(1_875_000 + 10_000_000 + 500_000 + 4_000_000)
        );
        // Cached audio falls back to the cache read price (here: input).
        let cached = Usage {
            cache_read: 1_000_000,
            audio_cache_read: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(cost(&p, &cached, STD, 1_000_000), Some(2_500_000));

        // qwen-turbo: reasoning at $0.50/M against $0.20/M output.
        let qwen = Price {
            input: 50_000,
            output: 200_000,
            extras: Extras {
                reasoning: Some(500_000),
                ..Extras::default()
            },
            ..price()
        };
        let thought = Usage {
            output: 1_000_000,
            reasoning: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(cost(&qwen, &thought, STD, 1_000_000), Some(700_000));

        // Claude: $10 per 1000 searches; Gemini 2.x: once per request.
        let search = Usage {
            web_searches: 3,
            ..Usage::default()
        };
        let claude = Price {
            web_search: Some(10_000),
            ..price()
        };
        assert_eq!(cost(&claude, &search, STD, 1_000_000), Some(30_000));
        let gemini = Price {
            web_search: Some(35_000),
            web_search_per_request: true,
            off_peak: None,
            ..price()
        };
        assert_eq!(cost(&gemini, &search, STD, 1_000_000), Some(35_000));
        // Fast mode doubles tokens, not searches; group ratios scale both.
        let fast = Price {
            fast_ratio: Some(2_000_000),
            ..claude.clone()
        };
        let both = Usage {
            input: 1_000_000,
            web_searches: 1,
            ..Usage::default()
        };
        assert_eq!(cost(&fast, &both, Billed::Fast, 1_000_000), Some(6_010_000));
        assert_eq!(cost(&claude, &both, STD, 2_000_000), Some(6_020_000));
    }

    #[test]
    fn estimates_round_up() {
        let u = estimate(10, 1);
        assert_eq!((u.input, u.output), (3, 1));
    }
}
