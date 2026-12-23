//! Explicit Batch API rates from a LiteLLM model row, for display only.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const FIELDS: &[(&str, &str)] = &[
    ("input_cost_per_token", "input"),
    ("output_cost_per_token", "output"),
    ("cache_read_input_token_cost", "cache_read"),
    ("cache_creation_input_token_cost", "cache_write"),
    (
        "cache_creation_input_token_cost_above_1hr",
        "cache_write_1h",
    ),
    (
        "cache_creation_input_token_cost_above_12hr",
        "cache_write_12h",
    ),
    ("input_cost_per_audio_token", "input_audio"),
    ("output_cost_per_audio_token", "output_audio"),
    ("cache_read_input_audio_token_cost", "cache_read_audio"),
    ("input_cost_per_image_token", "input_image"),
    ("output_cost_per_image_token", "output_image"),
    ("cache_read_input_image_token_cost", "cache_read_image"),
    ("output_cost_per_reasoning_token", "reasoning"),
];

/// One published reference band, in micro-USD per million tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchRate {
    /// The exclusive input-token threshold. A base rate has no threshold.
    pub above_tokens: Option<u64>,
    pub rates: BTreeMap<String, i64>,
}

/// Collects explicit Batch rates, preserving long-context bands and
/// separate cache retention prices. Missing rates stay absent.
#[must_use]
pub fn batch_rates(value: &Value) -> Vec<BatchRate> {
    let mut bands = BTreeMap::<Option<u64>, BTreeMap<String, i64>>::new();
    let image = value.get("mode").and_then(Value::as_str) == Some("image_generation");
    for key in value
        .as_object()
        .into_iter()
        .flat_map(serde_json::Map::keys)
    {
        let Some(base) = key.strip_suffix("_batches") else {
            continue;
        };
        let Some((field, above_tokens)) = FIELDS.iter().find_map(|&(raw, field)| {
            let suffix = base.strip_prefix(raw)?;
            if suffix.is_empty() {
                return Some((field, None));
            }
            let thousands = suffix.strip_prefix("_above_")?.strip_suffix("k_tokens")?;
            let tokens = thousands.parse::<u64>().ok()?.checked_mul(1000)?;
            (tokens > 0).then_some((field, Some(tokens)))
        }) else {
            continue;
        };
        if (image || !field.ends_with("_image"))
            && let Some(rate) = super::token_rate(value, key)
        {
            bands
                .entry(above_tokens)
                .or_default()
                .insert(field.to_owned(), rate);
        }
    }
    bands
        .into_iter()
        .map(|(above_tokens, rates)| BatchRate {
            above_tokens,
            rates,
        })
        .collect()
}

pub(super) fn valid_batch_rates(bands: &[BatchRate]) -> bool {
    !bands.is_empty()
        && bands
            .windows(2)
            .all(|pair| pair[0].above_tokens < pair[1].above_tokens)
        && bands.iter().all(|band| {
            band.above_tokens != Some(0)
                && !band.rates.is_empty()
                && band.rates.iter().all(|(field, &rate)| {
                    rate >= 0 && FIELDS.iter().any(|&(_, name)| name == field)
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_explicit_batch_rates_and_context_bands() {
        let row = serde_json::json!({
            "input_cost_per_token": 0.000001,
            "input_cost_per_token_batches": 0.0000005,
            "output_cost_per_token_batches": 0.000002,
            "input_cost_per_token_above_272k_tokens_batches": 0.0000009,
            "cache_creation_input_token_cost_above_12hr_above_272k_tokens_batches": 0.000004
        });
        let prices = batch_rates(&row);
        assert!(valid_batch_rates(&prices));
        assert_eq!(prices[0].above_tokens, None);
        assert_eq!(prices[0].rates["input"], 500_000);
        assert!(!prices[0].rates.contains_key("cache_write"));
        assert_eq!(prices[1].above_tokens, Some(272_000));
        assert_eq!(prices[1].rates["cache_write_12h"], 4_000_000);
        assert!(!prices[1].rates.contains_key("output"));
    }
}
