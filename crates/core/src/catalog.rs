//! The built-in price catalog: litellm's published prices, bundled with
//! the binary, used for a model the administrator has not priced.
//!
//! `data/prices.json` is a trimmed copy of litellm's
//! `model_prices_and_context_window.json` (MIT), with release dates from
//! models.dev's `api.json` (MIT): chat models only, the
//! price fields, plus what each model can do and its context length (for
//! display, never for billing), models without a provider prefix plus the direct
//! APIs' own names (`gemini/…`, `dashscope/…`) without it. Refresh it with
//! `cargo xtask update-prices <file>`. It is not fetched at run time: a
//! file someone else edits must not change what customers pay without a
//! release, and an offline gateway prices the same as an online one.
//!
//! Prices set by the administrator always win; deleting one falls back to
//! the catalog. A model in neither is still refused, never billed at $0
//! or at a guessed ratio.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::pricing::Price;
use fastllm_protocol::relay::ServiceTier;

const DATA: &str = include_str!("../data/prices.json");

/// The litellm commit date the bundled prices were taken from.
pub const SOURCE_DATE: &str = include_str!("../data/prices.date");

/// The bundled prices, by model, parsed once.
#[must_use]
pub fn builtin() -> &'static HashMap<String, Price> {
    static PRICES: OnceLock<HashMap<String, Price>> = OnceLock::new();
    PRICES.get_or_init(|| {
        parse(DATA, None)
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.model.clone(), p))
            .collect()
    })
}

/// Whose price list a bundled price is from: the model maker's own API
/// (`openai`, `anthropic`, `google`, `dashscope`, …) or the cloud that
/// resells it (`bedrock`), whose price may differ.
#[must_use]
pub fn price_setter(model: &str) -> Option<&'static str> {
    info(model)?.price_setter.as_deref()
}

/// When a model was released (`YYYY-MM-DD`, or `YYYY-MM`), as far as the
/// catalog knows: from models.dev, or a date in the model's id. For
/// sorting newest first; not used in billing.
#[must_use]
pub fn release_date(model: &str) -> Option<&'static str> {
    info(model)?.release_date.as_deref()
}

/// [`release_date`] of a model as an upstream names it, which may carry a
/// vendor or route prefix the catalog does not (`openai/gpt-4o` on
/// OpenRouter, `models/gemini-2.5-pro` on Gemini): the name as it is,
/// else its last path segment.
#[must_use]
pub fn release_date_of(name: &str) -> Option<&'static str> {
    release_date(name).or_else(|| {
        let last = name.rsplit('/').next()?;
        (last != name).then(|| release_date(last)).flatten()
    })
}

/// What a model can do, as far as the catalog knows (litellm's
/// `supports_*` flags, then models.dev's), in display order: `vision`,
/// `tools`, `reasoning`, `json`, `cache`, `search`, `pdf`, `audio`,
/// `video`. Empty for a model it does not describe. For display only.
#[must_use]
pub fn capabilities(model: &str) -> &'static [String] {
    info(model).map_or(&[], |i| i.capabilities.as_slice())
}

/// The most tokens a model reads (its context window) and writes in one
/// request, as far as the catalog knows.
#[must_use]
pub fn token_limits(model: &str) -> (Option<u64>, Option<u64>) {
    info(model).map_or((None, None), |i| (i.max_input_tokens, i.max_output_tokens))
}

/// What the catalog says about a model besides its prices.
#[derive(Debug, Default)]
struct Info {
    price_setter: Option<String>,
    release_date: Option<String>,
    capabilities: Vec<String>,
    max_input_tokens: Option<u64>,
    max_output_tokens: Option<u64>,
}

fn info(model: &str) -> Option<&'static Info> {
    static INFO: OnceLock<HashMap<String, Info>> = OnceLock::new();
    INFO.get_or_init(|| {
        let all: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(DATA).unwrap_or_default();
        let text = |v: &serde_json::Value, k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        all.into_iter()
            .map(|(m, v)| {
                let i = Info {
                    price_setter: text(&v, "price_setter"),
                    release_date: text(&v, "release_date"),
                    capabilities: v
                        .get("capabilities")
                        .and_then(serde_json::Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    max_input_tokens: v
                        .get("max_input_tokens")
                        .and_then(serde_json::Value::as_u64),
                    max_output_tokens: v
                        .get("max_output_tokens")
                        .and_then(serde_json::Value::as_u64),
                };
                (m, i)
            })
            .collect()
    })
    .get(model)
}

/// Chat models from litellm's price file. Its prices are USD per token as
/// floats; they are converted once here to integer micro-USD per million
/// tokens (USD/token x 10^12), rounded to the nearest. Entries that are not
/// chat models, or have no price, are skipped.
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
        if !matches!(
            v.get("mode").and_then(|m| m.as_str()),
            Some("chat" | "responses")
        ) {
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
fn litellm_price(model: &str, v: &serde_json::Value) -> Option<crate::pricing::Price> {
    let per_m = |key: &str| -> Option<i64> {
        let usd_per_token = v.get(key)?.as_f64()?;
        (usd_per_token.is_finite() && usd_per_token >= 0.0).then(|| {
            #[allow(clippy::cast_possible_truncation)]
            let micro = (usd_per_token * 1e12).round() as i64;
            micro
        })
    };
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
    fn the_bundled_catalog_parses() {
        let b = builtin();
        assert!(b.len() > 500, "{}", b.len());
        for m in [
            "gpt-4o",
            "claude-sonnet-4-5",
            "gemini-2.5-pro",
            "deepseek-chat",
            "qwen-max",
        ] {
            assert!(b.contains_key(m), "{m}");
        }
        assert_eq!(SOURCE_DATE.trim().len(), 10);
        assert_eq!(price_setter("gpt-4o"), Some("openai"));
        assert_eq!(price_setter("gemini-2.5-pro"), Some("google"));
        assert_eq!(
            price_setter("us.anthropic.claude-sonnet-4-5-20250929-v1:0"),
            Some("bedrock")
        );
        assert_eq!(price_setter("no-such-model"), None);
        assert_eq!(release_date("gpt-4o"), Some("2024-05-13"));
        assert_eq!(release_date_of("openai/gpt-4o"), Some("2024-05-13"));
        assert_eq!(release_date_of("no/such-model"), None);
        assert_eq!(
            release_date("claude-sonnet-4-5-20250929"),
            Some("2025-09-29")
        );
        assert_eq!(
            capabilities("gpt-4o"),
            ["vision", "tools", "json", "cache", "pdf"]
        );
        assert_eq!(token_limits("gpt-4o"), (Some(128_000), Some(16_384)));
        assert!(capabilities("no-such-model").is_empty());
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
