//! Compare prices only for an explicitly mapped provider and an exact model ID.

use std::collections::BTreeMap;

use fastllm_core::catalog::{ComparisonResult, PriceComparison, PriceEvidence};
use serde_json::{Map, Value};

const FIELDS: &[(&str, &str)] = &[
    ("input", "input_cost_per_token"),
    ("output", "output_cost_per_token"),
    ("cache_read", "cache_read_input_token_cost"),
    ("cache_write", "cache_creation_input_token_cost"),
    ("reasoning", "output_cost_per_reasoning_token"),
    ("input_audio", "input_cost_per_audio_token"),
    ("output_audio", "output_cost_per_audio_token"),
];

fn models_dev_provider(litellm: &str) -> Option<&'static str> {
    Some(match litellm {
        "openai" => "openai",
        "anthropic" => "anthropic",
        "gemini" => "google",
        "vertex_ai-language-models" => "google-vertex",
        "deepseek" => "deepseek",
        "bedrock" | "bedrock_converse" => "amazon-bedrock",
        "mistral" => "mistral",
        "xai" => "xai",
        "perplexity" => "perplexity",
        "groq" => "groq",
        "cohere" | "cohere_chat" => "cohere",
        "ai21" => "ai21",
        _ => return None,
    })
}

fn scaled(value: Option<&Value>, factor: f64) -> Option<i64> {
    let amount = (value?.as_f64()? * factor).round();
    if !amount.is_finite() || amount < 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(amount as i64)
}

pub(super) fn has_base(row: &Map<String, Value>) -> bool {
    FIELDS[..2]
        .iter()
        .all(|&(_, key)| scaled(row.get(key), 1e12).is_some())
}

/// Only official Gemini token tariffs are eligible for billing fallback.
/// The other sources may carry regional, deployment, or non-token units.
pub(super) fn gemini_image_rows(
    document: &Value,
) -> anyhow::Result<Vec<(String, Map<String, Value>)>> {
    anyhow::ensure!(
        document["schema"] == 1,
        "invalid supplemental source catalog"
    );
    let quotes = document["sources"]["gemini_image"]["quotes"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing Gemini source quotes"))?;
    let mut models = BTreeMap::new();
    for quote in quotes {
        if quote["unit"] != "USD per million tokens" {
            continue;
        }
        let Some(model) = quote["model"].as_str().filter(|id| {
            id.starts_with("gemini-")
                && (id.contains("-image") || id.contains("nano-banana"))
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        }) else {
            continue;
        };
        let mut row = Map::new();
        for (field, key) in [
            ("input", "input_cost_per_token"),
            ("output", "output_cost_per_token"),
            ("input_image", "input_cost_per_image_token"),
            ("output_image", "output_cost_per_image_token"),
        ] {
            let rate = quote["pricing"][field]
                .as_f64()
                .filter(|rate| rate.is_finite() && *rate > 0.0)
                .ok_or_else(|| {
                    anyhow::anyhow!("invalid official Gemini {field} rate for {model}")
                })?;
            row.insert(key.into(), Value::from(rate / 1e6));
        }
        row.insert("litellm_provider".into(), "gemini".into());
        row.insert("price_setter".into(), "google".into());
        row.insert("mode".into(), "image_generation".into());
        anyhow::ensure!(
            models.insert(model.to_owned(), row).is_none(),
            "duplicate Gemini rate for {model}"
        );
    }
    Ok(models.into_iter().collect())
}

fn variable_rates(row: &Map<String, Value>) -> bool {
    row.contains_key("off_peak_pricing")
        || row.keys().any(|key| {
            key.contains("k_tokens")
                || ["_flex", "_priority", "_ultrafast"]
                    .iter()
                    .any(|suffix| key.ends_with(suffix))
        })
}

/// Records both source IDs and fills only comparable missing rates.
pub(super) fn compare(
    row: &mut Map<String, Value>,
    litellm_model: &str,
    model: &str,
    models_dev: &Map<String, Value>,
) -> PriceEvidence {
    let primary_provider = row.get("litellm_provider").and_then(Value::as_str);
    let models_dev = primary_provider
        .and_then(models_dev_provider)
        .and_then(|provider| {
            let quote = models_dev
                .get(provider)?
                .get("models")?
                .get(model)?
                .get("cost")?;
            compare_quote(row, provider, model, quote)
        });
    PriceEvidence {
        litellm_model: litellm_model.to_owned(),
        models_dev,
    }
}

fn compare_quote(
    row: &mut Map<String, Value>,
    provider: &str,
    model: &str,
    quote: &Value,
) -> Option<PriceComparison> {
    let mut rates = BTreeMap::new();
    let mut primary_rates = BTreeMap::new();
    let mut differences = Vec::new();
    for &(field, key) in FIELDS {
        if let Some(value) = scaled(quote.get(field), 1e6) {
            rates.insert(field.to_owned(), value);
            if let Some(primary) = scaled(row.get(key), 1e12) {
                primary_rates.insert(field.to_owned(), primary);
                if primary != value {
                    differences.push(field.to_owned());
                }
            }
        }
    }
    if rates.is_empty() {
        return None;
    }

    let complete_quote = rates.contains_key("input") && rates.contains_key("output");
    let alternate_matches = complete_quote
        && row.get("off_peak_pricing").is_some_and(|alternate| {
            FIELDS[..2]
                .iter()
                .all(|&(field, key)| rates.get(field).copied() == scaled(alternate.get(key), 1e12))
                && FIELDS[2..].iter().all(|&(field, key)| {
                    rates.get(field).is_none_or(|&rate| {
                        let expected = match field {
                            "cache_read" => scaled(alternate.get(key), 1e12),
                            "reasoning" if !primary_rates.contains_key(field) => {
                                scaled(alternate.get("output_cost_per_token"), 1e12)
                            }
                            _ => primary_rates.get(field).copied(),
                        };
                        expected.is_none_or(|expected| expected == rate)
                    })
                })
        });
    let result = if !differences.is_empty() && alternate_matches {
        ComparisonResult::OffPeak
    } else if !differences.is_empty() {
        ComparisonResult::Conflict
    } else if complete_quote {
        ComparisonResult::Match
    } else {
        ComparisonResult::Incomplete
    };

    let mut supplemented = Vec::new();
    // Cloud variants can have regional terms. A reduced quote with its own
    // bands also cannot stand in for missing parts of the primary tariff.
    if matches!(result, ComparisonResult::Match)
        && !matches!(provider, "amazon-bedrock" | "google-vertex" | "perplexity")
        && !variable_rates(row)
        && quote.get("tiers").is_none()
        && quote.get("context_over_200k").is_none()
    {
        for &(field, key) in FIELDS {
            if matches!(field, "input" | "output" | "cache_write") || row.contains_key(key) {
                continue;
            }
            let Some(&amount) = rates.get(field) else {
                continue;
            };
            // Keep the normal fallback for a rate that equals it.
            let fallback = match field {
                "cache_read" | "input_audio" => rates.get("input"),
                "reasoning" | "output_audio" => rates.get("output"),
                _ => None,
            };
            if fallback == Some(&amount) {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            row.insert(key.to_owned(), Value::from(amount as f64 / 1e12));
            supplemented.push(field.to_owned());
        }
    }
    Some(PriceComparison {
        provider: provider.to_owned(),
        model: model.to_owned(),
        result,
        primary_rates,
        rates,
        differences,
        supplemented,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row() -> Map<String, Value> {
        Map::from_iter([
            ("litellm_provider".into(), "gemini".into()),
            ("input_cost_per_token".into(), json!(0.000_001)),
            ("output_cost_per_token".into(), json!(0.000_002)),
        ])
    }

    fn providers(data: Value) -> Map<String, Value> {
        match data {
            Value::Object(providers) => providers,
            _ => Map::new(),
        }
    }

    #[test]
    fn supplements_only_exact_provider_and_model_quotes() {
        let mut row = row();
        let mut all = providers(json!({
            "google-vertex": {"models":{"m":{"cost":{"input":1,"output":2,"cache_read":0.9}}}},
            "google": {"models":{"different-id":{"cost":{"input":1,"output":2,"cache_read":0.8}}}}
        }));
        assert!(
            compare(&mut row, "gemini/m", "m", &all)
                .models_dev
                .is_none()
        );
        all.insert(
            "google".into(),
            json!({"models":{"m":{"cost":{"input":1,"output":2,"cache_read":0.2}}}}),
        );
        let comparison = compare(&mut row, "gemini/m", "m", &all)
            .models_dev
            .expect("exact Google quote");
        assert_eq!(comparison.result, ComparisonResult::Match);
        assert_eq!(comparison.supplemented, ["cache_read"]);
        assert_eq!(
            scaled(row.get("cache_read_input_token_cost"), 1e12),
            Some(200_000)
        );
    }

    #[test]
    fn tiered_secondary_rates_are_retained_as_reference() {
        let mut row = row();
        let quote = json!({
            "input": 1, "output": 2, "cache_read": 0.2,
            "tiers": [{"limit": 200000, "input": 2, "output": 3}]
        });
        let comparison = compare_quote(&mut row, "google", "m", &quote).unwrap();

        assert_eq!(comparison.result, ComparisonResult::Match);
        assert_eq!(comparison.primary_rates["input"], 1_000_000);
        assert!(!comparison.primary_rates.contains_key("cache_read"));
        assert_eq!(comparison.rates["cache_read"], 200_000);
        assert!(comparison.supplemented.is_empty());
        assert!(!row.contains_key("cache_read_input_token_cost"));
    }

    #[test]
    fn conflicts_preserve_primary_and_off_peak_quotes_are_identified() {
        let mut row = row();
        let all = providers(json!({"google":{"models":{"m":{"cost":{
            "input":0.5,"output":1,"cache_read":0.1
        }}}}}));
        let conflict = compare(&mut row, "gemini/m", "m", &all)
            .models_dev
            .expect("exact Google quote");
        assert_eq!(conflict.result, ComparisonResult::Conflict);
        assert_eq!(conflict.differences, ["input", "output"]);
        assert!(!row.contains_key("cache_read_input_token_cost"));
        row.insert(
            "off_peak_pricing".into(),
            json!({
                "input_cost_per_token":0.000_000_5,
                "output_cost_per_token":0.000_001,
                "cache_read_input_token_cost":0.000_000_1
            }),
        );
        let off_peak = compare(&mut row, "gemini/m", "m", &all)
            .models_dev
            .expect("exact Google quote");
        assert_eq!(off_peak.result, ComparisonResult::OffPeak);
        assert!(off_peak.supplemented.is_empty());
        assert_eq!(row["input_cost_per_token"], 0.000_001);
    }
}
