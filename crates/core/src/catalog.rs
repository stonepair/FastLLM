//! Versioned model prices and display metadata published by the website.
//!
//! The gateway stores applied revisions locally for offline billing.
//! Administrator prices take precedence over the installed catalog.

use std::collections::HashMap;

use crate::pricing::{OffPeakPrice, Price};
use fastllm_protocol::relay::ServiceTier;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod batch;
pub use batch::{BatchRate, batch_rates};

/// Looks up an upstream model ID, then tries its last path segment for IDs
/// such as `models/gemini-2.5-pro`.
#[must_use]
pub fn release_date_of<'a>(dates: &'a HashMap<String, String>, model: &str) -> Option<&'a str> {
    dates
        .get(model)
        .or_else(|| model.rsplit_once('/').and_then(|(_, name)| dates.get(name)))
        .map(String::as_str)
}

/// What the catalog says about a model besides its prices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub price_setter: Option<String>,
    pub release_date: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// Display prices for DeepSeek's standalone Search and Fetch endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_prices: Option<DeepSeekToolPrices>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch_rates: Vec<BatchRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_evidence: Option<PriceEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cny_quote: Option<CnyQuote>,
}

/// Original RMB rates with the reference rate used at request admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CnyQuote {
    /// Millionths of CNY per USD.
    pub cny_per_usd_micros: u32,
    pub rate_date: String,
    pub rate_source: String,
    pub price_source: String,
    /// Same units as Price, denominated in CNY.
    pub rates: Price,
}

/// Provenance for the published model price, including any second-source check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceEvidence {
    pub litellm_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_dev: Option<PriceComparison>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceComparison {
    /// Exact provider and model keys in Models.dev.
    pub provider: String,
    pub model: String,
    pub result: ComparisonResult,
    /// Explicit primary rates for fields quoted by both sources.
    pub primary_rates: std::collections::BTreeMap<String, i64>,
    /// Explicit secondary rates in micro-USD per million tokens.
    pub rates: std::collections::BTreeMap<String, i64>,
    /// Fields present in both sources that disagree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<String>,
    /// Missing fields filled from the matching provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supplemented: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonResult {
    Match,
    Conflict,
    OffPeak,
    Incomplete,
}

/// Micro-USD per thousand successful requests to the standalone endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeepSeekToolPrices {
    pub search: i64,
    pub fetch: i64,
}

fn descriptions(text: &str) -> Result<HashMap<String, Info>, serde_json::Error> {
    serde_json::from_str(text)
}

/// A model and its display metadata in the public price feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub price: Price,
    pub info: Info,
}

/// Versioned public feed. The version identifies the model data independently
/// of when it was generated. All amounts use the ledger's integer units.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub schema: u32,
    pub version: String,
    pub date: String,
    pub models: Vec<Entry>,
}

impl Document {
    /// Converts the catalog generated from LiteLLM to the public format.
    ///
    /// # Errors
    /// Fails if the source data or publication date is invalid.
    pub fn from_litellm(text: &str, date: String) -> Result<Self, String> {
        let mut info = descriptions(text).map_err(|e| e.to_string())?;
        let source: HashMap<String, serde_json::Value> =
            serde_json::from_str(text).map_err(|e| e.to_string())?;
        let mut prices = parse(text, None).map_err(|e| e.to_string())?;
        prices.sort_unstable_by(|a, b| a.model.cmp(&b.model));
        for price in &mut prices {
            let row = &source[&price.model];
            let provider = row
                .get("litellm_provider")
                .and_then(serde_json::Value::as_str);
            if supports_deepseek_schedule(provider, &price.model)
                && let Some(rates) = row.get("off_peak_pricing")
            {
                price.off_peak = Some(Box::new(deepseek_off_peak(rates).ok_or_else(|| {
                    format!("invalid DeepSeek off-peak rates for `{}`", price.model)
                })?));
            }
        }
        let schema = if prices.iter().any(Price::has_image_rates) {
            3
        } else if prices.iter().any(|p| p.off_peak.is_some())
            || info.values().any(|info| {
                info.tool_prices.is_some()
                    || !info.batch_rates.is_empty()
                    || info.price_evidence.is_some()
            })
        {
            2
        } else {
            1
        };
        let models = prices
            .into_iter()
            .map(|price| Entry {
                info: info.remove(&price.model).unwrap_or_default(),
                price,
            })
            .collect();
        if !info.is_empty() {
            return Err("some generated entries have no valid price".into());
        }
        let mut document = Self {
            schema,
            version: String::new(),
            date,
            models,
        };
        document.version = document.content_version()?;
        document.validate()?;
        Ok(document)
    }

    /// Replaces matching model IDs, adds missing ones, and versions the resulting catalog.
    ///
    /// # Errors
    /// Fails if the resulting catalog is invalid.
    pub fn with_replacements(
        mut self,
        replacements: Vec<Entry>,
        date: String,
    ) -> Result<Self, String> {
        for entry in replacements {
            match self
                .models
                .binary_search_by(|old| old.price.model.cmp(&entry.price.model))
            {
                Ok(index) => self.models[index] = entry,
                Err(index) => self.models.insert(index, entry),
            }
        }
        self.date = date;
        self.version = self.content_version()?;
        self.validate()?;
        Ok(self)
    }

    fn content_version(&self) -> Result<String, String> {
        let json = serde_json::to_vec(&self.models).map_err(|e| e.to_string())?;
        Ok(hex::encode(Sha256::digest(json)))
    }

    /// Builds a feed for v2 readers, which cannot bill image token tariffs.
    ///
    /// # Errors
    /// Fails if the compatible catalog is empty or cannot be validated.
    pub fn legacy_v2(&self) -> Result<Self, String> {
        let mut legacy = Self {
            schema: 2,
            version: String::new(),
            date: self.date.clone(),
            models: self
                .models
                .iter()
                .filter(|entry| !entry.price.has_image_rates())
                .cloned()
                .collect(),
        };
        legacy.version = legacy.content_version()?;
        legacy.validate()?;
        Ok(legacy)
    }

    /// Validates a complete publication before it can be previewed or stored.
    ///
    /// # Errors
    /// Fails on an unsupported schema or invalid catalog contents.
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.schema, 1..=3) || self.models.is_empty() {
            return Err("unsupported or empty price catalog".into());
        }
        let date = chrono::NaiveDate::parse_from_str(&self.date, "%Y-%m-%d")
            .map_err(|_| "invalid price catalog date")?;
        if self.date.len() != 10 || date.to_string() != self.date {
            return Err("invalid price catalog date".into());
        }
        for entry in &self.models {
            let model = &entry.price.model;
            if model.len() > 255 || model.trim() != model || model.chars().any(char::is_control) {
                return Err(format!("invalid model ID in price catalog: {model:?}"));
            }
            if let Some(why) = entry.price.invalid() {
                return Err(why);
            }
            if let Some(quote) = &entry.info.cny_quote
                && (quote.cny_per_usd_micros == 0
                    || quote.rates.model != *model
                    || quote.rates.invalid().is_some()
                    || chrono::NaiveDate::parse_from_str(&quote.rate_date, "%Y-%m-%d").is_err()
                    || !quote.rate_source.starts_with("https://")
                    || !quote.price_source.starts_with("https://"))
            {
                return Err(format!("invalid CNY quote for `{model}`"));
            }
            if entry.price.has_image_rates() && self.schema < 3 {
                return Err(format!("unsupported image tariff for `{model}`"));
            }
            if entry.price.off_peak.is_some()
                && (self.schema < 2
                    || !supports_deepseek_schedule(entry.info.price_setter.as_deref(), model))
            {
                return Err(format!("unsupported off-peak tariff for `{model}`"));
            }
            if let Some(tools) = &entry.info.tool_prices
                && (self.schema < 2
                    || entry.info.price_setter.as_deref() != Some("deepseek")
                    || tools.search < 0
                    || tools.fetch < 0)
            {
                return Err(format!("invalid standalone tool rates for `{model}`"));
            }
            if !entry.info.batch_rates.is_empty()
                && (self.schema < 2 || !batch::valid_batch_rates(&entry.info.batch_rates))
            {
                return Err(format!("invalid Batch reference rates for `{model}`"));
            }
            if let Some(evidence) = &entry.info.price_evidence
                && (self.schema < 2
                    || evidence.litellm_model.is_empty()
                    || evidence.models_dev.as_ref().is_some_and(|check| {
                        check.provider.is_empty()
                            || check.model.is_empty()
                            || check.rates.is_empty()
                            || check
                                .rates
                                .values()
                                .chain(check.primary_rates.values())
                                .any(|&n| n < 0)
                    }))
            {
                return Err(format!("invalid price source evidence for `{model}`"));
            }
        }
        if self
            .models
            .windows(2)
            .any(|pair| pair[0].price.model >= pair[1].price.model)
        {
            return Err("price catalog model IDs must be unique and sorted".into());
        }
        if self.version != self.content_version()? {
            return Err("price catalog content does not match its version".into());
        }
        Ok(())
    }
}

/// Whether the supplier publishes DeepSeek's Beijing peak-hour schedule.
#[must_use]
pub fn supports_deepseek_schedule(provider: Option<&str>, model: &str) -> bool {
    provider == Some("deepseek") || (provider == Some("minimax") && model == "DeepSeek-Flash")
}

fn deepseek_off_peak(rates: &serde_json::Value) -> Option<OffPeakPrice> {
    // State Council holiday periods, in Beijing dates (inclusive).
    // https://www.beijing.gov.cn/zhengce/zhengcefagui/202511/t20251104_4258873.html
    // https://chinajob.mohrss.gov.cn/h5/c/2026-11-09/635850.shtml
    let holidays = vec![
        [20260101, 20260103],
        [20260215, 20260223],
        [20260404, 20260406],
        [20260501, 20260505],
        [20260619, 20260621],
        [20260925, 20260927],
        [20261001, 20261007],
        [20270101, 20270103],
        [20270205, 20270213],
        [20270403, 20270405],
        [20270501, 20270505],
        [20270609, 20270609],
        [20270915, 20270915],
        [20271001, 20271007],
    ];
    Some(OffPeakPrice {
        input: token_rate(rates, LITELLM_INPUT)?,
        output: token_rate(rates, LITELLM_OUTPUT)?,
        cache_read: token_rate(rates, LITELLM_CACHE_READ)?,
        peak_hours: [[9, 12], [14, 18]],
        holidays,
    })
}

/// Models from litellm's price file that the gateway can meter and bill.
/// Selection and base-price validation are separate so the publisher can
/// normalize tiered quotes before parsing them.
#[must_use]
pub fn supports_litellm_billing(model: &str, v: &serde_json::Value) -> bool {
    let mode = v.get("mode").and_then(serde_json::Value::as_str);
    if matches!(mode, Some("chat" | "responses")) {
        return true;
    }
    if v.get("litellm_provider")
        .and_then(serde_json::Value::as_str)
        != Some("gemini")
    {
        return false;
    }
    let name = model.rsplit('/').next().unwrap_or(model);
    match mode {
        // Native generateContent includes image token counts in usageMetadata.
        Some("image_generation") => {
            (name.starts_with("gemini-") || name.starts_with("nano-banana-"))
                && token_rate(v, LITELLM_OUTPUT_IMAGE).is_some()
        }
        // Native generateContent reports audio tokens in usageMetadata.
        Some("audio_speech") => {
            name.starts_with("gemini-") && token_rate(v, LITELLM_OUTPUT_AUDIO).is_some()
        }
        Some("audio_transcription") => {
            matches!(name, "gemini-3.5-transcribe" | "gemini-transcribe-1")
                && token_rate(v, LITELLM_INPUT_AUDIO).is_some()
        }
        // This model takes only text and has no paid output tokens.
        Some("embedding") => {
            name == "gemini-embedding-001"
                && v.get(LITELLM_OUTPUT).and_then(serde_json::Value::as_f64) == Some(0.0)
        }
        _ => false,
    }
}

/// Supported models from litellm's price file. Its prices are USD per token as
/// floats; they are converted once here to integer micro-USD per million
/// tokens (USD/token x 10^12), rounded to the nearest. Unsupported models
/// and entries with no price are skipped.
///
/// Read: the four base prices, the long cache write price (`_above_1hr`
/// for Anthropic, `_above_12hr` for OpenAI; no model has both), and the
/// long-context tiers (`..._above_<N>k_tokens`). A tier in the file lists
/// only some prices; the others are the base price, as litellm reads it.
pub fn parse(text: &str, prefix: Option<&str>) -> Result<Vec<Price>, serde_json::Error> {
    let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text)?;
    let mut out = Vec::new();
    for (model, v) in &all {
        if model == "sample_spec" || prefix.is_some_and(|p| !model.starts_with(p)) {
            continue;
        }
        if !supports_litellm_billing(model, v) {
            continue;
        }
        let Some(price) = litellm_price(model, v) else {
            continue;
        };
        out.push(price);
    }
    Ok(out)
}

const LITELLM_INPUT: &str = "input_cost_per_token";
const LITELLM_OUTPUT: &str = "output_cost_per_token";
const LITELLM_CACHE_READ: &str = "cache_read_input_token_cost";
const LITELLM_CACHE_WRITE: &str = "cache_creation_input_token_cost";
const LITELLM_CACHE_WRITE_LONG: [&str; 2] = [
    "cache_creation_input_token_cost_above_1hr",
    "cache_creation_input_token_cost_above_12hr",
];
const LITELLM_INPUT_AUDIO: &str = "input_cost_per_audio_token";
const LITELLM_OUTPUT_AUDIO: &str = "output_cost_per_audio_token";
const LITELLM_CACHE_READ_AUDIO: &str = "cache_read_input_audio_token_cost";
const LITELLM_REASONING: &str = "output_cost_per_reasoning_token";
const LITELLM_INPUT_IMAGE: &str = "input_cost_per_image_token";
const LITELLM_OUTPUT_IMAGE: &str = "output_cost_per_image_token";
const LITELLM_CACHE_READ_IMAGE: &str = "cache_read_input_image_token_cost";
/// litellm's suffixes for the service tiers we price.
const LITELLM_SERVICE_TIERS: [(&str, ServiceTier); 3] = [
    ("flex", ServiceTier::Flex),
    ("priority", ServiceTier::Priority),
    ("ultrafast", ServiceTier::Ultrafast),
];

/// One set of token prices read from litellm.
#[derive(Clone, Copy)]
struct Row {
    input: i64,
    output: i64,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
    cache_write_long: Option<i64>,
    extras: crate::pricing::Extras,
}

impl Row {
    fn tier(self, above_tokens: i64) -> crate::pricing::PriceTier {
        crate::pricing::PriceTier {
            above_tokens,
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            cache_write_long: self.cache_write_long,
            extras: self.extras,
        }
    }
}

/// One litellm entry, or `None` without an input and output price.
///
/// Keys are `<price>[_above_<N>k_tokens][_<service tier>]`, e.g.
/// `input_cost_per_token_above_272k_tokens_priority`. litellm lists only
/// the prices that differ; the gaps are filled here, once, the way
/// litellm's cost engine reads them (`rust/crates/cost/src/quote.rs`), and
/// stored explicitly:
/// - A long-context tier's missing price is the tier's base price.
/// - A service tier's missing base price is the standard one.
/// - A service tier's missing long-context price is the higher of the
///   service tier's base price and the standard long-context price.
///   litellm reads the standard long-context price alone, which bills a
///   long priority request below a short one (gpt-5.4 output: $22.50/M
///   above 272k against $30/M below).
fn token_rate(v: &serde_json::Value, key: &str) -> Option<i64> {
    let usd_per_token = v.get(key)?.as_f64()?;
    (usd_per_token.is_finite() && usd_per_token >= 0.0).then(|| {
        #[allow(clippy::cast_possible_truncation)]
        let micro = (usd_per_token * 1e12).round() as i64;
        micro
    })
}

fn litellm_price(model: &str, v: &serde_json::Value) -> Option<crate::pricing::Price> {
    let per_m = |key: &str| token_rate(v, key);
    let image = v.get("mode").and_then(serde_json::Value::as_str) == Some("image_generation");
    let long_key = LITELLM_CACHE_WRITE_LONG
        .into_iter()
        .find(|k| per_m(k).is_some());
    let key = |base: &str, above: Option<i64>, tier: &str| {
        let mut k = base.to_owned();
        if let Some(n) = above {
            k.push_str(&format!("_above_{}k_tokens", n / 1000));
        }
        if !tier.is_empty() {
            k.push('_');
            k.push_str(tier);
        }
        k
    };
    // Each price at `above` and `tier`, or `fallback`'s.
    let row = |above: Option<i64>, tier: &str, fallback: &dyn Fn(&str) -> Option<i64>| {
        let get = |base: &str| per_m(&key(base, above, tier)).or_else(|| fallback(base));
        Some(Row {
            input: get(LITELLM_INPUT)?,
            output: get(LITELLM_OUTPUT)?,
            cache_read: get(LITELLM_CACHE_READ),
            cache_write: get(LITELLM_CACHE_WRITE),
            cache_write_long: long_key.and_then(get),
            extras: crate::pricing::Extras {
                input_audio: get(LITELLM_INPUT_AUDIO),
                output_audio: get(LITELLM_OUTPUT_AUDIO),
                cache_read_audio: get(LITELLM_CACHE_READ_AUDIO),
                reasoning: get(LITELLM_REASONING),
                input_image: if image {
                    get(LITELLM_INPUT_IMAGE)
                } else {
                    None
                },
                output_image: if image {
                    get(LITELLM_OUTPUT_IMAGE)
                } else {
                    None
                },
                cache_read_image: if image {
                    get(LITELLM_CACHE_READ_IMAGE)
                } else {
                    None
                },
            },
        })
    };
    let pick = |r: Row, base: &str| match base {
        LITELLM_INPUT => Some(r.input),
        LITELLM_OUTPUT => Some(r.output),
        LITELLM_CACHE_READ => r.cache_read,
        LITELLM_CACHE_WRITE => r.cache_write,
        LITELLM_INPUT_AUDIO => r.extras.input_audio,
        LITELLM_OUTPUT_AUDIO => r.extras.output_audio,
        LITELLM_CACHE_READ_AUDIO => r.extras.cache_read_audio,
        LITELLM_REASONING => r.extras.reasoning,
        LITELLM_INPUT_IMAGE => r.extras.input_image,
        LITELLM_OUTPUT_IMAGE => r.extras.output_image,
        LITELLM_CACHE_READ_IMAGE => r.extras.cache_read_image,
        _ => r.cache_write_long,
    };
    // Thresholds of the long-context tiers priced for `tier`.
    let thresholds = |tier: &str| -> Vec<i64> {
        let suffix = if tier.is_empty() {
            "k_tokens".to_owned()
        } else {
            format!("k_tokens_{tier}")
        };
        let mut t: Vec<i64> = v
            .as_object()
            .into_iter()
            .flat_map(|o| o.keys())
            .filter_map(|k| {
                let rest = k
                    .strip_prefix(LITELLM_INPUT)
                    .or_else(|| k.strip_prefix(LITELLM_OUTPUT))?;
                let n = rest
                    .strip_prefix("_above_")?
                    .strip_suffix(suffix.as_str())?;
                n.parse::<i64>().ok().map(|n| n * 1000)
            })
            .collect();
        t.sort_unstable();
        t.dedup();
        t
    };

    let std = row(None, "", &|_| None)?;
    let std_at = |above: i64| row(Some(above), "", &|base| pick(std, base));
    let std_thresholds = thresholds("");
    let mut price = crate::pricing::Price {
        model: model.to_owned(),
        input: std.input,
        output: std.output,
        cache_read: std.cache_read,
        cache_write: std.cache_write,
        cache_write_long: std.cache_write_long,
        per_request: 0,
        tiers: std_thresholds
            .iter()
            .filter_map(|&n| Some(std_at(n)?.tier(n)))
            .collect(),
        service_tiers: Vec::new(),
        fast_ratio: v
            .pointer("/provider_specific_entry/fast")
            .and_then(serde_json::Value::as_f64)
            .filter(|r| r.is_finite() && *r > 0.0)
            .map(|r| {
                #[allow(clippy::cast_possible_truncation)]
                let ppm = (r * 1e6).round() as i64;
                ppm
            }),
        extras: std.extras,
        web_search: litellm_search_price(v),
        // litellm: Gemini 2.x bills per grounded prompt unless the entry
        // says `per_query` (Gemini 3). Vertex's `vertex_ai` provider is
        // left out: its rows are partner models (Claude), billed per search.
        web_search_per_request: v
            .get("litellm_provider")
            .and_then(|p| p.as_str())
            .is_some_and(|p| p == "gemini" || p.starts_with("vertex_ai-language"))
            && v.get("web_search_billing_unit").and_then(|u| u.as_str()) != Some("per_query"),
        off_peak: None,
    };
    for (name, tier) in LITELLM_SERVICE_TIERS {
        // A tier is offered when its base input price is listed.
        if per_m(&key(LITELLM_INPUT, None, name)).is_none() {
            continue;
        }
        let Some(base) = row(None, name, &|b| pick(std, b)) else {
            continue;
        };
        let mut above: Vec<i64> = std_thresholds
            .iter()
            .copied()
            .chain(thresholds(name))
            .collect();
        above.sort_unstable();
        above.dedup();
        let tiers = above
            .into_iter()
            .filter_map(|n| {
                let std_here = std_at(n).unwrap_or(std);
                let r = row(
                    Some(n),
                    name,
                    &|b| match (pick(std_here, b), pick(base, b)) {
                        (Some(x), Some(y)) => Some(x.max(y)),
                        (x, y) => x.or(y),
                    },
                )?;
                Some(r.tier(n))
            })
            .collect();
        price.service_tiers.push(crate::pricing::ServiceTierPrice {
            tier,
            input: base.input,
            output: base.output,
            cache_read: base.cache_read,
            cache_write: base.cache_write,
            cache_write_long: base.cache_write_long,
            extras: base.extras,
            tiers,
        });
    }
    Some(price)
}

/// micro-USD per web search, from `search_context_cost_per_query`, a USD
/// price per search context size. The request's size is not read, so the
/// highest is taken: a search never costs less than it may upstream.
fn litellm_search_price(v: &serde_json::Value) -> Option<i64> {
    let sizes = v.get("search_context_cost_per_query")?.as_object()?;
    let usd = sizes
        .values()
        .filter_map(serde_json::Value::as_f64)
        .filter(|x| x.is_finite() && *x >= 0.0)
        .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))?;
    #[allow(clippy::cast_possible_truncation)]
    let micro = (usd * 1e6).round() as i64;
    Some(micro)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn release_dates_prefer_the_exact_model_id() {
        let dates = HashMap::from([
            ("m".into(), "2026-12-01".into()),
            ("vendor/m".into(), "2026-12-02".into()),
        ]);
        assert_eq!(release_date_of(&dates, "vendor/m"), Some("2026-12-02"));
        assert_eq!(release_date_of(&dates, "other/m"), Some("2026-12-01"));
        assert_eq!(release_date_of(&dates, "missing"), None);
    }

    #[test]
    fn publishes_off_peak_and_standalone_tool_rates_separately() {
        let text = r#"{
            "deepseek-flash": {
                "mode":"chat",
                "litellm_provider":"deepseek",
                "price_setter":"deepseek",
                "input_cost_per_token":0.0000003,
                "output_cost_per_token":0.0000012,
                "cache_read_input_token_cost":0.000000006,
                "off_peak_pricing":{
                    "input_cost_per_token":0.00000015,
                    "output_cost_per_token":0.0000006,
                    "cache_read_input_token_cost":0.000000003
                },
                "tool_prices":{"search":750000,"fetch":750000}
            }
        }"#;
        let doc = Document::from_litellm(text, "2026-12-21".into()).unwrap();
        assert_eq!(doc.schema, 2);
        let decoded: Document = serde_json::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
        decoded.validate().unwrap();
        let row = &decoded.models[0];
        let rates = row.price.off_peak.as_ref().unwrap();
        assert_eq!(
            (rates.input, rates.output, rates.cache_read),
            (150_000, 600_000, 3_000)
        );
        assert!(rates.holidays.contains(&[20270205, 20270213]));
        assert_eq!(
            row.info.tool_prices,
            Some(DeepSeekToolPrices {
                search: 750_000,
                fetch: 750_000
            })
        );
        assert_eq!((row.price.web_search, row.price.per_request), (None, 0));
    }

    #[test]
    fn litellm_import_converts_to_micro_usd_per_million() {
        let text = r#"{
            "sample_spec": {"mode": "chat", "input_cost_per_token": 0, "output_cost_per_token": 0},
            "gpt-4o": {"mode": "chat", "input_cost_per_token": 2.5e-06,
                       "output_cost_per_token": 1e-05, "cache_read_input_token_cost": 1.25e-06},
            "claude": {"mode": "chat", "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05,
                       "cache_creation_input_token_cost": 3.75e-06},
            "dall-e": {"mode": "image_generation", "input_cost_per_token": 1},
            "broken": {"mode": "chat", "input_cost_per_token": "free"}
        }"#;
        let mut p = parse(text, None).unwrap();
        p.sort_by(|a, b| a.model.cmp(&b.model));
        assert_eq!(p.len(), 2, "chat models with prices only");
        let gpt = p.iter().find(|x| x.model == "gpt-4o").unwrap();
        assert_eq!(
            (gpt.input, gpt.output, gpt.cache_read),
            (2_500_000, 10_000_000, Some(1_250_000))
        );
        let claude = p.iter().find(|x| x.model == "claude").unwrap();
        assert_eq!(claude.cache_write, Some(3_750_000));
        assert_eq!(parse(text, Some("gpt")).unwrap().len(), 1);
    }

    #[test]
    fn litellm_import_reads_audio_reasoning_and_search() {
        // Trimmed from litellm's gemini-2.5-flash, gemini-3.1-pro-preview,
        // claude-sonnet-4-5 and dashscope/qwen-turbo.
        let text = r#"{
            "gemini-2.5-flash": {"mode": "chat", "litellm_provider": "vertex_ai-language-models",
                "input_cost_per_token": 3e-07, "output_cost_per_token": 2.5e-06,
                "cache_read_input_token_cost": 3e-08,
                "input_cost_per_audio_token": 1e-06,
                "cache_read_input_audio_token_cost": 1e-07,
                "input_cost_per_token_priority": 5.4e-07, "output_cost_per_token_priority": 4.5e-06,
                "input_cost_per_audio_token_priority": 1.8e-06,
                "search_context_cost_per_query": {"search_context_size_low": 0.035,
                    "search_context_size_medium": 0.035, "search_context_size_high": 0.035}},
            "gemini-3.1-pro-preview": {"mode": "chat", "litellm_provider": "vertex_ai-language-models",
                "input_cost_per_token": 2e-06, "output_cost_per_token": 1.2e-05,
                "web_search_billing_unit": "per_query",
                "search_context_cost_per_query": {"search_context_size_medium": 0.014}},
            "claude-sonnet-4-5": {"mode": "chat", "litellm_provider": "anthropic",
                "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05,
                "search_context_cost_per_query": {"search_context_size_low": 0.01,
                    "search_context_size_medium": 0.01, "search_context_size_high": 0.01}},
            "perplexity/sonar": {"mode": "chat", "litellm_provider": "perplexity",
                "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06,
                "search_context_cost_per_query": {"search_context_size_low": 0.005,
                    "search_context_size_medium": 0.008, "search_context_size_high": 0.012}},
            "dashscope/qwen-turbo": {"mode": "chat",
                "input_cost_per_token": 5e-08, "output_cost_per_token": 2e-07,
                "output_cost_per_reasoning_token": 5e-07}
        }"#;
        let p = parse(text, None).unwrap();
        let get = |m: &str| p.iter().find(|x| x.model == m).unwrap();

        let flash = get("gemini-2.5-flash");
        assert_eq!(
            (flash.extras.input_audio, flash.extras.cache_read_audio),
            (Some(1_000_000), Some(100_000))
        );
        assert_eq!(
            flash.service_tiers[0].extras.input_audio,
            Some(1_800_000),
            "priority's own audio price"
        );
        assert_eq!(
            (flash.web_search, flash.web_search_per_request),
            (Some(35_000), true),
            "Gemini 2.x: per grounded request"
        );
        let pro = get("gemini-3.1-pro-preview");
        assert_eq!(
            (pro.web_search, pro.web_search_per_request),
            (Some(14_000), false)
        );
        let claude = get("claude-sonnet-4-5");
        assert_eq!(
            (claude.web_search, claude.web_search_per_request),
            (Some(10_000), false)
        );
        assert_eq!(
            get("perplexity/sonar").web_search,
            Some(12_000),
            "the dearest context size"
        );
        assert_eq!(get("dashscope/qwen-turbo").extras.reasoning, Some(500_000));
    }

    #[test]
    fn litellm_import_reads_service_tiers_and_fast_mode() {
        // Trimmed from litellm's gpt-5.4 and claude-opus-5-5.
        let text = r#"{
            "gpt-5.4": {"mode": "responses",
                "input_cost_per_token": 2.5e-06, "output_cost_per_token": 1.5e-05,
                "cache_read_input_token_cost": 2.5e-07,
                "input_cost_per_token_above_272k_tokens": 5e-06,
                "output_cost_per_token_above_272k_tokens": 2.25e-05,
                "cache_read_input_token_cost_above_272k_tokens": 5e-07,
                "input_cost_per_token_flex": 1.25e-06, "output_cost_per_token_flex": 7.5e-06,
                "cache_read_input_token_cost_flex": 1.3e-07,
                "input_cost_per_token_above_272k_tokens_flex": 2.5e-06,
                "output_cost_per_token_above_272k_tokens_flex": 1.125e-05,
                "input_cost_per_token_priority": 5e-06, "output_cost_per_token_priority": 3e-05,
                "cache_read_input_token_cost_priority": 5e-07,
                "input_cost_per_token_batches": 1.25e-06},
            "claude-opus-5-5": {"mode": "chat",
                "input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05,
                "provider_specific_entry": {"us": 1.1, "fast": 2}}
        }"#;
        let p = parse(text, None).unwrap();
        let get = |m: &str| p.iter().find(|x| x.model == m).unwrap();
        let gpt = get("gpt-5.4");
        let tiers: Vec<_> = gpt.service_tiers.iter().map(|t| t.tier).collect();
        assert_eq!(
            tiers,
            [ServiceTier::Flex, ServiceTier::Priority],
            "batch is not a service tier"
        );
        let flex = &gpt.service_tiers[0];
        assert_eq!(
            (flex.input, flex.output, flex.cache_read),
            (1_250_000, 7_500_000, Some(130_000))
        );
        // Flex's own long-context tier; its missing cache read price is
        // the standard long-context one.
        let t = &flex.tiers[0];
        assert_eq!(
            (t.above_tokens, t.input, t.output, t.cache_read),
            (272_000, 2_500_000, 11_250_000, Some(500_000))
        );
        // Priority lists no long-context prices: each is the higher of
        // priority's own and the standard long-context price, so a long
        // request never costs less per token than a short one.
        let prio = &gpt.service_tiers[1];
        assert_eq!(prio.input, 5_000_000);
        let t = &prio.tiers[0];
        assert_eq!(
            (t.above_tokens, t.input, t.output, t.cache_read),
            (272_000, 5_000_000, 30_000_000, Some(500_000))
        );
        assert_eq!(gpt.fast_ratio, None);

        assert_eq!(get("claude-opus-5-5").fast_ratio, Some(2_000_000));
    }

    #[test]
    fn litellm_import_reads_tiers_and_long_cache_writes() {
        // Trimmed from litellm's entries for gemini-2.5-pro, gpt-5.6 and
        // claude-sonnet-4-5.
        let text = r#"{
            "gemini-2.5-pro": {"mode": "chat",
                "input_cost_per_token": 1.25e-06, "output_cost_per_token": 1e-05,
                "cache_read_input_token_cost": 1.25e-07,
                "input_cost_per_token_above_200k_tokens": 2.5e-06,
                "output_cost_per_token_above_200k_tokens": 1.5e-05,
                "cache_read_input_token_cost_above_200k_tokens": 2.5e-07,
                "input_cost_per_token_above_200k_tokens_priority": 4.5e-06,
                "input_cost_per_token_priority": 2.25e-06},
            "gpt-5.6": {"mode": "responses",
                "input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05,
                "cache_creation_input_token_cost": 5e-06,
                "cache_creation_input_token_cost_above_12hr": 1e-05,
                "cache_creation_input_token_cost_above_12hr_above_272k_tokens": 2e-05,
                "input_cost_per_token_above_272k_tokens": 8e-06,
                "output_cost_per_token_above_272k_tokens": 3e-05},
            "claude-sonnet-4-5": {"mode": "chat",
                "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05,
                "cache_creation_input_token_cost": 3.75e-06,
                "cache_creation_input_token_cost_above_1hr": 6e-06}
        }"#;
        let p = parse(text, None).unwrap();
        let get = |m: &str| p.iter().find(|x| x.model == m).unwrap();

        let gemini = get("gemini-2.5-pro");
        assert_eq!(
            gemini.tiers,
            vec![crate::pricing::PriceTier {
                above_tokens: 200_000,
                input: 2_500_000,
                output: 15_000_000,
                cache_read: Some(250_000),
                cache_write: None,
                cache_write_long: None,
                extras: crate::pricing::Extras::default(),
            }],
            "one tier; the priority variant is not a tier"
        );

        let gpt = get("gpt-5.6");
        assert_eq!(gpt.cache_write_long, Some(10_000_000));
        assert_eq!(gpt.tiers.len(), 1);
        let t = &gpt.tiers[0];
        assert_eq!(
            (
                t.above_tokens,
                t.input,
                t.output,
                t.cache_write,
                t.cache_write_long
            ),
            (
                272_000,
                8_000_000,
                30_000_000,
                Some(5_000_000),
                Some(20_000_000)
            ),
            "prices the tier does not list are the base prices"
        );

        let claude = get("claude-sonnet-4-5");
        assert_eq!(
            (claude.cache_write, claude.cache_write_long),
            (Some(3_750_000), Some(6_000_000))
        );
        assert!(claude.tiers.is_empty());
    }
}
